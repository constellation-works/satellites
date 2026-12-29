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

The maximum live-value length counts a single complete match, including
base64 symbols shared with neighboring bytes. Each value byte may be raw
or percent encoded once with either hex case, including unreserved bytes.
A fully escaped value takes three times its byte length. Overlapping matches
can form a longer span.

Construction can return `Error::Matcher` for large or ambiguous dictionaries.
The matcher limits simultaneous suffixes requiring a leading digit check to
64 and the table for values containing a literal percent sign to 4,194,304
weighted slots. Stop the operation or suppress its output until the complete
set compiles. Never pass through unmasked text or use a previous redactor
for newly added values.

The default profile detects credential shapes. Explicit values bypass the
length and ordinary-word filters. Eligibility is checked after trimming. Matching uses
the original value and its encoded forms anywhere in the text. The JSON feature preserves field names and non-string
values. Byte input preserves invalid UTF-8. For a sequence of UTF-8 chunks,
create one stream and concatenate each result from `push`, then `finish`.
The example splits a synthetic value between two calls.

A stream keeps overlapping live matches together, even across a newline or
an interactive `flush`. It checks credential shapes at newline, at an 8 KiB
line boundary, on flush and at EOF. A shape split across these boundaries
can be missed. A possible PEM header and an unfinished private-key block
stay buffered separately. A missing footer masks the block through EOF.

`max_pending_bytes` limits the live bytes still undecided after a push
(default 65,536). It excludes the current line and PEM buffer. Budget for
those separately when reading unbounded input. On `Error::PendingLimit`
the stream has accepted none of that chunk. Retry with a different slice
or finish the accepted prefix. Never forward the refused bytes unchanged.

A marker callback sees a public label and the byte length. It must be
deterministic and safe in every surrounding and return the same marker at
its own rendered length. The builder checks samples, including common
credential contexts. It cannot prove these properties for every input.

See the [compatibility cases](compatibility.md) for caller responsibilities
and differences between projects. This crate is under review and unpublished.
