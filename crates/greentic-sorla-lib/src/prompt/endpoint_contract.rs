//! Structured-output transport and quality checks for generated endpoint contracts.
use serde_json::Value;

#[path = "native_plan.rs"]
mod native_plan;

/// Strict response schemas cannot express arbitrary business object keys. Keep
/// those payloads encoded on the LLM boundary, then restore the native format.
pub(super) fn normalize_endpoint_payloads(answers: &mut Value) {
    let records = answers
        .pointer("/records/items")
        .cloned()
        .unwrap_or(Value::Null);
    for endpoint in answers
        .pointer_mut("/agent_endpoints/items")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        decode_payload(endpoint, "execution_json", "execution", true);
        decode_payload(endpoint, "operation_json", "operation", true);
        if let Some(plan) = endpoint
            .get_mut("execution")
            .filter(|plan| plan.is_object())
        {
            *plan = native_plan::normalize(plan, &Value::Null);
        }
        normalize_operation_inputs(endpoint, &records);
        if endpoint.get("operation").is_some()
            || endpoint.pointer("/execution/operation_contract").is_some()
        {
            match greentic_sorla_pack::operation_contract::compile_operation_endpoint(
                endpoint, &records,
            ) {
                Ok(compiled) => *endpoint = compiled,
                Err(error) => {
                    endpoint["operation_compile_error"] = Value::String(error);
                }
            }
        }
        repair_direct_returns(endpoint, &records);
        bind_unambiguous_execution(endpoint, &records);
        repair_persisted_input_echoes(endpoint, &records);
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

/// Repair transport-level inconsistencies from the reviewed record contract.
/// Genuine mutation effects and expressions with explicit defaults stay intact.
fn normalize_operation_inputs(endpoint: &mut Value, records: &Value) {
    let operation = endpoint
        .get("operation")
        .or_else(|| endpoint.pointer("/execution/operation_contract"));
    let Some(mut operation) = operation.cloned().filter(Value::is_object) else {
        return;
    };
    let kind = operation["kind"].as_str().unwrap_or_default().to_owned();
    if matches!(kind.as_str(), "get" | "query") {
        let markers: Vec<_> = endpoint
            .pointer("/backing/actions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|name| format!("action.{name}"))
            .collect();
        if let Some(effects) = endpoint
            .get_mut("side_effects")
            .and_then(Value::as_array_mut)
        {
            effects.retain(|effect| {
                !effect
                    .as_str()
                    .is_some_and(|effect| markers.iter().any(|marker| marker == effect))
            });
        }
    }
    if matches!(kind.as_str(), "create" | "update" | "transition") {
        let matching: Vec<_> = records
            .as_array()
            .into_iter()
            .flatten()
            .filter(|record| record["name"] == operation["record"])
            .collect();
        if matching.len() == 1 {
            let mut required = std::collections::BTreeSet::new();
            let mut sensitive = std::collections::BTreeSet::new();
            for field in matching[0]["fields"].as_array().into_iter().flatten() {
                let Some(name) = field["name"].as_str() else {
                    continue;
                };
                let Some(input) = operation["values"][name]
                    .as_str()
                    .and_then(|value| value.strip_prefix("$input."))
                else {
                    continue;
                };
                if field["required"] == true {
                    required.insert(input.to_owned());
                }
                if field["sensitive"] == true {
                    sensitive.insert(input.to_owned());
                }
            }
            if let Some(inputs) = operation.get_mut("inputs").and_then(Value::as_array_mut) {
                for input in inputs.iter_mut() {
                    let name = input["name"].as_str().unwrap_or_default().to_owned();
                    if required.contains(&name) {
                        input["required"] = Value::Bool(true);
                    }
                    if sensitive.contains(&name) {
                        input["sensitive"] = Value::Bool(true);
                    }
                }
                inputs.sort_by_key(|input| input["required"] != true);
            }
        }
    }
    if endpoint.get("operation").is_some() {
        endpoint["operation"] = operation;
    } else {
        endpoint["execution"]["operation_contract"] = operation;
    }
}

fn bind_unambiguous_execution(endpoint: &mut Value, records: &Value) {
    let Some(execution) = endpoint.get_mut("execution").and_then(Value::as_object_mut) else {
        return;
    };
    if execution.contains_key("record_selector") {
        return;
    }
    let entities = execution
        .get("steps")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|step| step.get("entity").and_then(Value::as_str))
        .collect::<std::collections::BTreeSet<_>>();
    let entity = if let Some(entity) = execution.get("entity").and_then(Value::as_str) {
        Some(entity.to_string())
    } else if entities.len() == 1 {
        entities.first().map(|value| value.to_string())
    } else {
        None
    };
    let Some(entity) = entity else { return };
    if !records
        .as_array()
        .into_iter()
        .flatten()
        .any(|record| record["name"] == entity)
    {
        return;
    }
    let collections = execution
        .get("steps")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|step| step.get("entity").and_then(Value::as_str) == Some(&entity))
        .filter_map(|step| step.get("collection").and_then(Value::as_str))
        .collect::<std::collections::BTreeSet<_>>();
    let collection = if collections.len() == 1 {
        collections.first().map(|value| value.to_string())
    } else {
        None
    };
    execution
        .entry("entity".to_string())
        .or_insert(Value::String(entity));
    if let Some(collection) = collection {
        execution
            .entry("collection".to_string())
            .or_insert(Value::String(collection));
    }
}

/// Repair only a single, unconditional, explicitly typed result source. Never
/// infer a mutation, a record binding, a derived expression or an input echo.
fn repair_direct_returns(endpoint: &mut Value, records: &Value) {
    let Some(execution) = endpoint.get("execution") else {
        return;
    };
    let Some(steps) = execution.get("steps").and_then(Value::as_array) else {
        return;
    };
    // Multiple result sources require an explicit choice by the author.
    if steps.len() != 1 {
        return;
    }
    let step = &steps[0];
    if step.get("when").is_some() {
        return;
    }
    let Some(alias) = step.get("as").and_then(Value::as_str) else {
        return;
    };
    if alias.is_empty() || alias.contains('.') {
        return;
    }
    let source = match step.get("op").and_then(Value::as_str) {
        Some("query") => format!("$steps.{alias}"),
        Some("create") => format!("$steps.{alias}.record.data"),
        Some("find_one" | "query_one")
            if step.get("required").and_then(Value::as_bool) == Some(true) =>
        {
            format!("$steps.{alias}.data")
        }
        _ => return,
    };
    let Some(entity) = step.get("entity").and_then(Value::as_str) else {
        return;
    };
    let Some(record) = records.as_array().and_then(|items| {
        items
            .iter()
            .find(|record| record.get("name").and_then(Value::as_str) == Some(entity))
    }) else {
        return;
    };
    let Some(fields) = record.get("fields").and_then(Value::as_array) else {
        return;
    };
    let mut additions = serde_json::Map::new();
    for output in endpoint
        .get("outputs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(name) = output.get("name").and_then(Value::as_str) else {
            continue;
        };
        if name.contains('.') {
            continue;
        }
        if step.get("op").and_then(Value::as_str) == Some("query") {
            let expected_type = match name {
                "items" | "records" => Some("array"),
                "limit" | "offset" | "total" | "count" => Some("integer"),
                _ => None,
            };
            if expected_type.is_some()
                && output.get("type").and_then(Value::as_str) == expected_type
            {
                additions.insert(name.to_string(), Value::String(format!("{source}.{name}")));
            }
            continue;
        }
        if step.get("op").and_then(Value::as_str) == Some("create")
            && name != "id"
            && step
                .get("input")
                .and_then(Value::as_object)
                .is_none_or(|input| !input.contains_key(name))
        {
            continue;
        }
        if fields.iter().any(|field| {
            field.get("name").and_then(Value::as_str) == Some(name)
                && type_assignable(field.get("type"), output.get("type"))
        }) {
            additions.insert(name.to_string(), Value::String(format!("{source}.{name}")));
        }
    }
    let Some(execution) = endpoint.get_mut("execution").and_then(Value::as_object_mut) else {
        return;
    };
    let returns = execution
        .entry("return")
        .or_insert_with(|| Value::Object(Default::default()));
    if let Some(returns) = returns.as_object_mut() {
        for (name, expression) in additions {
            returns.entry(name).or_insert(expression);
        }
    }
}

/// Replace generated input echoes only when there is one unconditional native
/// create and all other steps are reads. Return the actual stored record data.
fn repair_persisted_input_echoes(endpoint: &mut Value, records: &Value) {
    if endpoint.pointer("/execution/kind").and_then(Value::as_str) != Some("record_mutation") {
        return;
    }
    let Some(steps) = endpoint
        .pointer("/execution/steps")
        .and_then(Value::as_array)
    else {
        return;
    };
    if steps.iter().any(|step| {
        !matches!(
            step["op"].as_str(),
            Some("create" | "query" | "find_one" | "query_one" | "calculate" | "traverse_graph")
        )
    }) {
        return;
    }
    let creates: Vec<_> = steps.iter().filter(|step| step["op"] == "create").collect();
    if creates.len() != 1 || creates[0].get("when").is_some() {
        return;
    }
    let step = creates[0];
    let Some(alias) = step["as"]
        .as_str()
        .filter(|alias| !alias.is_empty() && !alias.contains('.'))
    else {
        return;
    };
    let Some(entity) = step["entity"].as_str() else {
        return;
    };
    if endpoint
        .pointer("/execution/entity")
        .and_then(Value::as_str)
        != Some(entity)
    {
        return;
    }
    let matching: Vec<_> = records
        .as_array()
        .into_iter()
        .flatten()
        .filter(|record| record["name"] == entity)
        .collect();
    if matching.len() != 1 {
        return;
    }
    let mut replacements = serde_json::Map::new();
    for output in endpoint["outputs"].as_array().into_iter().flatten() {
        let Some(name) = output["name"].as_str() else {
            continue;
        };
        if endpoint["execution"]["return"][name]
            .as_str()
            .is_some_and(|value| value.starts_with("$input."))
            && matching[0]["fields"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|field| {
                    field["name"] == name && type_assignable(field.get("type"), output.get("type"))
                })
        {
            replacements.insert(
                name.to_owned(),
                Value::String(format!("$steps.{alias}.record.data.{name}")),
            );
        }
    }
    if let Some(returns) = endpoint
        .pointer_mut("/execution/return")
        .and_then(Value::as_object_mut)
    {
        returns.extend(replacements);
    }
}

fn validate_execution_returns(endpoint: &Value, path: &str, errors: &mut Vec<String>) {
    let Some(execution) = endpoint.get("execution") else {
        return;
    };
    let returns = execution.get("return").and_then(Value::as_object);
    let missing = endpoint
        .get("outputs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|field| field.get("name").and_then(Value::as_str))
        .filter(|name| returns.is_none_or(|map| !map.contains_key(*name) || map[*name].is_null()))
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        errors.push(format!("{path}.execution.return: missing_generated_mappings; endpoint={}; classification={}; declared_outputs={}; present_return_mappings={}; missing_return_mappings={}; stage=generated_answers; deterministic_repair=attempted; candidate_not_accepted=true",
            endpoint.get("id").unwrap_or(&Value::Null), execution.get("kind").unwrap_or(&Value::Null), endpoint.get("outputs").unwrap_or(&Value::Null), execution.get("return").unwrap_or(&Value::Null), missing.join(", ")));
    }
    if let Some(steps) = execution.get("steps") {
        validate_native_steps(steps, path, errors);
    } else if !matches!(
        execution.get("kind").and_then(Value::as_str),
        Some("record-create" | "record_create")
    ) {
        errors.push(format!(
            "{path}.execution.steps: an executable native plan is required"
        ));
    }
    // A declared query must not hide a write inside a nested command.
    if execution.get("kind").and_then(Value::as_str) == Some("record_query") {
        validate_query_steps(execution.get("steps"), path, errors);
    }
}

fn validate_native_steps(steps: &Value, path: &str, errors: &mut Vec<String>) {
    let Some(steps) = steps.as_array() else {
        errors.push(format!(
            "{path}.execution.steps: expected native command steps"
        ));
        return;
    };
    for (index, step) in steps.iter().enumerate() {
        let step_path = format!("{path}.execution.steps[{index}]");
        match step.get("op").and_then(Value::as_str) {
            Some("create"|"delete_where"|"update_where"|"increment_where"|"query"|"find_one"|"query_one"|"emit_event")=>{},
            Some("validate_value") => {
                if !step.get("schema").is_some_and(|schema| schema.is_object() || schema.is_boolean() || schema.is_string()) || step.get("value").is_none() {
                    errors.push(format!("{step_path}: validate_value requires schema and a typed value"));
                }
            },
            Some("require_operation_contract")=>if step.get("version").and_then(Value::as_u64)!=Some(1) {errors.push(format!("{step_path}: unsupported_operation_contract version"));},
            Some("calculate"|"traverse_graph")=>{},
            Some("foreach")=>if let Some(body)=step.get("do") {validate_native_steps(body,&step_path,errors);}else{errors.push(format!("{step_path}: foreach requires a native do body"));},
            other=>errors.push(format!("{step_path}: unsupported_command_return_semantics; unsupported native operation {other:?}; supply supported executable backing")),
        }
    }
}

fn type_assignable(source: Option<&Value>, target: Option<&Value>) -> bool {
    if source == target {
        return true;
    }
    // Native UUID/date-like values serialize as strings; widening is safe.
    target.and_then(Value::as_str) == Some("string")
        && matches!(
            source.and_then(Value::as_str),
            Some("uuid" | "email" | "url" | "date" | "time" | "datetime" | "timestamp")
        )
}

fn validate_direct_return_types(
    endpoint: &Value,
    records: Option<&Value>,
    path: &str,
    errors: &mut Vec<String>,
) {
    let Some(execution) = endpoint.get("execution") else {
        return;
    };
    let Some(steps) = execution.get("steps").and_then(Value::as_array) else {
        return;
    };
    let Some(returns) = execution.get("return").and_then(Value::as_object) else {
        return;
    };
    for output in endpoint
        .get("outputs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(name) = output.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(expression) = returns.get(name).and_then(Value::as_str) else {
            continue;
        };
        let Some(reference) = expression.strip_prefix("$steps.") else {
            continue;
        };
        let Some((alias, result_path)) = reference.split_once('.') else {
            continue;
        };
        let matches = steps
            .iter()
            .filter(|step| step.get("as").and_then(Value::as_str) == Some(alias))
            .collect::<Vec<_>>();
        if matches.len() != 1 {
            errors.push(format!("{path}.execution.return.{name}: incorrect_command_binding; result alias `{alias}` must resolve to exactly one step"));
            continue;
        }
        let step = matches[0];
        let native_type = match (step.get("op").and_then(Value::as_str), result_path) {
            (Some("validate_value"), "valid" | "truncated") => Some("boolean"),
            (Some("validate_value"), "errors") => Some("array"),
            (Some("query"), "count" | "total" | "limit" | "offset") => Some("integer"),
            (Some("query"), "items" | "records") => Some("array"),
            (Some("create"), "id" | "record.id") | (Some("find_one" | "query_one"), "id") => {
                Some("uuid")
            }
            (Some("create"), "record.version") | (Some("find_one" | "query_one"), "version") => {
                Some("integer")
            }
            (Some("update_where" | "increment_where"), "updated" | "updated_count") => {
                Some("integer")
            }
            (Some("update_where" | "increment_where"), "records" | "affected_ids") => Some("array"),
            _ => None,
        };
        if let Some(native_type) = native_type {
            if !type_assignable(
                Some(&Value::String(native_type.to_string())),
                output.get("type"),
            ) {
                errors.push(format!("{path}.execution.return.{name}: type_mismatch; declared_type={}; backing_type={native_type}; source={expression}", output.get("type").unwrap_or(&Value::Null)));
            }
            continue;
        }
        let field_name = match step.get("op").and_then(Value::as_str) {
            Some("create") => result_path.strip_prefix("record.data."),
            Some("find_one" | "query_one") => result_path.strip_prefix("data."),
            Some("update_where" | "increment_where" | "query") => {
                result_path.strip_prefix("records.0.data.")
            }
            _ => None,
        };
        let Some(field_name) = field_name else {
            continue;
        };
        let Some(entity) = step
            .get("entity")
            .and_then(Value::as_str)
            .filter(|entity| !entity.starts_with('$'))
        else {
            continue;
        };
        let record = records
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|record| record.get("name").and_then(Value::as_str) == Some(entity));
        let field = record
            .and_then(|record| record.get("fields"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|field| field.get("name").and_then(Value::as_str) == Some(field_name));
        match field {
            None => errors.push(format!("{path}.execution.return.{name}: invalid_return_mapping; `{expression}` does not resolve to a declared field on record `{entity}`")),
            Some(field) if !type_assignable(field.get("type"), output.get("type")) => errors.push(format!("{path}.execution.return.{name}: type_mismatch; declared_type={}; backing_type={}; source={expression}", output.get("type").unwrap_or(&Value::Null), field.get("type").unwrap_or(&Value::Null))),
            _ => {}
        }
    }
}

fn validate_query_steps(steps: Option<&Value>, path: &str, errors: &mut Vec<String>) {
    for step in steps.and_then(Value::as_array).into_iter().flatten() {
        match step.get("op").and_then(Value::as_str) {
            Some("calculate" | "traverse_graph" | "validate_value" | "query" | "find_one" | "query_one" | "require_operation_contract") => {},
            Some("foreach") => validate_query_steps(step.get("do"), path, errors),
            _ => errors.push(format!("{path}.execution.steps: side_effect_classification; record_query contains a mutating or unsupported step: {}", step.get("op").unwrap_or(&Value::Null))),
        }
    }
}

/// A generation/repair response is a candidate for the reviewed design, not
/// authorization to delete its entities. Compare identities, including fields.
pub(super) fn design_preservation_errors(answers: &Value, draft: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    for section in [
        "records",
        "actions",
        "events",
        "projections",
        "metrics",
        "policies",
        "approvals",
    ] {
        let actual = answers.get(section).and_then(|value| {
            value
                .as_array()
                .or_else(|| value.get("items").and_then(Value::as_array))
        });
        for expected in draft
            .get(section)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(name) = expected.get("name").and_then(Value::as_str) else {
                continue;
            };
            let found = actual
                .into_iter()
                .flatten()
                .find(|item| item.get("name").and_then(Value::as_str) == Some(name));
            let Some(found) = found else {
                errors.push(format!("schema_merge_regression: generated {section}.items removed reviewed `{name}`; stage=generated_answers; candidate_not_accepted=true"));
                continue;
            };
            if section == "records" {
                for field in expected
                    .get("fields")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let Some(field_name) = field.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    if !found
                        .get("fields")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .any(|actual| {
                            actual.get("name").and_then(Value::as_str) == Some(field_name)
                        })
                    {
                        errors.push(format!("schema_merge_regression: generated records.items removed reviewed field `{name}.{field_name}`; stage=generated_answers; candidate_not_accepted=true"));
                    }
                }
            }
        }
    }
    errors.extend(record_definition_regressions(answers, draft));
    errors
}

fn record_definition_regressions(answers: &Value, draft: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    for expected in draft
        .get("records")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(actual) = answers
            .pointer("/records/items")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|r| r["name"] == expected["name"])
        else {
            continue;
        };
        for field in expected
            .get("fields")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(current) = actual
                .get("fields")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|f| f["name"] == field["name"])
            else {
                continue;
            };
            let expected_type = field.get("type_name").or_else(|| field.get("type"));
            let actual_type = current.get("type").or_else(|| current.get("type_name"));
            let normalized = |v: Option<&Value>| match v.and_then(Value::as_str).unwrap_or("") {
                "timestamp" => "datetime".to_string(),
                "bool" => "boolean".to_string(),
                v => v.to_string(),
            };
            let name = format!(
                "{}.{}",
                expected["name"].as_str().unwrap_or(""),
                field["name"].as_str().unwrap_or("")
            );
            let mut changed =
                expected_type.is_some() && normalized(expected_type) != normalized(actual_type);
            for flag in ["required", "sensitive"] {
                if field.get(flag).and_then(Value::as_bool) == Some(true)
                    && current.get(flag).and_then(Value::as_bool) != Some(true)
                {
                    changed = true;
                }
            }
            if let Some(default) = field.get("default").filter(|v| !v.is_null())
                && current.get("default") != Some(default)
            {
                changed = true;
            }
            if field.pointer("/rules/unique").and_then(Value::as_bool) == Some(true)
                && current.pointer("/rules/unique").and_then(Value::as_bool) != Some(true)
            {
                changed = true;
            }
            if changed {
                errors.push(format!("schema_merge_regression: generated field `{name}` changed its reviewed type, required/sensitive flags, default or uniqueness"));
            }
        }
    }
    errors
}

/// Repair responses are candidates, not replacements for contracts already
/// checked in this generation attempt. Preserve their executable definitions.
pub(super) fn preserve_validated_endpoints(previous: &Value, candidate: &mut Value) {
    let previous_items = previous
        .pointer("/agent_endpoints/items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    let mut preserved = Vec::new();
    for endpoint in previous_items {
        if endpoint
            .get("outputs")
            .and_then(Value::as_array)
            .is_none_or(|v| v.is_empty())
            || endpoint
                .get("examples")
                .and_then(Value::as_array)
                .is_none_or(|v| v.is_empty())
            || endpoint.get("execution").is_none()
        {
            continue;
        }
        let single = serde_json::json!({"records":previous.get("records"),"agent_endpoints":{"items":[endpoint]}});
        if generated_endpoint_errors(&single).is_empty() {
            preserved.push(endpoint.clone());
        }
    }
    if preserved.is_empty() {
        return;
    }
    let Some(root) = candidate.as_object_mut() else {
        return;
    };
    let endpoints = root
        .entry("agent_endpoints")
        .or_insert_with(|| serde_json::json!({}));
    let Some(endpoint_map) = endpoints.as_object_mut() else {
        return;
    };
    endpoint_map.insert("enabled".to_string(), Value::Bool(true));
    let existing_ids = endpoint_map
        .get("ids")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let items = endpoint_map
        .entry("items")
        .or_insert_with(|| serde_json::json!([]));
    let Some(items) = items.as_array_mut() else {
        return;
    };
    for endpoint in preserved {
        if let Some(current) = items
            .iter_mut()
            .find(|value| value.get("id") == endpoint.get("id"))
        {
            *current = endpoint;
        } else {
            items.push(endpoint);
        }
    }
    let mut ids = existing_ids;
    for id in items
        .iter()
        .filter_map(|endpoint| endpoint.get("id").cloned())
    {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    endpoint_map.insert("ids".to_string(), Value::Array(ids));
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
        for key in ["operation_json", "operation_compile_error"] {
            if let Some(error) = endpoint.get(key) {
                errors.push(format!("{path}.{key}: {error}"));
            }
        }

        // A rejected authoritative operation has not produced a result schema
        // or executable returns yet. Report its cause, rather than asking the
        // model to repair derivative mappings and examples independently.
        if endpoint.get("operation_compile_error").is_some()
            || endpoint.get("operation_json").is_some()
        {
            continue;
        }
        validate_execution_returns(endpoint, &path, &mut errors);
        if greentic_sorla_pack::derived_contract::uses_derived(&endpoint["execution"]["steps"])
            && let Err(error) = greentic_sorla_pack::derived_contract::validate(
                endpoint,
                answers.pointer("/records/items").unwrap_or(&Value::Null),
            )
        {
            errors.push(format!("{path}.execution: {error}"));
        }

        if let Some(execution) = endpoint.get("execution").filter(|e| {
            e.get("record_selector").is_none() && answers.pointer("/records/items").is_some()
        }) {
            if let Some(entity) = execution.get("entity").and_then(Value::as_str) {
                if !answers
                    .pointer("/records/items")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .any(|r| r["name"] == entity)
                {
                    errors.push(format!("{path}.execution.entity: incorrect_command_binding; unknown record `{entity}`"));
                }
            } else if execution
                .get("steps")
                .and_then(Value::as_array)
                .is_some_and(|steps| steps.iter().any(|step| step.get("entity").is_some()))
            {
                errors.push(format!("{path}.execution.entity: incorrect_command_binding; an ambiguous native plan requires an explicit primary entity"));
            }
        }

        validate_direct_return_types(
            endpoint,
            answers.pointer("/records/items"),
            &path,
            &mut errors,
        );
        if endpoint.pointer("/execution/kind").and_then(Value::as_str) == Some("record_mutation") {
            let entity = endpoint
                .pointer("/execution/entity")
                .and_then(Value::as_str);
            let fields = answers
                .pointer("/records/items")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|record| record.get("name").and_then(Value::as_str) == entity)
                .and_then(|record| record.get("fields"))
                .and_then(Value::as_array);
            for (name, value) in endpoint
                .pointer("/execution/return")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
            {
                if value
                    .as_str()
                    .is_some_and(|value| value.starts_with("$input."))
                    && fields
                        .into_iter()
                        .flatten()
                        .any(|field| field["name"] == *name)
                {
                    errors.push(format!("{path}.execution.return.{name}: persisted_result_required; record mutations must return the actual persisted field, not an input echo"));
                }
            }
        }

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
        let schema_key = if fields == "outputs" {
            "result_schema"
        } else {
            "input_schema"
        };
        let nullable = endpoint
            .pointer(&format!("/execution/{schema_key}/properties/{name}/type"))
            .and_then(Value::as_array)
            .is_some_and(|types| types.iter().any(|value| value == "null"));
        let matches_type = if value.is_null() && nullable {
            true
        } else {
            match type_name {
                "string" | "uuid" | "email" | "url" | "date" | "time" | "datetime"
                | "timestamp" => value.is_string(),
                "integer" => value.is_i64() || value.is_u64(),
                "decimal" | "number" | "float" => value.is_number(),
                "boolean" | "bool" => value.is_boolean(),
                "array" => value.is_array(),
                "object" => value.is_object(),
                _ => true,
            }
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

    fn direct_record_fixture(op: &str) -> Value {
        json!({"records":{"items":[{"name":"Record", "fields":[
            {"name":"record_id","type":"uuid"}, {"name":"name","type":"string"},
            {"name":"active","type":"boolean"}, {"name":"created_at","type":"timestamp"}
        ]}]}, "agent_endpoints":{"items":[{
            "id":"create_record", "outputs":[
                {"name":"record_id","type":"uuid"}, {"name":"name","type":"string"},
                {"name":"active","type":"boolean"}, {"name":"created_at","type":"timestamp"}
            ], "execution": {"kind":"record_mutation", "steps":[{
                "op":op,"as":"result","entity":"Record","collection":"records","required":true,
                "input":{"record_id":"$generated.uuid","name":"$input.name","active":true,"created_at":"$now"}
            }]}
        }]}})
    }

    #[test]
    fn repairs_native_persisted_results_and_survives_serialization_without_schema_changes() {
        for (op, source) in [
            ("create", "$steps.result.record.data"),
            ("find_one", "$steps.result.data"),
        ] {
            let mut answers = direct_record_fixture(op);
            let records = answers["records"].clone();
            normalize_endpoint_payloads(&mut answers);
            let endpoint = &answers["agent_endpoints"]["items"][0];
            for field in ["record_id", "name", "active", "created_at"] {
                assert_eq!(
                    endpoint["execution"]["return"][field],
                    format!("{source}.{field}")
                );
            }
            assert_eq!(answers["records"], records);
            assert!(generated_endpoint_errors(&answers).is_empty());
            let original = answers.clone();
            answers = serde_json::from_str(&answers.to_string()).unwrap();
            normalize_endpoint_payloads(&mut answers);
            assert_eq!(answers, original);
        }
    }

    #[test]
    fn refuses_ambiguous_conditional_optional_or_incorrectly_typed_repairs() {
        for variant in 0..5 {
            let mut answers = direct_record_fixture("find_one");
            let endpoint = &mut answers["agent_endpoints"]["items"][0];
            match variant {
                0 => endpoint["execution"]["steps"][0]["entity"] = json!("Unknown"),
                1 => endpoint["execution"]["steps"][0]["required"] = json!(false),
                2 => endpoint["execution"]["steps"][0]["when"] = json!({"present":"$input.name"}),
                3 => endpoint["outputs"][0]["type"] = json!("integer"),
                _ => {
                    let step = endpoint["execution"]["steps"][0].clone();
                    endpoint["execution"]["steps"]
                        .as_array_mut()
                        .unwrap()
                        .push(step);
                }
            }
            normalize_endpoint_payloads(&mut answers);
            assert!(
                generated_endpoint_errors(&answers)
                    .join(";")
                    .contains("missing_generated_mappings")
            );
        }
    }

    #[test]
    fn repairs_do_not_replace_explicit_author_mappings() {
        let mut answers = direct_record_fixture("create");
        answers["agent_endpoints"]["items"][0]["execution"]["return"] =
            json!({"record_id":"$steps.result.id"});
        normalize_endpoint_payloads(&mut answers);
        assert_eq!(
            answers["agent_endpoints"]["items"][0]["execution"]["return"]["record_id"],
            "$steps.result.id"
        );
    }

    #[test]
    fn rejects_unknown_fields_wrong_types_and_wrong_result_bindings() {
        for (expression, code) in [
            (
                "$steps.result.record.data.missing",
                "invalid_return_mapping",
            ),
            ("$steps.result.record.data.active", "type_mismatch"),
            (
                "$steps.unknown.record.data.record_id",
                "incorrect_command_binding",
            ),
        ] {
            let mut answers = direct_record_fixture("create");
            answers["agent_endpoints"]["items"][0]["execution"]["return"] =
                json!({"record_id":expression});
            normalize_endpoint_payloads(&mut answers);
            assert!(generated_endpoint_errors(&answers).join(";").contains(code));
        }
    }

    #[test]
    fn schema_repairs_cannot_retype_or_weaken_reviewed_fields() {
        let draft = serde_json::json!({"records":[{"name":"Record","fields":[{"name":"name","type_name":"string","required":true,"sensitive":true,"default":"kept","rules":{"unique":true}}]}]});
        let changed = serde_json::json!({"records":{"items":[{"name":"Record","fields":[{"name":"name","type":"integer","required":false}]}]}});
        assert!(
            design_preservation_errors(&changed, &draft)
                .join(";")
                .contains("changed its reviewed type")
        );
    }

    #[test]
    fn repair_batches_preserve_already_validated_commands_and_schema() {
        let mut previous = direct_record_fixture("create");
        previous["agent_endpoints"]["items"][0]["examples"] = serde_json::json!([{"name":"create","summary":"Create a record","input":{},"expected_output":{"record_id":"11111111-1111-4111-8111-111111111111","name":"kept","active":true,"created_at":"2026-01-01T00:00:00Z"}}]);
        normalize_endpoint_payloads(&mut previous);
        assert!(generated_endpoint_errors(&previous).is_empty());
        let mut candidate = serde_json::json!({"records":previous["records"],"agent_endpoints":{"enabled":true,"ids":["pending_action"],"items":[]}});
        preserve_validated_endpoints(&previous, &mut candidate);
        assert_eq!(candidate["records"], previous["records"]);
        assert_eq!(
            candidate["agent_endpoints"]["items"][0],
            previous["agent_endpoints"]["items"][0]
        );
        assert!(
            candidate["agent_endpoints"]["ids"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("pending_action"))
        );
    }

    #[test]
    fn unsupported_native_plans_and_input_echoes_are_rejected_before_acceptance() {
        let mut answers = direct_record_fixture("create");
        answers["agent_endpoints"]["items"][0]["execution"]["steps"][0]["when"] =
            json!("$input.enabled");
        answers["agent_endpoints"]["items"][0]["execution"]["return"] =
            serde_json::json!({"name":"$input.name"});
        normalize_endpoint_payloads(&mut answers);
        assert!(
            generated_endpoint_errors(&answers)
                .join(";")
                .contains("persisted_result_required")
        );
        answers["agent_endpoints"]["items"][0]["execution"]["steps"][0]["op"] =
            serde_json::json!("invented_business_engine");
        assert!(
            generated_endpoint_errors(&answers)
                .join(";")
                .contains("unsupported native operation")
        );
    }

    #[test]
    fn explicit_query_metadata_mappings_still_require_the_native_result_type() {
        let mut answers = direct_record_fixture("query");
        let endpoint = &mut answers["agent_endpoints"]["items"][0];
        endpoint["outputs"] = json!([{"name":"total","type":"string"}]);
        endpoint["execution"]["return"] = json!({"total":"$steps.result.total"});
        assert!(
            generated_endpoint_errors(&answers)
                .join(";")
                .contains("type_mismatch")
        );
    }

    #[test]
    fn query_metadata_repairs_use_the_same_native_query_result() {
        let mut answers = direct_record_fixture("query");
        let endpoint = &mut answers["agent_endpoints"]["items"][0];
        endpoint["execution"]["kind"] = json!("record_query");
        endpoint["outputs"] = json!([
            {"name":"items","type":"array"}, {"name":"total","type":"integer"},
            {"name":"limit","type":"integer"}, {"name":"offset","type":"integer"}
        ]);
        normalize_endpoint_payloads(&mut answers);
        let returns = &answers["agent_endpoints"]["items"][0]["execution"]["return"];
        for name in ["items", "total", "limit", "offset"] {
            assert_eq!(returns[name], format!("$steps.result.{name}"));
        }
        assert!(generated_endpoint_errors(&answers).is_empty());
    }

    #[test]
    fn preservation_accepts_array_and_item_envelope_collections() {
        let draft = json!({"actions":[{"name":"publish_record"}],"policies":[{"name":"access"}],"events":[{"name":"published"}]});
        let answers = json!({"actions":[{"name":"publish_record"}],"policies":[{"name":"access"}],"events":{"items":[{"name":"published"}]}});
        assert!(design_preservation_errors(&answers, &draft).is_empty());
    }

    #[test]
    fn failed_endpoint_candidates_cannot_discard_reviewed_entities_or_fields() {
        let draft = json!({"records":[{"name":"Record","fields":[{"name":"record_id"},{"name":"parent_id"}]},{"name":"Other","fields":[]}],"actions":[{"name":"publish_record"}]});
        let answers = direct_record_fixture("create");
        let errors = design_preservation_errors(&answers, &draft).join(";");
        for missing in ["Record.parent_id", "Other", "publish_record"] {
            assert!(errors.contains(missing), "{errors}");
        }
        assert_eq!(answers, direct_record_fixture("create"));
    }

    #[test]
    fn read_contracts_reject_nested_mutations() {
        let answers = json!({"agent_endpoints":{"items":[{
            "id":"get_record", "execution":{"kind":"record_query","steps":[
                {"op":"foreach","do":[{"op":"create"}]}
            ]}
        }]}});
        assert!(
            generated_endpoint_errors(&answers)
                .join(";")
                .contains("side_effect_classification")
        );
    }

    #[test]
    fn generated_operations_reconcile_required_fields_and_only_backing_action_markers() {
        let records = serde_json::json!([{"name":"asset","fields":[
            {"name":"id","type":"uuid","required":true,"rules":{"unique":true}},
            {"name":"name","type":"string","required":true,"sensitive":true}
        ]}]);
        let mut answers = serde_json::json!({"records":{"items":records},"agent_endpoints":{"items":[{
            "id":"create_asset","operation":{"kind":"create","record":"asset","collection":"assets",
                "inputs":[{"name":"name","type":"string","required":false}],
                "values":{"id":"$generated.uuid","name":"$input.name"}}
        },{
            "id":"list_assets","backing":{"actions":["list_assets"]},"side_effects":["action.list_assets"],
            "operation":{"kind":"query","record":"asset","collection":"assets","inputs":[{"name":"limit","type":"integer","required":true},{"name":"offset","type":"integer","required":true}]}
        }]}});
        normalize_endpoint_payloads(&mut answers);
        for endpoint in answers["agent_endpoints"]["items"].as_array().unwrap() {
            assert!(
                endpoint.get("operation_compile_error").is_none(),
                "{endpoint}"
            );
        }
        assert_eq!(
            answers["agent_endpoints"]["items"][0]["inputs"][0]["required"],
            true
        );
        assert_eq!(
            answers["agent_endpoints"]["items"][0]["inputs"][0]["sensitive"],
            true
        );
        assert_eq!(
            answers["agent_endpoints"]["items"][1]["side_effects"],
            serde_json::json!([])
        );
        let mut read = serde_json::json!({"operation":{"kind":"query","record":"asset","collection":"assets"},
            "backing":{"actions":["list_assets"]},"side_effects":["action.list_assets","record.asset.mutate"]});
        normalize_operation_inputs(&mut read, &records);
        assert_eq!(
            read["side_effects"],
            serde_json::json!(["record.asset.mutate"])
        );
        assert!(
            greentic_sorla_pack::operation_contract::compile_operation_endpoint(&read, &records)
                .is_err()
        );
        let original = answers.clone();
        normalize_endpoint_payloads(&mut answers);
        assert_eq!(answers, original);
    }

    #[test]
    fn explicit_value_defaults_do_not_force_optional_inputs_to_be_required() {
        let mut endpoint = serde_json::json!({"operation":{"kind":"create","record":"asset","collection":"assets",
            "inputs":[{"name":"status","type":"string","required":false}],
            "values":{"status":{"default":["$input.status","ACTIVE"]}}}});
        let records = serde_json::json!([{"name":"asset","fields":[{"name":"status","type":"string","required":true}]}]);
        normalize_operation_inputs(&mut endpoint, &records);
        assert_eq!(endpoint["operation"]["inputs"][0]["required"], false);
    }

    #[test]
    fn persisted_echo_repair_refuses_conditional_or_ambiguous_mutations() {
        for variant in 0..3 {
            let mut answers = direct_record_fixture("create");
            let endpoint = &mut answers["agent_endpoints"]["items"][0];
            endpoint["execution"]["return"] = json!({"name":"$input.name"});
            match variant {
                0 => endpoint["execution"]["steps"][0]["when"] = json!("$input.enabled"),
                1 => {
                    let step = endpoint["execution"]["steps"][0].clone();
                    endpoint["execution"]["steps"]
                        .as_array_mut()
                        .unwrap()
                        .push(step);
                }
                _ => endpoint["execution"]["steps"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"op":"update_where","as":"later"})),
            }
            normalize_endpoint_payloads(&mut answers);
            assert!(
                generated_endpoint_errors(&answers)
                    .join(";")
                    .contains("persisted_result_required")
            );
        }
    }

    #[test]
    fn unambiguous_create_input_echoes_are_repaired_but_unsupported_plans_are_rejected() {
        let mut answers = direct_record_fixture("create");
        answers["agent_endpoints"]["items"][0]["execution"]["return"] =
            serde_json::json!({"name":"$input.name"});
        normalize_endpoint_payloads(&mut answers);
        assert_eq!(
            answers["agent_endpoints"]["items"][0]["execution"]["return"]["name"],
            "$steps.result.record.data.name"
        );
        assert!(generated_endpoint_errors(&answers).is_empty());
        answers["agent_endpoints"]["items"][0]["execution"]["steps"][0]["op"] =
            serde_json::json!("invented_business_engine");
        assert!(
            generated_endpoint_errors(&answers)
                .join(";")
                .contains("unsupported native operation")
        );
    }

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

#[cfg(test)]
#[test]
fn failed_authoritative_operations_do_not_report_derivative_return_errors() {
    let answers = serde_json::json!({"agent_endpoints":{"items":[{
        "id":"change_item", "operation_compile_error":"required field depends on an optional input",
        "outputs":[{"name":"id","type":"uuid"}],
        "execution":{"steps":[{"op":"not_a_native_operation"}]},
        "examples":[{"name":"example","summary":"A representative call","input":{},"expected_output":{}}]
    }]}});
    let errors = generated_endpoint_errors(&answers);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("operation_compile_error"));
    assert!(errors[0].contains("optional input"));
}

#[cfg(test)]
#[test]
fn internal_value_validation_has_native_typed_return_contracts() {
    let mut endpoint = serde_json::json!({"id":"check_value",
        "outputs":[{"name":"valid","type":"boolean"},{"name":"errors","type":"array"}],
        "execution":{"kind":"record_query","steps":[
            {"op":"validate_value","as":"checked","schema":{"type":"number","multipleOf":0.5},"value":"$input.value"}
        ],"return":{"valid":"$steps.checked.valid","errors":"$steps.checked.errors"}}});
    let mut errors = Vec::new();
    validate_execution_returns(&endpoint, "endpoint", &mut errors);
    validate_direct_return_types(&endpoint, None, "endpoint", &mut errors);
    assert!(errors.is_empty(), "{errors:?}");
    endpoint["outputs"][0]["type"] = serde_json::json!("string");
    validate_direct_return_types(&endpoint, None, "endpoint", &mut errors);
    assert!(errors.iter().any(|error| error.contains("type_mismatch")));
    errors.clear();
    endpoint["execution"]["steps"][0]
        .as_object_mut()
        .unwrap()
        .remove("schema");
    validate_execution_returns(&endpoint, "endpoint", &mut errors);
    assert!(errors.iter().any(|error| error.contains("requires schema")));
}
