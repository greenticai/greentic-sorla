//! Normalize equivalent native syntax without changing authored execution.
use serde_json::Value;

fn path(value: &str) -> String {
    let mut result = String::new();
    let mut rest = value;
    while let Some(start) = rest.find('[') {
        result.push_str(&rest[..start]);
        let tail = &rest[start + 1..];
        if let Some(end) = tail.find(']')
            && !tail[..end].is_empty()
            && tail[..end].bytes().all(|b| b.is_ascii_digit())
        {
            result.push('.');
            result.push_str(&tail[..end]);
            rest = &tail[end + 1..];
        } else {
            result.push('[');
            rest = tail;
        }
    }
    result.push_str(rest);
    result
}

fn references(value: &mut Value) {
    match value {
        Value::String(s)
            if s.starts_with("$input")
                || s.starts_with("$steps.")
                || s.starts_with("$item")
                || s.starts_with("$parent") =>
        {
            *s = path(s)
        }
        Value::Array(values) => values.iter_mut().for_each(references),
        Value::Object(object) if !object.contains_key("$literal") => {
            if matches!(
                object.get("$calc").and_then(Value::as_str),
                Some("get" | "pluck" | "sort")
            ) && let Some(field) = object
                .get_mut("args")
                .and_then(Value::as_array_mut)
                .and_then(|a| a.get_mut(1))
                .and_then(|v| v.as_str())
            {
                let field = path(field);
                object.get_mut("args").unwrap()[1] = Value::String(field);
            }
            object.values_mut().for_each(references);
        }
        _ => {}
    }
}

fn steps(value: &mut Value, entity: &Value, collection: &Value) {
    for step in value.as_array_mut().into_iter().flatten() {
        let canonical = match step["op"].as_str() {
            Some("record_query") => Some("query"),
            Some("record_get") => Some("find_one"),
            Some("record_create") => Some("create"),
            Some("for_each") => Some("foreach"),
            _ => None,
        };
        if let Some(op) = canonical {
            step["op"] = Value::String(op.into());
        }
        if matches!(
            step["op"].as_str(),
            Some(
                "query"
                    | "find_one"
                    | "query_one"
                    | "create"
                    | "update_where"
                    | "increment_where"
                    | "delete_where"
            )
        ) {
            if step["entity"].is_null() {
                if let Some(record) = step.as_object_mut().and_then(|s| s.remove("record")) {
                    step["entity"] = record;
                } else if entity.is_string() {
                    step["entity"] = entity.clone();
                }
            }
            if step["collection"].is_null() && step["entity"] == *entity && collection.is_string() {
                step["collection"] = collection.clone();
            }
        }
        if step["op"] == "foreach" {
            if step["do"].is_null()
                && let Some(body) = step.as_object_mut().and_then(|s| s.remove("steps"))
            {
                step["do"] = body;
            }
            if step["do"].is_object() && step["do"]["op"].is_string() {
                step["do"] = Value::Array(vec![step["do"].clone()]);
            }
            steps(&mut step["do"], entity, collection);
        }
        references(step);
    }
}

pub(super) fn normalize(plan: &Value, authored: &Value) -> Value {
    let mut plan = plan.clone();
    if plan["entity"].is_null()
        && authored["record"].is_null()
        && let Some(record) = plan.as_object_mut().and_then(|p| p.remove("record"))
    {
        plan["entity"] = record;
    }
    let entity = plan["entity"].clone();
    let collection = plan["collection"].clone();
    let owned = authored["steps"].as_array().map_or(0, Vec::len);
    if let Some(all) = plan.get_mut("steps").and_then(Value::as_array_mut) {
        let mut additions = Value::Array(all.iter().skip(owned).cloned().collect());
        steps(&mut additions, &entity, &collection);
        for (target, normalized) in all
            .iter_mut()
            .skip(owned)
            .zip(additions.as_array().unwrap())
        {
            *target = normalized.clone();
        }
    }
    if let Some(returns) = plan.get_mut("return").and_then(Value::as_object_mut) {
        for (name, value) in returns {
            if authored["return"][name].is_null() {
                references(value);
            }
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn foreach_body_syntax_is_canonicalized_without_dropping_nested_work() {
        for body in [
            json!([{ "op":"record_create", "as":"created", "input":"$item" }]),
            json!({"op":"record_create","as":"created","input":"$item"}),
        ] {
            let plan = json!({"entity":"asset","collection":"assets","steps":[{"op":"for_each","as":"batch","items":"$input.items","steps":body}],"return":{}});
            let normalized = normalize(&plan, &Value::Null);
            assert_eq!(normalized["steps"][0]["op"], "foreach");
            assert!(normalized["steps"][0].get("steps").is_none());
            assert_eq!(normalized["steps"][0]["do"][0]["op"], "create");
            assert_eq!(normalized["steps"][0]["do"][0]["input"], "$item");
            assert_eq!(normalized["steps"][0]["do"][0]["entity"], "asset");
        }
    }
    #[test]
    fn native_defaults_aliases_and_numeric_paths_are_canonicalized() {
        let plan = json!({"entity":"asset","collection":"assets","steps":[{"op":"record_query","as":"page","where":{}},{"op":"calculate","as":"summary","value":{"id":"$steps.page.items[0].id","literal":{"$literal":"$steps.page.items[0].id"}}}],"return":{"id":"$steps.page.items[0].id"}});
        let normalized = normalize(&plan, &Value::Null);
        assert_eq!(normalized["steps"][0]["op"], "query");
        assert_eq!(normalized["steps"][0]["entity"], "asset");
        assert_eq!(normalized["return"]["id"], "$steps.page.items.0.id");
        assert_eq!(
            normalized["steps"][1]["value"]["literal"],
            plan["steps"][1]["value"]["literal"]
        );
        assert_eq!(path("items[0][1].name"), "items.0.1.name");
        assert_eq!(path("items[unknown]"), "items[unknown]");
    }
    #[test]
    fn authored_steps_and_return_mappings_are_never_normalized() {
        let authored = json!({"steps":[{"op":"query","as":"owned"}],"return":{"existing":"$steps.owned.items[0]"}});
        let mut plan = authored.clone();
        plan["entity"] = json!("asset");
        plan["collection"] = json!("assets");
        plan["steps"]
            .as_array_mut()
            .unwrap()
            .push(json!({"op":"record_query","as":"extra"}));
        let normalized = normalize(&plan, &authored);
        assert_eq!(normalized["steps"][0], authored["steps"][0]);
        assert_eq!(normalized["return"], authored["return"]);
        assert_eq!(normalized["steps"][1]["op"], "query");
    }
}
