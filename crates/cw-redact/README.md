# cw-redact

Redact complete inputs or a stream of UTF-8 chunks. Supply values from the caller, using
nonempty public names for live values and public labels for rules. Do not persist secrets as labels, keys or error details.
The [example](examples/mask.rs) uses a synthetic value. From this checkout,
run `cargo run -p cw-redact --example mask`. It prints
`before [REDACTED:example] after`.

Once the crate is published, add it to a separate project and copy the
example into that project's `examples/` directory.

```sh
cargo add cw-redact
```

A credential assignment whose quoted value is still open when its line or
the input ends is masked to that point, including an unfinished escape. The
line ending and the following lines stay.

In a single-quoted value, `\'` can be a literal backslash and the closing
quote, or an escaped quote inside the value. The redactor decides by what
follows:

- Another quoted credential assignment with a value later on the line, set
  off by a space or a separator: the quote closes the value. Both values are
  masked and the text between them stays.
- Otherwise, a later closing quote on the line: the first quote is part of
  the value.
- Otherwise, a space or the end of the line, directly or after separators
  such as `|`, `;`, `>` or `)`: the quote closes the value and the rest stays.
- Otherwise, text attached to the quote or to those separators, as in
  `'demo\'|next`: the value is masked to the end of the line. Put a space
  after an operator to keep the command that follows it.

A quoted value can end in an assignment of its own, as in
`api_key="x_api_key=" text`. The quote after it closes the value, so the
text that follows stays. In these cases the quote can be the start of a value
instead, and the text is masked:

- It is attached to the quote, directly or after a separator.
- Another quote of the same style on the line has no partner.
- The first key is itself part of an earlier value.
- A flush or the line limit cuts the line in a stream.
- An invalid UTF-8 byte interrupts the line in `Redactor::bytes`. Only LF ends
  a line here.

When another match covers the character that ends a value, as in
`api_key='x_api_key="'demo" text`, the value is masked up to the next
character that can end it. Here that is the end of the line. This keeps the
output the same when it is redacted again. A live value does not extend a
match this way.

The maximum live-value length counts a single complete match, including
base64 symbols shared with neighboring bytes. A fully percent-encoded
value takes three times its byte length. Overlapping matches can form a
longer span. A one-shot scan combines overlapping live values as it reads,
keeping one winning label per disjoint run. Adjacent matches stay separate.

The matcher checks the exact original value and a single percent-decoded
reading. Hex digits can use either case, including escapes for unreserved
bytes. If the value itself contains the literal characters `%2F`, its raw
form matches. When escaping other bytes, write that percent sign as `%25`
to preserve the three literal characters. Leaving `%2F` inside an otherwise
escaped spelling decodes it to a slash. Plus signs stay literal.

If a producer escapes some bytes but preserves existing escapes, register
both the original value and its decoded form. For example, register
`a%2Fb c` and `a/b c` to cover the mixed spelling `a%2Fb%20c`. Use the
same public label for both. Only add the decoded form if it should also
be masked when it appears as plain text.

The default profile detects credential shapes. Explicit values bypass the
length and ordinary-word filters. Eligibility is checked after trimming. Matching uses
the original value and its encoded forms anywhere in the text. The JSON feature preserves field names and non-string
values. Byte input preserves invalid UTF-8. For a sequence of UTF-8 chunks,
create one stream and concatenate each result from `push`, then `finish`.
The example splits a synthetic value between two calls.

A stream keeps overlapping live matches together, even across a newline or
an interactive `flush`. It checks credential shapes at newline, at an 8 KiB
line boundary, on flush and at EOF. A shape split across these boundaries
can be missed. A complete provider token keeps its identifier checks on
both sides of a segment boundary. Plain `é` next to a complete `sk-` token
suppresses it. If `é` is a live match, both can be masked separately.

A segment ending in a possible token can stay buffered across flushes.
The stream needs the next finalized character or EOF to decide the token’s
right boundary. A continuation can extend the token within the line limit.
It can be an identifier character or one that the token’s own rule accepts,
such as the dot in a `ghs_` token. At the limit a longer shape can still
split.

At the 8 KiB line limit (8,192 bytes), the next finalized character decides a
provider token that its rule has matched up to the limit. Length alone does
not make a token: a prefix the rule does not match, such as `AIza` followed by
more characters than its pattern allows, is left alone, as in one-shot
matching.

- The rule accepts the character, so the token continues past the limit. Its
  first line is masked and the rest can be missed. One-shot matching masks the
  whole token unless an identifier character follows its end; then the stream
  still masks the first line.
- The rule rejects the character, and it is not an identifier character. The
  token ends at the limit and is masked.
- The rule rejects the character, and it is an identifier character. The token
  ends at the limit and is not masked, as in one-shot matching.

When the character is an identifier character or one the rule accepts, and the
token starts after the segment's first byte, the cut moves back to the token's
start, and the token starts the next line. The stream keeps the original text
before the cut, with its live matches, and matches the token again with that
text in front. A context rule that covers the token therefore still applies.
Matches that end before the cut are dropped, so the kept text is never
rendered again. It is released when the segment that starts with the token is
rendered or split. It is not counted against `max_pending_bytes`.
Always collect `finish()`.

A context rule can also see a new line
start or word boundary. For example, flushing after the `x` in
`xBearer demo` makes the stream mask `demo`. Splitting the same text
across two calls to `push` without flushing leaves it unchanged.

A possible PEM header and an unfinished private-key block stay buffered
separately. A missing footer masks the block through EOF.

`max_pending_bytes` limits the original bytes still held for live matching
(default 65,536). They run from the first byte not yet passed to the line
stage through the last byte received, including an undecided escape. The
check runs after each chunk. A chunk that would leave more than the limit is
refused with `Error::PendingLimit`, and the stream has accepted none of it.
Retry with a different slice or finish the accepted prefix. Never forward the
refused bytes unchanged.

The line stage is not counted. The current segment (8 KiB, or more when a live
match runs past the limit), the text kept before a moved token and the PEM
buffer are held separately. The PEM buffer holds a private-key block from its
header to its end marker or EOF, with no size limit of its own. Budget for it
separately when reading unbounded input.

A marker callback sees a public label and the byte length. It must be
deterministic and safe in every surrounding and return the same marker at
its own rendered length. The builder checks samples, including common
credential contexts. It cannot prove these properties for every input.

See the [compatibility cases](compatibility.md) for caller responsibilities
and differences between projects. This crate is under review and unpublished.
