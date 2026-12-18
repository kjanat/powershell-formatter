use serde_json::Value;

// Compare projected trees without treating absent fields as explicit nulls.
pub fn compare(path: &str, expected: &Value, actual: &Value) -> Result<(), String> {
    match (expected, actual) {
        (Value::Object(a), Value::Object(b)) => {
            for (key, value) in a {
                let field = format!("{path}.{key}");
                compare(
                    &field,
                    value,
                    b.get(key).ok_or_else(|| format!("{field}: missing"))?,
                )?;
            }
            if let Some(extra) = b.keys().find(|k| !a.contains_key(*k)) {
                return Err(format!("{path}.{extra}: unexpected"));
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            for (i, (left, right)) in a.iter().zip(b).enumerate() {
                compare(&format!("{path}[{i}]"), left, right)?;
            }
            if a.len() != b.len() {
                return Err(format!(
                    "{path}: expected {} items, got {}",
                    a.len(),
                    b.len()
                ));
            }
        }
        _ if expected != actual => {
            return Err(format!("{path}: expected {expected}, got {actual}"));
        }
        _ => {}
    }
    Ok(())
}
