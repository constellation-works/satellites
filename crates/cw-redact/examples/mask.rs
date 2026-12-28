//! A caller supplies its own synthetic value.

use std::io::Write;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let filter = cw_redact::Redactor::builder()
        .value("example", "pretend-value")
        .build()?;
    let masked = filter.text("before pretend-value after");
    assert_eq!(masked, "before [REDACTED:example] after");
    writeln!(std::io::stdout().lock(), "{masked}")?;
    Ok(())
}
