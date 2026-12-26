//! The warnings beside a tool's answer.

use serde_json::Value;

/// `record` with `warnings` in its field of that name, after those it carries
/// there itself. With none, `record` is left as it is.
///
/// What the record holds there is kept whatever it is: a value that is not a
/// list becomes the first entry, and `null` is taken for no warning.
pub(crate) fn with_warnings(mut record: Value, warnings: Vec<Value>) -> Value {
    if warnings.is_empty() {
        return record;
    }
    // Every answer is a record: `structured` wraps what is not one.
    if let Some(fields) = record.as_object_mut() {
        let field = fields.entry("warnings").or_insert(Value::Null);
        *field = Value::Array(match field.take() {
            Value::Null => warnings,
            Value::Array(mut own) => {
                own.extend(warnings);
                own
            }
            own @ (Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Object(_)) => {
                std::iter::once(own).chain(warnings).collect()
            }
        });
    }
    record
}
