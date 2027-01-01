# cw-redact stage 0 benchmark

Run `make redact-bench` from the satellites checkout. It writes this Markdown report and an aggregate JSON copy to the ignored `.orbit/tmp/redact-bench/` cache. See the [harness instructions](../../../../scripts/redact-bench/README.md).

- Host `Linux-7.0.0-48-generic-x86_64-with-glibc2.43`, `x86_64`, Python `3.14.4`.
- Driver command `cargo build --locked -j 2 -p <crate> --example redact_bench_driver`. orbit `rustc 1.98.1 (48a229cea 2026-09-01)`, scribe `rustc 1.96.0 (ac68faa20 2026-05-25)`, canon `rustc 1.96.0 (ac68faa20 2026-05-25)`.
- CredData `69d7ecafcba0274762d92aaf23f25c652292c31d` and the repository commits in its `snapshot.json`. The command uses `download_data.py --jobs 2 --noise 0`. The pinned JApiDocs commit is fetched from its renamed GitHub repository. [CredData documentation](https://github.com/Samsung/CredData/tree/69d7ecafcba0274762d92aaf23f25c652292c31d).
- orbit `bfd9364f64057be847e0be72f7de5a453fe899b3`.
- scribe `7b528fd1e016d1c2f88ca926b697c503e97253eb`.
- canon `5b9291cb19d62e63503d2d15afabd425bb288ca1`.
- satellites `7ea4a8d88eba40df754071d6a7de4c91a2ecedf6`.
- betterleaks `v1.10.1`, archive `betterleaks_1.10.1_linux_x64.tar.gz`, SHA-256 `c174b42d7aa60caf58c0c3e555c0e4bed01fe6b0d99a412bce777b5af4ce913e`.
- kingfisher `v2.23.0`, archive `kingfisher-linux-x64.tgz`, SHA-256 `88cdd642b62d5a324b05bbdf0f66826c59a8eb2e6054bf5b6c3fa5da32652e0e`.
- `tiktoken 0.12.0` and `cl100k_base` vocabulary SHA-256 `223921b76ee99bde995b7ff738513eef100fb51d18c93597a113bcffe865b2a7`. Python dependency versions and wheel hashes used for this locally recorded baseline are in the [archived stage 0 requirements manifest](benchmark-requirements-stage-0.txt), separate from the [current harness requirements](../../../../scripts/redact-bench/requirements.txt).

## Detection settings

| Tool | Settings |
| --- | --- |
| Orbit | `redact_all`, default patterns, no registered or environment values. Native original-source segments reproduced the public output on each file. No checksum filter. |
| scribe | `Redactor::default().mask`, no configured values. Reported pattern IDs are the redactor's marker names. No checksum filter. |
| canon | `Redactor::with_values([]).text`, no configured values. Reported pattern IDs are the bearer rule and the provider prefixes. No checksum filter. |
| Betterleaks | Embedded v1 default rules and filters. `dir --validation=false --max-decode-depth=0 --max-archive-depth=0 --redact=100 --no-banner --no-color --log-level=warn --exit-code=0 --report-format=json` with an empty fingerprint-ignore file. No separate CLI switch for offline checksum filters. |
| Kingfisher | Built-in rules, default medium confidence. `scan --jobs=2 --no-validate --no-update-check --git-history=none --no-dedup --no-base64 --no-extract-archives --no-rule-cache --redact --format=sarif`. Live validation is disabled. No separate CLI switch for offline checksum filters. |

Archive extraction and secondary decoding are disabled for both scanners to keep findings on original source coordinates. Rule-level filters and parser checks still apply. Kingfisher's catalog includes imported Betterleaks rules. Its results include repeated occurrences. No candidate values are published.

Kingfisher's audit recorded 11,449 blobs scanned from 11,565 C1 inputs and 10,505 from 10,505 C3 inputs. C1 scoring keeps all labels in the denominator, including labels in files filtered by a scanner.

## C1 · CredData

The pinned snapshot supplied 15,758 true, 48,261 false and 4,082 X annotations over a corpus of 11,565 UTF-8 text files. CredData documents F and X as negative. One labelled row counts as detected if any reported finding intersects its half-open original-source value span. Whole-line annotations use the documented line bounds when columns are absent. Findings outside labelled spans do not enter the C1 confusion matrix. Category tags separated by colons are counted independently in their respective rows and once overall. An em dash means zero denominator.

The overlap fixture passed (10–30 hits 25–40 and misses 0–9 and touching endpoints). The coordinate fixture also passed for Unicode code points, UTF-8 bytes and UTF-16 code units.

| Category | Tool | TP | FP | FN | TN | Precision | Recall | F1 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Overall | orbit | 1178 | 1128 | 14580 | 51215 | 0.5108 | 0.0748 | 0.1304 |
| Overall | scribe | 1552 | 217 | 14206 | 52126 | 0.8773 | 0.0985 | 0.1771 |
| Overall | canon | 466 | 102 | 15292 | 52241 | 0.8204 | 0.0296 | 0.0571 |
| Overall | betterleaks | 8693 | 3549 | 7065 | 48794 | 0.7101 | 0.5517 | 0.6209 |
| Overall | kingfisher | 1232 | 255 | 14526 | 52088 | 0.8285 | 0.0782 | 0.1429 |
| Provider-token subset | orbit | 235 | 87 | 239 | 212 | 0.7298 | 0.4958 | 0.5905 |
| Provider-token subset | scribe | 199 | 84 | 275 | 215 | 0.7032 | 0.4198 | 0.5258 |
| Provider-token subset | canon | 224 | 85 | 250 | 214 | 0.7249 | 0.4726 | 0.5722 |
| Provider-token subset | betterleaks | 176 | 3 | 298 | 296 | 0.9832 | 0.3713 | 0.5391 |
| Provider-token subset | kingfisher | 201 | 10 | 273 | 289 | 0.9526 | 0.4241 | 0.5869 |

<details>
<summary>Every CredData category</summary>

| Category | Tool | TP | FP | FN | TN | Precision | Recall | F1 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Akamai Credentials | orbit | 0 | 0 | 6 | 2 | — | 0.0000 | 0.0000 |
| Akamai Credentials | scribe | 0 | 0 | 6 | 2 | — | 0.0000 | 0.0000 |
| Akamai Credentials | canon | 0 | 0 | 6 | 2 | — | 0.0000 | 0.0000 |
| Akamai Credentials | betterleaks | 2 | 0 | 4 | 2 | 1.0000 | 0.3333 | 0.5000 |
| Akamai Credentials | kingfisher | 0 | 0 | 6 | 2 | — | 0.0000 | 0.0000 |
| Alibaba Access Key ID | orbit | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| Alibaba Access Key ID | scribe | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| Alibaba Access Key ID | canon | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| Alibaba Access Key ID | betterleaks | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| Alibaba Access Key ID | kingfisher | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| Alibaba Multi | orbit | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| Alibaba Multi | scribe | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| Alibaba Multi | canon | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| Alibaba Multi | betterleaks | 1 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Alibaba Multi | kingfisher | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| Anthropic API Key | orbit | 1 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Anthropic API Key | scribe | 1 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Anthropic API Key | canon | 1 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Anthropic API Key | betterleaks | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| Anthropic API Key | kingfisher | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| API | orbit | 92 | 397 | 161 | 3647 | 0.1881 | 0.3636 | 0.2480 |
| API | scribe | 1 | 0 | 252 | 4044 | 1.0000 | 0.0040 | 0.0079 |
| API | canon | 5 | 0 | 248 | 4044 | 1.0000 | 0.0198 | 0.0388 |
| API | betterleaks | 92 | 21 | 161 | 4023 | 0.8142 | 0.3636 | 0.5027 |
| API | kingfisher | 8 | 0 | 245 | 4044 | 1.0000 | 0.0316 | 0.0613 |
| Auth | orbit | 463 | 50 | 817 | 3766 | 0.9025 | 0.3617 | 0.5165 |
| Auth | scribe | 84 | 12 | 1196 | 3804 | 0.8750 | 0.0656 | 0.1221 |
| Auth | canon | 98 | 16 | 1182 | 3800 | 0.8596 | 0.0766 | 0.1406 |
| Auth | betterleaks | 240 | 33 | 1040 | 3783 | 0.8791 | 0.1875 | 0.3091 |
| Auth | kingfisher | 96 | 0 | 1184 | 3816 | 1.0000 | 0.0750 | 0.1395 |
| AWS Identifier | orbit | 156 | 23 | 57 | 10 | 0.8715 | 0.7324 | 0.7959 |
| AWS Identifier | scribe | 156 | 23 | 57 | 10 | 0.8715 | 0.7324 | 0.7959 |
| AWS Identifier | canon | 158 | 23 | 55 | 10 | 0.8729 | 0.7418 | 0.8020 |
| AWS Identifier | betterleaks | 18 | 0 | 195 | 33 | 1.0000 | 0.0845 | 0.1558 |
| AWS Identifier | kingfisher | 102 | 0 | 111 | 33 | 1.0000 | 0.4789 | 0.6476 |
| AWS Multi | orbit | 32 | 65 | 2 | 1 | 0.3299 | 0.9412 | 0.4885 |
| AWS Multi | scribe | 32 | 65 | 2 | 1 | 0.3299 | 0.9412 | 0.4885 |
| AWS Multi | canon | 34 | 65 | 0 | 1 | 0.3434 | 1.0000 | 0.5113 |
| AWS Multi | betterleaks | 28 | 2 | 6 | 64 | 0.9333 | 0.8235 | 0.8750 |
| AWS Multi | kingfisher | 33 | 10 | 1 | 56 | 0.7674 | 0.9706 | 0.8571 |
| AWS S3 Bucket | orbit | 0 | 0 | 92 | 0 | — | 0.0000 | 0.0000 |
| AWS S3 Bucket | scribe | 0 | 0 | 92 | 0 | — | 0.0000 | 0.0000 |
| AWS S3 Bucket | canon | 0 | 0 | 92 | 0 | — | 0.0000 | 0.0000 |
| AWS S3 Bucket | betterleaks | 0 | 0 | 92 | 0 | — | 0.0000 | 0.0000 |
| AWS S3 Bucket | kingfisher | 0 | 0 | 92 | 0 | — | 0.0000 | 0.0000 |
| Azure Access Token | orbit | 1 | 0 | 23 | 0 | 1.0000 | 0.0417 | 0.0800 |
| Azure Access Token | scribe | 0 | 0 | 24 | 0 | — | 0.0000 | 0.0000 |
| Azure Access Token | canon | 1 | 0 | 23 | 0 | 1.0000 | 0.0417 | 0.0800 |
| Azure Access Token | betterleaks | 24 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Azure Access Token | kingfisher | 24 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| BASE64 encoded PEM Private Key | orbit | 0 | 0 | 12 | 0 | — | 0.0000 | 0.0000 |
| BASE64 encoded PEM Private Key | scribe | 0 | 0 | 12 | 0 | — | 0.0000 | 0.0000 |
| BASE64 encoded PEM Private Key | canon | 0 | 0 | 12 | 0 | — | 0.0000 | 0.0000 |
| BASE64 encoded PEM Private Key | betterleaks | 0 | 0 | 12 | 0 | — | 0.0000 | 0.0000 |
| BASE64 encoded PEM Private Key | kingfisher | 0 | 0 | 12 | 0 | — | 0.0000 | 0.0000 |
| BASE64 Private Key | orbit | 0 | 0 | 39 | 4 | — | 0.0000 | 0.0000 |
| BASE64 Private Key | scribe | 24 | 0 | 15 | 4 | 1.0000 | 0.6154 | 0.7619 |
| BASE64 Private Key | canon | 0 | 0 | 39 | 4 | — | 0.0000 | 0.0000 |
| BASE64 Private Key | betterleaks | 28 | 0 | 11 | 4 | 1.0000 | 0.7179 | 0.8358 |
| BASE64 Private Key | kingfisher | 24 | 0 | 15 | 4 | 1.0000 | 0.6154 | 0.7619 |
| Basic Authorization | orbit | 353 | 3 | 339 | 552 | 0.9916 | 0.5101 | 0.6737 |
| Basic Authorization | scribe | 0 | 0 | 692 | 555 | — | 0.0000 | 0.0000 |
| Basic Authorization | canon | 0 | 0 | 692 | 555 | — | 0.0000 | 0.0000 |
| Basic Authorization | betterleaks | 5 | 0 | 687 | 555 | 1.0000 | 0.0072 | 0.0143 |
| Basic Authorization | kingfisher | 5 | 0 | 687 | 555 | 1.0000 | 0.0072 | 0.0143 |
| Bearer Authorization | orbit | 212 | 0 | 77 | 0 | 1.0000 | 0.7336 | 0.8463 |
| Bearer Authorization | scribe | 82 | 0 | 207 | 0 | 1.0000 | 0.2837 | 0.4420 |
| Bearer Authorization | canon | 181 | 0 | 108 | 0 | 1.0000 | 0.6263 | 0.7702 |
| Bearer Authorization | betterleaks | 98 | 0 | 191 | 0 | 1.0000 | 0.3391 | 0.5065 |
| Bearer Authorization | kingfisher | 98 | 0 | 191 | 0 | 1.0000 | 0.3391 | 0.5065 |
| CMD ConvertTo-SecureString | orbit | 0 | 0 | 13 | 4 | — | 0.0000 | 0.0000 |
| CMD ConvertTo-SecureString | scribe | 0 | 0 | 13 | 4 | — | 0.0000 | 0.0000 |
| CMD ConvertTo-SecureString | canon | 0 | 0 | 13 | 4 | — | 0.0000 | 0.0000 |
| CMD ConvertTo-SecureString | betterleaks | 0 | 0 | 13 | 4 | — | 0.0000 | 0.0000 |
| CMD ConvertTo-SecureString | kingfisher | 0 | 0 | 13 | 4 | — | 0.0000 | 0.0000 |
| CMD Password | orbit | 0 | 0 | 33 | 137 | — | 0.0000 | 0.0000 |
| CMD Password | scribe | 0 | 0 | 33 | 137 | — | 0.0000 | 0.0000 |
| CMD Password | canon | 0 | 0 | 33 | 137 | — | 0.0000 | 0.0000 |
| CMD Password | betterleaks | 0 | 0 | 33 | 137 | — | 0.0000 | 0.0000 |
| CMD Password | kingfisher | 0 | 0 | 33 | 137 | — | 0.0000 | 0.0000 |
| CMD Secret | orbit | 0 | 1 | 1 | 17 | 0.0000 | 0.0000 | 0.0000 |
| CMD Secret | scribe | 0 | 1 | 1 | 17 | 0.0000 | 0.0000 | 0.0000 |
| CMD Secret | canon | 0 | 1 | 1 | 17 | 0.0000 | 0.0000 | 0.0000 |
| CMD Secret | betterleaks | 0 | 0 | 1 | 18 | — | 0.0000 | 0.0000 |
| CMD Secret | kingfisher | 0 | 0 | 1 | 18 | — | 0.0000 | 0.0000 |
| CMD Token | orbit | 0 | 1 | 6 | 2 | 0.0000 | 0.0000 | 0.0000 |
| CMD Token | scribe | 0 | 0 | 6 | 3 | — | 0.0000 | 0.0000 |
| CMD Token | canon | 0 | 1 | 6 | 2 | 0.0000 | 0.0000 | 0.0000 |
| CMD Token | betterleaks | 2 | 0 | 4 | 3 | 1.0000 | 0.3333 | 0.5000 |
| CMD Token | kingfisher | 2 | 0 | 4 | 3 | 1.0000 | 0.3333 | 0.5000 |
| Credential | orbit | 60 | 2 | 36 | 610 | 0.9677 | 0.6250 | 0.7595 |
| Credential | scribe | 60 | 1 | 36 | 611 | 0.9836 | 0.6250 | 0.7643 |
| Credential | canon | 60 | 1 | 36 | 611 | 0.9836 | 0.6250 | 0.7643 |
| Credential | betterleaks | 7 | 5 | 89 | 607 | 0.5833 | 0.0729 | 0.1296 |
| Credential | kingfisher | 10 | 1 | 86 | 611 | 0.9091 | 0.1042 | 0.1869 |
| CURL Options | orbit | 0 | 0 | 17 | 8 | — | 0.0000 | 0.0000 |
| CURL Options | scribe | 0 | 0 | 17 | 8 | — | 0.0000 | 0.0000 |
| CURL Options | canon | 0 | 0 | 17 | 8 | — | 0.0000 | 0.0000 |
| CURL Options | betterleaks | 0 | 0 | 17 | 8 | — | 0.0000 | 0.0000 |
| CURL Options | kingfisher | 0 | 0 | 17 | 8 | — | 0.0000 | 0.0000 |
| CURL User Password | orbit | 0 | 0 | 7 | 2 | — | 0.0000 | 0.0000 |
| CURL User Password | scribe | 0 | 0 | 7 | 2 | — | 0.0000 | 0.0000 |
| CURL User Password | canon | 0 | 0 | 7 | 2 | — | 0.0000 | 0.0000 |
| CURL User Password | betterleaks | 7 | 2 | 0 | 0 | 0.7778 | 1.0000 | 0.8750 |
| CURL User Password | kingfisher | 5 | 2 | 2 | 0 | 0.7143 | 0.7143 | 0.7143 |
| Docker Swarm Token | orbit | 0 | 0 | 2 | 0 | — | 0.0000 | 0.0000 |
| Docker Swarm Token | scribe | 0 | 0 | 2 | 0 | — | 0.0000 | 0.0000 |
| Docker Swarm Token | canon | 0 | 0 | 2 | 0 | — | 0.0000 | 0.0000 |
| Docker Swarm Token | betterleaks | 2 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Docker Swarm Token | kingfisher | 2 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Dropbox App secret | orbit | 1 | 3 | 73 | 142 | 0.2500 | 0.0135 | 0.0256 |
| Dropbox App secret | scribe | 0 | 0 | 74 | 145 | — | 0.0000 | 0.0000 |
| Dropbox App secret | canon | 0 | 1 | 74 | 144 | 0.0000 | 0.0000 | 0.0000 |
| Dropbox App secret | betterleaks | 42 | 1 | 32 | 144 | 0.9767 | 0.5676 | 0.7179 |
| Dropbox App secret | kingfisher | 2 | 0 | 72 | 145 | 1.0000 | 0.0270 | 0.0526 |
| Elastic API Key | orbit | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| Elastic API Key | scribe | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| Elastic API Key | canon | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| Elastic API Key | betterleaks | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| Elastic API Key | kingfisher | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| Facebook Access Token | orbit | 0 | 0 | 0 | 1 | — | — | — |
| Facebook Access Token | scribe | 0 | 0 | 0 | 1 | — | — | — |
| Facebook Access Token | canon | 0 | 0 | 0 | 1 | — | — | — |
| Facebook Access Token | betterleaks | 0 | 0 | 0 | 1 | — | — | — |
| Facebook Access Token | kingfisher | 0 | 0 | 0 | 1 | — | — | — |
| Firebase Domain | orbit | 0 | 0 | 39 | 0 | — | 0.0000 | 0.0000 |
| Firebase Domain | scribe | 0 | 0 | 39 | 0 | — | 0.0000 | 0.0000 |
| Firebase Domain | canon | 0 | 0 | 39 | 0 | — | 0.0000 | 0.0000 |
| Firebase Domain | betterleaks | 0 | 0 | 39 | 0 | — | 0.0000 | 0.0000 |
| Firebase Domain | kingfisher | 0 | 0 | 39 | 0 | — | 0.0000 | 0.0000 |
| Github Classic Token | orbit | 1 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Github Classic Token | scribe | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| Github Classic Token | canon | 1 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Github Classic Token | betterleaks | 1 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Github Classic Token | kingfisher | 1 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Google API Key | orbit | 13 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Google API Key | scribe | 0 | 0 | 13 | 0 | — | 0.0000 | 0.0000 |
| Google API Key | canon | 13 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Google API Key | betterleaks | 10 | 0 | 3 | 0 | 1.0000 | 0.7692 | 0.8696 |
| Google API Key | kingfisher | 11 | 0 | 2 | 0 | 1.0000 | 0.8462 | 0.9167 |
| Google Multi | orbit | 6 | 0 | 5 | 0 | 1.0000 | 0.5455 | 0.7059 |
| Google Multi | scribe | 0 | 0 | 11 | 0 | — | 0.0000 | 0.0000 |
| Google Multi | canon | 6 | 0 | 5 | 0 | 1.0000 | 0.5455 | 0.7059 |
| Google Multi | betterleaks | 9 | 0 | 2 | 0 | 1.0000 | 0.8182 | 0.9000 |
| Google Multi | kingfisher | 6 | 0 | 5 | 0 | 1.0000 | 0.5455 | 0.7059 |
| Google OAuth Access Token | orbit | 0 | 0 | 3 | 0 | — | 0.0000 | 0.0000 |
| Google OAuth Access Token | scribe | 0 | 0 | 3 | 0 | — | 0.0000 | 0.0000 |
| Google OAuth Access Token | canon | 0 | 0 | 3 | 0 | — | 0.0000 | 0.0000 |
| Google OAuth Access Token | betterleaks | 0 | 0 | 3 | 0 | — | 0.0000 | 0.0000 |
| Google OAuth Access Token | kingfisher | 0 | 0 | 3 | 0 | — | 0.0000 | 0.0000 |
| Google OAuth Refresh Token | orbit | 0 | 0 | 1 | 2 | — | 0.0000 | 0.0000 |
| Google OAuth Refresh Token | scribe | 0 | 0 | 1 | 2 | — | 0.0000 | 0.0000 |
| Google OAuth Refresh Token | canon | 0 | 0 | 1 | 2 | — | 0.0000 | 0.0000 |
| Google OAuth Refresh Token | betterleaks | 0 | 0 | 1 | 2 | — | 0.0000 | 0.0000 |
| Google OAuth Refresh Token | kingfisher | 0 | 0 | 1 | 2 | — | 0.0000 | 0.0000 |
| Grafana Access Policy Token | orbit | 0 | 0 | 0 | 2 | — | — | — |
| Grafana Access Policy Token | scribe | 0 | 0 | 0 | 2 | — | — | — |
| Grafana Access Policy Token | canon | 0 | 0 | 0 | 2 | — | — | — |
| Grafana Access Policy Token | betterleaks | 0 | 2 | 0 | 0 | 0.0000 | — | 0.0000 |
| Grafana Access Policy Token | kingfisher | 0 | 2 | 0 | 0 | 0.0000 | — | 0.0000 |
| Grafana Provisioned API Key | orbit | 2 | 0 | 5 | 16 | 1.0000 | 0.2857 | 0.4444 |
| Grafana Provisioned API Key | scribe | 1 | 0 | 6 | 16 | 1.0000 | 0.1429 | 0.2500 |
| Grafana Provisioned API Key | canon | 1 | 0 | 6 | 16 | 1.0000 | 0.1429 | 0.2500 |
| Grafana Provisioned API Key | betterleaks | 7 | 0 | 0 | 16 | 1.0000 | 1.0000 | 1.0000 |
| Grafana Provisioned API Key | kingfisher | 7 | 0 | 0 | 16 | 1.0000 | 1.0000 | 1.0000 |
| Grafana Service Account Token | orbit | 0 | 0 | 3 | 0 | — | 0.0000 | 0.0000 |
| Grafana Service Account Token | scribe | 0 | 0 | 3 | 0 | — | 0.0000 | 0.0000 |
| Grafana Service Account Token | canon | 0 | 0 | 3 | 0 | — | 0.0000 | 0.0000 |
| Grafana Service Account Token | betterleaks | 3 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Grafana Service Account Token | kingfisher | 3 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Jira / Confluence PAT token | orbit | 0 | 0 | 0 | 4 | — | — | — |
| Jira / Confluence PAT token | scribe | 0 | 0 | 0 | 4 | — | — | — |
| Jira / Confluence PAT token | canon | 0 | 0 | 0 | 4 | — | — | — |
| Jira / Confluence PAT token | betterleaks | 0 | 0 | 0 | 4 | — | — | — |
| Jira / Confluence PAT token | kingfisher | 0 | 0 | 0 | 4 | — | — | — |
| JSON Web Token | orbit | 21 | 2 | 161 | 59 | 0.9130 | 0.1154 | 0.2049 |
| JSON Web Token | scribe | 1 | 1 | 181 | 60 | 0.5000 | 0.0055 | 0.0109 |
| JSON Web Token | canon | 21 | 1 | 161 | 60 | 0.9545 | 0.1154 | 0.2059 |
| JSON Web Token | betterleaks | 169 | 6 | 13 | 55 | 0.9657 | 0.9286 | 0.9468 |
| JSON Web Token | kingfisher | 168 | 6 | 14 | 55 | 0.9655 | 0.9231 | 0.9438 |
| JWK | orbit | 0 | 0 | 80 | 3 | — | 0.0000 | 0.0000 |
| JWK | scribe | 0 | 0 | 80 | 3 | — | 0.0000 | 0.0000 |
| JWK | canon | 0 | 0 | 80 | 3 | — | 0.0000 | 0.0000 |
| JWK | betterleaks | 0 | 0 | 80 | 3 | — | 0.0000 | 0.0000 |
| JWK | kingfisher | 0 | 0 | 80 | 3 | — | 0.0000 | 0.0000 |
| Key | orbit | 160 | 324 | 4158 | 20687 | 0.3306 | 0.0371 | 0.0666 |
| Key | scribe | 76 | 61 | 4242 | 20950 | 0.5547 | 0.0176 | 0.0341 |
| Key | canon | 59 | 3 | 4259 | 21008 | 0.9516 | 0.0137 | 0.0269 |
| Key | betterleaks | 3658 | 829 | 660 | 20182 | 0.8152 | 0.8472 | 0.8309 |
| Key | kingfisher | 100 | 4 | 4218 | 21007 | 0.9615 | 0.0232 | 0.0452 |
| MailGun API Key | orbit | 0 | 0 | 8 | 0 | — | 0.0000 | 0.0000 |
| MailGun API Key | scribe | 0 | 0 | 8 | 0 | — | 0.0000 | 0.0000 |
| MailGun API Key | canon | 0 | 0 | 8 | 0 | — | 0.0000 | 0.0000 |
| MailGun API Key | betterleaks | 0 | 0 | 8 | 0 | — | 0.0000 | 0.0000 |
| MailGun API Key | kingfisher | 0 | 0 | 8 | 0 | — | 0.0000 | 0.0000 |
| NKEY Seed | orbit | 0 | 0 | 60 | 0 | — | 0.0000 | 0.0000 |
| NKEY Seed | scribe | 0 | 0 | 60 | 0 | — | 0.0000 | 0.0000 |
| NKEY Seed | canon | 0 | 0 | 60 | 0 | — | 0.0000 | 0.0000 |
| NKEY Seed | betterleaks | 1 | 0 | 59 | 0 | 1.0000 | 0.0167 | 0.0328 |
| NKEY Seed | kingfisher | 0 | 0 | 60 | 0 | — | 0.0000 | 0.0000 |
| Nonce | orbit | 0 | 0 | 178 | 116 | — | 0.0000 | 0.0000 |
| Nonce | scribe | 0 | 0 | 178 | 116 | — | 0.0000 | 0.0000 |
| Nonce | canon | 0 | 0 | 178 | 116 | — | 0.0000 | 0.0000 |
| Nonce | betterleaks | 12 | 0 | 166 | 116 | 1.0000 | 0.0674 | 0.1263 |
| Nonce | kingfisher | 0 | 0 | 178 | 116 | — | 0.0000 | 0.0000 |
| NTLM Token | orbit | 31 | 0 | 95 | 0 | 1.0000 | 0.2460 | 0.3949 |
| NTLM Token | scribe | 0 | 0 | 126 | 0 | — | 0.0000 | 0.0000 |
| NTLM Token | canon | 0 | 0 | 126 | 0 | — | 0.0000 | 0.0000 |
| NTLM Token | betterleaks | 0 | 0 | 126 | 0 | — | 0.0000 | 0.0000 |
| NTLM Token | kingfisher | 0 | 0 | 126 | 0 | — | 0.0000 | 0.0000 |
| Other | orbit | 0 | 0 | 0 | 20 | — | — | — |
| Other | scribe | 0 | 0 | 0 | 20 | — | — | — |
| Other | canon | 0 | 0 | 0 | 20 | — | — | — |
| Other | betterleaks | 0 | 8 | 0 | 12 | 0.0000 | — | 0.0000 |
| Other | kingfisher | 0 | 0 | 0 | 20 | — | — | — |
| OTP / 2FA Secret | orbit | 0 | 0 | 64 | 3 | — | 0.0000 | 0.0000 |
| OTP / 2FA Secret | scribe | 0 | 0 | 64 | 3 | — | 0.0000 | 0.0000 |
| OTP / 2FA Secret | canon | 0 | 0 | 64 | 3 | — | 0.0000 | 0.0000 |
| OTP / 2FA Secret | betterleaks | 24 | 0 | 40 | 3 | 1.0000 | 0.3750 | 0.5455 |
| OTP / 2FA Secret | kingfisher | 0 | 0 | 64 | 3 | — | 0.0000 | 0.0000 |
| PASERK Keys | orbit | 0 | 0 | 72 | 8 | — | 0.0000 | 0.0000 |
| PASERK Keys | scribe | 0 | 0 | 72 | 8 | — | 0.0000 | 0.0000 |
| PASERK Keys | canon | 0 | 0 | 72 | 8 | — | 0.0000 | 0.0000 |
| PASERK Keys | betterleaks | 0 | 0 | 72 | 8 | — | 0.0000 | 0.0000 |
| PASERK Keys | kingfisher | 0 | 0 | 72 | 8 | — | 0.0000 | 0.0000 |
| PASETO Token | orbit | 0 | 0 | 63 | 0 | — | 0.0000 | 0.0000 |
| PASETO Token | scribe | 0 | 0 | 63 | 0 | — | 0.0000 | 0.0000 |
| PASETO Token | canon | 0 | 0 | 63 | 0 | — | 0.0000 | 0.0000 |
| PASETO Token | betterleaks | 0 | 0 | 63 | 0 | — | 0.0000 | 0.0000 |
| PASETO Token | kingfisher | 0 | 0 | 63 | 0 | — | 0.0000 | 0.0000 |
| Password | orbit | 14 | 185 | 2770 | 11221 | 0.0704 | 0.0050 | 0.0094 |
| Password | scribe | 5 | 16 | 2779 | 11390 | 0.2381 | 0.0018 | 0.0036 |
| Password | canon | 0 | 1 | 2784 | 11405 | 0.0000 | 0.0000 | 0.0000 |
| Password | betterleaks | 1781 | 2458 | 1003 | 8948 | 0.4201 | 0.6397 | 0.5072 |
| Password | kingfisher | 24 | 65 | 2760 | 11341 | 0.2697 | 0.0086 | 0.0167 |
| PEM Private Key | orbit | 0 | 0 | 1193 | 72 | — | 0.0000 | 0.0000 |
| PEM Private Key | scribe | 1187 | 49 | 6 | 23 | 0.9604 | 0.9950 | 0.9774 |
| PEM Private Key | canon | 0 | 0 | 1193 | 72 | — | 0.0000 | 0.0000 |
| PEM Private Key | betterleaks | 1193 | 45 | 0 | 27 | 0.9637 | 1.0000 | 0.9815 |
| PEM Private Key | kingfisher | 629 | 28 | 564 | 44 | 0.9574 | 0.5272 | 0.6800 |
| Perplexity API Key | orbit | 2 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Perplexity API Key | scribe | 0 | 0 | 2 | 0 | — | 0.0000 | 0.0000 |
| Perplexity API Key | canon | 0 | 0 | 2 | 0 | — | 0.0000 | 0.0000 |
| Perplexity API Key | betterleaks | 2 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Perplexity API Key | kingfisher | 1 | 0 | 1 | 0 | 1.0000 | 0.5000 | 0.6667 |
| PostHog Credentials | orbit | 1 | 0 | 2 | 0 | 1.0000 | 0.3333 | 0.5000 |
| PostHog Credentials | scribe | 0 | 0 | 3 | 0 | — | 0.0000 | 0.0000 |
| PostHog Credentials | canon | 0 | 0 | 3 | 0 | — | 0.0000 | 0.0000 |
| PostHog Credentials | betterleaks | 3 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| PostHog Credentials | kingfisher | 0 | 0 | 3 | 0 | — | 0.0000 | 0.0000 |
| Postman Credentials | orbit | 1 | 0 | 1 | 0 | 1.0000 | 0.5000 | 0.6667 |
| Postman Credentials | scribe | 0 | 0 | 2 | 0 | — | 0.0000 | 0.0000 |
| Postman Credentials | canon | 0 | 0 | 2 | 0 | — | 0.0000 | 0.0000 |
| Postman Credentials | betterleaks | 2 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Postman Credentials | kingfisher | 2 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Product Activation Key | orbit | 0 | 0 | 3 | 0 | — | 0.0000 | 0.0000 |
| Product Activation Key | scribe | 0 | 0 | 3 | 0 | — | 0.0000 | 0.0000 |
| Product Activation Key | canon | 0 | 0 | 3 | 0 | — | 0.0000 | 0.0000 |
| Product Activation Key | betterleaks | 3 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Product Activation Key | kingfisher | 0 | 0 | 3 | 0 | — | 0.0000 | 0.0000 |
| PuTTY Private Key | orbit | 0 | 0 | 9 | 0 | — | 0.0000 | 0.0000 |
| PuTTY Private Key | scribe | 0 | 0 | 9 | 0 | — | 0.0000 | 0.0000 |
| PuTTY Private Key | canon | 0 | 0 | 9 | 0 | — | 0.0000 | 0.0000 |
| PuTTY Private Key | betterleaks | 0 | 0 | 9 | 0 | — | 0.0000 | 0.0000 |
| PuTTY Private Key | kingfisher | 0 | 0 | 9 | 0 | — | 0.0000 | 0.0000 |
| Salesforce Credentials | orbit | 0 | 0 | 6 | 0 | — | 0.0000 | 0.0000 |
| Salesforce Credentials | scribe | 0 | 0 | 6 | 0 | — | 0.0000 | 0.0000 |
| Salesforce Credentials | canon | 0 | 0 | 6 | 0 | — | 0.0000 | 0.0000 |
| Salesforce Credentials | betterleaks | 0 | 0 | 6 | 0 | — | 0.0000 | 0.0000 |
| Salesforce Credentials | kingfisher | 0 | 0 | 6 | 0 | — | 0.0000 | 0.0000 |
| Salt | orbit | 0 | 0 | 90 | 130 | — | 0.0000 | 0.0000 |
| Salt | scribe | 0 | 0 | 90 | 130 | — | 0.0000 | 0.0000 |
| Salt | canon | 0 | 0 | 90 | 130 | — | 0.0000 | 0.0000 |
| Salt | betterleaks | 2 | 0 | 88 | 130 | 1.0000 | 0.0222 | 0.0435 |
| Salt | kingfisher | 0 | 0 | 90 | 130 | — | 0.0000 | 0.0000 |
| Secret | orbit | 8 | 102 | 1586 | 2394 | 0.0727 | 0.0050 | 0.0094 |
| Secret | scribe | 23 | 0 | 1571 | 2496 | 1.0000 | 0.0144 | 0.0284 |
| Secret | canon | 0 | 0 | 1594 | 2496 | — | 0.0000 | 0.0000 |
| Secret | betterleaks | 1231 | 15 | 363 | 2481 | 0.9880 | 0.7723 | 0.8669 |
| Secret | kingfisher | 42 | 1 | 1552 | 2495 | 0.9767 | 0.0263 | 0.0513 |
| Slack Token | orbit | 9 | 1 | 6 | 0 | 0.9000 | 0.6000 | 0.7200 |
| Slack Token | scribe | 9 | 1 | 6 | 0 | 0.9000 | 0.6000 | 0.7200 |
| Slack Token | canon | 9 | 1 | 6 | 0 | 0.9000 | 0.6000 | 0.7200 |
| Slack Token | betterleaks | 13 | 0 | 2 | 1 | 1.0000 | 0.8667 | 0.9286 |
| Slack Token | kingfisher | 9 | 0 | 6 | 1 | 1.0000 | 0.6000 | 0.7500 |
| SQL Password | orbit | 0 | 0 | 44 | 14 | — | 0.0000 | 0.0000 |
| SQL Password | scribe | 0 | 0 | 44 | 14 | — | 0.0000 | 0.0000 |
| SQL Password | canon | 0 | 0 | 44 | 14 | — | 0.0000 | 0.0000 |
| SQL Password | betterleaks | 1 | 2 | 43 | 12 | 0.3333 | 0.0227 | 0.0426 |
| SQL Password | kingfisher | 0 | 0 | 44 | 14 | — | 0.0000 | 0.0000 |
| Stripe Credentials | orbit | 0 | 0 | 2 | 0 | — | 0.0000 | 0.0000 |
| Stripe Credentials | scribe | 0 | 0 | 2 | 0 | — | 0.0000 | 0.0000 |
| Stripe Credentials | canon | 0 | 0 | 2 | 0 | — | 0.0000 | 0.0000 |
| Stripe Credentials | betterleaks | 1 | 0 | 1 | 0 | 1.0000 | 0.5000 | 0.6667 |
| Stripe Credentials | kingfisher | 0 | 0 | 2 | 0 | — | 0.0000 | 0.0000 |
| Tencent WeChat API App ID | orbit | 0 | 0 | 47 | 0 | — | 0.0000 | 0.0000 |
| Tencent WeChat API App ID | scribe | 0 | 0 | 47 | 0 | — | 0.0000 | 0.0000 |
| Tencent WeChat API App ID | canon | 0 | 0 | 47 | 0 | — | 0.0000 | 0.0000 |
| Tencent WeChat API App ID | betterleaks | 0 | 0 | 47 | 0 | — | 0.0000 | 0.0000 |
| Tencent WeChat API App ID | kingfisher | 0 | 0 | 47 | 0 | — | 0.0000 | 0.0000 |
| Token | orbit | 10 | 8 | 1198 | 5325 | 0.5556 | 0.0083 | 0.0163 |
| Token | scribe | 5 | 0 | 1203 | 5333 | 1.0000 | 0.0041 | 0.0082 |
| Token | canon | 8 | 0 | 1200 | 5333 | 1.0000 | 0.0066 | 0.0132 |
| Token | betterleaks | 606 | 38 | 602 | 5295 | 0.9410 | 0.5017 | 0.6544 |
| Token | kingfisher | 71 | 1 | 1137 | 5332 | 0.9861 | 0.0588 | 0.1109 |
| Twilio Credentials | orbit | 0 | 0 | 30 | 39 | — | 0.0000 | 0.0000 |
| Twilio Credentials | scribe | 0 | 0 | 30 | 39 | — | 0.0000 | 0.0000 |
| Twilio Credentials | canon | 0 | 0 | 30 | 39 | — | 0.0000 | 0.0000 |
| Twilio Credentials | betterleaks | 0 | 0 | 30 | 39 | — | 0.0000 | 0.0000 |
| Twilio Credentials | kingfisher | 0 | 0 | 30 | 39 | — | 0.0000 | 0.0000 |
| Twilio Multi | orbit | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| Twilio Multi | scribe | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| Twilio Multi | canon | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| Twilio Multi | betterleaks | 1 | 0 | 0 | 0 | 1.0000 | 1.0000 | 1.0000 |
| Twilio Multi | kingfisher | 0 | 0 | 1 | 0 | — | 0.0000 | 0.0000 |
| URL Credentials | orbit | 217 | 426 | 11 | 19 | 0.3375 | 0.9518 | 0.4983 |
| URL Credentials | scribe | 0 | 0 | 228 | 445 | — | 0.0000 | 0.0000 |
| URL Credentials | canon | 0 | 0 | 228 | 445 | — | 0.0000 | 0.0000 |
| URL Credentials | betterleaks | 107 | 213 | 121 | 232 | 0.3344 | 0.4693 | 0.3905 |
| URL Credentials | kingfisher | 94 | 194 | 134 | 251 | 0.3264 | 0.4123 | 0.3643 |
| UUID | orbit | 0 | 0 | 2539 | 3716 | — | 0.0000 | 0.0000 |
| UUID | scribe | 0 | 0 | 2539 | 3716 | — | 0.0000 | 0.0000 |
| UUID | canon | 0 | 0 | 2539 | 3716 | — | 0.0000 | 0.0000 |
| UUID | betterleaks | 188 | 4 | 2351 | 3712 | 0.9792 | 0.0740 | 0.1377 |
| UUID | kingfisher | 3 | 0 | 2536 | 3716 | 1.0000 | 0.0012 | 0.0024 |
| WunderGraph API Key | orbit | 9 | 0 | 2 | 0 | 1.0000 | 0.8182 | 0.9000 |
| WunderGraph API Key | scribe | 0 | 0 | 11 | 0 | — | 0.0000 | 0.0000 |
| WunderGraph API Key | canon | 0 | 0 | 11 | 0 | — | 0.0000 | 0.0000 |
| WunderGraph API Key | betterleaks | 9 | 0 | 2 | 0 | 1.0000 | 0.8182 | 0.9000 |
| WunderGraph API Key | kingfisher | 0 | 0 | 11 | 0 | — | 0.0000 | 0.0000 |

</details>

## C3 · tracked text

The corpus includes regular tracked UTF-8 files without NUL bytes at the four project pins. It excludes symlinks, submodules, binary files and the fixtures below. Inline tests in mixed source files and documentation examples remain in scope. Each mask or scanner finding counts as damage, including overlapping findings from distinct rules. Identical path, span and rule records count once.

- orbit · 8,074 text files.
- scribe · 1,210 text files.
- canon · 838 text files.
- satellites · 383 text files.

### Excluded fixture paths

- `orbit/crates/orbit-common/tests/common/mechanisms/security.rs`
- `orbit/crates/orbit-core/tests/runtime/security_alert_sweep.rs`
- `orbit/crates/orbit-cli/tests/support/secret_sinks.rs`
- `orbit/crates/orbit-auth/tests/fixtures/lease-tokens-v3.db`
- `scribe/crates/scribe-core/src/tests/redact.rs`
- `scribe/crates/scribe-store/src/tests/redact.rs`
- `canon/crates/canon-core/src/app/inbox/tests/redact.rs`

### Mask counts

| Tool | Masks |
| --- | ---: |
| orbit | 437 |
| scribe | 169 |
| canon | 149 |
| betterleaks | 61 |
| kingfisher | 47 |

| Tool | Rule or pattern ID | Masks |
| --- | --- | ---: |
| orbit | `pattern-01 [REDACTED_AUTH]` | 2 |
| orbit | `pattern-06 [REDACTED_AUTH]` | 5 |
| orbit | `pattern-09 [REDACTED_AUTH]` | 1 |
| orbit | `pattern-12 [REDACTED_AUTH]` | 103 |
| orbit | `pattern-13 [REDACTED_AUTH]` | 24 |
| orbit | `pattern-14 [REDACTED_AUTH]` | 91 |
| orbit | `pattern-15 [REDACTED_AUTH]` | 11 |
| orbit | `pattern-17 [REDACTED_AUTH]` | 1 |
| orbit | `pattern-18 [REDACTED_AUTH]` | 11 |
| orbit | `pattern-27 [REDACTED_SECRET]` | 24 |
| orbit | `pattern-31 [REDACTED_SECRET]` | 112 |
| orbit | `pattern-34 [REDACTED_SECRET]` | 1 |
| orbit | `pattern-36 [REDACTED_SECRET]` | 50 |
| orbit | `pattern-38 [REDACTED_SECRET]` | 1 |
| scribe | `[redacted:api-key]` | 30 |
| scribe | `[redacted:bearer]` | 10 |
| scribe | `[redacted:github-token]` | 119 |
| scribe | `[redacted:private-key]` | 10 |
| canon | `bearer` | 25 |
| canon | `ghp_` | 110 |
| canon | `sk-` | 12 |
| canon | `sk-ant-` | 2 |
| betterleaks | `generic-api-key` | 6 |
| betterleaks | `generic-credential-uri` | 41 |
| betterleaks | `generic-password` | 3 |
| betterleaks | `github-pat` | 2 |
| betterleaks | `private-key` | 9 |
| kingfisher | `betterleaks.generic-credential-uri` | 39 |
| kingfisher | `betterleaks.private-key` | 8 |

## Token efficiency at 2.5 characters per token

The numerator counts Unicode code points and the denominator counts ordinary `cl100k_base` BPE tokens in each labelled value. The 2.5 threshold is an upper cutoff for credential-like values (lower ratios are credential-like), not a floor. This table records a ratio-only count split on CredData's located values; unlocated single-line annotations have no value to tokenize. Exact equality (`ratio == 2.5`) is grouped into `At or above 2.5` (the high, non-credential-like bucket) rather than the published chart classifier's positive `<= 2.5` class, so the single inclusive `At or above 2.5` bucket cannot recover that positive count exactly. This does not reproduce the published extracted-values experiment; remaining work is separating exact equality (into `<= 2.5` or its own bucket), applying the published preprocessing, comparing Shannon entropy at `3.5` (`>= 3.5`), applying the word filter (>1 occurrence of a word of 4 or more characters), and reporting precision, recall and F1 metrics. Betterleaks' default generic-key filter also uses a wordlist and other checks.

| CredData label | At or above 2.5 | Below 2.5 | No value |
| --- | ---: | ---: | ---: |
| False | 10,476 | 9,358 | 32,509 |
| True | 307 | 15,451 | 0 |

## Proposed bars for the operator

The provider-token subset is the union of these CredData tags. AWS Identifier, AWS Multi, Akamai Credentials, Alibaba Access Key ID, Alibaba Multi, Anthropic API Key, Azure Access Token, Dropbox App secret, Elastic API Key, Github Classic Token, Google API Key, Google Multi, Google OAuth Access Token, Google OAuth Refresh Token, Grafana Provisioned API Key, Grafana Service Account Token, MailGun API Key, Perplexity API Key, PostHog Credentials, Postman Credentials, Salesforce Credentials, Slack Token, Stripe Credentials, Twilio Credentials, Twilio Multi, WunderGraph API Key.

- **B3** · strict precision ≥ **0.9800**. Retain the design's precision floor. The highest observed precision was 0.8773 (scribe). Treat 0.9800 as a target for strict rule selection.
- **B4** · strict provider-token recall ≥ **0.4758** (orbit recall 0.4958 less 0.02).
- **B5** · wide overall F1 ≥ **0.5709** (betterleaks F1 0.6209 less 0.05).

## Stage 3 rule trials

On 2026-12-29 the [rule search ended](../4_decisions.md#stage-3-keeps-the-existing-rules). Neither trial met B3 and B4 together. B3 requires 98% precision across all C1 labels. B4 requires at least 235 of 474 provider positives on the same configuration. A configuration can clear B4 while missing B3.

Both trials used the CredData snapshot and three source revisions above. They measured combinations of label overlaps from the drivers, with checksums off. Each row counts once, including when several rules hit it. These are estimates for rule selection. Changing matching order could expose different hits. Neither trial ran an external scanner or evaluated C3.

### Trial 1

The immutable record of the original medians and trial totals is this report at satellites `5a872791ac3fae63d7ede15aaea882b4fa698938`. The [tracked harness](../../../../scripts/redact-bench/README.md) covers stage 0. The stage 3 search used temporary scripts. We retained aggregate counts, not the row-level matches or the winning first-trial subsets. Those subsets cannot be reconstructed from these totals.

All three baselines reproduced on 11,565 files. The union detected 2,398 true and 1,249 false rows, including 239 provider positives. With four provider hits to spare, removing a high-cost rule could already break B4. Removing Orbit's URL rule alone would eliminate 461 unique false hits but leave only 234 provider hits.

- Among combinations that retained at least 235 provider hits, the highest precision was 83.11% (2,136 true, 434 false). At that true count B3 allows 43 false hits.
- Among combinations at or above 98% precision, the best provider result was 28 of 474 (28 true, zero false).

### Trial 2

We ordered the 337 repositories by the SHA-256 digest of a fixed prefix followed by each eight-character repository ID. We tuned on the first 225 and locked the selection before scoring the other 112. The earlier aggregate measurement covered all repositories. Each repository belongs to only one split. The aggregate record omits the prefix and membership list, so the exact split cannot be replayed from this report.

We tested 25 combinations of AWS identifier and URL checks. We kept the original AWS check and narrowed the URL check to varied credentials on remote, dotted, non-example hosts. We evaluated 397 rules with literal keywords and captures from Betterleaks v1.10.1, `config/betterleaks.toml` at `39d5bdcf34db54e944facac5cf6e8b03db5e2b99`. Of these, 77 component or suppressed rules were diagnostic only. We added six standalone rules one at a time, requiring at least 98% precision on newly detected rows and preferring additional provider hits. The retained selection has one-based rule positions 89, 132, 200, 202, 232 and 336 in that pinned file. This identifies the selected rules. The temporary URL predicate and tuning trace are unavailable, so the exact search cannot be replayed.

| Selection | True | False | Precision | Provider hits | Proportional floor |
| --- | ---: | ---: | ---: | ---: | ---: |
| Tuning, locked | 1,999 | 487 | 80.41% | 219/342 | 170 |
| Held out, original union | 265 | 474 | 35.86% | 29/132 | 66 |
| Held out, locked | 222 | 317 | 41.19% | 29/132 | 66 |
| Held out, all 320 standalone rules with the tuned pair | 230 | 321 | 41.74% | 31/132 | 66 |
| Combined, locked | 2,221 | 804 | 73.42% | 248/474 | 235 |

The split floors round up the B4 rate for comparison. Only the combined row uses the full B4 denominator. On held-out repositories the URL change removed 157 false and 45 true hits. The six rules added 14 true hits including nine provider hits during tuning, then two true hits and no provider hits on held-out repositories. They added no false hits on either split. Even before counting AWS or URL matches, the other rules contributed 705 false hits overall. The locked result would need to lose 759 false hits at fixed true count to reach B3.

## Stage 3 speed

**The operator accepted the measured B7 result on 2026-12-29 as an exception to the best-copy floor.** The median for `cw-redact` was lower than Orbit's on all eight log rows. Only a1 at 60 values and a2 at 100 and 180 values had disjoint ranges in that direction. The other five comparisons with Orbit are inconclusive. At 20 values on a1 both scribe and canon had lower times throughout their ranges. At 20 values on a2 both comparisons are inconclusive. In the dense case the crate masked the entire input in one span at every density. Other implementations' dense timings show cost only. They need not enumerate the same overlaps.

The timed functions do different work. Scribe's `mask` replaces literal values in sequence before its shape pass. Canon's `mask_value` uses non-overlapping literal matches and skips values joined to word characters. Neither expands explicit values into the base64 alignments checked by `cw-redact` or collects every overlapping occurrence before choosing a marker. At 20 registrations the crate indexed 80 live strings with 140 forms. These differences explain what the comparison includes. The timings do not isolate the cost of any one check.

We ran one local harness on macOS 27.3, Apple silicon, with Rust 1.98.1 in release mode. It timed the unmodified `Redactor::text` at satellites `e6dff21edcee7e76d92b0eb900ef9aee3d77dc5c`, Orbit `redact_all` at `daa3bc343821f60ffc7298b608958cdb05ce1618` and the text paths of the stage 0 scribe and canon revisions. Each case started in a fresh process with an empty environment and identical raw registrations. We report the median of five process medians, alternating ascending and descending counts. Each process called each operation once to warm up, then measured 11 batches of at least 12 ms each. Each batch yielded elapsed nanoseconds divided by iterations, rounded down. All 60 processes used one unchanged binary.

The temporary harness used `cargo +1.98.1 build --release --offline -j 4` and `env -i ./target/release/g28-b7 CASE VALUES`. Each of five passes ran a1, a2 and b in order, starting with ascending counts on odd passes. The following SHA-256 digests identify the original files. They allow identity checks against a retained copy. They cannot recreate the harness.

| Run input or output | SHA-256 |
| --- | --- |
| `src/main.rs` | `b433f63fbe450bafee9ab0439863452695800cb941db97f6cad20dbb1e48df8d` |
| `src/canon.rs` | `d55195dc4e6679fb08af9359b9984b589206b45c7962c7e0a47770eae8fb2738` |
| `src/scribe.rs` | `085046dd7c7aa59ee7191159605fb5c9116ff1ef1a05d91b36597acdbe9a6da5` |
| `probe/src/lib.rs` | `71b65d465c5776880c4c9cbc3b5da9799ca81b0b8c0c8a63b35e18230b280a45` |
| `Cargo.lock` | `7b5bb20c7cdda4558d4fe7d10f84d2b9534afdc70ad81194e45b7360acbc3d7c` |
| `b7-batches.txt` | `ea94ca7dafb09418f65c8a71c05fb869d59fbe1d20c709cb034a8c458d8f1b66` |

- **a1 and a2** use 180 lines. For zero-based index `i`, write `2026-12-29T02:00:00Z INFO worker={i%8} job=demo{i:04}x status=ok elapsed_ms={i%97}` and a newline. The first 20 values are the corresponding job IDs. In a1, register additional IDs with `idle` in place of `demo`. In a2, register the next job IDs as written. We checked every disjoint span against its job ID.
- **b** uses 1,024 copies of the letter Q. Register runs of Q starting at length eight, increasing by one. We checked the exact sum of occurrences across lengths, the single merged interval covering all 1,024 bytes and the absence of any Q in the rendered output.
- **Keys** counts distinct indexed live strings. **Forms** counts their distinct edge conditions, including shared base64 symbols. **Reports** counts accepted live matches before merging. A separate instrumented copy counted them using the matcher's edge checks and timed traversal alone. We checked its output against the timed crate. **Build** times `with_values` on a redactor with compiled rules, separately from text processing. All timings are microseconds per call.

Each timing cell gives the median and **[minimum, maximum]** of five process medians, rounded to 0.1 µs with exact ties rounded up. The observed spread estimates run-to-run noise on this build. It is not a confidence interval. Treat any comparison with overlapping ranges as inconclusive. For the dense case, differences in coverage also preclude ranking the implementations.

| Case | Values | Bytes | Keys | Forms | Reports | Spans | Build | Traversal | cw-redact | Orbit | scribe | canon |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| a1 | 20 | 13120 | 80 | 140 | 20 | 20 | 841.9 [704.7, 1037.2] | 26.1 [23.1, 75.8] | 229.6 [222.5, 335.6] | 336.7 [316.5, 2719.8] | 110.7 [102.8, 129.1] | 95.0 [92.4, 103.8] |
| a1 | 60 | 13120 | 240 | 420 | 20 | 20 | 1686.7 [1599.6, 1881.7] | 25.6 [24.5, 26.4] | 240.6 [226.2, 261.7] | 349.1 [338.8, 521.5] | 142.5 [120.2, 279.7] | 151.9 [148.5, 204.8] |
| a1 | 100 | 13120 | 400 | 700 | 20 | 20 | 2590.2 [2241.7, 6144.4] | 25.9 [24.6, 83.3] | 228.8 [224.8, 2002.9] | 354.3 [351.2, 2530.2] | 142.1 [136.6, 195.6] | 212.1 [204.0, 405.7] |
| a1 | 180 | 13120 | 720 | 1260 | 20 | 20 | 6492.3 [4249.8, 11200.5] | 26.9 [24.9, 4571.9] | 278.1 [228.0, 1814.9] | 550.4 [402.2, 2432.9] | 193.5 [176.2, 269.6] | 361.6 [321.5, 630.4] |
| a2 | 20 | 13120 | 80 | 140 | 20 | 20 | 1002.8 [722.0, 2906.0] | 29.7 [25.1, 38.8] | 243.8 [226.5, 375.6] | 407.1 [357.3, 533.5] | 115.7 [106.0, 300.1] | 97.6 [95.1, 2549.7] |
| a2 | 60 | 13120 | 240 | 420 | 60 | 60 | 2067.8 [1460.7, 4142.8] | 32.1 [25.1, 676.5] | 264.6 [242.5, 2555.2] | 466.9 [401.2, 4363.0] | 215.2 [193.3, 3387.2] | 234.9 [160.1, 1103.6] |
| a2 | 100 | 13120 | 400 | 700 | 100 | 100 | 2774.6 [2258.7, 3369.1] | 28.9 [25.5, 52.9] | 267.5 [256.2, 372.0] | 552.1 [470.2, 942.8] | 283.5 [273.2, 4088.6] | 310.3 [229.8, 2757.3] |
| a2 | 180 | 13120 | 720 | 1260 | 180 | 180 | 4427.4 [3986.8, 4460.3] | 28.7 [28.6, 33.2] | 288.9 [286.3, 432.1] | 622.6 [605.6, 952.2] | 486.7 [463.5, 539.9] | 330.4 [323.9, 401.2] |
| b | 2 | 1024 | 9 | 15 | 2033 | 1 | 381.1 [377.7, 541.4] | 3.0 [2.9, 4.0] | 77.1 [73.5, 115.4] | 39.0 [38.6, 66.0] | 12.8 [10.6, 17.2] | 3.5 [3.0, 4.1] |
| b | 8 | 1024 | 37 | 61 | 8108 | 1 | 512.6 [477.2, 581.7] | 3.1 [2.9, 4.3] | 525.7 [512.7, 755.7] | 27.2 [26.0, 31.4] | 7.9 [6.8, 15.5] | 8.4 [7.5, 14.4] |
| b | 16 | 1024 | 75 | 123 | 16152 | 1 | 876.0 [692.0, 3119.0] | 3.8 [2.9, 6.1] | 1128.6 [1057.5, 1629.6] | 21.6 [19.0, 22.8] | 5.9 [5.7, 6.9] | 14.8 [13.3, 18.7] |
| b | 32 | 1024 | 149 | 245 | 32048 | 1 | 1123.3 [984.0, 4992.1] | 3.3 [3.1, 8.1] | 2229.2 [2086.3, 43940.4] | 16.1 [14.9, 225.1] | 5.8 [5.6, 22.5] | 32.9 [22.8, 53.8] |

With a1, reports stayed at 20. With a2, 160 extra reports added 160 spans. The unrounded endpoint medians differed by 45.017 µs, but their ranges overlap. The data cannot establish a per-span cost or flat traversal time. With b, reports rose from 2,033 to 32,048 and the median total rose from 77.1 to 2,229.2 µs. The endpoint ranges are disjoint, but the spread at 32,048 reports makes a precise scaling rate inconclusive. Every dense case still produced one complete mask.
