//! The one test for text a line may record verbatim.

/// Whether `text` is 1 to `max_len` bytes of ASCII letters, digits and
/// `.` `_` `-` `@` `+` `:` `/`: an identifier, never free text.
pub(super) fn is_identifier(text: &str, max_len: usize) -> bool {
    !text.is_empty()
        && text.len() <= max_len
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-_@+:/".contains(&byte))
        && !credential_shaped(text)
}

fn credential_shaped(text: &str) -> bool {
    // Longest first: `sk-proj-` also starts with `sk-`.
    const PREFIXES: [&str; 10] = [
        "github_pat_",
        "sk-proj-",
        "sk_live_",
        "rk_live_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "sk-",
    ];
    PREFIXES
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix))
        .is_some_and(|suffix| {
            suffix.len() >= 20
                && suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
        })
}
