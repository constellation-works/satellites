# cw-mcp

A Model Context Protocol server over standard input and output, serving a program's commands
as a list of typed tools through the same entry point its command line calls. Synchronous on
the outside: the server builds its own runtime, and every tool's function is a plain
function that runs on a blocking thread. Mechanism only: it names no command, record or
error code of any project.

| Item | What it does |
|---|---|
| `Tool::new::<I>(name, description, access, f)` | A tool: its input type `I` (its schema derived with `schemars`), a read-only or mutating mark, and `f(&Runtime<S>, &ToolCall, I) -> Result<ToolReply, ToolFailure>` |
| `ToolCall` | What the function knows about the call: `origin()` |
| `ToolReply::from(json)`, `ToolFailure::from(error)` | What the function answers; `.warnings(list)` adds warnings to either |
| `Access` | `ReadOnly` or `Mutating`, advertised as the tool's read-only hint |
| `ServerInfo::new(name, version, panic_code)` | What the server calls itself, and the program's code for a tool that panicked |
| `Server::new(info, runtime, tools)` | Checks the tool list once: two tools with one name, or an input with no object schema, are refused |
| `serve_stdio(info, runtime, tools)` | Builds the server and serves stdio; blocks until standard input closes |
| `payload::{structured, tool_error}` | The wire shapes, for a surface that renders the same results |
| `testing::Harness` (feature `test-support`) | An in-process client over an in-memory stream, sending raw JSON-RPC lines |

## A tool is a mapping onto the program's command

```rust,ignore
let tools = vec![
    Tool::new::<AddInput>("note_add", "Add a note.", Access::Mutating, |rt, call, input| {
        let (result, pending) =
            cw_app::exec::<Notes>(rt, call.origin(), input.into()).into_parts();
        let prepared = match result {
            // the same JSON `--json` prints
            Ok(note) => Ok(ToolReply::from(payload::note(note))),
            // renders the error payload, including its message, now
            Err(error) => Err(ToolFailure::from(error)),
        };
        let warning = pending.settle().map(|warning| warning.to_string());
        match prepared {
            Ok(reply) => Ok(reply.warnings(warning)),
            Err(failure) => Err(failure.warnings(warning)),
        }
    }),
];
cw_mcp::serve_stdio(ServerInfo::new("notes", "0.1.0", "notes_internal"), runtime, tools)?;
```

- **The schema is the parse.** A tool's input schema is derived from the type its function
  receives, so the schema a client reads and the parse a call goes through cannot drift.
  The type's `Deserialize` is the only check: no JSON Schema validator runs. Do not put a
  `schemars` attribute Serde does not enforce (`range`, `length`, `pattern`) on a tool's
  input, because the schema would advertise a limit a call could break and still run. A
  value limit goes in a field type whose `Deserialize` refuses what breaks it. A field the
  type does not name is ignored, so mark a tool's input `#[serde(deny_unknown_fields)]`.
- **Calls run at the same time.** The crate sets no limit of its own and no timeout, so a tool
  bounds its own waits.
- **Error and panic text reaches the client as it is.** Neither a tool's error nor a panic
  message may hold a secret.
- **Failures are rendered before settlement.** `ToolFailure::from(error)` prepares the structured
  error and its message immediately, so construct it before settling the audit outcome.
- **Warnings reach the client.** A command that worked may still have something to say, and a
  command that failed may have left no audit line. Standard output is the protocol and a log is
  not read by the client, so the function adds such text or records to its answer.
- **The origin.** Each call's `ToolCall::origin` names the `mcp` surface and the client's name from
  its `initialize` handshake, exactly as sent; `cw_app`'s actor rule decides what an audit
  line records of it.
- **Standard output is the protocol.** A tool's function must not print to it.

## On the wire

- **`initialize`** advertises the tools capability only.
- **`tools/list`** gives each tool's name, description, input schema (JSON Schema 2020-12,
  an object) and `annotations.readOnlyHint`, in the order the tools were given. All tools come
  in one page; a cursor is ignored.
- **A tool that succeeded** answers with its JSON as `structuredContent`. A list is wrapped
  as `{"items": [...]}` and any other non-object value as `{"value": ...}`, because some
  clients refuse structured content that is not a record.
- **A tool that failed** answers with a normal result marked `isError: true`, whose
  `structuredContent` is:

  ```json
  {"code": "store_locked", "message": "the store is locked by another process", "kind": "busy", "retryable": true}
  ```

  `code` is the program's own; `kind` is the `cw_base::Kind` in `snake_case`; `retryable`
  is true only for `busy`.
- **Warnings** are a list in the field `warnings` of either record: `{"items": [...],
  "warnings": [...]}` for a list, and beside `code` and `message` for a failure. A payload's own
  `warnings` come first. The field is not there when the tool added none and the payload has none.
- **A tool that panicked** answers the same way, with kind `internal` and the code given to
  `ServerInfo::new`. The server goes on serving.
- **A request the server cannot route** (an unknown tool, or arguments that do not match the
  input schema, including arguments that are not an object) is a JSON-RPC error `-32602`
  with the request's id, and no tool runs.
- **Arguments left out** are read as an empty object. The tool runs if its input type's
  `Deserialize` accepts `{}`; otherwise the call answers `-32602` with the request's id, and
  no tool runs. An explicit `"arguments": null` is refused with `-32602`, and no tool runs.
- **A cancelled call** still runs to its end once its tool has started; the client only gets
  no answer.
- **Two limits come from the protocol SDK.** A request on a line longer than 16 MiB is not
  run: it is answered `-32600` with its id when the SDK finds the id and the method in the
  line's first 8 KiB, and otherwise not at all. A line nested deeper than the SDK's JSON
  parser reads (128 levels) is ignored like one that is not complete JSON, even if it has an
  id.
- **Malformed standard notifications** in valid JSON, with a recognizable method and no id,
  are ignored without a reply. A client can continue sending requests on the same connection.
- **Framing is the protocol SDK's** (`rmcp`), including where it departs from JSON-RPC 2.0:
  a line that is not complete JSON is ignored rather than answered with `-32700`, and valid
  JSON whose shape the SDK rejects as a JSON-RPC message (neither a request, a
  notification nor a response) is answered `-32600` without an `id` rather than with
  `"id": null`. A client that writes whole, well-formed JSON-RPC lines never meets either.
- **Control characters and separators** in a frame are escaped: besides U+0000–U+001F, which
  the SDK's encoder escapes, the server writes DEL (U+007F), the C1 controls (U+0080–U+009F),
  the line and paragraph separators (U+2028, U+2029) and the bidirectional formatting
  characters (U+061C, U+200E, U+200F, U+202A–U+202E, U+2066–U+2069) as `\u007f`, `\u0080`–
  `\u009f`, `\u2028` and so on, in lowercase hex. The separators and bidirectional marks are
  not controls, but a separator shows as a line break and a bidirectional mark reorders the
  text after it, so a frame would read as something it does not hold. Other invisible
  characters, such as a zero-width joiner, are left alone. The frame is the same JSON and its
  values read back as they were; `Harness::receive_line` returns a line as written, for a
  test of that.
- **Closing standard input** ends the session: `serve_stdio` returns `Ok(())`, also when the
  client leaves before the handshake. The protocol SDK reports a failure to read the input
  the same way, so it also ends with `Ok(())`; `Error::Connection` means the handshake
  failed or the session ended abnormally.
- **A running tool does not hold up the return.** After the input closes, the SDK gives
  answers in flight up to 5 s to be written and ends the session; a tool function still
  running then gets 2 s more, and is abandoned on its thread with its answer never sent. The
  2 s bounds the wait for a tool only: while standard output cannot be written, the SDK's
  own close waits on the write first. A function that changes data should leave it whole
  whether or not it runs to the end. An abandoned tool goes on until the process exits, so a
  program should exit once `serve_stdio` returns.

## Tests in a project

With the `test-support` feature, `testing::Harness` serves a `Server` on a thread of its own
and holds the client end of an in-memory stream:

```rust,ignore
let mut harness = Harness::start(server)?;
harness.initialize("test-client")?;
let reply = harness.request(&json!({
    "jsonrpc": "2.0", "id": 2, "method": "tools/call",
    "params": { "name": "note_add", "arguments": { "text": "hi" } }
}))?;
assert_eq!(reply["result"]["structuredContent"]["text"], "hi");
harness.close()??;
```

Every wait is bounded (10 s by default, `Harness::with_deadline` to change it).

## Left out

Other transports (TCP, an SSH proxy), toolsets and roles, presentation resources, prompts,
and handing a session over to a new process: each is one program's own.

## Example

`cargo run -p cw-mcp --example tool_pair` serves `tally_add` and `tally_show` over one
in-memory tally, both through `cw_app::exec`.

In a project of your own, add what it uses and copy the file to `examples/`:

```sh
cargo add cw-app cw-base cw-mcp schemars serde_json tempfile thiserror
cargo add serde --features derive
```

## Moving from 0.2

The variants of `Error` with named fields may gain a field in a compatible release, so they are
`#[non_exhaustive]` now.

- **You name the fields in a pattern.** Add `..`. The compiler points at each place.
- **You build one yourself.** That no longer compiles. Give your own error a variant for a failure
  that your program found.
- **A test builds a rare one** to check the code your program gives it. It cannot any more. Bring
  the situation about, for instance with two tools of one name, or move your code table into a
  function that the compiler checks for completeness, and test the cases you can reach.

`Error::Panicked` is gone: no call returned it, and the client learns of a panicked tool as before.
Delete its arm. The code you gave it stays the one you hand to `ServerInfo::new`.

A tool's function gets a `ToolCall` in place of the `Origin`, and returns a `ToolReply` or a
`ToolFailure` in place of the JSON and the error.

- **The function takes `&Origin`.** Take `&ToolCall`, and pass `call.origin()` on.
- **It returns `Ok(json)`.** Write `Ok(json.into())`. `?` on a `cw_base::Error` works as before;
  an error you return as a value needs `.into()` too.
- **Your program puts warnings into the JSON itself.** Give them to `.warnings(...)` and drop your
  own code. They then also reach the client beside a list, a single value and a failure.

## Moving from 0.1

This affects a program with a client that sends `"arguments": null` on `tools/call`. 0.2 answers
`-32602` and runs no tool. 0.1 could read it as an empty object, depending on the version of the
protocol SDK in the program's lock file.

- First check that the MCP clients your program supports do not send `null` for a tool without
  inputs.
- A client of your own leaves `arguments` out, or sends `{}`.

No setting accepts `null` again.
