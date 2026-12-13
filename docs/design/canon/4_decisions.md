# Standards for the Satellites libraries

## Library profile and scope

The owner approved this scope on 2026-12-13 (ORB-33351) at Canon revision
`f87be4799141d404259b6cefa150eafe0e696c83`. The format-2 profile is
`rust` and `stateful`.

The workspace builds Rust libraries. Its file, SQLite and audit components
maintain durable state. Applications choose the commands and service endpoints
they expose, and the workspace ships no user interface.

Keep STD-02, STD-03, STD-04, STD-05 and STD-12, including the existing
[Windows audit identity waiver](../audit-host-identity/4_decisions.md).
Decline the five standards below at the versions reviewed.
Review the following choices again if the repository starts shipping an application
or changes its documentation workflow.

- STD-01@6 covers a complete command surface. Consumers define the commands that use cw-cli.
- STD-06@6 assumes a project feature board. Here the crates keep their own design histories.
- STD-07@20 covers screens. Applications choose how to display the libraries’ output.
- STD-09@8 assumes a single project documentation structure. Each crate ships its own README and examples.
- STD-11@6 covers agent context. The workspace uses one contributor guide shared by all crates.
