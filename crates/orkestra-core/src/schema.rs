//! Small JSON Schema subset validator for command params.
//! Supported: type (object, string, integer, number, boolean, array), required, properties,
//! enum, minimum, maximum, items. Unknown params are rejected so that a caller learns the
//! right names instead of being silently ignored.

use serde_json::Value;

pub fn validate(schema: &Value, value: &Value) -> Result<(), String> {
    check(schema, value, "params")
}

fn check(schema: &Value, value: &Value, path: &str) -> Result<(), String> {
    if let Some(t) = schema.get("type").and_then(Value::as_str) {
        let ok = match t {
            "object" => value.is_object(),
            "string" => value.is_string(),
            "integer" => value.is_i64() || value.is_u64(),
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            "array" => value.is_array(),
            _ => true,
        };
        if !ok {
            return Err(format!("{path} must be of type {t}"));
        }
    }
    if let Some(allowed) = schema.get("enum").and_then(Value::as_array) {
        if !allowed.contains(value) {
            let list: Vec<String> = allowed.iter().map(|v| v.to_string()).collect();
            return Err(format!("{path} must be one of {}", list.join(", ")));
        }
    }
    if let Some(n) = value.as_f64() {
        if let Some(min) = schema.get("minimum").and_then(Value::as_f64) {
            if n < min {
                return Err(format!("{path} must be >= {min}"));
            }
        }
        if let Some(max) = schema.get("maximum").and_then(Value::as_f64) {
            if n > max {
                return Err(format!("{path} must be <= {max}"));
            }
        }
    }
    if let (Some(obj), true) = (value.as_object(), schema.get("type").and_then(Value::as_str) == Some("object")) {
        let props = schema.get("properties").and_then(Value::as_object);
        if let Some(req) = schema.get("required").and_then(Value::as_array) {
            for r in req.iter().filter_map(Value::as_str) {
                if !obj.contains_key(r) {
                    return Err(format!("{path}.{r} is required"));
                }
            }
        }
        if let Some(props) = props {
            for (k, v) in obj {
                match props.get(k) {
                    Some(ps) => check(ps, v, &format!("{path}.{k}"))?,
                    None => {
                        let names: Vec<&String> = props.keys().collect();
                        return Err(format!(
                            "{path}.{k} is not a known param; known: {}",
                            names.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
                        ));
                    }
                }
            }
        }
    }
    if let (Some(arr), Some(items)) = (value.as_array(), schema.get("items")) {
        for (i, v) in arr.iter().enumerate() {
            check(items, v, &format!("{path}[{i}]"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn validates_subset() {
        let s = json!({"type":"object","required":["a"],"properties":{
            "a":{"type":"integer","minimum":1,"maximum":3},
            "b":{"type":"string","enum":["x","y"]}}});
        assert!(validate(&s, &json!({"a":2})).is_ok());
        assert!(validate(&s, &json!({"a":5})).is_err());
        assert!(validate(&s, &json!({})).is_err());
        assert!(validate(&s, &json!({"a":1,"b":"z"})).is_err());
        assert!(validate(&s, &json!({"a":1,"c":1})).is_err());
    }
}
