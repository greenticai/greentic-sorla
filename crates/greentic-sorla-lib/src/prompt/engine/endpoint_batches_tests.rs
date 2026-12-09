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
    invalid_first_id: Option<String>,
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
            .map(|id| {
                let mut item = self.good[id.as_str().unwrap()].clone();
                if is_first && self.invalid_first_id.as_deref() == id.as_str() {
                    item["examples"] = serde_json::json!([]);
                }
                item
            })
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
        invalid_first_id: None,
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
    let retry: Value = serde_json::from_str(&requests[1].messages[1].content).unwrap();
    assert_eq!(
        retry["previous_response"],
        r#"{"agent_endpoints":{"items":["#
    );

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
    assert_eq!(llm.requests.borrow().len(), 1 + MAX_BATCH_ATTEMPTS);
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

#[test]
fn repair_requests_only_the_rejected_endpoint_and_keeps_accepted_contracts() {
    let good = fixture();
    let mut staged = good.clone();
    for item in staged["agent_endpoints"]["items"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .take(4)
    {
        item["examples"] = serde_json::json!([]);
    }
    let expected = inferred(&staged);
    let mut llm = mock(&good, false, None);
    llm.invalid_first_id = Some("endpoint_1".into());
    let result = complete(
        &llm,
        &config(),
        "Reviewed model",
        &[],
        staged,
        None,
        &expected,
    )
    .unwrap();
    assert_eq!(
        result["agent_endpoints"]["items"],
        good["agent_endpoints"]["items"]
    );
    let requests = llm.requests.borrow();
    assert_eq!(requests.len(), 2);
    let retry: Value = serde_json::from_str(&requests[1].messages[1].content).unwrap();
    assert_eq!(
        retry["required_endpoint_ids"],
        serde_json::json!(["endpoint_1"])
    );
    assert_eq!(
        retry["previous_candidates"]["endpoint_1"]["outputs"],
        good["agent_endpoints"]["items"][1]["outputs"]
    );
}

#[test]
fn a_validation_contract_cannot_be_repaired_into_a_lookup() {
    let before = serde_json::json!({"inputs":[{"name":"value","type":"string"}],
        "outputs":[{"name":"valid","type":"boolean"},{"name":"messages","type":"array"}],
        "execution":{"capability":"rule_evaluator"}});
    let lookup = serde_json::json!({"inputs":[{"name":"record_id","type":"uuid"}],
        "outputs":[{"name":"id","type":"uuid"}],"execution":{"kind":"record_query"}});
    assert!(repair::preserve_interface(&before, &lookup).is_err());
    let mut disguised = before.clone();
    disguised["execution"] = lookup["execution"].clone();
    assert!(
        repair::preserve_interface(&before, &disguised)
            .unwrap_err()
            .contains("capability")
    );
}

#[test]
fn completion_cannot_remove_existing_authorization() {
    let before = serde_json::json!({"authorization":{"roles":{"all_of":["reviewer"]},"policies":["tenant_scope"]}});
    let unrestricted = serde_json::json!({"authorization":{"roles":null,"policies":[]}});
    assert!(repair::preserve_authorization(&before, &unrestricted).is_err());
    repair::preserve_authorization(&before, &before).unwrap();
}

#[test]
fn a_small_plan_uses_the_same_capability_question_path_as_a_large_batch() {
    struct MissingEvaluator;
    impl LlmCapability for MissingEvaluator {
        fn complete(&self, request: LlmRequest) -> Result<LlmResponse, String> {
            let batch: Value = serde_json::from_str(&request.messages[1].content).unwrap();
            let requirements=batch["required_endpoint_ids"].as_array().unwrap().iter().map(|id|
                serde_json::json!({"endpoint_id":id,"category":"evaluation","capability":"policy_evaluator",
                    "reason":"This operation requires a configured evaluator."})
            ).collect::<Vec<_>>();
            Ok(LlmResponse {
                content: serde_json::json!({"agent_endpoints":{"enabled":true,"items":[]},
                "capability_requirements":requirements})
                .to_string(),
                usage: None,
            })
        }
    }
    let engine = DefaultPromptAuthoringEngine::new(MissingEvaluator);
    let mut session = engine
        .start_session(PromptSessionConfig {
            locale: None,
            schema_version: None,
            package_name_hint: None,
            package_version_hint: None,
            llm: config(),
        })
        .unwrap();
    session.business_prompt = Some("Inspect an item against a policy".into());
    session.draft_model=Some(serde_json::from_value(serde_json::json!({"summary":"Inspect inventory",
        "records":[{"name":"item","fields":[{"name":"id","type_name":"uuid","required":true}]}],
        "actions":[{"name":"inspect_item","description":"Evaluate a policy for the supplied item."}]})).unwrap());
    let error = engine.generate_answers(session.clone()).unwrap_err();
    let result = super::super::super::generation_requirements::generation_clarification(
        session.clone(),
        &error,
    )
    .unwrap();
    assert_eq!(result.session.draft_model, session.draft_model);
    assert_eq!(result.session.phase, PromptPhase::AskingTargetedQuestions);
    assert!(result.answers_document.is_none());
    assert!(!result.next_questions.is_empty());
    for phase in [
        PromptPhase::ReviewingDomainModel,
        PromptPhase::AskingQuestions,
    ] {
        let mut continued = session.clone();
        continued.phase = phase;
        let result = engine
            .next_turn(PromptTurnInput {
                session: continued,
                user_message: "generate answers".into(),
            })
            .unwrap();
        assert_eq!(result.session.phase, PromptPhase::AskingTargetedQuestions);
        assert_eq!(result.session.draft_model, session.draft_model);
        assert!(result.answers_document.is_none());
        assert!(!result.next_questions.is_empty());
    }
}

#[test]
fn batch_context_keeps_security_and_namespace_without_unrelated_execution_payloads() {
    let staged = fixture();
    let before = staged.clone();
    let context = context("Reviewed plan", &[], &staged, None);
    assert_eq!(context["reviewed_answers"]["records"], staged["records"]);
    assert_eq!(context["reviewed_answers"]["actions"], staged["actions"]);
    let catalog = context["reviewed_answers"]["agent_endpoints"]["items"]
        .as_array()
        .unwrap();
    assert_eq!(catalog.len(), 9);
    for (summary, original) in catalog
        .iter()
        .zip(staged["agent_endpoints"]["items"].as_array().unwrap())
    {
        for key in ["id", "backing", "authorization"] {
            assert_eq!(summary[key], original[key]);
        }
        assert!(summary.get("execution").is_none());
        assert!(summary.get("examples").is_none());
    }
    assert_eq!(staged, before);
}

#[test]
fn repair_cannot_weaken_field_types_required_inputs_or_sensitive_markers() {
    let original = serde_json::json!({"inputs":[{"name":"proof","type":"string","required":true,"sensitive":true}],
        "outputs":[{"name":"valid","type":"boolean"}]});
    for pointer in [
        "/outputs/0/type",
        "/inputs/0/required",
        "/inputs/0/sensitive",
    ] {
        let mut weakened = original.clone();
        *weakened.pointer_mut(pointer).unwrap() = if pointer.ends_with("type") {
            serde_json::json!("string")
        } else {
            serde_json::json!(false)
        };
        assert!(
            repair::preserve_interface(&original, &weakened).is_err(),
            "{pointer}"
        );
    }
    repair::preserve_interface(&original, &original).unwrap();
}

#[test]
fn a_repair_preserves_proven_nullability_without_depending_on_union_order() {
    let before = serde_json::json!({"inputs":[{"name":"value","type":"string"}],
        "execution":{"input_schema":{"properties":{"value":{"type":["string","null"]}}}}});
    let mut after = before.clone();
    after["execution"]["input_schema"]["properties"]["value"]["type"] =
        serde_json::json!(["null", "string"]);
    repair::preserve_interface(&before, &after).unwrap();
    after["execution"]["input_schema"]["properties"]["value"]["type"] = serde_json::json!("string");
    assert!(repair::preserve_interface(&before, &after).is_err());
}

#[test]
fn internal_schema_validation_completes_without_an_external_capability_question() {
    let mut good = fixture();
    let item = &mut good["agent_endpoints"]["items"][0];
    item.as_object_mut().unwrap().remove("operation");
    item["inputs"] = serde_json::json!([{"name":"value","type":"decimal","required":true}]);
    item["outputs"] =
        serde_json::json!([{"name":"valid","type":"boolean"},{"name":"errors","type":"array"}]);
    item["execution"] = serde_json::json!({"kind":"record_query","steps":[
        {"op":"validate_value","as":"checked","schema":{"type":"number","minimum":0,"multipleOf":0.5},"value":"$input.value"}
    ],"return":{"valid":"$steps.checked.valid","errors":"$steps.checked.errors"}});
    item["examples"] = serde_json::json!([{"name":"allowed","summary":"A valid typed value","input":{"value":1.5},"expected_output":{"valid":true,"errors":[]}}]);
    validate_generated_answers_document(&good).unwrap();
    let mut staged = good.clone();
    staged["agent_endpoints"]["items"][0]["outputs"] = serde_json::json!([]);
    staged["agent_endpoints"]["items"][0]["examples"] = serde_json::json!([]);
    let expected = inferred(&staged);
    let llm = mock(&good, false, None);
    let result = complete(
        &llm,
        &config(),
        "Validate typed attribute values internally",
        &[],
        staged,
        None,
        &expected,
    )
    .unwrap();
    assert_eq!(
        result["agent_endpoints"]["items"][0]["execution"],
        good["agent_endpoints"]["items"][0]["execution"]
    );
    assert_eq!(llm.requests.borrow().len(), 1);
    assert!(
        llm.requests.borrow()[0]
            .system_prompt
            .contains("record-driven JSON Schemas")
    );
}

struct NativeOnlyLlm {
    good: Value,
    deferred_id: Option<String>,
}
impl LlmCapability for NativeOnlyLlm {
    fn complete(&self, request: LlmRequest) -> Result<LlmResponse, String> {
        let batch: Value = serde_json::from_str(&request.messages[1].content).unwrap();
        let mut items = vec![];
        let mut gaps = vec![];
        for id in batch["required_endpoint_ids"].as_array().unwrap() {
            if self
                .deferred_id
                .as_deref()
                .is_none_or(|d| id.as_str() == Some(d))
            {
                gaps.push(serde_json::json!({"endpoint_id":id,"category":"pricing",
                    "capability":"deterministic_pricing_flow", "reason":"Native steps cannot evaluate the pricing policy or persist its multi-line results atomically."}));
            } else {
                items.push(
                    self.good["agent_endpoints"]["items"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|e| e["id"] == *id)
                        .unwrap()
                        .clone(),
                );
            }
        }
        Ok(LlmResponse {
            content: serde_json::json!({
                "agent_endpoints":{"enabled":true,"items":items},"capability_requirements":gaps
            })
            .to_string(),
            usage: None,
        })
    }
}

#[test]
fn native_only_mixed_batches_defer_only_unavailable_exports_and_keep_the_model() {
    let good = fixture();
    let llm = NativeOnlyLlm {
        good: good.clone(),
        deferred_id: Some("endpoint_1".into()),
    };
    let mut staged = good.clone();
    for item in staged["agent_endpoints"]["items"].as_array_mut().unwrap() {
        item["examples"] = serde_json::json!([]);
    }
    let result = complete(
        &llm,
        &config(),
        "Exclude unsupported operations from executable scope.",
        &[],
        staged.clone(),
        None,
        &inferred(&staged),
    )
    .unwrap();
    assert_eq!(result["records"], good["records"]);
    assert_eq!(result["actions"], good["actions"]);
    assert_eq!(result["policies"], good["policies"]);
    assert_eq!(
        result["deferred_operations"][0]["endpoint_id"],
        "endpoint_1"
    );
    assert_eq!(
        result["deferred_operations"][0]["reviewed_endpoint"]["id"],
        "endpoint_1"
    );
    let exported = result["agent_endpoints"]["items"].as_array().unwrap();
    assert_eq!(exported.len(), 8);
    assert!(!exported.iter().any(|e| e["id"] == "endpoint_1"));
    for endpoint in exported {
        assert_eq!(
            endpoint,
            good["agent_endpoints"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["id"] == endpoint["id"])
                .unwrap()
        );
    }
    validate_generated_answers_document(&result).unwrap();
}

#[test]
fn native_only_can_finish_with_records_when_all_exports_are_unavailable() {
    let draft: SorDesignDraft = serde_json::from_value(serde_json::json!({
        "summary":"Commercial pricing results", "records":[
            {"name":"pricing_calculation","fields":[{"name":"id","type_name":"uuid","required":true}]},
            {"name":"pricing_calculation_line","fields":[{"name":"id","type_name":"uuid","required":true}]}
        ], "actions":[{"name":"calculate_pricing","description":"Evaluate deterministic pricing rules and persist multi-line results atomically."}]
    })).unwrap();
    let llm = NativeOnlyLlm {
        good: Value::Null,
        deferred_id: None,
    };
    let engine = DefaultPromptAuthoringEngine::new(llm);
    let mut session = engine
        .start_session(PromptSessionConfig {
            locale: None,
            schema_version: None,
            package_name_hint: None,
            package_version_hint: None,
            llm: config(),
        })
        .unwrap();
    session.business_prompt = Some("Omit unsupported executable endpoints.".into());
    session.draft_model = Some(draft.clone());
    session.phase = PromptPhase::AskingTargetedQuestions;
    session.questions = vec![PromptQuestion {
        id: "execution-capability.calculate_pricing.pricing.deterministic_pricing_flow".into(),
        text: "Which installed capability binding should implement deterministic_pricing_flow?"
            .into(),
        help: None,
        answer_kind: PromptAnswerKind::FreeText,
        required: true,
        risk: PromptQuestionRisk::High,
        depends_on: vec![],
    }];
    let output = engine
        .next_turn(PromptTurnInput {
            session,
            user_message: "generate answers".into(),
        })
        .unwrap();
    assert_eq!(output.session.phase, PromptPhase::Completed);
    assert!(output.next_questions.is_empty());
    assert!(output.session.questions.is_empty());
    assert!(output.assistant_message.contains("deferred"));
    let result = output.answers_document.unwrap();
    assert_eq!(result["records"]["items"].as_array().unwrap().len(), 2);
    assert_eq!(result["actions"][0]["name"], "calculate_pricing");
    assert_eq!(result["agent_endpoints"]["enabled"], false);
    assert!(
        result["agent_endpoints"]["items"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
    assert_eq!(
        result["deferred_operations"][0]["endpoint_id"],
        "calculate_pricing"
    );
    validate_generated_answers_preserving_design(&result, &draft).unwrap();
    let diagnostics = super::super::super::deferred_operation_diagnostics(&result);
    assert_eq!(diagnostics[0]["severity"], "info");
    assert_eq!(diagnostics[0]["code"], "sorla.operation.deferred");
    let compiled = crate::normalize_answers(result.clone(), NormalizeOptions).unwrap();
    let package = greentic_sorla_lang::parser::parse_package(&compiled.source_yaml)
        .unwrap()
        .package;
    assert!(package.agent_endpoints.is_empty());
    assert_eq!(package.actions.len(), 1);
    assert_eq!(package.records.len(), 2);
    if let Ok(directory) = std::env::var("NATIVE_ONLY_REPLAY_OUTPUT") {
        let directory = std::path::Path::new(&directory);
        std::fs::create_dir_all(directory).unwrap();
        std::fs::write(
            directory.join("native-only-pricing-answers.json"),
            serde_json::to_vec_pretty(&result).unwrap(),
        )
        .unwrap();
        let normalized = crate::normalize_answers(result, NormalizeOptions).unwrap();
        std::fs::write(
            directory.join("native-only-pricing.sorla.yaml"),
            normalized.source_yaml,
        )
        .unwrap();
    }
}

#[test]
fn original_cpq_prompt_explicitly_excludes_unsupported_endpoints() {
    assert!(super::super::super::defers_unsupported_operations(
        include_str!("../fixtures/native-only-cpq-v3-prompt.md")
    ));
    assert!(!super::super::super::defers_unsupported_operations(
        include_str!("../fixtures/reviewed-cpq-v3-incomplete.json")
    ));
}

fn cpq_native_read_fixture() -> (Value, Value) {
    use serde_json::json;
    let draft: SorDesignDraft = serde_json::from_value(json!({
        "summary":"Native CPQ product and configuration reads",
        "records":[
            {"name":"product","fields":[{"name":"id","type_name":"uuid","required":true,"rules":{"unique":true}},{"name":"name","type_name":"string","required":true}]},
            {"name":"schema_attribute","fields":[{"name":"id","type_name":"uuid","required":true,"rules":{"unique":true}},{"name":"schema_id","type_name":"uuid","required":true},{"name":"display_order","type_name":"integer","required":true}]}
        ],
        "actions":[{"name":"get_product","risk":"low"},{"name":"get_applicable_configuration_questions","risk":"low"}]
    })).unwrap();
    let staged = reviewed_answers_base(&draft).unwrap();
    let mut good = staged.clone();
    good["agent_endpoints"]["enabled"] = serde_json::json!(true);
    let endpoints = inferred(&staged)
        .iter()
        .map(|e| serde_json::to_value(e).unwrap())
        .collect::<Vec<_>>();
    good["agent_endpoints"]["items"] = json!(endpoints);
    let uuid = "00000000-0000-4000-8000-000000000001";
    for e in good["agent_endpoints"]["items"].as_array_mut().unwrap() {
        e["side_effects"] = json!([]);
        if e["id"] == "get_product" {
            e["inputs"] = json!([{"name":"product_id","type":"uuid","required":true}]);
            e["outputs"] = json!([{"name":"product","type":"object"}]);
            e["execution"] = json!({"kind":"record_query","entity":"product","collection":"products",
                "steps":[{"op":"find_one","as":"found","entity":"product","collection":"products","filter":{"id":"$input.product_id"},"required":true}],
                "return":{"product":"$steps.found.data"}});
            e["examples"] = json!([{"name":"found","summary":"Product details","input":{"product_id":uuid},"expected_output":{"product":{"id":uuid,"name":"Example"}}}]);
        } else {
            e["inputs"] = json!([{"name":"schema_id","type":"uuid","required":true},{"name":"limit","type":"integer","required":true},{"name":"offset","type":"integer","required":true}]);
            e["outputs"] = json!([{"name":"items","type":"array"},{"name":"limit","type":"integer"},{"name":"offset","type":"integer"},{"name":"total","type":"integer"}]);
            e["execution"] = json!({"kind":"record_query","entity":"schema_attribute","collection":"schema_attributes",
                "steps":[{"op":"query","as":"page","entity":"schema_attribute","collection":"schema_attributes","filter":{"schema_id":"$input.schema_id"},"limit":"$input.limit","offset":"$input.offset"}],
                "return":{"items":"$steps.page.items","limit":"$steps.page.limit","offset":"$steps.page.offset","total":"$steps.page.total"}});
            e["examples"] = json!([{"name":"empty","summary":"No configured attributes","input":{"schema_id":uuid,"limit":10,"offset":0},"expected_output":{"items":[],"limit":10,"offset":0,"total":0}}]);
        }
    }
    normalize_answers_json_for_validation(&mut good);
    validate_generated_answers_document(&good).unwrap();
    (staged, good)
}

#[test]
fn rejected_cpq_candidate_types_can_be_corrected_to_the_same_native_result_shapes() {
    struct RepairTypes {
        good: Value,
        calls: std::cell::Cell<usize>,
    }
    impl LlmCapability for RepairTypes {
        fn complete(&self, _: LlmRequest) -> Result<LlmResponse, String> {
            let first = self.calls.get() == 0;
            self.calls.set(self.calls.get() + 1);
            let mut response = self.good.clone();
            if first {
                for e in response["agent_endpoints"]["items"].as_array_mut().unwrap() {
                    e["outputs"][0]["type"] = if e["id"] == "get_product" {
                        serde_json::json!("array")
                    } else {
                        serde_json::json!("object")
                    };
                    e["examples"] = serde_json::json!([]);
                }
            }
            Ok(LlmResponse {
                content: response.to_string(),
                usage: None,
            })
        }
    }
    let (staged, good) = cpq_native_read_fixture();
    let llm = RepairTypes {
        good: good.clone(),
        calls: std::cell::Cell::new(0),
    };
    let result = complete(
        &llm,
        &config(),
        "Native CPQ reads",
        &[],
        staged.clone(),
        None,
        &inferred(&staged),
    )
    .unwrap();
    assert_eq!(llm.calls.get(), 2);
    assert_eq!(
        result["agent_endpoints"]["items"],
        good["agent_endpoints"]["items"]
    );
    assert_eq!(result["records"], staged["records"]);
}

#[test]
fn object_type_aliases_are_equivalent_but_array_and_object_are_distinct() {
    let before = serde_json::json!({"outputs":[{"name":"product","type":"json"}]});
    let mut after = before.clone();
    after["outputs"][0]["type"] = serde_json::json!("object");
    repair::preserve_interface(&before, &after).unwrap();
    after["outputs"][0]["type"] = serde_json::json!("array");
    assert!(repair::preserve_interface(&before, &after).is_err());
}

#[test]
fn candidate_type_correction_cannot_erase_a_native_return_or_reviewed_output_type() {
    let (_, good) = cpq_native_read_fixture();
    let actual = good["agent_endpoints"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "get_applicable_configuration_questions")
        .unwrap()
        .clone();
    let mut rejected = actual.clone();
    rejected["outputs"][0]["type"] = serde_json::json!("object");
    let records = &good["records"]["items"];
    repair::preserve_failed_candidate(&rejected, &actual, records).unwrap();
    let mut echo = actual.clone();
    echo["execution"]["return"]["items"] = serde_json::json!("$input.items");
    assert!(repair::preserve_failed_candidate(&rejected, &echo, records).is_err());
    let mut constant = actual.clone();
    constant["execution"]["return"]["items"] = serde_json::json!([]);
    assert!(repair::preserve_failed_candidate(&rejected, &constant, records).is_err());
    assert!(
        repair::preserve_interface(&rejected, &actual).is_err(),
        "A reviewed interface is still immutable; only failed proposals get grounded type correction"
    );
}
