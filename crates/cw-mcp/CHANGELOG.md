# Changelog

## Unreleased

### Changed

- **An explicit `"arguments": null` on `tools/call` is now refused with `-32602`, and no tool
  runs.** A client leaves the field out, or sends `{}`. Before updating, check that the MCP
  clients your program supports do not send `null` for a tool without inputs.
- A request on a line past the 16 MiB limit is answered `-32600` with its id when the id comes
  early enough in the line; before, it got no answer.
- A `-32602` answer for parameters of the wrong shape carries another message, with a `data`
  member.
- A cancellation sent before `initialize` no longer ends the session.
- The protocol SDK (`rmcp`) is required at 3.13 or later, with its `server` feature only, so
  `chrono` is no longer in the dependency tree.
- Documentation: concurrent calls, cancellation, error and panic text, unknown fields, the
  SDK's line and nesting limits, and what a program does after `serve_stdio` returns.
