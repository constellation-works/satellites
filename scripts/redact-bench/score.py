"""Convert labelled values and findings to half-open UTF-8 byte spans."""

import csv
from bisect import bisect_left
from collections import Counter, defaultdict
from dataclasses import dataclass
from pathlib import Path

from pins import PROVIDER_CATEGORIES


@dataclass(frozen=True)
class Span:
    start: int
    end: int

    def overlaps(self, other):
        return max(self.start, other.start) < min(self.end, other.end)


@dataclass(frozen=True)
class Label:
    path: str
    span: Span
    truth: str
    categories: tuple


class Source:
    """Index a source file by line with byte, Unicode and UTF-16 coordinates."""

    def __init__(self, data):
        self.data = data
        self.lines = data.split(b"\n")
        self.offsets = [0]
        for line in self.lines[:-1]:
            self.offsets.append(self.offsets[-1] + len(line) + 1)

    def position(self, line, col, unit):
        text = self.lines[line - 1]
        if unit == "byte":
            return self.offsets[line - 1] + col
        value = text.decode("utf-8")
        if unit == "utf16":
            # Decode the requested prefix, preserving a newline at the line boundary.
            prefix = (value + "\n").encode("utf-16-le")[:col * 2].decode("utf-16-le")
        else:
            prefix = value[:col]
        return self.offsets[line - 1] + len(prefix.encode("utf-8"))


def read_labels(meta, source_for):
    for file in sorted(meta.glob("*.csv")):
        with file.open(encoding="utf-8", newline="") as stream:
            for row in csv.DictReader(stream):
                path = Path(row["FilePath"]).relative_to("data").as_posix()
                source = source_for(path)
                first, last = int(row["LineStart"]), int(row["LineEnd"])
                left, right = (int(row[key] or -1) for key in ("ValueStart", "ValueEnd"))
                if not 1 <= first <= last <= len(source.lines):
                    raise ValueError(f"out-of-range CredData lines in row {row['Id']}")
                start = source.position(first, max(0, left), "unicode")
                end = (
                    source.position(last, right, "unicode") if right >= 0
                    else source.offsets[last - 1] + len(source.lines[last - 1])
                )
                yield Label(path, Span(start, end), row["GroundTruth"],
                            tuple(row["Category"].split(":"))), left >= 0 or first < last


def grouped_spans(findings):
    by_file = defaultdict(list)
    for path, span, _rule in findings:
        by_file[path].append(span)
    # Prefix maximum end supports range queries even with nested findings.
    index = {}
    for path, spans in by_file.items():
        starts, ends = [], []
        for span in sorted(spans, key=lambda span: span.start):
            starts.append(span.start)
            ends.append(max(span.end, ends[-1] if ends else 0))
        index[path] = (starts, ends)
    return index


def found(label, index):
    starts, ends = index.get(label.path, ([], []))
    left = bisect_left(starts, label.span.end)
    return label.span.start < label.span.end and left > 0 and ends[left - 1] > label.span.start


def metrics(labels, findings):
    index = grouped_spans(findings)
    counts = defaultdict(Counter)
    counts["Overall"]
    counts["Provider-token subset"]
    for label in labels:
        groups = ["Overall", *label.categories]
        if PROVIDER_CATEGORIES.intersection(label.categories):
            groups.append("Provider-token subset")
        detected = found(label, index)
        outcome = ("TP" if detected else "FN") if label.truth == "T" else ("FP" if detected else "TN")
        for group in groups:
            counts[group][outcome] += 1
    return counts


def token_efficiency(rows, source_for, encode):
    counts = defaultdict(Counter)
    for label, value_annotated in rows:
        truth = "True" if label.truth == "T" else "False"
        span = label.span
        if not value_annotated or span.start >= span.end:
            counts[truth]["No value"] += 1
            continue
        value = source_for(label.path).data[span.start:span.end].decode("utf-8")
        # Exact ratio comparison against the 2.5 upper cutoff (not a floor):
        # lower ratios are credential-like. This split keeps equality in
        # "At/above" rather than the published chart classifier's <= 2.5 class.
        tokens = len(encode(value))
        counts[truth]["At/above" if 2 * len(value) >= 5 * tokens else "Below"] += 1
    return counts


def check_overlap():
    label = Label("fixture", Span(10, 30), "T", ())
    for candidate, expected in ((Span(25, 40), True), (Span(0, 9), False),
                                (Span(0, 10), False), (Span(30, 40), False)):
        index = grouped_spans([(label.path, candidate, "fixture-rule")])
        if candidate.overlaps(label.span) != expected or found(label, index) != expected:
            raise AssertionError(f"scorer overlap fixture failed for {candidate}")
    source = Source("🔑éx\nsecond".encode())
    if [source.position(1, column, unit) for column, unit in
            ((6, "byte"), (2, "unicode"), (3, "utf16"))] != [6, 6, 6]:
        raise AssertionError("UTF-8/Unicode/UTF-16 coordinate fixture failed")
