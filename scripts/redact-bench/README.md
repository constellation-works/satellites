# cw-redact baseline benchmark

Run `make redact-bench` on Linux x86-64 with Git, curl, Python 3, uv and the
Rust toolchains specified by the pinned checkouts. uv uses the pinned Python
version and package set for the downloader, scorer and tokenizer. The first
run downloads 337 pinned CredData repositories and builds the three upstream
Rust drivers. Allow several minutes and tens of gigabytes of disk space for the first run.

The private `.orbit/tmp/redact-bench/` cache holds the fetched inputs, build
output, scanner logs and reports. The final outputs are `benchmark.md` and
`results.json`. Copy the generated Markdown to
`docs/design/cw-redact/references/benchmark.md` to record a baseline. The cache
is reusable. A failed corpus preparation leaves the downloader log in the
cache, and the next run reuses its successfully fetched repository snapshots.

`PYTHONDONTWRITEBYTECODE=1 python3 scripts/redact-bench/bench.py --self-test`
runs the overlap and coordinate fixtures without downloads or builds.

The pinned Git snapshots, release archive SHA-256 digests and fixture exclusions
are in `pins.py`. The release archives are verified before extraction. Upstream
driver builds use the upstream Cargo lockfiles and disposable checkouts. Both
reference scanners run with live validation disabled. The report publishes
aggregate counts, rule IDs and metrics.
