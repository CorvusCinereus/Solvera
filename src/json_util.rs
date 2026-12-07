use serde_json::Value;

pub fn parse_first(text: &str) -> Option<Value> {
    for (index, ch) in text.char_indices() {
        if ch != '{' && ch != '[' {
            continue;
        }
        let mut stream = serde_json::Deserializer::from_str(&text[index..]).into_iter::<Value>();
        if let Some(Ok(value)) = stream.next() {
            return Some(value);
        }
    }
    None
}

pub fn display_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(value) => value.to_string(),
        Value::Number(number) => {
            if let Some(value) = number.as_i64() {
                value.to_string()
            } else if let Some(value) = number.as_u64() {
                value.to_string()
            } else if let Some(value) = number.as_f64() {
                if value.is_finite() && value.fract() == 0.0 && value.abs() < 1e15 {
                    format!("{}", value as i64)
                } else {
                    format!("{value}")
                }
            } else {
                String::new()
            }
        }
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

pub fn field_string(object: &Value, key: &str) -> String {
    object.get(key).map(display_string).unwrap_or_default()
}

/// 状态命令的字段可能位于顶层，也可能位于常见子对象。
pub fn find_any<'a>(root: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    let object = root.as_object()?;
    for key in keys {
        if let Some(value) = object.get(*key) {
            if !value.is_null() {
                return Some(value);
            }
        }
    }
    for container in [
        "config",
        "status",
        "image",
        "voice",
        "result",
        "user",
        "persona",
        "effective",
    ] {
        let Some(child) = object.get(container).and_then(Value::as_object) else {
            continue;
        };
        for key in keys {
            if let Some(value) = child.get(*key) {
                if !value.is_null() {
                    return Some(value);
                }
            }
        }
    }
    None
}

pub fn field_any_string(root: &Value, keys: &[&str]) -> String {
    let Some(value) = find_any(root, keys) else {
        return String::new();
    };
    match value {
        Value::Number(number) => number
            .as_i64()
            .map(|value| value.to_string())
            .unwrap_or_else(|| display_string(value)),
        other => display_string(other),
    }
}

pub fn field_any_bool(root: &Value, keys: &[&str], fallback: bool) -> bool {
    let Some(value) = find_any(root, keys) else {
        return fallback;
    };
    match value {
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_i64().unwrap_or(0) != 0,
        Value::String(text) => {
            let text = text.trim().to_ascii_lowercase();
            matches!(text.as_str(), "1" | "true" | "yes" | "on")
        }
        _ => fallback,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_first_json_from_mixed_output() {
        let value = parse_first("提示文字 {\"ok\": true} 结束").unwrap();
        assert_eq!(value["ok"], Value::Bool(true));
    }

    #[test]
    fn finds_nested_status_fields() {
        let value: Value =
            serde_json::from_str(r#"{"status":{"provider":"FLUX","device":"CPU"}}"#).unwrap();
        assert_eq!(field_any_string(&value, &["provider"]), "FLUX");
        assert_eq!(field_any_string(&value, &["device"]), "CPU");
    }
}
