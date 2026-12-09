//! Optional endpoint inputs must evaluate as null when omitted in calculations.
//! Use the runtime's existing safe get primitive; leave required inputs, native
//! mutation values, return bindings and literal payloads unchanged.
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(super) fn normalize(command: &mut Value, optional: &BTreeSet<String>) {
    fn expression(value: &mut Value, optional: &BTreeSet<String>) {
        match value {
            Value::String(reference) => {
                if let Some(path) = reference.strip_prefix("$input.")
                    && optional.contains(path.split('.').next().unwrap_or_default())
                {
                    *value = json!({"$calc":"get","args":["$input",path,null]});
                }
            }
            Value::Array(values) => values.iter_mut().for_each(|v| expression(v, optional)),
            Value::Object(object) if !object.contains_key("$literal") => {
                object.values_mut().for_each(|v| expression(v, optional))
            }
            _ => {}
        }
    }
    fn steps(value: &mut Value, optional: &BTreeSet<String>) {
        for step in value.as_array_mut().into_iter().flatten() {
            if step["op"] == "calculate" {
                expression(&mut step["value"], optional);
            }
            if let Some(body) = step.get_mut("do") {
                steps(body, optional);
            }
        }
    }
    steps(&mut command["steps"], optional);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn optional_reads_are_safe_without_changing_required_values_or_literals() {
        let mut command = json!({"steps":[{"op":"calculate","as":"value","value":{"optional":"$input.code","required":"$input.id","literal":{"$literal":"$input.code"}}}],"return":{"result":"$steps.value.value"}});
        let original = command.clone();
        let optional = BTreeSet::from(["code".to_owned()]);
        normalize(&mut command, &optional);
        assert_eq!(
            command["steps"][0]["value"]["optional"],
            json!({"$calc":"get","args":["$input","code",null]})
        );
        assert_eq!(
            command["steps"][0]["value"]["required"],
            original["steps"][0]["value"]["required"]
        );
        assert_eq!(
            command["steps"][0]["value"]["literal"],
            original["steps"][0]["value"]["literal"]
        );
        assert_eq!(command["return"], original["return"]);
        let normalized = command.clone();
        normalize(&mut command, &optional);
        assert_eq!(command, normalized);
    }
}
