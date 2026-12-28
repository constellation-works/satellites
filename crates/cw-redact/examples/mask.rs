//! A caller supplies its own synthetic value.

fn main() -> Result<(), cw_redact::Error> {
    let filter = cw_redact::Redactor::builder()
        .value("example", "pretend-value")
        .build()?;
    assert_eq!(
        filter.text("before pretend-value after"),
        "before [REDACTED:example] after"
    );
    Ok(())
}
