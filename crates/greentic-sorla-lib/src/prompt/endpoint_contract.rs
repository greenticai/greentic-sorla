//! Structured-output transport and quality checks for generated endpoint contracts.
use serde_json::Value;

/// Strict response schemas cannot express arbitrary business object keys. Keep
/// those payloads encoded on the LLM boundary, then restore the native format.
pub(super) fn normalize_endpoint_payloads(answers: &mut Value) {
    for endpoint in answers
        .pointer_mut("/agent_endpoints/items")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        decode_payload(endpoint, "execution_json", "execution", true);
        for example in endpoint
            .get_mut("examples")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            decode_payload(example, "input_json", "input", false);
            decode_payload(example, "expected_output_json", "expected_output", false);
        }
    }
}

fn decode_payload(value: &mut Value, encoded: &str, canonical: &str, nullable: bool) {
    let Some(map) = value.as_object_mut() else {
        return;
    };
    let Some(payload) = map.get(encoded) else {
        return;
    };
    if nullable && payload.is_null() {
        map.remove(encoded);
        return;
    }
    // Leave malformed or conflicting transport fields visible for validation;
    // never replace a real contract with an empty object on decode failure.
    let parsed = payload
        .as_str()
        .and_then(|text| serde_json::from_str::<Value>(text).ok());
    if let Some(parsed) = parsed.filter(Value::is_object)
        && !map.contains_key(canonical)
    {
        map.remove(encoded);
        map.insert(canonical.to_string(), parsed);
    }
}

pub(super) fn generated_endpoint_errors(answers: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    for (index, endpoint) in answers
        .pointer("/agent_endpoints/items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        let path = format!("agent_endpoints.items[{index}]");
        if endpoint.get("execution_json").is_some() {
            errors.push(format!("{path}.execution_json: expected a JSON-encoded object without a conflicting execution field"));
        }
        for (example_index, example) in endpoint
            .get("examples")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            let path = format!("{path}.examples[{example_index}]");
            for key in ["name", "summary"] {
                if example
                    .get(key)
                    .and_then(Value::as_str)
                    .is_none_or(|s| s.trim().is_empty())
                {
                    errors.push(format!("{path}.{key}: expected a non-empty string"));
                }
            }
            validate_example_object(example, endpoint, "input", "inputs", &path, &mut errors);
            validate_example_object(
                example,
                endpoint,
                "expected_output",
                "outputs",
                &path,
                &mut errors,
            );
        }
    }
    errors
}

fn validate_example_object(
    example: &Value,
    endpoint: &Value,
    key: &str,
    fields: &str,
    path: &str,
    errors: &mut Vec<String>,
) {
    if example.get(format!("{key}_json")).is_some() {
        errors.push(format!(
            "{path}.{key}_json: expected a JSON-encoded object without a conflicting {key} field"
        ));
    }
    let Some(object) = example.get(key).and_then(Value::as_object) else {
        errors.push(format!(
            "{path}.{key}: expected an example object matching {fields}"
        ));
        return;
    };
    for field in endpoint
        .get(fields)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(name) = field.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(value) = object.get(name) else {
            if fields == "outputs" || field.get("required").and_then(Value::as_bool) == Some(true) {
                errors.push(format!(
                    "{path}.{key}.{name}: missing declared {fields} field"
                ));
            }
            continue;
        };
        let type_name = field
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let matches_type = match type_name {
            "string" | "uuid" | "email" | "url" | "date" | "time" | "datetime" | "timestamp" => {
                value.is_string()
            }
            "integer" => value.is_i64() || value.is_u64(),
            "decimal" | "number" | "float" => value.is_number(),
            "boolean" | "bool" => value.is_boolean(),
            "array" => value.is_array(),
            "object" => value.is_object(),
            _ => true,
        };
        if !matches_type {
            errors.push(format!(
                "{path}.{key}.{name}: example value does not match declared type `{type_name}`"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn transports_arbitrary_business_keys_without_losing_types_or_expressions() {
        let execution = json!({"kind":"record_query", "return":{"count":"$steps.sites.count"}});
        let input = json!({"site_id":"site-1", "business_payload":{"name":{"en":"literal"}}});
        let output = json!({"count":2, "sites":[{"name":"London"}]});
        let mut answers = json!({"agent_endpoints":{"items":[{
            "execution_json":execution.to_string(), "examples":[{
                "input_json":input.to_string(), "expected_output_json":output.to_string()
            }]
        }]}});
        normalize_endpoint_payloads(&mut answers);
        let endpoint = &answers["agent_endpoints"]["items"][0];
        assert_eq!(endpoint["execution"], execution);
        assert_eq!(endpoint["examples"][0]["input"], input);
        assert_eq!(endpoint["examples"][0]["expected_output"], output);
        assert!(endpoint.get("execution_json").is_none());
        let normalized = answers.clone();
        normalize_endpoint_payloads(&mut answers);
        assert_eq!(answers, normalized);
    }

    #[test]
    fn invalid_encoded_payloads_are_reported_instead_of_becoming_empty_examples() {
        let mut answers = json!({"agent_endpoints":{"items":[{
            "execution_json":"not JSON", "examples":[{
                "name":"list", "summary":"List sites", "input_json":"[]", "expected_output_json":"{broken"
            }]
        }]}});
        normalize_endpoint_payloads(&mut answers);
        let errors = generated_endpoint_errors(&answers).join("; ");
        for key in ["execution_json", "input_json", "expected_output_json"] {
            assert!(errors.contains(key), "{errors}");
        }
    }

    #[test]
    fn examples_must_supply_required_inputs_and_match_output_types() {
        let answers = json!({"agent_endpoints":{"items":[{
            "inputs":[{"name":"site_id","type":"uuid","required":true}],
            "outputs":[{"name":"count","type":"integer"}],
            "examples":[{"name":"list","summary":"List sites","input":{},"expected_output":{"count":"two"}}]
        }]}});
        let errors = generated_endpoint_errors(&answers).join("; ");
        assert!(errors.contains("input.site_id: missing"), "{errors}");
        assert!(
            errors.contains("expected_output.count: example value does not match"),
            "{errors}"
        );
    }
}
