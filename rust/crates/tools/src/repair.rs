//! Deterministic repair of model-produced tool arguments.
//!
//! Small models frequently emit arguments that are almost right: JSON wrapped
//! in a code fence, an object encoded twice as a string, `"true"` for a
//! boolean, `"Quick"` for an enum value of `"quick"`, or the real arguments
//! nested under an `arguments` key. Repair runs before validation, approval
//! and dispatch, so the user approves exactly what will run and the tool's own
//! validation still decides whether the call is acceptable. Repair never
//! invents a value the model did not send.

use serde_json::{Map, Value};

/// Arguments after repair, with a note for every change that was made.
#[derive(Debug, Clone, PartialEq)]
pub struct RepairedArguments {
    pub value: Value,
    pub notes: Vec<String>,
}

/// Parse raw argument text from the model, repairing common encoding
/// mistakes. Returns `None` when no JSON object can be recovered.
pub fn parse_arguments(raw: &str) -> Option<RepairedArguments> {
    let mut notes = Vec::new();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        notes.push("empty arguments read as {}".to_string());
        return Some(RepairedArguments {
            value: Value::Object(Map::new()),
            notes,
        });
    }
    let unfenced = strip_code_fence(trimmed);
    if unfenced.len() != trimmed.len() {
        notes.push("removed code fence".to_string());
    }
    let mut value = match serde_json::from_str::<Value>(unfenced) {
        Ok(value) => value,
        Err(_) => {
            let object = first_balanced_object(unfenced)?;
            notes.push("ignored text around the JSON object".to_string());
            serde_json::from_str(object).ok()?
        }
    };
    // An object encoded as a JSON string, possibly more than once.
    for _ in 0..2 {
        let Value::String(inner) = &value else { break };
        let parsed = serde_json::from_str::<Value>(strip_code_fence(inner.trim())).ok()?;
        notes.push("decoded arguments sent as a JSON string".to_string());
        value = parsed;
    }
    value
        .is_object()
        .then_some(RepairedArguments { value, notes })
}

/// Bring top-level argument values in line with a flat object schema.
/// Only unambiguous conversions are made; anything else is left for the
/// tool's validation to reject with a specific error.
pub fn coerce_to_schema(schema: &Value, args: &mut Value) -> Vec<String> {
    let mut notes = Vec::new();
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return notes;
    };
    let Some(object) = args.as_object_mut() else {
        return notes;
    };

    // {"arguments": {...}} / {"parameters": {...}} wrappers.
    if object.len() == 1 {
        let wrapper = ["arguments", "parameters", "params", "args", "input"]
            .into_iter()
            .find(|name| object.get(*name).is_some_and(Value::is_object))
            .filter(|name| !properties.contains_key(*name));
        if let Some(name) = wrapper {
            let inner = object.remove(name).and_then(|inner| match inner {
                Value::Object(inner) => Some(inner),
                _ => None,
            });
            if let Some(inner) = inner {
                *object = inner;
                notes.push(format!("unwrapped arguments nested under '{name}'"));
            }
        }
    }

    for (name, property) in properties {
        let Some(value) = object.get_mut(name) else {
            continue;
        };
        if let Some(note) = coerce_value(name, property, value) {
            notes.push(note);
        }
    }
    notes
}

/// Parse and coerce in one step. When nothing is recoverable the raw text is
/// preserved under `raw`, which every tool rejects as invalid.
pub fn repair_arguments(raw: &str, schema: Option<&Value>) -> RepairedArguments {
    let Some(mut repaired) = parse_arguments(raw) else {
        let mut value = Map::new();
        value.insert("raw".to_string(), Value::String(raw.to_string()));
        return RepairedArguments {
            value: Value::Object(value),
            notes: vec!["arguments are not a JSON object".to_string()],
        };
    };
    if let Some(schema) = schema {
        let notes = coerce_to_schema(schema, &mut repaired.value);
        repaired.notes.extend(notes);
    }
    repaired
}

fn coerce_value(name: &str, property: &Value, value: &mut Value) -> Option<String> {
    if let Some(options) = property.get("enum").and_then(Value::as_array) {
        let text = value.as_str()?;
        if options.iter().any(|option| option.as_str() == Some(text)) {
            return None;
        }
        let wanted = text.trim().to_lowercase();
        let matched = options
            .iter()
            .filter_map(Value::as_str)
            .find(|option| option.to_lowercase() == wanted)?;
        *value = Value::String(matched.to_string());
        return Some(format!("'{name}': matched enum value '{matched}'"));
    }
    match (property.get("type").and_then(Value::as_str)?, &*value) {
        ("boolean", Value::String(text)) => {
            let parsed = match text.trim().to_ascii_lowercase().as_str() {
                "true" => true,
                "false" => false,
                _ => return None,
            };
            *value = Value::Bool(parsed);
            Some(format!("'{name}': string to boolean"))
        }
        ("integer", Value::String(text)) => {
            let parsed: i64 = text.trim().parse().ok()?;
            *value = Value::from(parsed);
            Some(format!("'{name}': string to integer"))
        }
        ("integer", Value::Number(number)) if number.as_i64().is_none() => {
            let float = number.as_f64()?;
            if float.fract() != 0.0 || !float.is_finite() {
                return None;
            }
            *value = Value::from(float as i64);
            Some(format!("'{name}': whole float to integer"))
        }
        ("number", Value::String(text)) => {
            let parsed: f64 = text.trim().parse().ok()?;
            *value = serde_json::Number::from_f64(parsed).map(Value::Number)?;
            Some(format!("'{name}': string to number"))
        }
        ("string", Value::Number(number)) => {
            *value = Value::String(number.to_string());
            Some(format!("'{name}': number to string"))
        }
        ("array", Value::String(_)) => {
            let items_type = property
                .get("items")
                .and_then(|items| items.get("type"))
                .and_then(Value::as_str);
            if items_type != Some("string") {
                return None;
            }
            let item = value.take();
            *value = Value::Array(vec![item]);
            Some(format!("'{name}': single string to array"))
        }
        _ => None,
    }
}

fn strip_code_fence(text: &str) -> &str {
    let Some(rest) = text.strip_prefix("```") else {
        return text;
    };
    let rest = rest
        .strip_prefix("json")
        .or_else(|| rest.strip_prefix("JSON"))
        .unwrap_or(rest);
    rest.trim_end().strip_suffix("```").unwrap_or(rest).trim()
}

/// The first `{...}` span with balanced braces outside JSON strings.
fn first_balanced_object(text: &str) -> Option<&str> {
    let start = text.find('{')?;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (offset, character) in text[start..].char_indices() {
        if in_string {
            match character {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match character {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[start..start + offset + 1]);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {"type": "string"},
                "effort": {"type": "string", "enum": ["quick", "deep"]},
                "limit": {"type": "integer"},
                "verbose": {"type": "boolean"},
                "id": {"type": "string"},
                "tags": {"type": "array", "items": {"type": "string"}}
            }
        })
    }

    #[test]
    fn well_formed_arguments_pass_through_unchanged() {
        let raw = r#"{"query": "weather", "effort": "quick"}"#;
        let repaired = repair_arguments(raw, Some(&schema()));
        assert_eq!(
            repaired.value,
            json!({"query": "weather", "effort": "quick"})
        );
        assert!(repaired.notes.is_empty(), "{:?}", repaired.notes);
    }

    #[test]
    fn encoding_mistakes_are_recovered() {
        for raw in [
            "```json\n{\"query\": \"x\"}\n```",
            "\"{\\\"query\\\": \\\"x\\\"}\"",
            "Calling the tool: {\"query\": \"x\"} now",
        ] {
            let repaired = parse_arguments(raw).expect(raw);
            assert_eq!(repaired.value, json!({"query": "x"}), "{raw}");
            assert!(!repaired.notes.is_empty());
        }
        assert_eq!(parse_arguments("  ").unwrap().value, json!({}));
        assert!(parse_arguments("not json").is_none());
        assert!(parse_arguments("[1, 2]").is_none());
    }

    #[test]
    fn unrecoverable_text_is_kept_for_the_tool_to_reject() {
        let repaired = repair_arguments("search for cats", Some(&schema()));
        assert_eq!(repaired.value, json!({"raw": "search for cats"}));
    }

    #[test]
    fn values_are_coerced_only_when_unambiguous() {
        let mut args = json!({
            "effort": "Deep", "limit": "5", "verbose": "TRUE", "id": 42,
            "tags": "news", "query": "q"
        });
        let notes = coerce_to_schema(&schema(), &mut args);
        assert_eq!(
            args,
            json!({"effort": "deep", "limit": 5, "verbose": true, "id": "42", "tags": ["news"], "query": "q"})
        );
        assert_eq!(notes.len(), 5);

        let mut bad = json!({"effort": "medium", "limit": "five", "verbose": "yes"});
        assert!(coerce_to_schema(&schema(), &mut bad).is_empty());
        assert_eq!(
            bad,
            json!({"effort": "medium", "limit": "five", "verbose": "yes"})
        );
    }

    #[test]
    fn nested_wrapper_is_unwrapped_unless_it_is_a_real_parameter() {
        let mut args = json!({"arguments": {"query": "x"}});
        coerce_to_schema(&schema(), &mut args);
        assert_eq!(args, json!({"query": "x"}));

        let with_input = json!({"type": "object", "properties": {"input": {"type": "object"}}});
        let mut kept = json!({"input": {"query": "x"}});
        assert!(coerce_to_schema(&with_input, &mut kept).is_empty());
        assert_eq!(kept, json!({"input": {"query": "x"}}));
    }
}
