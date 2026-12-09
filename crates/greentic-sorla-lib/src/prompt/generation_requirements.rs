//! Structured generation outcomes for capabilities that need an explicit binding.
use super::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

const PREFIX: &str = "sorla.execution_capabilities:";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExecutionRequirement {
    pub endpoint_id: String,
    pub category: String,
    pub capability: String,
    pub reason: String,
}

pub(crate) fn schema() -> Value {
    serde_json::json!({"type":"array","items":{"type":"object","properties":{
        "endpoint_id":{"type":"string","minLength":1,"maxLength":128},
        "category":{"type":"string","minLength":1,"maxLength":128},
        "capability":{"type":"string","minLength":1,"maxLength":128},
        "reason":{"type":"string","minLength":1,"maxLength":1000}
    }}})
}

fn valid(requirements: &[ExecutionRequirement]) -> bool {
    !requirements.is_empty()
        && requirements.len() <= 4
        && requirements.iter().all(|r| {
            [&r.endpoint_id, &r.category, &r.capability]
                .iter()
                .all(|s| {
                    !s.is_empty()
                        && s.len() <= 128
                        && s.chars()
                            .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
                })
                && !r.reason.trim().is_empty()
                && r.reason.chars().count() <= 1000
        })
}

/// A gap must account for a requested operation, never introduce an unrelated
/// endpoint or silently omit another member of the batch.
pub(crate) fn from_response(
    output: &Value,
    expected: &BTreeSet<&str>,
) -> Result<Option<String>, String> {
    let Some(raw) = output.get("capability_requirements") else {
        return Ok(None);
    };
    let requirements: Vec<ExecutionRequirement> = serde_json::from_value(raw.clone())
        .map_err(|e| format!("Invalid capability requirements: {e}"))?;
    if requirements.is_empty() {
        return Ok(None);
    }
    if !valid(&requirements) {
        return Err(
            "Capability requirements must be bounded, nonempty identifiers and explanations".into(),
        );
    }
    let mut accounted = BTreeSet::new();
    for requirement in &requirements {
        if !expected.contains(requirement.endpoint_id.as_str())
            || !accounted.insert(requirement.endpoint_id.as_str())
        {
            return Err(
                "Capability requirements must name requested endpoints exactly once".into(),
            );
        }
    }
    let items = output
        .pointer("/agent_endpoints/items")
        .and_then(Value::as_array)
        .ok_or("A capability response must include the remaining endpoint items")?;
    for item in items {
        let id = item["id"].as_str().ok_or("Missing remaining endpoint id")?;
        if !expected.contains(id) || !accounted.insert(id) {
            return Err("Endpoint items and capability requirements must not overlap or introduce extra ids".into());
        }
    }
    if &accounted != expected {
        return Err(
            "Account for every requested endpoint with a contract or capability requirement".into(),
        );
    }
    Ok(Some(format!(
        "{PREFIX}{}",
        serde_json::to_string(&requirements).map_err(|e| e.to_string())?
    )))
}

fn parse(error: &str) -> Option<Vec<ExecutionRequirement>> {
    let raw = error.strip_prefix(PREFIX)?;
    if raw.len() > 32768 {
        return None;
    }
    let requirements = serde_json::from_str::<Vec<ExecutionRequirement>>(raw).ok()?;
    valid(&requirements).then_some(requirements)
}

pub(crate) fn is_requirement(error: &str) -> bool {
    parse(error).is_some()
}

/// Preserve the reviewed plan and turn a typed missing-capability outcome into
/// the same targeted-question state used by ordinary prompt authoring.
pub fn generation_clarification(
    mut session: PromptSessionState,
    error: &str,
) -> Option<PromptTurnOutput> {
    let requirements = parse(error)?;
    session.phase = PromptPhase::AskingTargetedQuestions;
    session.staged_answers = false;
    let mut questions = requirements.into_iter().map(|requirement| PromptQuestion {
        id: format!("execution-capability.{}.{}.{}",requirement.endpoint_id,requirement.category,requirement.capability),
        text: format!("Which installed capability binding should implement `{}` for `{}`?",requirement.capability,requirement.endpoint_id),
        help: Some(format!("{} Required category: {}. Provide a supported component or backing-flow binding. The operation and reviewed design are preserved until executable backing is available.",requirement.reason,requirement.category)),
        answer_kind: PromptAnswerKind::FreeText,
        required: true,
        risk: PromptQuestionRisk::High,
        depends_on: Vec::new(),
    }).collect::<Vec<_>>();
    // A previously supplied binding has not yet produced a validated contract.
    // Keep its answer for context, but ask for a corrected binding rather than
    // hiding this newly required question behind the old answer's id.
    let answered = session
        .answers_so_far
        .iter()
        .map(|a| a.question_id.as_str())
        .collect::<BTreeSet<_>>();
    for question in &mut questions {
        let base = question.id.clone();
        let mut revision = 0;
        while answered.contains(question.id.as_str()) {
            revision += 1;
            question.id = format!("{base}.retry-{revision}");
        }
    }
    for question in questions {
        if let Some(existing) = session
            .questions
            .iter_mut()
            .find(|old| old.id == question.id)
        {
            *existing = question;
        } else {
            session.questions.push(question);
        }
    }
    let next_questions = session
        .questions
        .iter()
        .filter(|question| !answered.contains(question.id.as_str()))
        .cloned()
        .collect();
    Some(PromptTurnOutput {
        design_plan: session.draft_model.clone(),
        next_questions,
        session,
        assistant_message: "The reviewed design is preserved. These operations need supported execution capability bindings before answers can be generated.".into(),
        answers_document: None,
    })
}

/// Obsolete binding prompts must not block an explicitly native-only session.
/// Ordinary clarification questions remain required.
pub fn clear_obsolete_capability_questions(session: &mut PromptSessionState) {
    if super::defers_unsupported_operations(session.business_prompt.as_deref().unwrap_or_default())
    {
        session
            .questions
            .retain(|question| !question.id.starts_with("execution-capability."));
    }
}

/// Limitations are informational, preserved for the UI without claiming that
/// the excluded operations have executable implementations.
pub fn deferred_operation_diagnostics(answers: &Value) -> Value {
    Value::Array(answers["deferred_operations"].as_array().into_iter().flatten().map(|item| {
        serde_json::json!({"severity":"info", "code":"sorla.operation.deferred",
            "path":format!("agent_endpoints.{}", item["endpoint_id"].as_str().unwrap_or_default()),
            "message":format!("Deferred `{}` from executable exports under the native-only scope: {}",
                item["endpoint_id"].as_str().unwrap_or_default(), item["reason"].as_str().unwrap_or_default()),
            "suggestion":"The reviewed operation and data model are retained as future work. No capability binding is required for this build."})
    }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn session() -> PromptSessionState {
        serde_json::from_value(json!({
            "session_id":"reviewed-session","phase":"reviewing-domain-model",
            "business_prompt":"Manage inventory and check policies", "llm":null,
            "answers_so_far":[],"questions":[],"assumptions":[],
            "draft_model":{"summary":"Reviewed inventory", "records":[
                {"name":"item","fields":[{"name":"id","type_name":"uuid","required":true}]}],
                "actions":[{"name":"check_item","description":"Evaluate the supplied policy"}]}
        }))
        .unwrap()
    }

    fn response() -> Value {
        json!({"agent_endpoints":{"enabled":true,"items":[]},"capability_requirements":[{
            "endpoint_id":"check_item","category":"evaluation","capability":"predicate_check",
            "reason":"This operation requires a configured policy evaluator."}]})
    }

    #[test]
    fn capability_requirement_becomes_a_targeted_question_with_the_entire_plan_preserved() {
        let original = session();
        let error = from_response(&response(), &BTreeSet::from(["check_item"]))
            .unwrap()
            .unwrap();
        let output = generation_clarification(original.clone(), &error).unwrap();
        assert_eq!(output.session.session_id, original.session_id);
        assert_eq!(output.session.draft_model, original.draft_model);
        assert_eq!(output.session.business_prompt, original.business_prompt);
        assert_eq!(output.session.answers_so_far, original.answers_so_far);
        assert_eq!(output.session.phase, PromptPhase::AskingTargetedQuestions);
        assert!(output.answers_document.is_none());
        assert_eq!(output.next_questions.len(), 1);
        assert!(output.next_questions[0].required);
        assert!(output.next_questions[0].text.contains("predicate_check"));
    }

    #[test]
    fn gaps_cannot_omit_duplicate_or_redirect_requested_operations() {
        let mut value = response();
        assert!(from_response(&value, &BTreeSet::from(["check_item", "other_item"])).is_err());
        assert!(from_response(&value, &BTreeSet::from(["foreign_item"])).is_err());
        value["agent_endpoints"]["items"] = json!([{"id":"check_item"}]);
        assert!(from_response(&value, &BTreeSet::from(["check_item"])).is_err());
        value["agent_endpoints"]["items"] = json!([]);
        let duplicate = value["capability_requirements"][0].clone();
        value["capability_requirements"]
            .as_array_mut()
            .unwrap()
            .push(duplicate);
        assert!(from_response(&value, &BTreeSet::from(["check_item"])).is_err());
    }

    #[test]
    fn ordinary_compiler_failures_do_not_become_capability_questions() {
        assert!(
            generation_clarification(
                session(),
                "unsupported native operation; invalid return mapping"
            )
            .is_none()
        );
        assert!(generation_clarification(session(), "sorla.execution_capabilities:[]").is_none());
        assert!(
            generation_clarification(session(), "sorla.execution_capabilities:{invalid}").is_none()
        );
    }

    #[test]
    fn an_unusable_previous_binding_does_not_hide_the_new_question() {
        let error = from_response(&response(), &BTreeSet::from(["check_item"]))
            .unwrap()
            .unwrap();
        let mut previous = generation_clarification(session(), &error).unwrap().session;
        let old_id = previous.questions[0].id.clone();
        previous.answers_so_far.push(PromptAnswer {
            question_id: old_id.clone(),
            value: PromptAnswerValue::FreeText("previous binding".into()),
        });
        let output = generation_clarification(previous.clone(), &error).unwrap();
        assert_ne!(output.next_questions[0].id, old_id);
        assert_eq!(output.session.answers_so_far, previous.answers_so_far);
    }
    #[test]
    fn capability_questions_keep_existing_unanswered_business_questions() {
        let mut original = session();
        let question = PromptQuestion {
            id: "ownership".into(),
            text: "Who owns each item?".into(),
            help: None,
            answer_kind: PromptAnswerKind::FreeText,
            required: true,
            risk: PromptQuestionRisk::High,
            depends_on: vec![],
        };
        original.questions.push(question.clone());
        let error = from_response(&response(), &BTreeSet::from(["check_item"]))
            .unwrap()
            .unwrap();
        let result = generation_clarification(original, &error).unwrap();
        assert!(result.next_questions.contains(&question));
        assert_eq!(result.next_questions.len(), 2);
    }
}
