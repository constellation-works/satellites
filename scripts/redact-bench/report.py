"""Render aggregate evidence only, with provenance and proposed design bars."""

import platform
from importlib.metadata import version

from pins import CRED_DATA, EXCLUSIONS, PROJECTS, PROVIDER_CATEGORIES, PYTHON, RELEASES, TOKENIZER_SHA256
from scan import BETTERLEAKS, KINGFISHER


def scores(counts):
    tp, fp, fn = (counts[key] for key in ("TP", "FP", "FN"))
    precision = tp / (tp + fp) if tp + fp else None
    recall = tp / (tp + fn) if tp + fn else None
    denom = 2 * tp + fp + fn
    return precision, recall, 2 * tp / denom if denom else None


def table(tool_counts, categories):
    rows = ["| Category | Tool | TP | FP | FN | TN | Precision | Recall | F1 |",
            "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"]
    for category in categories:
        for tool, counts in tool_counts.items():
            values = [*(str(counts[category][k]) for k in ("TP", "FP", "FN", "TN")),
                      *("—" if n is None else f"{n:.4f}" for n in scores(counts[category]))]
            rows.append("| " + " | ".join([category, tool, *values]) + " |")
    return rows


def render(c1, c3, split, files, labels, compilers, coverage):
    categories = sorted(set().union(*(counts.keys() for counts in c1.values()))
                        - {"Overall", "Provider-token subset"}, key=str.casefold)
    cpu = platform.processor() or platform.machine()
    # Report the tiktoken package that actually tokenized the values, not a copy of the pin.
    tiktoken_version = version("tiktoken")
    lines = [
        "# cw-redact stage 0 benchmark", "",
        "Run `make redact-bench` from the satellites checkout. It writes this Markdown report and an aggregate JSON "
        "copy to the ignored `.orbit/tmp/redact-bench/` cache. See the "
        "[harness instructions](../../../../scripts/redact-bench/README.md).", "",
        f"- Host `{platform.platform()}`, `{cpu}`, Python `{PYTHON}`.",
        "- Driver command `cargo build --locked -j 2 -p <crate> --example redact_bench_driver`. "
        + ", ".join(f"{name} `{version}`" for name, version in compilers.items()) + ".",
        f"- CredData `{CRED_DATA}` and the repository commits in its `snapshot.json`. "
        "The command uses `download_data.py --jobs 2 --noise 0`. The pinned JApiDocs commit is fetched "
        "from its renamed GitHub repository. "
        f"[CredData documentation](https://github.com/Samsung/CredData/tree/{CRED_DATA}).",
        *(f"- {project} `{sha}`." for project, sha in PROJECTS.items()),
        *(f"- {name} `{release[1]}`, archive `{release[2]}`, SHA-256 `{release[3]}`."
          for name, release in RELEASES.items()),
        f"- `tiktoken {tiktoken_version}` and `cl100k_base` vocabulary SHA-256 `{TOKENIZER_SHA256}`. "
        "Python dependency versions and wheel hashes are in the harness requirements file.", "",
        "## Detection settings", "",
        "| Tool | Settings |", "| --- | --- |",
        "| Orbit | `redact_all`, default patterns, no registered or environment values. "
        "Native original-source segments reproduced the public output on each file. No checksum filter. |",
        "| scribe | `Redactor::default().mask`, no configured values. "
        "Reported pattern IDs are the redactor's marker names. No checksum filter. |",
        "| canon | `Redactor::with_values([]).text`, no configured values. "
        "Reported pattern IDs are the bearer rule and the provider prefixes. No checksum filter. |",
        f"| Betterleaks | Embedded v1 default rules and filters. `{' '.join(BETTERLEAKS)}` "
        "with an empty fingerprint-ignore file. No separate CLI switch for offline checksum filters. |",
        f"| Kingfisher | Built-in rules, default medium confidence. `{' '.join(KINGFISHER)}`. "
        "Live validation is disabled. No separate CLI switch for offline checksum filters. |", "",
        "Archive extraction and secondary decoding are disabled for both scanners to keep findings on original "
        "source coordinates. Rule-level filters and parser checks still apply. Kingfisher's catalog includes "
        "imported Betterleaks rules. Its results include repeated occurrences. No candidate values are published.", "",
        f"Kingfisher's audit recorded {coverage['C1']['kingfisher']:,} blobs scanned from {files['C1']:,} "
        f"C1 inputs and {coverage['C3']['kingfisher']:,} from {sum(files['C3'].values()):,} C3 inputs. "
        "C1 scoring keeps all labels in the denominator, including labels in files filtered by a scanner.", "",
        "## C1 · CredData", "",
        f"The pinned snapshot supplied {labels['T']:,} true, {labels['F']:,} false and {labels['X']:,} X annotations "
        f"over a corpus of {files['C1']:,} UTF-8 text files. CredData documents F and X as negative. "
        "One labelled row counts as detected if any reported finding intersects its half-open original-source "
        "value span. Whole-line annotations use the documented line bounds when columns are absent. "
        "Findings outside labelled spans do not enter the C1 confusion matrix. Category tags separated by colons "
        "are counted independently in their respective rows and once overall. An em dash means zero denominator.",
        "", "The overlap fixture passed (10–30 hits 25–40 and misses 0–9 and touching endpoints). "
        "The coordinate fixture also passed for Unicode code points, UTF-8 bytes and UTF-16 code units.", "",
        *table(c1, ["Overall", "Provider-token subset"]), "",
        "<details>", "<summary>Every CredData category</summary>", "",
        *table(c1, categories), "", "</details>", "",
        "## C3 · tracked text", "",
        "The corpus includes regular tracked UTF-8 files without NUL bytes at the four project pins. "
        "It excludes symlinks, submodules, binary files and the fixtures below. Inline tests in mixed source "
        "files and documentation examples remain in scope. Each mask or scanner finding counts as damage, "
        "including overlapping findings from distinct rules. Identical path, span and rule records count once.", "",
        *(f"- {project} · {count:,} text files." for project, count in files["C3"].items()), "",
        "### Excluded fixture paths", "",
        *(f"- `{project}/{path}`" for project, paths in EXCLUSIONS.items() for path in paths), "",
        "### Mask counts", "",
        "| Tool | Masks |", "| --- | ---: |",
        *(f"| {tool} | {sum(counts.values()):,} |" for tool, counts in c3.items()), "",
        "| Tool | Rule or pattern ID | Masks |", "| --- | --- | ---: |",
        *(f"| {tool} | `{rule}` | {count:,} |"
          for tool, counts in c3.items() for rule, count in sorted(counts.items())), "",
        "## Token efficiency at 2.5 characters per token", "",
        "The numerator counts Unicode code points and the denominator counts ordinary `cl100k_base` BPE "
        "tokens in each labelled value. The 2.5 threshold is an upper cutoff for credential-like values "
        "(lower ratios are credential-like), not a floor. This table records a ratio-only count split on "
        "CredData's located values; unlocated single-line annotations have no value to tokenize. Exact "
        "equality (`ratio == 2.5`) is grouped into `At or above 2.5` (the high, non-credential-like "
        "bucket) rather than the published chart classifier's positive `<= 2.5` class, so the single "
        "inclusive `At or above 2.5` bucket cannot recover that positive count exactly. This does not "
        "reproduce the published extracted-values experiment; remaining work is separating exact equality "
        "(into `<= 2.5` or its own bucket), applying the published preprocessing, comparing Shannon entropy "
        "at `3.5` (`>= 3.5`), applying the word filter (>1 occurrence of a word of 4 or more characters), "
        "and reporting precision, recall and F1 metrics. Betterleaks' default generic-key filter also uses "
        "a wordlist and other checks.", "",
        "| CredData label | At or above 2.5 | Below 2.5 | No value |",
        "| --- | ---: | ---: | ---: |",
        *(f"| {truth} | {counts['At/above']:,} | {counts['Below']:,} | {counts['No value']:,} |"
          for truth, counts in split.items()), "",
        "## Proposed bars for the operator", "",
    ]
    recall, recall_tool = max((scores(c1[tool]["Provider-token subset"])[1], tool) for tool in c1)
    f1, f1_tool = max((scores(c1[tool]["Overall"])[2], tool) for tool in c1)
    precision, precision_tool = max((score, tool) for tool, counts in c1.items()
                                    if (score := scores(counts["Overall"])[0]) is not None)
    lines.extend([
        "The provider-token subset is the union of these CredData tags. "
        + ", ".join(sorted(PROVIDER_CATEGORIES)) + ".", "",
        f"- **B3** · strict precision ≥ **0.9800**. Retain the design's precision floor. "
        f"The highest observed precision was {precision:.4f} ({precision_tool}). "
        "Treat 0.9800 as a target for strict rule selection.",
        f"- **B4** · strict provider-token recall ≥ **{max(0, recall - 0.02):.4f}** "
        f"({recall_tool} recall {recall:.4f} less 0.02).",
        f"- **B5** · wide overall F1 ≥ **{max(0, f1 - 0.05):.4f}** "
        f"({f1_tool} F1 {f1:.4f} less 0.05).",
    ])
    return "\n".join(lines) + "\n"
