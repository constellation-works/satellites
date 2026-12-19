"""Corpus snapshots, package versions and verified release archives."""

CRED_DATA = "69d7ecafcba0274762d92aaf23f25c652292c31d"
PROJECTS = {
    "orbit": "bfd9364f64057be847e0be72f7de5a453fe899b3",
    "scribe": "7b528fd1e016d1c2f88ca926b697c503e97253eb",
    "canon": "5b9291cb19d62e63503d2d15afabd425bb288ca1",
    "satellites": "7ea4a8d88eba40df754071d6a7de4c91a2ecedf6",
}
PYTHON = "3.14.4"
TOKENIZER = "cl100k_base"
TOKENIZER_SHA256 = "223921b76ee99bde995b7ff738513eef100fb51d18c93597a113bcffe865b2a7"
RELEASES = {
    "betterleaks": (
        "betterleaks/betterleaks", "v1.10.1", "betterleaks_1.10.1_linux_x64.tar.gz",
        "c174b42d7aa60caf58c0c3e555c0e4bed01fe6b0d99a412bce777b5af4ce913e",
    ),
    "kingfisher": (
        "mongodb/kingfisher", "v2.23.0", "kingfisher-linux-x64.tgz",
        "88cdd642b62d5a324b05bbdf0f66826c59a8eb2e6054bf5b6c3fa5da32652e0e",
    ),
}

# Dedicated redactor tests and fixture files. Mixed source files (including
# production code with inline tests), examples and ordinary test code are C3.
EXCLUSIONS = {
    "orbit": (
        "crates/orbit-common/tests/common/mechanisms/security.rs",
        "crates/orbit-core/tests/runtime/security_alert_sweep.rs",
        "crates/orbit-cli/tests/support/secret_sinks.rs",
        "crates/orbit-auth/tests/fixtures/lease-tokens-v3.db",
    ),
    "scribe": (
        "crates/scribe-core/src/tests/redact.rs",
        "crates/scribe-store/src/tests/redact.rs",
    ),
    "canon": ("crates/canon-core/src/app/inbox/tests/redact.rs",),
    "satellites": (),
}

# Explicit named-provider tags present in these labels. A row with several
# matching tags counts once. Generic token/password tags and standalone
# protocol formats (JWT, PASETO, PEM, authorization headers) are outside B4.
PROVIDER_CATEGORIES = frozenset({
    "Akamai Credentials", "Alibaba Access Key ID", "Alibaba Multi", "Anthropic API Key",
    "AWS Identifier", "AWS Multi", "Azure Access Token", "Dropbox App secret",
    "Elastic API Key", "Github Classic Token", "Google API Key",
    "Google Multi", "Google OAuth Access Token", "Google OAuth Refresh Token",
    "Grafana Provisioned API Key", "Grafana Service Account Token", "MailGun API Key",
    "Perplexity API Key", "PostHog Credentials", "Postman Credentials", "Salesforce Credentials",
    "Slack Token", "Stripe Credentials", "Twilio Credentials", "Twilio Multi", "WunderGraph API Key",
})
