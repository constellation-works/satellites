//! An itemized command: `tag <ids...>` tags several records in one
//! transaction and answers with one reply, yet leaves one audit pair per
//! record, and a refused id leaves a failure line beside the written ones.
//!
//! Run with `cargo run -p cw-app --example itemized`. It works in a temporary
//! directory and removes it on exit.

use cw_app::{App, AuditMeta, Cap, Ctx, Item, Origin, Runtime, Surface, exec};
use cw_base::{Error, Kind};
use std::io::Write as _;

struct Tag;

impl App for Tag {
    type State = ();
    type Command = Vec<&'static str>;
    type Outcome = usize;
    type Error = Error;

    fn audit(_: &Vec<&'static str>) -> Option<AuditMeta> {
        // Zero or many records: nothing is written before `run`.
        Some(AuditMeta::itemized("record tag"))
    }

    fn run(ctx: &Ctx<'_, ()>, ids: Vec<&'static str>) -> Result<usize, Error> {
        // Check the whole request before the transaction changes anything.
        if ids.is_empty() {
            return Err(Error::new(
                Kind::Usage,
                "tag_nothing",
                std::io::Error::other("no ids"),
            ));
        }
        // ... the transaction's writes happen here ...
        // A refused id is not tagged, so it is not counted.
        let tagged = ids.iter().filter(|id| !id.is_empty()).count();
        let items: Vec<Item> = ids
            .iter()
            .map(|id| {
                if id.is_empty() {
                    Item::refused(None, "tag_empty")
                } else {
                    Item::wrote(Some((*id).to_owned()))
                }
            })
            .collect();
        // After the last write and before the commit: one append of every
        // started line. If it fails, return the error and roll back.
        ctx.audit().admit(items)?;
        // ... the transaction commits here ...
        Ok(tagged)
    }

    // Never called for an itemized command: each item names its own subject.
    fn target(_: &usize) -> Option<String> {
        None
    }
}

/// A temporary directory only this user can use, whatever the umask: the kit
/// refuses a data directory that others can write to, or one below such a
/// directory.
fn scratch_dir() -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    builder.tempdir()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let scratch = scratch_dir()?;
    let runtime = Runtime::new(scratch.path().join("data"), ());
    let origin = Origin::new(Surface::CLI, None);

    let (result, warning) = exec::<Tag>(&runtime, &origin, vec!["n-1", "", "n-3"]).settle();
    let tagged = result?;
    assert_eq!(tagged, 2);
    assert!(warning.is_none());

    let mut out = std::io::stdout().lock();
    writeln!(out, "tagged: {tagged}")?;
    for record in runtime.audit_log().read(Cap::bytes(1 << 16))? {
        let record = record?;
        writeln!(
            out,
            "{} {:?} target={:?} code={:?}",
            record.command, record.status, record.target, record.error_code
        )?;
    }
    Ok(())
}
