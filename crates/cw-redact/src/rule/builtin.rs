//! Provider, context and optional infrastructure rules from the three adopters.

use super::Rule;

pub(super) fn rules(ssh: bool) -> Vec<Rule> {
    let mut rules = Vec::new();
    for (id, pattern) in [
        ("api-key", r"sk-[A-Za-z0-9_-]{20,}"),
        ("google-key", r"AIza[0-9A-Za-z_-]{35}"),
        ("gitlab-token", r"glpat-[A-Za-z0-9_-]{20,}"),
        (
            "github-token",
            r"github_pat_[A-Za-z0-9_]{22,}|ghs_[A-Za-z0-9_.-]{36,}|gh[opur]_[A-Za-z0-9]{36,}",
        ),
        ("aws-key", r"(?:AKIA|ASIA)[0-9A-Z]{16}"),
        ("npm-token", r"npm_[A-Za-z0-9]{36}"),
        ("slack-token", r"xox[baprs]-[A-Za-z0-9-]{10,}"),
    ] {
        let mut rule = Rule::new(id, id, pattern, 0);
        rule.token = true;
        rules.push(rule);
    }
    // End each label at its first complete delimiter, even on a shared line.
    rules.push(Rule::new(
        "private-key",
        "private-key",
        r"(?s)-----BEGIN [A-Z0-9 -]*?PRIVATE KEY-----.*?(?:-----END [A-Z0-9 -]*?PRIVATE KEY-----|\z)",
        0,
    ));
    for (id, pattern) in [
        (
            "bearer",
            r"(?i)\bbearer[\t ]+((?:bearer[\t ]+)*[A-Za-z0-9._+/=-]+)",
        ),
        (
            "authorization",
            r#"(?i)(?:^|[^\p{L}\p{N}_-])authorization[ \t]*[:=][ \t]*([a-z][a-z0-9.+_-]*[ \t]+[^\s"',;)}\]]+)"#,
        ),
        (
            "header",
            r"(?im)^[\t ]*(?:authorization|x-api-key|api[_-]?key)[\t ]*:\s*([^\r\n]+)",
        ),
        (
            "query",
            r#"(?i)[?&]key=((?:\[REDACTED(?:[_:][\w.-]+)?\]|[^&\s"',;)}\]])+)"#,
        ),
        (
            "aws-assignment",
            r"(?i)\baws[_-]?secret[_-]?access[_-]?key\s*=\s*([^&\s]+)",
        ),
        (
            "url-password",
            r"[A-Za-z][A-Za-z0-9+.-]*://[^/\s:?#]+:([^/\s?#]+)@",
        ),
    ] {
        rules.push(context(id, pattern));
    }
    let key = concat!(
        r"(?:(?i:(?:[a-z0-9]+[_-])*api[_-]?key|authorization|x-api-key|",
        r"aws[_-]?secret[_-]?access[_-]?key)|[A-Za-z0-9_-]+(?:Api|API)(?i:key))"
    );
    let prefix = format!(r#"(?:^|[^\p{{L}}\p{{N}}_-]){key}["')\]]?[ \t]*(?:=[ \t]*|:[ \t\r\n]*)"#);
    // `$` is the end of the input: a value cut off inside its quotes is
    // still a value, with or without the first half of an escape.
    let single = concat!(
        r"'(?:",
        // Closed, with escapes.
        r"((?:\\[^\r\n]|[^'\\\r\n])+)'",
        // Cut off after an escaped quote that the value continues past.
        // Check only the next character for a separator. A pipe or
        // redirection here lets the literal-backslash branch close the value.
        r"|((?:\\[^'\r\n]|[^'\\\r\n])*\\'",
        r#"(?:\\[^\r\n]|[^\s"'\\,;)}\]&|<>]|\\$)(?:\\[^\r\n]|[^'\\\r\n])*(?:\\$)?)$"#,
        // Closed after a literal backslash.
        r"|([^'\r\n]*\\)'",
        // Cut off.
        r"|((?:\\[^\r\n]|[^'\\\r\n])+(?:\\$)?|\\$)$",
        r")",
    );
    for (id, tail) in [
        (
            "double-quoted",
            r#""((?:\\[^\r\n]|[^"\\\r\n])+(?:\\$)?|\\$)(?:"|$)"#,
        ),
        ("single-quoted", single),
        (
            "assignment",
            r#"((?:\[(?i:REDACTED)(?:[_:][\w.-]+)?\]|[^\s"',;)}\]])+)"#,
        ),
    ] {
        rules.push(context(id, &format!("{prefix}{tail}")));
    }
    if ssh {
        for (id, pattern) in [
            ("ssh-fingerprint", r"(SHA256:[A-Za-z0-9+/]{43}=?)"),
            (
                "ssh-key-comment",
                r"(?im)^\s*(?:ssh-(?:rsa|dss|ed25519)|ecdsa-sha2-nistp(?:256|384|521)|sk-(?:ssh-ed25519|ecdsa-sha2-nistp256)@openssh\.com)\s+[A-Za-z0-9+/]{20,}={0,3}\s+([^\r\n]+)$",
            ),
            (
                "ssh-list-comment",
                r"(?im)^\s*\d{3,4}\s+SHA256:[A-Za-z0-9+/]{43}\s+([^\r\n]+?)\s+\((?:RSA|DSA|ECDSA|ED25519)\)\s*$",
            ),
            (
                "ssh-offer",
                r"(?im)^\s*(?:debug\d+:\s*)?(?:Offering public key|Will attempt key|Server accepts key):\s+([^\r\n]+?)\s+(?:RSA|DSA|ECDSA|ED25519)(?:-SK)?\s+SHA256:[A-Za-z0-9+/]{43}",
            ),
            (
                "ssh-host",
                r"(?im)^\s*(?:debug\d+:\s*)?Connecting to\s+(\S+(?:\s+\[[^\]\r\n]+\])?)\s+port\s+\d+\.\s*$",
            ),
            (
                "ssh-auth",
                r"(?im)^\s*(?:debug\d+:\s*)?Authenticating to\s+(\S+)\s+as\s+[^\r\n]+$",
            ),
            (
                "ssh-connected",
                r"(?im)^\s*Authenticated to\s+(\S+(?:\s+\([^\r\n)]+\))?)\.\s*$",
            ),
        ] {
            rules.push(context(id, pattern));
        }
    }
    for rule in &mut rules {
        rule.keywords = keywords(&rule.id);
    }
    rules
}

// Every alternative must contain at least one of these exact literals.
// Use punctuation when Unicode case folding could change a keyword.
fn keywords(id: &str) -> &'static [&'static str] {
    match id {
        "api-key" => &["sk-"],
        "google-key" => &["AIza"],
        "gitlab-token" => &["glpat-"],
        "github-token" => &["github_pat_", "gh"],
        "aws-key" => &["AKIA", "ASIA"],
        "npm-token" => &["npm_"],
        "slack-token" => &["xox"],
        "private-key" => &["-----BEGIN "],
        "bearer" => &["Be", "be", "BE", "bE"],
        "header" | "ssh-offer" | "ssh-fingerprint" | "ssh-list-comment" => &[":"],
        "query" | "aws-assignment" => &["="],
        "url-password" => &["://"],
        "authorization" | "double-quoted" | "single-quoted" | "assignment" => &[":", "="],
        "ssh-key-comment" => &["-"],
        "ssh-host" => &["."],
        "ssh-auth" | "ssh-connected" => &["Au", "au", "AU", "aU"],
        _ => &[],
    }
}

fn context(id: &str, pattern: &str) -> Rule {
    let label = if id == "url-password" { "url" } else { id };
    let mut rule = Rule::new(id, label, pattern, 1);
    rule.context = true;
    rule
}
