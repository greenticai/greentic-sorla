//! Complete independent endpoint contracts in bounded, atomic batches.
use super::*;
use crate::sorla_ast::AgentEndpointDecl;
use std::collections::BTreeSet;

#[path = "endpoint_batch_repair.rs"]
mod repair;

pub(super) const MAX_BATCH_ITEMS: usize = 4;
pub(super) const MAX_BATCH_ATTEMPTS: usize = 6;

pub(super) fn context(
    prompt: &str,
    answers: &[PromptAnswer],
    staged: &Value,
    draft: Option<&SorDesignDraft>,
) -> Value {
    let supplied = draft
        .is_none()
        .then(|| bounded_planner::supplied_draft(prompt))
        .flatten();
    let mut intent = draft
        .or(supplied.as_ref())
        .and_then(|draft| serde_json::to_value(draft).ok())
        .unwrap_or(Value::Null);
    // Field descriptions/rules already live in reviewed_answers. Retain the
    // record/action/event descriptions that deterministic compilation omits,
    // without sending the full structured business prompt a second time.
    if let Some(records) = intent.get_mut("records").and_then(Value::as_array_mut) {
        for record in records {
            if let Some(record) = record.as_object_mut() {
                record.remove("fields");
            }
        }
    }
    // Native commands cannot call other agent endpoints. Keep their reviewed
    // identities/backing/security for namespace context, while supplying the
    // full contracts only for the batch actually being authored. Validation
    // and final assembly still use the complete immutable staged document.
    let mut reviewed = staged.clone();
    if let Some(items) = reviewed
        .pointer_mut("/agent_endpoints/items")
        .and_then(Value::as_array_mut)
    {
        for item in items {
            if let Some(item) = item.as_object_mut() {
                item.retain(|key, _| {
                    matches!(
                        key.as_str(),
                        "id" | "title"
                            | "intent"
                            | "description"
                            | "backing"
                            | "authorization"
                            | "provider_requirements"
                            | "agent_visibility"
                    )
                });
            }
        }
    }
    serde_json::json!({
        "business_prompt": bounded_planner::business_context(prompt),
        "follow_up_answers": answers,
        "reviewed_answers": reviewed,
        "design_intent": intent,
    })
}

pub(super) fn complete<Llm: LlmCapability>(
    llm: &Llm,
    config: &LlmCapabilityConfig,
    prompt: &str,
    answers: &[PromptAnswer],
    mut staged: Value,
    draft: Option<&SorDesignDraft>,
    inferred: &[AgentEndpointDecl],
) -> Result<Value, SorlaError> {
    let materialized = inferred
        .iter()
        .map(|endpoint| {
            staged
                .pointer("/agent_endpoints/items")
                .and_then(Value::as_array)
                .and_then(|items| {
                    items
                        .iter()
                        .find(|item| item["id"].as_str() == Some(endpoint.id.as_str()))
                })
                .cloned()
                .map(Ok)
                .unwrap_or_else(|| {
                    serde_json::to_value(endpoint).map_err(|error| error.to_string())
                })
        })
        .collect::<Result<Vec<_>, String>>()?;
    staged["agent_endpoints"]["items"] = Value::Array(materialized);
    normalize_answers_json_for_validation(&mut staged);
    let common_context = context(prompt, answers, &staged, draft).to_string();
    let mut completed = BTreeMap::new();
    let mut pending = Vec::new();
    let mut errors = BTreeMap::new();
    for endpoint in inferred {
        let raw = staged
            .pointer("/agent_endpoints/items")
            .and_then(Value::as_array)
            .and_then(|items| {
                items
                    .iter()
                    .find(|item| item["id"].as_str() == Some(&endpoint.id))
            })
            .cloned()
            .unwrap_or(serde_json::to_value(endpoint).map_err(|error| error.to_string())?);
        match validate_subset(&staged, vec![raw]) {
            Ok(candidate) => {
                completed.insert(
                    endpoint.id.clone(),
                    candidate["agent_endpoints"]["items"][0].clone(),
                );
            }
            Err(error) => {
                errors.insert(endpoint.id.clone(), error);
                pending.push(endpoint);
            }
        }
    }
    let schema = openai_strict_json_schema(serde_json::json!({
        "type":"object", "properties":{
            "agent_endpoints":answers_response_schema_json()["properties"]["agent_endpoints"].clone(),
            "capability_requirements":super::super::generation_requirements::schema()
        }
    }));
    let mut deferred = BTreeMap::new();
    let generator = repair::BatchGenerator {
        llm,
        config,
        staged: &staged,
        common_context: &common_context,
        schema: &schema,
        initial_errors: &errors,
        defer_unavailable: super::super::defers_unsupported_operations(prompt),
    };
    for (batch_index, batch) in pending.chunks(MAX_BATCH_ITEMS).enumerate() {
        let batch_result = generator.complete(batch).map_err(|error| {
            if super::super::generation_requirements::is_requirement(&error) {
                return error;
            }
            format!(
                "Endpoint batch {} failed; the original design plan was preserved: {error}",
                batch_index + 1
            )
        })?;
        deferred.extend(batch_result.deferred);
        for endpoint in batch_result.items {
            let id = endpoint["id"]
                .as_str()
                .ok_or("Missing completed endpoint id")?;
            completed.insert(id.to_string(), endpoint);
        }
    }
    let mut result = staged;
    let items = inferred
        .iter()
        .filter(|endpoint| !deferred.contains_key(&endpoint.id))
        .map(|endpoint| {
            completed
                .remove(&endpoint.id)
                .ok_or_else(|| format!("Missing completed endpoint {}", endpoint.id))
        })
        .collect::<Result<Vec<_>, _>>()?;
    result["agent_endpoints"]["enabled"] = serde_json::json!(!items.is_empty());
    if let Some(ids) = result["agent_endpoints"]
        .get_mut("ids")
        .and_then(Value::as_array_mut)
    {
        ids.retain(|id| !id.as_str().is_some_and(|id| deferred.contains_key(id)));
    }
    result["agent_endpoints"]["items"] = Value::Array(items);
    if !deferred.is_empty() {
        result["agent_endpoints"]["infer_from_actions"] = serde_json::json!(false);
        result["deferred_operations"] = Value::Array(deferred.into_values().collect());
    }
    normalize_answers_json_for_validation(&mut result);
    if let Some(draft) = draft {
        validate_generated_answers_preserving_design(&result, draft)?;
    } else {
        validate_generated_answers_document(&result)?;
    }
    Ok(result)
}

fn validate_subset(staged: &Value, items: Vec<Value>) -> Result<Value, String> {
    let mut subset = staged.clone();
    subset["agent_endpoints"]["enabled"] = serde_json::json!(true);
    subset["agent_endpoints"]["items"] = Value::Array(items);
    normalize_answers_json_for_validation(&mut subset);
    let mut errors = answer_shape_validation_errors(&subset);
    errors.extend(generated_endpoint_errors(&subset));
    let selected = subset["agent_endpoints"]["items"]
        .as_array()
        .ok_or("Missing batch items")?;
    let mut candidate = staged.clone();
    candidate["agent_endpoints"]["enabled"] = serde_json::json!(true);
    // Keep the full endpoint namespace so views and query requirements can
    // reference contracts in later batches. Only this batch's contract quality
    // diagnostics are actionable; final assembly validates every contract.
    let all = candidate["agent_endpoints"]["items"]
        .as_array_mut()
        .ok_or("Missing full endpoint list")?;
    for replacement in selected {
        let target = all
            .iter_mut()
            .find(|endpoint| endpoint["id"] == replacement["id"])
            .ok_or("Batch endpoint is outside the reviewed model")?;
        *target = replacement.clone();
    }
    let model = crate::normalize_answers(candidate, NormalizeOptions)?;
    let report = crate::validate_model(&model, ValidateOptions);
    for diagnostic in report.diagnostics {
        let path = diagnostic.path.as_deref().unwrap_or_default();
        let selected_warning = selected
            .iter()
            .filter(|endpoint| {
                endpoint.get("operation_compile_error").is_none()
                    && endpoint.get("operation_json").is_none()
            })
            .any(|endpoint| {
                let id = endpoint["id"].as_str().unwrap_or_default();
                path == format!("agent_endpoints.{id}")
            });
        let selected_parse_warning = path
            .strip_prefix("agent_endpoints[")
            .and_then(|tail| tail.split_once(']'))
            .and_then(|(index, _)| index.parse::<usize>().ok())
            .and_then(|index| staged["agent_endpoints"]["items"].get(index))
            .is_some_and(|endpoint| {
                selected.iter().any(|item| {
                    item["id"] == endpoint["id"]
                        && item.get("operation_compile_error").is_none()
                        && item.get("operation_json").is_none()
                })
            });
        if diagnostic.severity == crate::DiagnosticSeverity::Error
            || (diagnostic.code.starts_with("sorla.agent_endpoint.") && selected_warning)
            || (diagnostic.code == "sorla.parse.warning" && selected_parse_warning)
        {
            errors.push(format!("{path}: {}", diagnostic.message));
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    Ok(subset)
}

fn decode_items(
    _staged: &Value,
    expected: &[&AgentEndpointDecl],
    content: &str,
) -> Result<Vec<Value>, String> {
    if content.len() > bounded_planner::MAX_RESPONSE_BYTES {
        return Err(
            "Endpoint response exceeded the byte budget; return only the requested small batch"
                .to_string(),
        );
    }
    let output: Value = serde_json::from_str(content)
        .map_err(|error| bounded_planner::response_error(content, &error))?;
    let endpoints = output
        .get("agent_endpoints")
        .ok_or("Missing agent_endpoints object")?;
    if endpoints["enabled"] != true {
        return Err("Endpoint completion must keep exports enabled".to_string());
    }
    let items = endpoints["items"]
        .as_array()
        .ok_or("Missing endpoint batch items")?;
    let expected_ids = expected
        .iter()
        .map(|endpoint| endpoint.id.as_str())
        .collect::<BTreeSet<_>>();
    let actual_ids = items
        .iter()
        .filter_map(|endpoint| endpoint["id"].as_str())
        .collect::<BTreeSet<_>>();
    if items.len() != expected.len() || actual_ids != expected_ids {
        return Err(format!(
            "Endpoint completion must retain every requested endpoint id exactly once; missing ids: {}; unexpected ids: {}",
            expected_ids
                .difference(&actual_ids)
                .copied()
                .collect::<Vec<_>>()
                .join(", "),
            actual_ids
                .difference(&expected_ids)
                .copied()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    for original in expected {
        let item = items
            .iter()
            .find(|item| item["id"].as_str() == Some(&original.id))
            .ok_or("Missing requested endpoint")?;
        let original_json = serde_json::to_value(original).map_err(|error| error.to_string())?;
        repair::preserve_authorization(&original_json, item)?;
        let backing = serde_json::to_value(&original.backing).map_err(|error| error.to_string())?;
        for (kind, references) in backing.as_object().ok_or("Invalid inferred backing")? {
            for reference in references
                .as_array()
                .ok_or("Invalid inferred backing references")?
            {
                if !item["backing"][kind]
                    .as_array()
                    .is_some_and(|values| values.contains(reference))
                {
                    return Err(format!(
                        "Endpoint {} must retain its original {kind} backing references",
                        original.id
                    ));
                }
            }
        }
    }
    Ok(items.clone())
}

#[cfg(test)]
fn decode_batch(
    staged: &Value,
    expected: &[&AgentEndpointDecl],
    content: &str,
) -> Result<Value, String> {
    validate_subset(staged, decode_items(staged, expected, content)?)
}

#[cfg(test)]
#[path = "endpoint_batches_tests.rs"]
mod tests;
