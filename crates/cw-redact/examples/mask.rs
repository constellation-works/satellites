//! A caller supplies its own synthetic value.

use std::io::Write;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let filter = cw_redact::Redactor::builder()
        .value("example", "pretend-value")
        .build()?;
    let mut stream = filter.stream();
    let mut masked = stream.push("before pret")?;
    masked += &stream.push("end-value after")?;
    masked += &stream.finish()?;
    assert_eq!(masked, "before [REDACTED:example] after");
    writeln!(std::io::stdout().lock(), "{masked}")?;
    Ok(())
}
