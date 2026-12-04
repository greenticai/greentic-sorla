use super::*;
use crate::prompt::LlmResponse;
use std::cell::RefCell;

fn fixture() -> Value {
    let mut value = super::super::tests::endpoint_contract_answers();
    normalize_answers_json_for_validation(&mut value);
    let template = value["agent_endpoints"]["items"][0].clone();
    value["agent_endpoints"]["items"] = Value::Array(
        (0..9)
            .map(|i| {
                let mut endpoint = template.clone();
                endpoint["id"] = serde_json::json!(format!("endpoint_{i}"));
                endpoint
            })
            .collect(),
    );
    if value["agent_endpoints"].get("ids").is_some() {
        value["agent_endpoints"]["ids"] = serde_json::json!([]);
    }
    // Keep a real cross-endpoint query requirement in the full namespace.
    value["operational_indexes"]["query_requirements"][0]["used_by"]["agent_endpoint"] =
        serde_json::json!("endpoint_8");
    validate_generated_answers_document(&value).unwrap();
    value
}

fn inferred(staged: &Value) -> Vec<AgentEndpointDecl> {
    let normalized = crate::normalize_answers(staged.clone(), NormalizeOptions).unwrap();
    greentic_sorla_lang::parser::parse_package(&normalized.source_yaml)
        .unwrap()
        .package
        .agent_endpoints
}

struct BatchLlm {
    good: BTreeMap<String, Value>,
    requests: RefCell<Vec<LlmRequest>>,
    truncate_first: bool,
    fail_id: Option<String>,
}

impl LlmCapability for BatchLlm {
    fn complete(&self, request: LlmRequest) -> Result<LlmResponse, String> {
        let Some(LlmResponseFormat::JsonSchema { name, .. }) = &request.response_format else {
            panic!("batch schema required")
        };
        assert_eq!(name, "greentic_sorla_endpoint_contract_batch");
        assert_eq!(request.messages.len(), 2);
        let body: Value = serde_json::from_str(&request.messages[1].content).unwrap();
        let ids = body["required_endpoint_ids"].as_array().unwrap();
        assert!(ids.len() <= MAX_BATCH_ITEMS);
        let is_first = self.requests.borrow().is_empty();
        if !is_first {
            assert_eq!(
                request.messages[0].content,
                self.requests.borrow()[0].messages[0].content
            );
        }
        self.requests.borrow_mut().push(request);
        if is_first && self.truncate_first {
            return Ok(LlmResponse {
                content: r#"{"agent_endpoints":{"items":["#.into(),
                usage: None,
            });
        }
        let items = ids
            .iter()
            .filter(|id| Some(id.as_str().unwrap()) != self.fail_id.as_deref())
            .map(|id| self.good[id.as_str().unwrap()].clone())
            .collect::<Vec<_>>();
        Ok(LlmResponse {content:serde_json::json!({"agent_endpoints":{"enabled":true,"items":items},"records":{"items":[]}}).to_string(),usage:None})
    }
}

fn mock(good: &Value, truncate_first: bool, fail_id: Option<&str>) -> BatchLlm {
    BatchLlm {
        good: good["agent_endpoints"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| (item["id"].as_str().unwrap().to_string(), item.clone()))
            .collect(),
        requests: RefCell::new(vec![]),
        truncate_first,
        fail_id: fail_id.map(str::to_string),
    }
}

fn config() -> LlmCapabilityConfig {
    LlmCapabilityConfig {
        provider: "openai".into(),
        model: None,
        api_key: None,
        endpoint: None,
        capability_id: None,
    }
}

#[test]
fn incomplete_contracts_are_batched_without_rewriting_valid_endpoints_or_records() {
    let good = fixture();
    let mut staged = good.clone();
    for item in staged["agent_endpoints"]["items"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .skip(3)
    {
        item["outputs"] = serde_json::json!([]);
        item["examples"] = serde_json::json!([]);
    }
    let expected = inferred(&staged);
    let llm = mock(&good, true, None);
    let result = complete(
        &llm,
        &config(),
        "Build reviewed business model",
        &[],
        staged,
        None,
        &expected,
    )
    .unwrap();
    validate_generated_answers_document(&result).unwrap();
    assert_eq!(result["records"], good["records"]);
    assert_eq!(result["actions"], good["actions"]);
    assert_eq!(
        result["agent_endpoints"]["items"],
        good["agent_endpoints"]["items"]
    );
    let requests = llm.requests.borrow();
    assert_eq!(requests.len(), 3); // retry + batches of four and two
    let ids = requests
        .iter()
        .map(|r| serde_json::from_str::<Value>(&r.messages[1].content).unwrap())
        .flat_map(|v| v["required_endpoint_ids"].as_array().unwrap().clone())
        .collect::<Vec<_>>();
    assert!(
        !ids.iter()
            .any(|id| ["endpoint_0", "endpoint_1", "endpoint_2"].contains(&id.as_str().unwrap()))
    );
    assert!(
        requests[1].messages[1]
            .content
            .contains("incomplete/truncated JSON")
    );
}

#[test]
fn a_late_failed_batch_never_returns_a_partial_endpoint_set() {
    let good = fixture();
    let mut staged = good.clone();
    for item in staged["agent_endpoints"]["items"].as_array_mut().unwrap() {
        item["outputs"] = serde_json::json!([]);
        item["examples"] = serde_json::json!([]);
    }
    let before = staged.clone();
    let expected = inferred(&staged);
    let llm = mock(&good, false, Some("endpoint_5"));
    let error = complete(
        &llm,
        &config(),
        "Reviewed model",
        &[],
        staged.clone(),
        None,
        &expected,
    )
    .unwrap_err();
    assert!(error.contains("Endpoint batch 2 failed"), "{error}");
    assert!(error.contains("exactly once"), "{error}");
    assert_eq!(llm.requests.borrow().len(), 3);
    assert_eq!(staged, before);
}

#[test]
fn batch_cannot_redirect_original_backing_or_disable_exports() {
    let good = fixture();
    let expected = inferred(&good);
    let batch = vec![&expected[0]];
    let original = good["agent_endpoints"]["items"][0].clone();
    let mut redirected = original.clone();
    redirected["backing"] = serde_json::json!({});
    let response =
        serde_json::json!({"agent_endpoints":{"enabled":true,"items":[redirected]}}).to_string();
    assert!(
        decode_batch(&good, &batch, &response)
            .unwrap_err()
            .contains("backing references")
    );
    let disabled =
        serde_json::json!({"agent_endpoints":{"enabled":false,"items":[original.clone()]}})
            .to_string();
    assert!(
        decode_batch(&good, &batch, &disabled)
            .unwrap_err()
            .contains("exports enabled")
    );
    let duplicates =
        serde_json::json!({"agent_endpoints":{"enabled":true,"items":[original.clone(),original]}})
            .to_string();
    assert!(
        decode_batch(&good, &batch, &duplicates)
            .unwrap_err()
            .contains("exactly once")
    );
}

#[test]
fn context_preserves_business_descriptions_without_duplicating_the_full_plan() {
    let draft:SorDesignDraft=serde_json::from_value(serde_json::json!({
        "summary":"Reviewed commercial model","records":[{"name":"product","description":"Owned catalog", "fields":[
            {"name":"product_id","type_name":"uuid","description":"Stable public identifier"}
        ]}],"actions":[{"name":"publish_product","description":"Publish only an approved product version","risk":"high"}]
    })).unwrap();
    let raw = serde_json::to_string_pretty(&draft).unwrap();
    let staged = answers_from_draft(&draft);
    let context = context(&raw, &[], &staged, Some(&draft));
    assert!(context["business_prompt"].as_str().unwrap().len() < 1024);
    assert_eq!(
        context["design_intent"]["actions"][0]["description"],
        "Publish only an approved product version"
    );
    assert_eq!(context["design_intent"]["actions"][0]["risk"], "high");
    assert_eq!(
        context["design_intent"]["records"][0]["description"],
        "Owned catalog"
    );
    assert!(
        context["design_intent"]["records"][0]
            .get("fields")
            .is_none()
    );
    assert_eq!(
        context["reviewed_answers"]["records"]["items"][0]["fields"][0]["description"],
        "Stable public identifier"
    );
}

#[test]
fn empty_role_restrictions_are_rejected_without_silently_removing_them() {
    let good = fixture();
    let mut endpoint = good["agent_endpoints"]["items"][0].clone();
    endpoint["authorization"]["roles"] = serde_json::json!({"any_of":[],"all_of":[]});
    let before = endpoint.clone();
    let error = validate_subset(&good, vec![endpoint.clone()]).unwrap_err();
    assert!(
        error.contains("declare at least one `any_of` or `all_of` role"),
        "{error}"
    );
    assert_eq!(endpoint, before);

    // A model may explicitly represent absence of a restriction as null.
    endpoint["authorization"]["roles"] = Value::Null;
    validate_subset(&good, vec![endpoint.clone()]).unwrap();

    // A fabricated role is not a valid repair either.
    endpoint["authorization"]["roles"] =
        serde_json::json!({"any_of":["undeclared_role"],"all_of":[]});
    assert!(validate_subset(&good, vec![endpoint]).is_err());
}

#[test]
fn structured_role_schema_accepts_constraints_and_rejects_empty_objects() {
    let schema = openai_strict_json_schema(answers_response_schema_json());
    let roles = schema.pointer("/properties/agent_endpoints/properties/items/items/properties/authorization/properties/roles").unwrap();
    let validator = jsonschema::validator_for(roles).unwrap();
    for value in [
        Value::Null,
        serde_json::json!({"any_of":["reviewer"],"all_of":[]}),
        serde_json::json!({"any_of":[],"all_of":["reviewer"]}),
        serde_json::json!({"any_of":["reviewer"],"all_of":["operator"]}),
    ] {
        assert!(
            validator.is_valid(&value),
            "valid role constraint rejected: {value}"
        );
    }
    for value in [
        serde_json::json!({}),
        serde_json::json!({"any_of":[],"all_of":[]}),
        serde_json::json!({"any_of":null,"all_of":[]}),
        serde_json::json!({"any_of":[42],"all_of":[]}),
    ] {
        assert!(
            !validator.is_valid(&value),
            "invalid role constraint accepted: {value}"
        );
    }
}
