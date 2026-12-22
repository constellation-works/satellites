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
- `tiktoken 0.12.0` and `cl100k_base` vocabulary SHA-256 `223921b76ee99bde995b7ff738513eef100fb51d18c93597a113bcffe865b2a7`. Python dependency versions and wheel hashes are in the harness requirements file.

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
