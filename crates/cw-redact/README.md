# cw-redact

One-shot redaction under development. Supply values from the caller, using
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
base64 symbols shared with neighboring bytes. Overlapping matches can form
a longer span.

The default profile detects credential shapes. Explicit values bypass the
length and ordinary-word filters. Eligibility is checked after trimming. Matching uses
the original value and its encoded forms anywhere in the text. The JSON feature preserves field names and non-string
values. Byte input preserves invalid UTF-8. Masking individual chunks cannot
protect values split across chunks.

A marker callback sees a public label and the byte length. It must be
deterministic and safe in every surrounding and return the same marker at
its own rendered length. The builder checks samples, including common
credential contexts. It cannot prove these properties for every input.

See the [compatibility cases](compatibility.md) for caller responsibilities
and differences between projects. This crate is under review and unpublished.
