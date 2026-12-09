use super::*;
use serde_json::json;

fn session() -> PromptSessionState {
    serde_json::from_value(
        json!({"session_id":"saved-session","phase":"reviewing-domain-model",
        "llm":null,"business_prompt":"Check an item", "answers_so_far":[], "questions":[],
        "assumptions":[], "draft_model":{"summary":"Reviewed model","records":[
            {"name":"item","fields":[{"name":"id","type_name":"uuid"}]}],
            "actions":[{"name":"check_item"}]}}),
    )
    .unwrap()
}

#[test]
fn missing_execution_binding_returns_a_live_session_and_targeted_questions() {
    let original = session();
    let requirements = json!([{"endpoint_id":"check_item","category":"evaluation",
        "capability":"predicate_check","reason":"A configured evaluator is required."}]);
    let error = format!("sorla.execution_capabilities:{requirements}");
    let result = prompt_generation_error(original.clone(), error);
    assert_eq!(result["status"], "needs_input");
    assert_eq!(result["session"]["session_id"], original.session_id);
    assert_eq!(result["session"]["phase"], "asking-targeted-questions");
    assert_eq!(
        result["design_plan"],
        serde_json::to_value(original.draft_model).unwrap()
    );
    assert_eq!(result["questions"].as_array().unwrap().len(), 1);
    assert!(result["answers_json"].is_null());
    assert!(result["diagnostics"].as_array().unwrap().is_empty());
    assert_eq!(result["previous_design_preserved"], true);
}

#[test]
fn a_real_compiler_error_remains_an_error_with_the_original_plan() {
    let original = session();
    let result = prompt_generation_error(original.clone(), "Invalid output mapping".into());
    assert_eq!(result["status"], "error");
    assert_eq!(result["session"], serde_json::to_value(original).unwrap());
    assert_eq!(result["diagnostics"][0]["code"], "sorla.prompt.answers");
}

#[test]
fn deferred_native_only_operations_are_successful_with_visible_limitations() {
    let mut completed = session();
    completed.phase = greentic_sorla_lib::prompt::PromptPhase::Completed;
    let result = prompt_turn_json(Ok(greentic_sorla_lib::prompt::PromptTurnOutput {
        session: completed,
        assistant_message: "Unsupported pricing was deferred".into(),
        next_questions: vec![],
        design_plan: None,
        answers_document: Some(json!({"deferred_operations":[{
            "endpoint_id":"calculate_pricing","category":"pricing",
            "capability":"deterministic_pricing_flow",
            "reason":"A deterministic pricing evaluator is not installed."}]})),
    }));
    assert_eq!(result["status"], "valid");
    assert_eq!(result["questions"], json!([]));
    assert_eq!(result["diagnostics"][0]["severity"], "info");
    assert_eq!(result["diagnostics"][0]["code"], "sorla.operation.deferred");
    assert!(
        result["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("calculate_pricing")
    );
}
