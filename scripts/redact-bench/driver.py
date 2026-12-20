"""Add span reporting to the pinned redactors in disposable upstream clones."""

import os
import subprocess

CRATES = {"orbit": "orbit-common", "scribe": "scribe-store", "canon": "canon-core"}


def replace_once(source, old, new):
    if source.count(old) != 1:
        raise ValueError(f"pinned source changed at instrumentation anchor {old!r}")
    return source.replace(old, new, 1)


def orbit_driver(path):
    folder = path / "security/redaction"
    pattern = folder / "pattern.rs"
    source = pattern.read_text()
    changes = [
        ("for rule in &self.patterns {\n            let regex",
         "for (rule_id, rule) in self.patterns.iter().enumerate() {\n            let regex"),
        ("rule.ops,\n                    &mut next_segments,",
         "rule.ops,\n                    rule_id,\n                    &mut next_segments,"),
        ("ops: &[MatchOp],\n    out:", "ops: &[MatchOp],\n    rule_id: usize,\n    out:"),
        ("        marker: &'static str,\n    },", "        marker: &'static str,\n        rule_id: usize,\n    },"),
        ("marker: LITERAL_MARKER,\n            });", "marker: LITERAL_MARKER,\n                rule_id: usize::MAX,\n            });"),
        ("RedactionSegment::Redacted { start, end, marker } =>",
         "RedactionSegment::Redacted { start, end, marker, rule_id } =>"),
        ("                            marker,\n                        });",
         "                            marker,\n                            rule_id: *rule_id,\n                        });"),
        ("RedactionSegment::Redacted { start, end, marker } if",
         "RedactionSegment::Redacted { start, end, marker, .. } if"),
        ("out.push(RedactionSegment::Redacted { start, end, marker });\n                    cur_pos",
         "out.push(RedactionSegment::Redacted { start, end, marker, rule_id });\n                    cur_pos"),
        ("out.push(RedactionSegment::Redacted { start, end, marker });\n                cur_pos",
         "out.push(RedactionSegment::Redacted { start, end, marker, rule_id });\n                cur_pos"),
    ]
    for old, new in changes:
        source = replace_once(source, old, new)
    pattern.write_text(source + """
/// Original mask spans for the benchmark with no registered live values.
pub fn redact_bench_spans(input: &str) -> Vec<(usize, usize, String)> {
    let segments = default_pattern_redactor().apply_with_segments(input);
    let mut rendered = String::new();
    let mut findings = Vec::new();
    for segment in segments {
        segment.push_text(input, &mut rendered);
        if let RedactionSegment::Redacted { start, end, marker, rule_id } = segment
            && start < end
        {
            findings.push((start, end, format!("pattern-{:02} {marker}", rule_id + 1)));
        }
    }
    assert!(redact_all(input) == rendered, "Orbit span renderer disagrees with redact_all");
    findings
}
""")
    values = folder / "values.rs"
    values.write_text(replace_once(values.read_text(),
                                   "RedactionSegment::Redacted { start, end, marker }",
                                   "RedactionSegment::Redacted { start, end, marker, .. }"))
    with (folder / "mod.rs").open("a") as module:
        module.write("\npub use pattern::redact_bench_spans;\n")
    return "security::redaction::redact_bench_spans"


def scribe_driver(path):
    redactor = path / "redact.rs"
    source = redactor.read_text()
    for marker, start in [
        ('"[redacted:private-key]"', "index"),
        ('"[redacted:bearer]"', "start"),
        ("replacement", "index"),
    ]:
        anchor = f"out.push_str({marker});\n                index = end;"
        source = replace_once(source, anchor,
                              f"out.push_str({marker});\n                bench_record({start}, end, {marker});"
                              "\n                index = end;")
    redactor.write_text(source + """
thread_local! {
    static BENCH_SPANS: std::cell::RefCell<Vec<(usize, usize, String)>> = Default::default();
}

fn bench_record(start: usize, end: usize, marker: &str) {
    BENCH_SPANS.with_borrow_mut(|spans| spans.push((start, end, marker.to_owned())));
}

/// Original mask spans for the benchmark with no configured values.
pub fn redact_bench_spans(input: &str) -> Vec<(usize, usize, String)> {
    let _ = Redactor::default().mask(input);
    BENCH_SPANS.take()
}
""")
    return "redact::redact_bench_spans"


def canon_driver(path):
    redactor = path / "redact.rs"
    source = redactor.read_text()
    changes = [
        ("out.push_str(mask_for(len));", 'bench_record(from, from + len, "bearer");\n            out.push_str(mask_for(len));'),
        ("    let flush = |run: &mut String, out: &mut String| {",
         "    let flush = |run: &mut String, out: &mut String, end: usize| {"),
        ("if SHAPES.iter().any(|shape| shape.matches(run)) {\n            out.push_str(MASK);",
         "if let Some(shape) = SHAPES.iter().find(|shape| shape.matches(run)) {\n"
         "            bench_record(end - run.len(), end, shape.prefix);\n            out.push_str(MASK);"),
        ("    for ch in text.chars() {\n        if token(ch)",
         "    for (index, ch) in text.char_indices() {\n        if token(ch)"),
        ("            flush(&mut run, &mut out);", "            flush(&mut run, &mut out, index);"),
        ("    flush(&mut run, &mut out);", "    flush(&mut run, &mut out, text.len());"),
    ]
    for old, new in changes:
        source = replace_once(source, old, new)
    source = replace_once(source, "        mask_shapes(&mask_bearer(&out))",
                          "        let bearer_masked = mask_bearer(&out);\n"
                          "        BENCH_BEARER.set(BENCH_SPANS.take());\n        mask_shapes(&bearer_masked)")
    redactor.write_text(source + """
thread_local! {
    static BENCH_SPANS: std::cell::RefCell<Vec<(usize, usize, String)>> = Default::default();
    static BENCH_BEARER: std::cell::RefCell<Vec<(usize, usize, String)>> = Default::default();
}

fn bench_record(start: usize, end: usize, rule: &str) {
    BENCH_SPANS.with_borrow_mut(|spans| spans.push((start, end, rule.to_owned())));
}

/// Original mask spans for the benchmark with no configured values.
pub fn redact_bench_spans(input: &str) -> Vec<(usize, usize, String)> {
    let _ = Redactor::with_values([]).text(input);
    let mut findings = BENCH_BEARER.take();
    // Provider shapes cannot cross a bearer mask because '*' is outside the
    // token alphabet. Undo the cumulative byte shortening at each token.
    let mut removed = 0;
    let mut offsets = Vec::new();
    for (start, end, _) in &findings {
        let masked_end = start - removed + mask_for(end - start).len();
        removed += end - start - mask_for(end - start).len();
        offsets.push((masked_end, removed));
    }
    for (start, end, rule) in BENCH_SPANS.take() {
        let offset = offsets.partition_point(|(masked_end, _)| *masked_end <= start);
        let shift = if offset == 0 { 0 } else { offsets[offset - 1].1 };
        findings.push((start + shift, end + shift, rule));
    }
    findings
}
""")
    return "redact::redact_bench_spans"


def build_driver(project, checkout, build_root, driver_source):
    crate = CRATES[project]
    package = checkout / "crates" / crate
    hook = {"orbit": orbit_driver, "scribe": scribe_driver, "canon": canon_driver}[project]
    export = hook(package / "src")
    with (package / "src/lib.rs").open("a") as library:
        library.write(f"\npub use {export};\n")
    example = package / "examples/redact_bench_driver.rs"
    example.parent.mkdir(exist_ok=True)
    example.write_text(driver_source.read_text().replace("bench_crate", crate.replace("-", "_")))
    subprocess.run(
        ["cargo", "build", "--locked", "-j", "2", "-p", crate, "--example", example.stem],
        cwd=checkout, env={**os.environ, "CARGO_TARGET_DIR": str(build_root)}, check=True,
    )
    return build_root / "debug/examples" / example.stem
