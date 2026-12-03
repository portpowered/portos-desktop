//! A deliberately small JSON Schema subset for plugin `config.schema.json`.
//!
//! Supported keywords: `type` (string or array), `properties`, `required`,
//! `additionalProperties` (boolean), `enum`, `items`, `minimum`, `maximum`,
//! `minLength`, `maxLength`. Unknown keywords are ignored. A full validator
//! can replace this behind the same function if plugin schemas need more.

use serde_json::Value;

/// Returns human-readable errors; empty means valid.
#[must_use]
pub fn validate_against_schema(schema: &Value, value: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    check(schema, value, "", &mut errors);
    errors
}

fn check(schema: &Value, value: &Value, path: &str, errors: &mut Vec<String>) {
    let Some(schema) = schema.as_object() else { return };
    let at = if path.is_empty() { "config".to_owned() } else { path.to_owned() };
    if let Some(ty) = schema.get("type") {
        let allowed: Vec<&str> = match ty {
            Value::String(s) => vec![s.as_str()],
            Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        };
        if !allowed.is_empty() && !allowed.iter().any(|t| type_matches(t, value)) {
            errors.push(format!("{at}: expected {}, got {}", allowed.join(" or "), type_name(value)));
            return;
        }
    }
    if let Some(options) = schema.get("enum").and_then(Value::as_array) {
        if !options.contains(value) {
            errors.push(format!("{at}: must be one of {}", Value::Array(options.clone())));
        }
    }
    match value {
        Value::Object(obj) => {
            let props = schema.get("properties").and_then(Value::as_object);
            if let Some(required) = schema.get("required").and_then(Value::as_array) {
                for key in required.iter().filter_map(Value::as_str) {
                    if !obj.contains_key(key) {
                        errors.push(format!("{at}: missing required key {key:?}"));
                    }
                }
            }
            let closed = schema.get("additionalProperties") == Some(&Value::Bool(false));
            for (key, v) in obj {
                let child = join(path, key);
                match props.and_then(|p| p.get(key)) {
                    Some(s) => check(s, v, &child, errors),
                    None if closed => errors.push(format!("{child}: unknown key")),
                    None => {}
                }
            }
        }
        Value::Array(items) => {
            if let Some(item_schema) = schema.get("items") {
                for (i, v) in items.iter().enumerate() {
                    check(item_schema, v, &format!("{at}[{i}]"), errors);
                }
            }
        }
        Value::Number(n) => {
            let x = n.as_f64().unwrap_or(f64::NAN);
            if let Some(min) = schema.get("minimum").and_then(Value::as_f64) {
                if x < min {
                    errors.push(format!("{at}: must be >= {min}"));
                }
            }
            if let Some(max) = schema.get("maximum").and_then(Value::as_f64) {
                if x > max {
                    errors.push(format!("{at}: must be <= {max}"));
                }
            }
        }
        Value::String(s) => {
            let len = s.chars().count() as u64;
            if let Some(min) = schema.get("minLength").and_then(Value::as_u64) {
                if len < min {
                    errors.push(format!("{at}: must be at least {min} characters"));
                }
            }
            if let Some(max) = schema.get("maxLength").and_then(Value::as_u64) {
                if len > max {
                    errors.push(format!("{at}: must be at most {max} characters"));
                }
            }
        }
        _ => {}
    }
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() { key.to_owned() } else { format!("{path}.{key}") }
}

fn type_matches(ty: &str, v: &Value) -> bool {
    match ty {
        "object" => v.is_object(),
        "array" => v.is_array(),
        "string" => v.is_string(),
        "boolean" => v.is_boolean(),
        "number" => v.is_number(),
        "integer" => v.as_i64().is_some() || v.as_u64().is_some(),
        "null" => v.is_null(),
        _ => true,
    }
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_subset() {
        let schema = json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["bridge_host"],
            "properties": {
                "bridge_host": {"type": "string", "minLength": 1},
                "poll_seconds": {"type": "integer", "minimum": 1, "maximum": 60},
                "mode": {"enum": ["a", "b"]},
                "lights": {"type": "array", "items": {"type": "object", "required": ["id"]}}
            }
        });
        assert!(validate_against_schema(&schema, &json!({"bridge_host": "h"})).is_empty());
        let errs = validate_against_schema(
            &schema,
            &json!({"poll_seconds": 0, "mode": "c", "extra": 1, "lights": [{}]}),
        );
        let text = errs.join("\n");
        assert!(text.contains("missing required key \"bridge_host\""), "{text}");
        assert!(text.contains("poll_seconds: must be >= 1"), "{text}");
        assert!(text.contains("mode: must be one of"), "{text}");
        assert!(text.contains("extra: unknown key"), "{text}");
        assert!(text.contains("lights[0]: missing required key \"id\""), "{text}");
    }
}
