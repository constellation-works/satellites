//! Walk values without changing the structure or field names.

use serde_json::Value;

use crate::Redactor;

/// How the JSON walk treats string values under credential-named keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keys {
    /// Apply the same detection as for plain text.
    Ignore,
    /// Mask the entire string for a known credential key.
    Named,
}

impl Redactor {
    /// Return a copy with string leaves masked and all keys and non-string
    /// leaves preserved. Use a separate policy for sensitive field names.
    pub fn json(&self, input: &Value, keys: Keys) -> Value {
        let mut copy = input.clone();
        self.walk(&mut copy, keys, false);
        copy
    }

    fn walk(&self, input: &mut Value, keys: Keys, named: bool) {
        match input {
            Value::String(text) if named => *text = self.marker.render("credential", text.len()),
            Value::String(text) => *text = self.text(text),
            Value::Object(fields) => {
                for (key, value) in fields {
                    self.walk(
                        value,
                        keys,
                        named || (keys == Keys::Named && credential(key)),
                    );
                }
            }
            Value::Array(values) => {
                for item in values {
                    self.walk(item, keys, named);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }
}

fn credential(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    matches!(lower.as_str(), "authorization" | "x-api-key")
        || lower.replace(['-', '_'], "") == "awssecretaccesskey"
        || ["api_key", "api-key", "apikey"].iter().any(|suffix| {
            lower.strip_suffix(suffix).is_some_and(|prefix| {
                prefix.is_empty()
                    || prefix.ends_with(['_', '-'])
                    || (*suffix == "apikey" && key.as_bytes()[prefix.len()] == b'A')
            })
        })
}
