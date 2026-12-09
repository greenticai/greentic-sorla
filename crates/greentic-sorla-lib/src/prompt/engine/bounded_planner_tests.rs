use super::*;
use crate::prompt::{DraftField, DraftRecord, LlmResponse};
use std::cell::RefCell;
use std::collections::VecDeque;

fn config() -> LlmCapabilityConfig {
    LlmCapabilityConfig {
        provider: "openai".into(),
        model: None,
        endpoint: None,
        capability_id: None,
        api_key: Some("test-credential-never-in-prompts".into()),
    }
}

fn large_draft() -> SorDesignDraft {
    SorDesignDraft {
        summary: "A large reviewed commercial model".into(),
        records: (0..63)
            .map(|record| DraftRecord {
                name: format!("record_{record}"),
                description: Some("Retain the reviewed record ownership and lifecycle.".repeat(4)),
                fields: (0..if record == 62 { 4 } else { 10 })
                    .map(|field| DraftField {
                        name: if field == 0 {
                            format!("record_{record}_id")
                        } else {
                            format!("field_{field}")
                        },
                        type_name: if field == 0 { "uuid" } else { "string" }.into(),
                        required: true,
                        sensitive: false,
                        default: None,
                        description: Some(
                            "Preserve the customer's original field semantics. ".repeat(4),
                        ),
                        rules: None,
                    })
                    .collect(),
            })
            .collect(),
        ..SorDesignDraft::default()
    }
}

fn response(patches: Vec<Value>) -> String {
    serde_json::json!({"assistant_message":"Reviewed.","assumptions":[],"questions":[],"patches":patches}).to_string()
}

fn patch(op: &str, path: &str, value: Value) -> Value {
    serde_json::json!({"op":op,"path":path,"value_json":value.to_string()})
}

struct QueueLlm {
    replies: RefCell<VecDeque<String>>,
    requests: RefCell<Vec<LlmRequest>>,
}

impl QueueLlm {
    fn new(replies: Vec<String>) -> Self {
        Self {
            replies: RefCell::new(replies.into()),
            requests: RefCell::new(Vec::new()),
        }
    }
}

impl LlmCapability for QueueLlm {
    fn complete(&self, request: LlmRequest) -> Result<LlmResponse, String> {
        assert!(request.system_prompt.contains("bounded planning step"));
        let Some(LlmResponseFormat::JsonSchema {
            name,
            schema,
            strict,
        }) = &request.response_format
        else {
            panic!("bounded planning must use structured output");
        };
        assert!(*strict);
        assert_eq!(name, "greentic_sorla_bounded_planning");
        assert!(schema["properties"]["draft"].is_null());
        assert!(schema["properties"]["patches"].is_object());
        assert!(
            !request
                .messages
                .iter()
                .any(|m| m.content.contains("test-credential-never-in-prompts"))
        );
        self.requests.borrow_mut().push(request);
        Ok(LlmResponse {
            content: self
                .replies
                .borrow_mut()
                .pop_front()
                .expect("fixture reply"),
            usage: None,
        })
    }
}

#[test]
fn supplied_large_plan_is_loaded_without_rewriting_or_losing_fields() {
    struct NoLlm;
    impl LlmCapability for NoLlm {
        fn complete(&self, _: LlmRequest) -> Result<LlmResponse, String> {
            panic!("a supplied plan must not be echoed by an LLM")
        }
    }
    let draft = large_draft();
    assert!(is_large(&draft));
    assert_eq!(
        draft.records.iter().map(|r| r.fields.len()).sum::<usize>(),
        624
    );
    let input = serde_json::to_string_pretty(&draft).unwrap();
    let engine = DefaultPromptAuthoringEngine::new(NoLlm);
    let session = engine
        .start_session(PromptSessionConfig {
            locale: None,
            schema_version: None,
            package_name_hint: None,
            package_version_hint: None,
            llm: config(),
        })
        .unwrap();
    let output = engine
        .next_turn(PromptTurnInput {
            session,
            user_message: input.clone(),
        })
        .unwrap();
    assert_eq!(output.session.phase, PromptPhase::ReviewingDomainModel);
    assert_eq!(output.design_plan, Some(draft.clone()));
    assert_eq!(output.session.draft_model, Some(draft));
    assert_eq!(
        output.session.business_prompt.as_deref(),
        Some(input.as_str())
    );
}

#[test]
fn supplied_plan_supports_type_alias_but_rejects_lossy_unknown_properties() {
    let mut input = serde_json::json!({"summary":"Reviewed model","actions":[],"records":[{
        "name":"customer","fields":[{"name":"id","type":"uuid"}]
    }]});
    assert_eq!(
        supplied_draft(&input.to_string()).unwrap().records[0].fields[0].type_name,
        "uuid"
    );
    input["required_custom_business_semantics"] = serde_json::json!({"do_not_drop":true});
    assert!(supplied_draft(&input.to_string()).is_none());
    assert!(supplied_draft(r#"{"records":[],"value":"business data"}"#).is_none());
}

#[test]
fn truncated_reply_is_retried_as_small_edits_and_retains_the_entire_plan() {
    let draft = large_draft();
    let input = serde_json::to_string_pretty(&draft).unwrap();
    let llm = QueueLlm::new(vec![
        r#"{"assistant_message":"unfinished"#.into(),
        response(vec![patch(
            "replace",
            "/records/62/fields/3/required",
            serde_json::json!(false),
        )]),
    ]);
    let output = refine(
        &llm,
        &config(),
        &input,
        &[],
        &draft,
        Some("Correct the last required flag"),
    )
    .unwrap();
    let mut expected = draft.clone();
    expected.records[62].fields[3].required = false;
    assert_eq!(output.draft, expected);
    let requests = llm.requests.borrow();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].messages[0].content,
        requests[1].messages[0].content
    );
    let context: Value = serde_json::from_str(&requests[0].messages[0].content).unwrap();
    assert!(context["business_context"].as_str().unwrap().len() < 1024);
    assert_eq!(
        context["reviewed_draft"]["records"]
            .as_array()
            .unwrap()
            .len(),
        63
    );
    assert!(
        requests[1].messages[1]
            .content
            .contains("incomplete/truncated JSON")
    );
    assert!(draft.records[62].fields[3].required);
}

#[test]
fn oversized_response_is_not_echoed_into_the_repair_prompt() {
    let draft = large_draft();
    let huge = "x".repeat(210_703);
    let llm = QueueLlm::new(vec![huge.clone(), response(vec![])]);
    assert_eq!(
        refine(&llm, &config(), "Review this model", &[], &draft, None)
            .unwrap()
            .draft,
        draft
    );
    let requests = llm.requests.borrow();
    assert!(requests[1].messages[1].content.contains("exceeds"));
    assert!(
        !requests[1]
            .messages
            .iter()
            .any(|m| m.content.contains(&huge))
    );
}

#[test]
fn destructive_or_unbounded_edits_are_rejected_atomically() {
    let draft = large_draft();
    let invalid = vec![
        patch("replace", "/records", serde_json::json!([])),
        patch(
            "replace",
            "/records/0",
            serde_json::json!({"name":"replacement"}),
        ),
        patch("replace", "/records/0/name", serde_json::json!("renamed")),
        patch("replace", "/records/0/fields", serde_json::json!([])),
        patch("remove", "/records/0/fields/0", Value::Null),
        patch(
            "add",
            "/records/-",
            serde_json::json!({"name":"record_0","fields":[]}),
        ),
        patch(
            "add",
            "/records/0/fields/-",
            serde_json::json!({"type_name":"string"}),
        ),
        patch("add", "/unsupported_semantics", serde_json::json!(true)),
        patch(
            "replace",
            "/summary",
            serde_json::json!("x".repeat(MAX_VALUE_BYTES + 1)),
        ),
    ];
    for bad in invalid {
        let content = response(vec![
            patch(
                "replace",
                "/records/0/fields/0/required",
                serde_json::json!(false),
            ),
            bad,
        ]);
        assert!(apply_response(&draft, &content).is_err());
        assert!(draft.records[0].fields[0].required);
        assert_eq!(draft.records.len(), 63);
    }
    assert!(
        apply_response(
            &draft,
            &response(vec![
                patch("replace", "/summary", serde_json::json!("small"));
                MAX_PATCHES + 1
            ])
        )
        .is_err()
    );
}

#[test]
fn failed_bounded_planner_leaves_session_state_unchanged() {
    let llm = QueueLlm::new(vec![
        r#"{"patches":["#.into(),
        r#"{"assistant_message":"unfinished"#.into(),
    ]);
    let mut session = PromptSessionState {
        session_id: "bounded-session".into(),
        phase: PromptPhase::GeneratingAnswers,
        llm: Some(config()),
        business_prompt: Some("Refine reviewed model".into()),
        answers_so_far: vec![],
        questions: vec![],
        assumptions: vec![],
        draft_model: Some(large_draft()),
        staged_answers: false,
        update_package: None,
    };
    let original = session.clone();
    let error = apply_planner_output_if_needed(&llm, &config(), &mut session, false).unwrap_err();
    assert!(
        error.contains("original design plan was preserved"),
        "{error}"
    );
    assert_eq!(session, original);
}

#[test]
fn invalid_large_draft_uses_targeted_planning_instead_of_full_answers_generation() {
    struct BoundedOnly;
    impl LlmCapability for BoundedOnly {
        fn complete(&self, request: LlmRequest) -> Result<LlmResponse, String> {
            assert!(request.system_prompt.contains("bounded planning step"));
            assert!(request.messages[1].content.contains("validation_errors"));
            Err("offline-bounded-planner-reached".into())
        }
    }
    let mut draft = large_draft();
    draft.records[0].fields[0].rules = Some(serde_json::json!({"min_length":10,"max_length":1}));
    let session = PromptSessionState {
        session_id: "bounded-generation".into(),
        phase: PromptPhase::GeneratingAnswers,
        llm: Some(config()),
        business_prompt: Some("Compile the reviewed model".into()),
        answers_so_far: vec![],
        questions: vec![],
        assumptions: vec![],
        draft_model: Some(draft),
        staged_answers: false,
        update_package: None,
    };
    assert!(
        DefaultPromptAuthoringEngine::new(BoundedOnly)
            .generate_answers(session)
            .unwrap_err()
            .contains("offline-bounded-planner-reached")
    );
}

#[test]
fn metric_aliases_are_canonicalized_without_changing_business_values() {
    for (alias, canonical) in [
        ("eq", "equals"),
        ("==", "equals"),
        ("ne", "not_equals"),
        ("!=", "not_equals"),
        (">=", "gte"),
        ("<=", "lte"),
        ("in", "in"),
        ("unknown_operator", "unknown_operator"),
    ] {
        let mut value = serde_json::json!({"metrics":{"items":[{"name":"metric","filters":[{"field":"status","operator":alias,"value":"eq"}]}]}});
        normalize_answers_json_for_validation(&mut value);
        assert_eq!(
            value["metrics"]["items"][0]["filters"][0]["operator"],
            canonical
        );
        assert_eq!(value["metrics"]["items"][0]["filters"][0]["value"], "eq");
    }
    let metric:DraftMetric=serde_json::from_value(serde_json::json!({"name":"metric","filters":[{"field":"status","operator":"eq","value":"active"}]})).unwrap();
    assert_eq!(
        metric_answer_value(&metric)["filters"][0]["operator"],
        "equals"
    );
}

#[test]
fn supplied_cpq_below_size_threshold_never_rewrites_the_whole_answers_document() {
    struct BoundedOnly;
    impl LlmCapability for BoundedOnly {
        fn complete(&self, request: LlmRequest) -> Result<LlmResponse, String> {
            assert!(request.system_prompt.contains("bounded planning step"));
            assert!(
                request.messages[1]
                    .content
                    .contains("unknown record `solution`")
            );
            Err("offline-bounded-cpq-repair-reached".into())
        }
    }
    let draft: SorDesignDraft =
        serde_json::from_str(include_str!("../fixtures/reviewed-cpq-v3-incomplete.json")).unwrap();
    assert_eq!(draft.records.len(), 10);
    assert!(!is_large(&draft));
    assert!(
        reviewed_answers_base(&draft)
            .unwrap_err()
            .contains("unknown record `solution`")
    );
    let mut session = DefaultPromptAuthoringEngine::new(BoundedOnly)
        .start_session(PromptSessionConfig {
            llm: config(),
            locale: None,
            schema_version: None,
            package_name_hint: None,
            package_version_hint: None,
        })
        .unwrap();
    session.draft_model = Some(draft.clone());
    session.business_prompt = Some(serde_json::to_string(&draft).unwrap());
    let error = DefaultPromptAuthoringEngine::new(BoundedOnly)
        .generate_answers(session)
        .unwrap_err();
    assert!(error.contains("offline-bounded-cpq-repair-reached"));
    assert!(error.contains("unknown record `solution`"));
}

#[test]
fn missing_event_record_is_added_incrementally_without_rewriting_existing_records() {
    let draft: SorDesignDraft = serde_json::from_value(serde_json::json!({
        "summary":"Customers and their draft solutions",
        "records":[{"name":"customer","fields":[{"name":"id","type_name":"uuid","required":true,"rules":{"unique":true}}]}],
        "events":[{"name":"solution_created","record":"solution"}]
    })).unwrap();
    let llm = QueueLlm::new(vec![response(vec![patch(
        "add",
        "/records/-",
        serde_json::json!({
            "name":"solution","fields":[{"name":"id","type_name":"uuid","required":true,"rules":{"unique":true}}]
        }),
    )])]);
    let answers = generate_answers(
        &llm,
        &config(),
        "Store customers and draft solutions",
        &[],
        &draft,
    )
    .unwrap();
    validate_generated_answers_preserving_design(&answers, &draft).unwrap();
    assert_eq!(answers["records"]["items"].as_array().unwrap().len(), 2);
    assert_eq!(answers["events"]["items"][0]["record"], "solution");
    assert_eq!(llm.requests.borrow().len(), 1);
}

#[test]
fn no_progress_reports_original_schema_error_instead_of_rewriting_or_looping() {
    let draft: SorDesignDraft = serde_json::from_value(serde_json::json!({
        "summary":"Incomplete reviewed model",
        "records":[{"name":"customer","fields":[{"name":"id","type_name":"uuid"}]}],
        "events":[{"name":"solution_created","record":"solution"}]
    }))
    .unwrap();
    let llm = QueueLlm::new(vec![response(vec![])]);
    let error =
        generate_answers(&llm, &config(), "Keep the reviewed model", &[], &draft).unwrap_err();
    assert!(error.contains("no progress"));
    assert!(error.contains("unknown record `solution`"));
    assert_eq!(llm.requests.borrow().len(), 1);
}
