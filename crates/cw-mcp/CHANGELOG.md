# Changelog

## Unreleased

- Require `rmcp` 3.17.1 or later: malformed standard notifications receive no reply.

- `ToolFailure::from` renders the error payload immediately, before audit settlement.

- The `tool_pair` example refuses an addition past the largest tally with `tally_overflow`,
  and leaves the tally as it was. It used to saturate and answer a success.

## 0.3.0

### Breaking

[Moving from 0.2](README.md#moving-from-02) says what to edit.

- The variants of `Error` with named fields are `#[non_exhaustive]`, so that a later compatible
  release can add a field. Match the fields with `..`. A program can no longer build one. A test
  can no longer build a rare variant to check the code a program gives it; it brings the situation
  about instead, or leaves the completeness of the match to the compiler.
- A tool's function takes a `ToolCall` in place of `&Origin` and returns
  `Result<ToolReply, ToolFailure>` in place of `Result<Value, cw_base::Error>`. All three have private
  fields, so they can gain something later without another break. `ToolCall::origin` is the origin;
  `From` makes a reply of a JSON value and a failure of a `cw_base::Error`.
- `Error::Panicked` is gone: no call returned it. A client reads a panicked tool's answer as before,
  with the code given to `ServerInfo::new`.

### Added

- `ToolReply::warnings` and `ToolFailure::warnings`: what the client should read beside the answer, in
  its field `warnings`. An answer without any is what it was, byte for byte.

### Changed

- Raised minimum version: `cw-app` 0.2.0.

### Documentation

- The example works under any umask, and the README says what it needs in a project of your own.
- `Access` says that it is the program's own statement.

## 0.2.0

### Breaking

[Moving from 0.1](README.md#moving-from-01) says what to check.

- **An explicit `"arguments": null` on `tools/call` is now refused with `-32602`, and no tool
  runs.** A client leaves the field out, or sends `{}`. Before updating, check that the MCP
  clients your program supports do not send `null` for a tool without inputs.

### Changed

- Frames escape the line and paragraph separators (U+2028, U+2029) and the bidirectional
  formatting characters as `\uXXXX`, as they already did DEL and the C1 controls. The values
  read back the same.
- Raised minimum versions: `cw-app` and `cw-base` 0.1.1, `serde_json` 1.0.157, `tokio` 1.53.3.
- A request on a line past the 16 MiB limit is answered `-32600` with its id when the id comes
  early enough in the line; before, it got no answer.
- A `-32602` answer for parameters of the wrong shape carries another message, with a `data`
  member.
- A cancellation sent before `initialize` no longer ends the session.
- The protocol SDK (`rmcp`) is required at 3.13 or later, with its `server` feature only, so
  `chrono` is no longer in the dependency tree.
- Documentation: concurrent calls, cancellation, error and panic text, unknown fields, the
  SDK's line and nesting limits, and what a program does after `serve_stdio` returns.
