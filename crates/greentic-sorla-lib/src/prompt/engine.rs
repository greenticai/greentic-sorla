use super::endpoint_contract::{
    design_preservation_errors, generated_endpoint_errors, normalize_endpoint_payloads,
    preserve_validated_endpoints,
};
use super::{
    DraftAction, DraftApproval, DraftEvent, DraftField, DraftMetric, DraftMetricFilter,
    DraftPolicy, DraftProjection, DraftRecord, LlmCapability, LlmCapabilityConfig, LlmMessage,
    LlmRequest, LlmResponseFormat, LlmRole, PromptAnswer, PromptAnswerKind, PromptAnswerValue,
    PromptAssumption, PromptAssumptionConfidence, PromptPhase, PromptQuestion, PromptQuestionRisk,
    PromptSessionConfig, PromptSessionState, PromptTurnInput, PromptTurnOutput, SorDesignDraft,
};
use crate::{NormalizeOptions, SorlaError, ValidateOptions};
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_PROMPT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

mod bounded_planner;
mod endpoint_batches;

pub trait PromptAuthoringEngine {
    fn start_session(&self, config: PromptSessionConfig) -> Result<PromptSessionState, SorlaError>;

    fn next_turn(&self, input: PromptTurnInput) -> Result<PromptTurnOutput, SorlaError>;

    fn generate_answers(
        &self,
        session: PromptSessionState,
    ) -> Result<serde_json::Value, SorlaError>;
}

pub struct DefaultPromptAuthoringEngine<Llm> {
    llm: Llm,
}

#[derive(Debug, Deserialize)]
struct PromptModelOutput {
    assistant_message: String,
    #[serde(default, deserialize_with = "deserialize_prompt_assumptions")]
    assumptions: Vec<PromptAssumption>,
    draft: SorDesignDraft,
    #[serde(default)]
    questions: Vec<PromptQuestion>,
}

fn deserialize_prompt_assumptions<'de, D>(
    deserializer: D,
) -> Result<Vec<PromptAssumption>, D::Error>
where
    D: Deserializer<'de>,
{
    let inputs = Vec::<Value>::deserialize(deserializer)?;
    Ok(inputs
        .into_iter()
        .enumerate()
        .map(|(index, input)| normalize_prompt_assumption(index, input))
        .collect())
}

fn normalize_prompt_assumption(index: usize, input: Value) -> PromptAssumption {
    let fallback_id = format!("llm-assumption-{}", index + 1);
    match input {
        Value::String(text) => PromptAssumption {
            id: fallback_id,
            text,
            confidence: PromptAssumptionConfidence::Medium,
        },
        Value::Object(object) => {
            let text = object
                .get("text")
                .or_else(|| object.get("assumption"))
                .or_else(|| object.get("description"))
                .or_else(|| object.get("summary"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| {
                    serde_json::to_string(&object).unwrap_or_else(|_| "Assumption".to_string())
                });
            let id = object
                .get("id")
                .or_else(|| object.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(ToString::to_string)
                .unwrap_or(fallback_id);
            let confidence = object
                .get("confidence")
                .or_else(|| object.get("certainty"))
                .or_else(|| object.get("risk"))
                .and_then(Value::as_str)
                .map(prompt_assumption_confidence)
                .unwrap_or(PromptAssumptionConfidence::Medium);
            PromptAssumption {
                id,
                text,
                confidence,
            }
        }
        other => PromptAssumption {
            id: fallback_id,
            text: other.to_string(),
            confidence: PromptAssumptionConfidence::Medium,
        },
    }
}

fn prompt_assumption_confidence(value: &str) -> PromptAssumptionConfidence {
    match value.trim().to_ascii_lowercase().as_str() {
        "low" => PromptAssumptionConfidence::Low,
        "high" => PromptAssumptionConfidence::High,
        _ => PromptAssumptionConfidence::Medium,
    }
}

impl<Llm> DefaultPromptAuthoringEngine<Llm>
where
    Llm: LlmCapability,
{
    pub fn new(llm: Llm) -> Self {
        Self { llm }
    }
}

impl<Llm> PromptAuthoringEngine for DefaultPromptAuthoringEngine<Llm>
where
    Llm: LlmCapability,
{
    fn start_session(&self, config: PromptSessionConfig) -> Result<PromptSessionState, SorlaError> {
        Ok(PromptSessionState {
            session_id: format!(
                "prompt-session-{}",
                NEXT_PROMPT_SESSION_ID.fetch_add(1, Ordering::Relaxed)
            ),
            phase: PromptPhase::AwaitingBusinessPrompt,
            llm: Some(config.llm),
            business_prompt: None,
            answers_so_far: Vec::new(),
            questions: Vec::new(),
            assumptions: Vec::new(),
            draft_model: None,
            staged_answers: false,
            update_package: None,
        })
    }

    fn next_turn(&self, input: PromptTurnInput) -> Result<PromptTurnOutput, SorlaError> {
        let mut session = input.session;
        let had_capability_questions = session
            .questions
            .iter()
            .any(|q| q.id.starts_with("execution-capability."));
        super::clear_obsolete_capability_questions(&mut session);
        if had_capability_questions
            && session.phase.is_question_phase()
            && next_questions_for_session(&session).is_empty()
        {
            session.phase = PromptPhase::GeneratingAnswers;
        }
        match session.phase {
            PromptPhase::AwaitingBusinessPrompt => {
                let business_prompt = input.user_message.trim().to_string();
                if business_prompt.is_empty() {
                    return Err("business prompt must not be empty".to_string());
                }

                // A supplied design is already the plan: asking the model to
                // echo it can exhaust its output budget before JSON is closed.
                if let Some(draft) = bounded_planner::supplied_draft(&business_prompt) {
                    session.business_prompt = Some(business_prompt);
                    session.draft_model = Some(draft.clone());
                    session.phase = PromptPhase::ReviewingDomainModel;
                    return Ok(PromptTurnOutput {
                        session,
                        assistant_message: "Loaded the supplied design plan for review."
                            .to_string(),
                        next_questions: Vec::new(),
                        design_plan: Some(draft),
                        answers_document: None,
                    });
                }

                let llm_config = session.llm.clone().unwrap_or_else(default_llm_config);
                let allow_fallback = llm_config.provider == "fake";
                let llm_response = self.llm.complete(LlmRequest {
                    provider: llm_config.provider.clone(),
                    model: llm_config.model.clone(),
                    api_key: llm_config.api_key.clone(),
                    endpoint: llm_config.endpoint.clone(),
                    system_prompt: prompt_authoring_system_prompt(&wizard_answers_schema_json()),
                    messages: vec![LlmMessage {
                        role: LlmRole::User,
                        content: business_prompt.clone(),
                    }],
                    response_format: Some(authoring_response_format()),
                })?;
                let model_output = match parse_model_output(&llm_response.content) {
                    Ok(output) => output,
                    Err(_) if allow_fallback => fallback_model_output(&business_prompt),
                    Err(error) => repair_model_output(
                        &self.llm,
                        &llm_config,
                        &business_prompt,
                        &llm_response.content,
                        &error,
                    )?,
                };

                session.business_prompt = Some(business_prompt.clone());
                session.assumptions = if model_output.assumptions.is_empty() {
                    assumptions_for_prompt(&business_prompt)
                } else {
                    model_output.assumptions
                };
                session.draft_model = Some(model_output.draft);
                session.questions = model_output.questions;
                if session.questions.is_empty() {
                    session.phase = PromptPhase::ReviewingDomainModel;
                } else {
                    session.phase = PromptPhase::AskingTargetedQuestions;
                }
                let next_questions = next_questions_for_session(&session);
                if next_questions.is_empty() && !session_has_substantial_draft(&session) {
                    apply_planner_output_if_needed(&self.llm, &llm_config, &mut session, true)?;
                }
                let next_questions = next_questions_for_session(&session);
                let design_plan = if next_questions.is_empty() {
                    session.phase = PromptPhase::ReviewingDomainModel;
                    session.draft_model.clone()
                } else {
                    session.phase = PromptPhase::AskingTargetedQuestions;
                    None
                };

                Ok(PromptTurnOutput {
                    session,
                    assistant_message: model_output.assistant_message,
                    next_questions,
                    design_plan,
                    answers_document: None,
                })
            }
            PromptPhase::AskingTargetedQuestions | PromptPhase::AskingQuestions => {
                if should_generate_now(&input.user_message) {
                    session.phase = PromptPhase::GeneratingAnswers;
                    return generate_prompt_turn(self, session);
                }

                let Some(question) = next_questions_for_session(&session).into_iter().next() else {
                    session.phase = PromptPhase::ReviewingDomainModel;
                    let design_plan = session.draft_model.clone();
                    return Ok(PromptTurnOutput {
                        session,
                        assistant_message: "Review the draft design plan.".to_string(),
                        next_questions: Vec::new(),
                        design_plan,
                        answers_document: None,
                    });
                };

                session.answers_so_far.push(PromptAnswer {
                    question_id: question.id.clone(),
                    value: parse_answer_value(&question.answer_kind, &input.user_message),
                });

                let business_prompt = session.business_prompt.clone().unwrap_or_default();
                if session.draft_model.is_none() {
                    session.draft_model =
                        Some(draft_for_prompt(&business_prompt, &session.answers_so_far));
                }
                let next_questions = next_questions_for_session(&session);
                if next_questions.is_empty() {
                    if session_has_substantial_draft(&session) {
                        session.phase = PromptPhase::ReviewingDomainModel;
                    } else {
                        let llm_config = session.llm.clone().unwrap_or_else(default_llm_config);
                        apply_planner_output_if_needed(
                            &self.llm,
                            &llm_config,
                            &mut session,
                            false,
                        )?;
                        if next_questions_for_session(&session).is_empty() {
                            session.phase = PromptPhase::ReviewingDomainModel;
                        }
                    }
                }
                let next_questions = next_questions_for_session(&session);

                Ok(PromptTurnOutput {
                    assistant_message: if session.phase.is_review_phase() {
                        "I have enough to propose a draft design plan.".to_string()
                    } else {
                        "Thanks. I adjusted the draft and have one more question.".to_string()
                    },
                    design_plan: if session.phase.is_review_phase() {
                        session.draft_model.clone()
                    } else {
                        None
                    },
                    next_questions,
                    answers_document: None,
                    session,
                })
            }
            PromptPhase::ReviewingDomainModel
            | PromptPhase::ReviewingExpandedPlan
            | PromptPhase::ReviewingDesignPlan
            | PromptPhase::ReadyToGenerateAnswers
            | PromptPhase::GeneratingAnswers => {
                session.phase = PromptPhase::GeneratingAnswers;
                generate_prompt_turn(self, session)
            }
            PromptPhase::Completed => Ok(PromptTurnOutput {
                session,
                assistant_message: "This prompt session is already complete.".to_string(),
                next_questions: Vec::new(),
                design_plan: None,
                answers_document: None,
            }),
            PromptPhase::ExtractingDomainModel | PromptPhase::CompilingExpandedPlan => {
                session.phase = PromptPhase::ReviewingDomainModel;
                Ok(PromptTurnOutput {
                    session,
                    assistant_message: "Review the draft design plan.".to_string(),
                    next_questions: Vec::new(),
                    design_plan: None,
                    answers_document: None,
                })
            }
        }
    }

    fn generate_answers(
        &self,
        session: PromptSessionState,
    ) -> Result<serde_json::Value, SorlaError> {
        let mut session = session;
        let business_prompt = session.business_prompt.clone().unwrap_or_default();
        let llm_config = session.llm.clone().unwrap_or_else(default_llm_config);
        let draft = match session.draft_model.clone() {
            Some(draft) if !draft.records.is_empty() => draft,
            other => bounded_planner::supplied_draft(&business_prompt)
                .or(other)
                .unwrap_or_else(|| draft_for_prompt(&business_prompt, &[])),
        };
        if session.staged_answers
            && let Ok(answers) = reviewed_answers_base(&draft)
        {
            if llm_config.provider == "fake" {
                validate_generated_answers_preserving_design(&answers, &draft)?;
                return Ok(answers);
            }
            return complete_staged_endpoint_contracts(
                &self.llm,
                &llm_config,
                &business_prompt,
                &session.answers_so_far,
                answers,
                Some(&draft),
            );
        }
        if llm_config.provider == "fake" {
            let answers = answers_from_draft(&draft);
            let mut answers = answers;
            normalize_answers_json_for_validation(&mut answers);
            validate_generated_answers_preserving_design(&answers, &draft)?;
            return Ok(answers);
        }
        // The draft is the plan the author already reviewed, and it was written
        // by the model in earlier turns. Turning it into answers needs no model:
        // rewriting the whole document from it costs one long call (minutes on
        // a reasoning model) and then repairs of the same size. Only when the
        // draft carries no records, or its deterministic answers do not
        // validate, is the model asked to write them.
        if let Some(answers) = staged_answers_if_available(&draft) {
            return complete_staged_endpoint_contracts(
                &self.llm,
                &llm_config,
                &business_prompt,
                &session.answers_so_far,
                answers,
                Some(&draft),
            );
        }

        if !draft.records.is_empty() {
            let generated = bounded_planner::generate_answers(
                &self.llm,
                &llm_config,
                &business_prompt,
                &session.answers_so_far,
                &draft,
            )?;
            validate_generated_answers_preserving_design(&generated, &draft)?;
            return Ok(generated);
        }

        match generate_answers_with_repair(
            &self.llm,
            &llm_config,
            &business_prompt,
            &session.answers_so_far,
            &draft,
        ) {
            Ok(answers) => Ok(answers),
            Err(validation_error) => {
                if !draft.records.is_empty() {
                    return Err(format!(
                        "operation compilation failed; the reviewed design was preserved: {validation_error}"
                    ));
                }
                // A repair is not authorization to replace the reviewed design.
                if validation_error.contains("schema_merge_regression") {
                    return Err(validation_error);
                }
                // The draft is the plan the author just reviewed, and the
                // staged path already turns it into answers deterministically.
                // Prefer that over another planner refresh: a model that
                // cannot honour the answers schema (an enum it invents, a
                // required field it drops) fails the same way on the second
                // pass, after several more minutes of calls.
                // A draft with no records carries no plan to fall back to.
                if let Some(answers) = staged_answers_if_available(&draft) {
                    return complete_staged_endpoint_contracts(
                        &self.llm,
                        &llm_config,
                        &business_prompt,
                        &session.answers_so_far,
                        answers,
                        Some(&draft),
                    );
                }
                apply_planner_output_if_needed(&self.llm, &llm_config, &mut session, false)?;
                let refreshed_draft = session
                    .draft_model
                    .clone()
                    .unwrap_or_else(|| draft_for_prompt(&business_prompt, &session.answers_so_far));
                // The refresh exists to give us a draft with records. A model
                // that just failed the answers schema three times is unlikely
                // to pass it on the next three, and every call here can take
                // minutes on a reasoning model, so the extension dispatch can
                // run out of time before the second round ends. Build the
                // answers from the refreshed draft before spending that round.
                if let Some(answers) = staged_answers_if_available(&refreshed_draft) {
                    return complete_staged_endpoint_contracts(
                        &self.llm,
                        &llm_config,
                        &business_prompt,
                        &session.answers_so_far,
                        answers,
                        Some(&refreshed_draft),
                    );
                }
                generate_answers_with_repair(
                    &self.llm,
                    &llm_config,
                    &business_prompt,
                    &session.answers_so_far,
                    &refreshed_draft,
                )
                .map_err(|redraft_error| {
                    format!(
                        "generated answers failed validation after LLM repair and draft refresh: {redraft_error}; before draft refresh: {validation_error}"
                    )
                })
            }
        }
    }
}

fn generate_prompt_turn(
    engine: &impl PromptAuthoringEngine,
    mut session: PromptSessionState,
) -> Result<PromptTurnOutput, SorlaError> {
    match engine.generate_answers(session.clone()) {
        Ok(answers) => {
            session.phase = PromptPhase::Completed;
            super::clear_obsolete_capability_questions(&mut session);
            let deferred = answers["deferred_operations"]
                .as_array()
                .map_or(0, Vec::len);
            let message = if deferred == 0 {
                "Generated answers.json.".to_string()
            } else {
                format!(
                    "Generated answers.json. {deferred} unsupported operation(s) were deferred from executable exports; their reviewed intent and limitations are preserved. No capability binding is required for them."
                )
            };
            Ok(PromptTurnOutput {
                session,
                assistant_message: message,
                next_questions: Vec::new(),
                design_plan: None,
                answers_document: Some(answers),
            })
        }
        Err(error) => {
            super::generation_requirements::generation_clarification(session, &error).ok_or(error)
        }
    }
}

fn record_operation_guidance() -> &'static str {
    r#"- Prefer operation_json for record operations. Its schema is: kind=create|get|query|update|transition, record=exact record name, collection=explicit collection, inputs=[{name,type,required,sensitive}], select=[existing field names], aliases=an optional output-name to source-field map, where={field: literal or $input.name}, values={field: literal or $input.name or $generated.uuid or $now}, related=[{name,record,collection,select,where}]. A related predicate uses $record.field to join to the required parent result. Read-only get/query may not contain mutation values. Get/update/transition require a unique key predicate using required inputs. Query inputs must include required integer limit and offset. Typed where predicates are AND equality only; direct optional input predicates are omitted when absent/null, and total is computed before pagination. For substring search or OR across code/name, use explicit native query plus calculate/filter/contains; do not disguise text search as equality or make optional filters required. Required non-null record fields must not depend directly on optional or nullable inputs. An explicitly intended fallback is {"default":["$input.name", fallback]} with a non-null value of the record field type. Generated UUIDs use $generated.uuid and timestamps use $now. Never invent business defaults or overwrite omitted updates with arbitrary constants. The compiler derives schemas and return mappings from actual record types; keep endpoint inputs/outputs consistent with the derived contract and supply matching examples. Never invent a success for unsupported pricing, reservation or provider behavior: custom operations require explicit supported native execution or precise capability diagnostics.
- execution_json is a JSON-encoded command object with kind=record_query|record_mutation, entity=exact record name, collection=explicit collection, steps=[native step objects], return={output_name:result expression}. Every step MUST use op for its operation and as for its unique result alias, never type/name/command or an object keyed by aliases. Native data ops are query, find_one, create, update_where, increment_where, delete_where, foreach. Query exposes $steps.alias.items (record data) and $steps.alias.records (stored wrappers); find_one exposes $steps.alias.data. Required outputs must all have explicit return entries. Exact example: {"kind":"record_query","entity":"asset","collection":"assets","steps":[{"op":"query","as":"page","entity":"asset","collection":"assets","where":{}},{"op":"calculate","as":"size","value":{"$calc":"count","args":["$steps.page.items"]}}],"return":{"assets":"$steps.page.items","count":"$steps.size.value"}}. foreach uses {"op":"foreach","as":"batch","items":"$input.items","do":[{"op":"create","entity":"asset","collection":"assets","input":"$item"}]}. All array paths use dot indices (items.0.id), not JavaScript brackets.
- For graph traversal and derived calculations use explicit execution_json with native named steps, not operation_json CRUD. Query actual typed records, then use traverse_graph (edges=$steps.query.items, start=$input.start_id, optional target=$input.end_id, from_field/to_field/id_field, direction=outgoing|incoming|both, max_depth<=64, max_nodes<=10000, max_edges<=100000, max_paths<=1000). Results contain nodes, edges, paths (nodes/edges/edge_ids/hops/cost), node_count, edge_count, path_count, truncated. Always declare and return boolean truncated. Without target it computes reachability; with target it enumerates bounded simple paths, avoiding cycles. Weighted paths sort by cost within the bounded result set; do not claim global weighted-shortest completeness when truncated.
- calculate steps take value as a JSON expression and expose $steps.alias.value. Expressions use {"$calc":"function","args":[...]}. Functions: add, subtract, multiply, divide, count, sum, avg, min, max, abs, floor, ceil, round, eq, ne, gt, gte, lt, lte, and, or, not, if, coalesce, map, filter, pluck, distinct, flatten, concat, contains, difference, any, all, get, sort, date_diff_seconds, to_json, join. References: $input.name, $steps.alias.path, $now; map/filter bind $item/$index and nested collection scopes expose $parent. get/pluck take dot field paths. sort takes array, field path (empty for scalars), asc|desc. date_diff_seconds subtracts two RFC3339 timestamps. to_json serializes computed objects/arrays; join takes string array and separator. Empty min/max/avg return null; handle missing data explicitly. Derive values from actual inputs/results, never placeholder success metrics. calculate and traverse_graph are read-only and valid inside record_query plans.
- Native validate_value evaluates a typed value against JSON Schema and returns valid (boolean), errors (array of path/schema_path/message), and truncated (boolean). Use execution_json with steps=[{"op":"validate_value","as":"checked","schema":{...},"value":"$input.value"}] and return={"valid":"$steps.checked.valid","errors":"$steps.checked.errors"}. Schemas may be literal objects, JSON-encoded strings, or references to a schema stored on a record read by a preceding find_one/query step. Schema keyword values can reference prior results. Encode type, enum, minimum/maximum, multipleOf for increments, pattern, items/minItems/maxItems/uniqueItems for multi-values, required and other JSON Schema constraints. Preserve supplied value types; never stringify numbers/booleans to pass validation. Use actual record field identities and explicit constraint mappings; never guess a dynamic definition's fields or omit constraints. Use record field rules for fixed validation, and validate_value for supplied or record-driven schemas before requesting an external evaluator. Arbitrary pricing and transactions still require supported backing."#
}

/// Keep the reviewed records/actions deterministic; ask the model only for
/// endpoint contracts when the inferred endpoints are incomplete. Never let a
/// fallback return the same warning-filled endpoints after a repair failure.
fn complete_staged_endpoint_contracts<Llm: LlmCapability>(
    llm: &Llm,
    config: &LlmCapabilityConfig,
    business_prompt: &str,
    follow_up_answers: &[PromptAnswer],
    staged: serde_json::Value,
    draft: Option<&SorDesignDraft>,
) -> Result<serde_json::Value, SorlaError> {
    let validate = |candidate: &Value| match draft {
        Some(draft) => validate_generated_answers_preserving_design(candidate, draft),
        None => validate_generated_answers_document(candidate),
    };
    if validate(&staged).is_ok() {
        return Ok(staged);
    }
    if validate(&staged).is_ok() {
        return Ok(staged);
    }
    let model = crate::normalize_answers(staged.clone(), NormalizeOptions)?;
    let package = greentic_sorla_lang::parser::parse_package(&model.source_yaml)?;
    endpoint_batches::complete(
        llm,
        config,
        business_prompt,
        follow_up_answers,
        staged,
        draft,
        &package.package.agent_endpoints,
    )
}

/// The deterministic answers for `draft`, or `None` when the draft carries no
/// records to build them from or the result does not validate.
fn staged_answers_if_available(draft: &SorDesignDraft) -> Option<serde_json::Value> {
    if draft.records.is_empty() {
        return None;
    }
    reviewed_answers_base(draft).ok()
}

/// Internal model stage: incomplete endpoint contracts must be completed before
/// returning from the public authoring boundary.
fn reviewed_answers_base(draft: &SorDesignDraft) -> Result<Value, SorlaError> {
    let mut answers = answers_from_draft(draft);
    normalize_answers_json_for_validation(&mut answers);
    let original = serde_json::to_value(draft).map_err(|e| e.to_string())?;
    let errors = design_preservation_errors(&answers, &original);
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    validate_answers_document(&answers)?;
    Ok(answers)
}

#[cfg(test)]
fn generate_staged_answers_from_draft(
    draft: &SorDesignDraft,
) -> Result<serde_json::Value, SorlaError> {
    let mut answers = answers_from_draft(draft);
    normalize_answers_json_for_validation(&mut answers);
    validate_generated_answers_preserving_design(&answers, draft)?;
    Ok(answers)
}

/// Repair attempts after the first answers fail validation. A model that
/// misses the answers schema twice rarely lands it on a third pass, and each
/// pass can take minutes on a reasoning model.
const MAX_ANSWER_REPAIRS: usize = 1;

fn generate_answers_with_repair<Llm>(
    llm: &Llm,
    llm_config: &LlmCapabilityConfig,
    business_prompt: &str,
    answers_so_far: &[PromptAnswer],
    draft: &SorDesignDraft,
) -> Result<serde_json::Value, SorlaError>
where
    Llm: LlmCapability,
{
    let generation_response = llm.complete(LlmRequest {
        provider: llm_config.provider.clone(),
        model: llm_config.model.clone(),
        api_key: llm_config.api_key.clone(),
        endpoint: llm_config.endpoint.clone(),
        system_prompt: answer_generation_system_prompt(&wizard_answers_schema_json()),
        messages: vec![LlmMessage {
            role: LlmRole::User,
            content: answer_generation_user_prompt(business_prompt, answers_so_far, draft),
        }],
        response_format: Some(answer_response_format()),
    })?;
    let mut answers = match parse_json_value_response(&generation_response.content) {
        Some(answers) => answers,
        None => serde_json::Value::String(generation_response.content),
    };
    normalize_answers_json_for_validation(&mut answers);
    let mut validation_error = match validate_generated_answers_preserving_design(&answers, draft) {
        Ok(()) => return Ok(answers),
        Err(error) => error,
    };

    if matches!(answers, serde_json::Value::String(_)) {
        validation_error = format!("answer JSON parse failed: {validation_error}");
    }

    for _ in 0..MAX_ANSWER_REPAIRS {
        let repair_response = llm.complete(LlmRequest {
            provider: llm_config.provider.clone(),
            model: llm_config.model.clone(),
            api_key: llm_config.api_key.clone(),
            endpoint: llm_config.endpoint.clone(),
            system_prompt: answer_repair_system_prompt(&wizard_answers_schema_json()),
            messages: vec![LlmMessage {
                role: LlmRole::User,
                content: answer_repair_user_prompt(
                    business_prompt,
                    answers_so_far,
                    draft,
                    &validation_error,
                ),
            }],
            response_format: Some(answer_response_format()),
        })?;
        let previous_answers = answers.clone();
        answers = parse_json_value_response(&repair_response.content).ok_or_else(|| {
            "prompt LLM returned repair output that was not valid JSON".to_string()
        })?;
        normalize_answers_json_for_validation(&mut answers);
        preserve_validated_endpoints(&previous_answers, &mut answers);
        match validate_generated_answers_preserving_design(&answers, draft) {
            Ok(()) => return Ok(answers),
            Err(error) => validation_error = error,
        }
    }

    Err(validation_error)
}

fn default_llm_config() -> LlmCapabilityConfig {
    LlmCapabilityConfig {
        provider: "fake".to_string(),
        model: None,
        api_key: None,
        endpoint: None,
        capability_id: None,
    }
}

fn authoring_response_format() -> LlmResponseFormat {
    LlmResponseFormat::JsonSchema {
        name: "greentic_sorla_prompt_authoring".to_string(),
        schema: openai_strict_json_schema(authoring_output_schema_json()),
        strict: true,
    }
}

fn answer_response_format() -> LlmResponseFormat {
    LlmResponseFormat::JsonSchema {
        name: "greentic_sorla_answers".to_string(),
        schema: openai_strict_json_schema(answers_response_schema_json()),
        strict: true,
    }
}

fn apply_planner_output_if_needed<Llm>(
    llm: &Llm,
    llm_config: &LlmCapabilityConfig,
    session: &mut PromptSessionState,
    allow_follow_up_questions: bool,
) -> Result<(), SorlaError>
where
    Llm: LlmCapability,
{
    if llm_config.provider == "fake" {
        return Ok(());
    }
    let business_prompt = session.business_prompt.clone().unwrap_or_default();
    let existing = session
        .draft_model
        .clone()
        .or_else(|| bounded_planner::supplied_draft(&business_prompt));
    let planner_output = if let Some(draft) = existing.as_ref()
        && bounded_planner::is_large(draft)
    {
        bounded_planner::refine(
            llm,
            llm_config,
            &business_prompt,
            &session.answers_so_far,
            draft,
            None,
        )?
    } else {
        let response = llm.complete(LlmRequest {
            provider: llm_config.provider.clone(),
            model: llm_config.model.clone(),
            api_key: llm_config.api_key.clone(),
            endpoint: llm_config.endpoint.clone(),
            system_prompt: planner_system_prompt(&wizard_answers_schema_json()),
            messages: vec![LlmMessage {
                role: LlmRole::User,
                content: planner_user_prompt(&business_prompt, &session.answers_so_far, session),
            }],
            response_format: Some(authoring_response_format()),
        })?;
        match parse_model_output(&response.content) {
            Ok(output) => output,
            Err(error) => match existing.as_ref().filter(|draft| {
                !draft.records.is_empty() && bounded_planner::incomplete_json(&response.content)
            }) {
                Some(draft) => bounded_planner::refine(
                    llm,
                    llm_config,
                    &business_prompt,
                    &session.answers_so_far,
                    draft,
                    None,
                )?,
                None => {
                    return Err(format!(
                        "prompt planner LLM returned JSON that did not match the expected plan schema: {error}"
                    ));
                }
            },
        }
    };
    if !planner_output.assumptions.is_empty() {
        session.assumptions = planner_output.assumptions;
    }
    session.draft_model = Some(planner_output.draft);
    session.questions = if allow_follow_up_questions {
        planner_output.questions
    } else {
        Vec::new()
    };
    Ok(())
}

fn session_has_substantial_draft(session: &PromptSessionState) -> bool {
    session
        .draft_model
        .as_ref()
        .is_some_and(sor_design_draft_is_substantial)
}

fn sor_design_draft_is_substantial(draft: &SorDesignDraft) -> bool {
    let record_fields = draft
        .records
        .iter()
        .map(|record| record.fields.len())
        .sum::<usize>();
    draft.records.len() >= 2
        || record_fields >= 4
        || draft.actions.len() >= 2
        || draft.events.len() >= 2
        || !draft.projections.is_empty()
        || !draft.metrics.is_empty()
        || !draft.policies.is_empty()
        || !draft.approvals.is_empty()
        || !draft.provider_requirements.is_empty()
}

fn planner_system_prompt(_wizard_schema: &str) -> String {
    format!(
        r#"Objective: convert a customer's natural-language prompt into a high-quality answers.json file that greentic-sorla wizard will use to create a System of Record package.

You are the planning step. Use the customer's original prompt and all follow-up answers to make a detailed implementation plan before answers.json is generated.

A good plan:
- Names the durable business records the System of Record must own, using concise snake_case names.
- Gives each record useful fields with practical scalar types such as uuid, email, url, string, integer, decimal, boolean, date, time, or datetime.
- Adds record-field validation rules when they make the model safer, for example unique identifiers, length limits, numeric bounds, decimal precision/scale, patterns, and temporal before/after bounds.
- Keeps English as the base authoring language. Do not generate a separate sorla.yaml per locale; use stable i18n_key values in the schema and sidecar locale catalogs such as i18n/en.json and i18n/es.json for translated labels.
- Marks sensitive fields, required fields, lifecycle status fields, and external identifiers when the business intent implies them.
- Includes domain actions the system must support, such as join, leave, approve, apply, record, publish, or update.
- Includes events only for meaningful business facts that should be immutable or drive projections.
- Includes projections/read models when the customer asks to show, list, rank, report, or search data.
- Includes metrics/KPIs when the customer asks to track clicks, revenue, costs, conversion, margins, churn, ROAS, CAC, MRR, dashboards, targets, or reporting cadence.
- Includes policies/approvals when ranking, fraud checks, permissions, or business rules matter.
- Avoids generic placeholders like case, item, record, action, event unless the customer prompt is genuinely generic.
- Avoids unrelated domains; do not add landlord, tenant, lease, rent, or maintenance concepts unless the customer asked for them.

Quality bar:
{quality_rubric}

Use specialist review passes inside the plan before finalizing it: domain modeler for records/relationships, workflow analyst for lifecycle statuses and actions, reporting analyst for metrics and dimensions, policy reviewer for roles/approvals, and data steward for validation/defaults/source authority. Return one consolidated draft, not separate sub-agent transcripts.

Return JSON only using the authoring shape enforced by the API response_format: assistant_message, assumptions, draft, questions. If important scope is still unclear, include targeted questions. Ask only questions whose answers would materially improve the final answers.json. If scope is clear, return an empty questions array and a detailed draft.

The later answers.json must satisfy the Greentic SoRLa wizard schema enforced by structured output validation."#,
        quality_rubric = sorla_quality_rubric()
    )
}

fn planner_user_prompt(
    business_prompt: &str,
    answers: &[PromptAnswer],
    session: &PromptSessionState,
) -> String {
    format!(
        "Customer prompt:\n{business_prompt}\n\nFollow-up answers:\n{}\n\nCurrent draft:\n{}",
        serde_json::to_string(answers).unwrap_or_else(|_| "[]".to_string()),
        serde_json::to_string(&session.draft_model).unwrap_or_else(|_| "null".to_string())
    )
}

fn prompt_authoring_system_prompt(_wizard_schema: &str) -> String {
    format!(
        r#"Objective: convert a customer's natural-language prompt into an answers.json file that greentic-sorla wizard will use to create a System of Record package.

You are the discovery step. Extract the likely System of Record scope from the customer's prompt and decide whether any clarifying questions are needed before planning.

A good response:
- Focuses on durable records and business facts, not screens or implementation framework details.
- Proposes domain-specific records, fields, actions, events, projections, policies, and approvals that match the customer prompt.
- Proposes domain-specific metrics/KPIs when the prompt mentions tracking, reporting, dashboards, revenue, cost, conversion, margin, churn, ROAS, CAC, MRR, targets, or thresholds.
- Uses concise snake_case names that can become generated artifact names.
- Treats English as the canonical authoring language and localization as sidecar catalogs keyed by i18n_key, not as translated sorla.yaml variants.
- Asks only high-value clarifying questions when the scope is ambiguous or a risky business rule is missing.
- Does not invent unrelated domain concepts.

Quality bar:
{quality_rubric}

Return JSON only with this exact shape:
{{
  "assistant_message": "short user-facing message",
  "assumptions": [{{"id":"kebab-case-id","text":"assumption","confidence":"low|medium|high"}}],
  "draft": {{
    "summary": "short summary",
    "records": [{{"name":"snake_case","description":"...", "fields":[{{"name":"snake_case","type_name":"uuid|email|url|string|integer|decimal|boolean|date|time|datetime","required":true,"sensitive":false,"description":"...","rules":{{"unique":true}}}}]}}],
    "relationships": [],
    "actions": [{{"name":"snake_case","description":"...", "risk":"low|medium|high"}}],
    "events": [{{"name":"snake_case","description":"..."}}],
    "projections": [{{"name":"snake_case","description":"..."}}],
    "metrics": [{{"name":"snake_case","label":"Display label","description":"...","source_record":"record_name","aggregate":"count|sum|average|min|max|count_distinct","field":"field_name_or_null","time_field":"created_at","grain":"day|week|month|quarter|year","unit":"GBP|USD|percent|null","dimensions":["product","campaign"],"formula":null,"depends_on":[],"filters":[{{"field":"status","operator":"equals","value":"paid"}}]}}],
    "policies": [],
    "approvals": [],
    "migrations": [],
    "provider_requirements": []
  }},
  "questions": [{{"id":"domain.question","text":"question relevant to the user's domain","help":null,"answer_kind":{{"kind":"boolean"}},"required":true,"risk":"low","depends_on":[]}}]
}}

The final answers.json produced from this draft must satisfy the Greentic SoRLa wizard schema enforced by structured output validation.

Ask only questions that are directly relevant to the user's prompt. Do not ask landlord, tenant, lease, rent, or maintenance questions unless the prompt is actually about those concepts.
For metrics/KPIs, ask targeted questions about the source record/event, amount field, recognized statuses, cadence, dimensions, formula inputs, and targets. Do not propose executable formulas or provider-specific query strings.
Prefer a small number of high-value follow-up questions. Use empty questions if the prompt is already sufficient."#,
        quality_rubric = sorla_quality_rubric()
    )
}

fn parse_model_output(content: &str) -> Result<PromptModelOutput, String> {
    serde_json::from_str(content).map_err(|error| bounded_planner::response_error(content, &error))
}

fn repair_model_output<Llm>(
    llm: &Llm,
    llm_config: &LlmCapabilityConfig,
    business_prompt: &str,
    invalid_content: &str,
    parse_error: &str,
) -> Result<PromptModelOutput, SorlaError>
where
    Llm: LlmCapability,
{
    let response = llm.complete(LlmRequest {
        provider: llm_config.provider.clone(),
        model: llm_config.model.clone(),
        api_key: llm_config.api_key.clone(),
        endpoint: llm_config.endpoint.clone(),
        system_prompt: prompt_authoring_repair_system_prompt(&wizard_answers_schema_json()),
        messages: vec![LlmMessage {
            role: LlmRole::User,
            content: prompt_authoring_repair_user_prompt(
                business_prompt,
                invalid_content,
                parse_error,
            ),
        }],
        response_format: Some(authoring_response_format()),
    })?;
    parse_model_output(&response.content).map_err(|repair_error| {
        format!(
            "prompt LLM returned JSON that did not match the expected authoring schema; repair also failed: {repair_error}"
        )
    })
}

fn prompt_authoring_repair_system_prompt(_wizard_schema: &str) -> String {
    format!(
        "Objective: repair prompt-authoring JSON so it can still be used to generate answers.json for greentic-sorla wizard. Return JSON only using the exact authoring shape enforced by the API response_format: assistant_message, assumptions, draft, questions. Preserve the customer's business intent and improve domain specificity where possible. Apply this quality bar:\n{}\n\nThe draft must be suitable for producing answers.json that satisfies the Greentic SoRLa wizard schema enforced by structured output validation.",
        sorla_quality_rubric()
    )
}

fn prompt_authoring_repair_user_prompt(
    business_prompt: &str,
    invalid_content: &str,
    parse_error: &str,
) -> String {
    format!(
        "Business prompt:\n{business_prompt}\n\nParse/schema error:\n{parse_error}\n\nInvalid authoring JSON/content:\n{invalid_content}"
    )
}

fn parse_json_value_response(content: &str) -> Option<serde_json::Value> {
    serde_json::from_str(content).ok()
}

fn validate_answers_document(answers: &serde_json::Value) -> Result<(), String> {
    validate_answers_document_with_endpoint_checks(answers, false)
}

fn validate_generated_answers_preserving_design(
    answers: &serde_json::Value,
    draft: &SorDesignDraft,
) -> Result<(), String> {
    let draft = serde_json::to_value(draft).map_err(|error| error.to_string())?;
    let preservation_errors = design_preservation_errors(answers, &draft);
    if !preservation_errors.is_empty() {
        return Err(preservation_errors.join("; "));
    }
    validate_generated_answers_document(answers)
}

fn validate_generated_answers_document(answers: &serde_json::Value) -> Result<(), String> {
    validate_answers_document_with_endpoint_checks(answers, true)
}

fn validate_answers_document_with_endpoint_checks(
    answers: &serde_json::Value,
    generated: bool,
) -> Result<(), String> {
    let mut shape_errors = answer_shape_validation_errors(answers);
    if generated {
        shape_errors.extend(generated_endpoint_errors(answers));
    }
    let model = match crate::normalize_answers(answers.clone(), NormalizeOptions) {
        Ok(model) => model,
        Err(error) if shape_errors.is_empty() => return Err(error),
        Err(error) => {
            return Err(format!("{}; {error}", shape_errors.join("; ")));
        }
    };
    let report = crate::validate_model(&model, ValidateOptions);
    let messages = report
        .diagnostics
        .into_iter()
        .filter(|diagnostic| {
            diagnostic.severity == crate::DiagnosticSeverity::Error
                || (generated && diagnostic.code.starts_with("sorla.agent_endpoint."))
                || (generated
                    && diagnostic.code == "sorla.parse.warning"
                    && diagnostic
                        .path
                        .as_deref()
                        .is_some_and(|path| path.starts_with("agent_endpoints[")))
        })
        .map(|diagnostic| {
            let path = diagnostic.path.unwrap_or_default();
            if path.is_empty() {
                diagnostic.message
            } else {
                format!("{path}: {}", diagnostic.message)
            }
        })
        .collect::<Vec<_>>()
        .join("; ");
    let messages = if shape_errors.is_empty() {
        messages
    } else if messages.is_empty() {
        shape_errors.join("; ")
    } else {
        format!("{}; {messages}", shape_errors.join("; "))
    };
    if !messages.is_empty() {
        return Err(messages);
    }
    Ok(())
}

fn answer_shape_validation_errors(answers: &serde_json::Value) -> Vec<String> {
    let mut errors = Vec::new();
    require_string(answers, &["schema_version"], &mut errors);
    require_string(answers, &["flow"], &mut errors);
    require_string(answers, &["output_dir"], &mut errors);
    require_object(answers, &["package"], &mut errors);
    require_object(answers, &["providers"], &mut errors);
    require_object(answers, &["records"], &mut errors);
    require_array(answers, &["actions"], &mut errors);
    require_object(answers, &["events"], &mut errors);
    require_object(answers, &["projections"], &mut errors);
    require_array(answers, &["policies"], &mut errors);
    require_array(answers, &["approvals"], &mut errors);
    require_object(answers, &["migrations"], &mut errors);
    require_object(answers, &["agent_endpoints"], &mut errors);
    require_object(answers, &["output"], &mut errors);

    if let Some(package) = answers.get("package") {
        require_string(package, &["name"], &mut errors);
        require_string(package, &["version"], &mut errors);
    }

    if let Some(concepts) = answers
        .pointer("/ontology/concepts")
        .and_then(serde_json::Value::as_array)
    {
        for (index, concept) in concepts.iter().enumerate() {
            require_object_item(concept, &format!("ontology.concepts[{index}]"), &mut errors);
            require_string_at(
                concept,
                &["id"],
                &format!("ontology.concepts[{index}].id"),
                &mut errors,
            );
            require_string_at(
                concept,
                &["kind"],
                &format!("ontology.concepts[{index}].kind"),
                &mut errors,
            );
        }
    }
    if let Some(relationships) = answers
        .pointer("/ontology/relationships")
        .and_then(serde_json::Value::as_array)
    {
        for (index, relationship) in relationships.iter().enumerate() {
            require_object_item(
                relationship,
                &format!("ontology.relationships[{index}]"),
                &mut errors,
            );
            require_string_at(
                relationship,
                &["id"],
                &format!("ontology.relationships[{index}].id"),
                &mut errors,
            );
            require_string_at(
                relationship,
                &["from"],
                &format!("ontology.relationships[{index}].from"),
                &mut errors,
            );
            require_string_at(
                relationship,
                &["to"],
                &format!("ontology.relationships[{index}].to"),
                &mut errors,
            );
        }
    }

    for (index, endpoint) in answers
        .pointer("/agent_endpoints/items")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        require_string_at(
            endpoint,
            &["id"],
            &format!("agent_endpoints.items[{index}].id"),
            &mut errors,
        );
        require_string_at(
            endpoint,
            &["title"],
            &format!("agent_endpoints.items[{index}].title"),
            &mut errors,
        );
        require_string_at(
            endpoint,
            &["intent"],
            &format!("agent_endpoints.items[{index}].intent"),
            &mut errors,
        );
        if let Some(inputs) = endpoint.get("inputs").and_then(serde_json::Value::as_array) {
            for (input_index, input) in inputs.iter().enumerate() {
                require_string_at(
                    input,
                    &["name"],
                    &format!("agent_endpoints.items[{index}].inputs[{input_index}].name"),
                    &mut errors,
                );
                require_string_at(
                    input,
                    &["type"],
                    &format!("agent_endpoints.items[{index}].inputs[{input_index}].type"),
                    &mut errors,
                );
            }
        }
        if let Some(outputs) = endpoint
            .get("outputs")
            .and_then(serde_json::Value::as_array)
        {
            for (output_index, output) in outputs.iter().enumerate() {
                require_string_at(
                    output,
                    &["name"],
                    &format!("agent_endpoints.items[{index}].outputs[{output_index}].name"),
                    &mut errors,
                );
                require_string_at(
                    output,
                    &["type"],
                    &format!("agent_endpoints.items[{index}].outputs[{output_index}].type"),
                    &mut errors,
                );
            }
        }
        if let Some(roles) = endpoint.pointer("/authorization/roles") {
            require_array_at(
                roles,
                &["any_of"],
                &format!("agent_endpoints.items[{index}].authorization.roles.any_of"),
                &mut errors,
            );
            require_array_at(
                roles,
                &["all_of"],
                &format!("agent_endpoints.items[{index}].authorization.roles.all_of"),
                &mut errors,
            );
        }
    }

    errors
}

fn require_string(value: &serde_json::Value, path: &[&str], errors: &mut Vec<String>) {
    require_string_at(value, path, &path.join("."), errors);
}

fn require_string_at(
    value: &serde_json::Value,
    path: &[&str],
    display_path: &str,
    errors: &mut Vec<String>,
) {
    if !path.is_empty() && !value.is_object() {
        return;
    }
    match value_at_path(value, path) {
        Some(serde_json::Value::String(text)) if !text.trim().is_empty() => {}
        Some(other) => errors.push(format!(
            "{display_path}: expected non-empty string, got {}",
            json_type_name(other)
        )),
        None => errors.push(format!("{display_path}: missing required string")),
    }
}

fn require_array(value: &serde_json::Value, path: &[&str], errors: &mut Vec<String>) {
    require_array_at(value, path, &path.join("."), errors);
}

fn require_array_at(
    value: &serde_json::Value,
    path: &[&str],
    display_path: &str,
    errors: &mut Vec<String>,
) {
    match value_at_path(value, path) {
        Some(serde_json::Value::Array(_)) | None => {}
        Some(other) => errors.push(format!(
            "{display_path}: expected array, got {}",
            json_type_name(other)
        )),
    }
}

fn require_object(value: &serde_json::Value, path: &[&str], errors: &mut Vec<String>) {
    match value_at_path(value, path) {
        Some(serde_json::Value::Object(_)) => {}
        Some(other) => errors.push(format!(
            "{}: expected object, got {}",
            path.join("."),
            json_type_name(other)
        )),
        None => errors.push(format!("{}: missing required object", path.join("."))),
    }
}

fn require_object_item(value: &serde_json::Value, display_path: &str, errors: &mut Vec<String>) {
    if !value.is_object() {
        errors.push(format!(
            "{display_path}: expected object, got {}",
            json_type_name(value)
        ));
    }
}

fn value_at_path<'a>(value: &'a serde_json::Value, path: &[&str]) -> Option<&'a serde_json::Value> {
    let mut current = value;
    for segment in path {
        current = current.get(*segment)?;
    }
    Some(current)
}

fn json_type_name(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

fn normalize_answers_json_for_validation(answers: &mut serde_json::Value) {
    normalize_schema_version(answers);
    normalize_answers_json_value(answers, &mut Vec::new());
    normalize_answers_document_defaults(answers);
    strip_inapplicable_field_rules(answers);
    // Decode opaque payloads last: generic name/default normalization must not
    // rewrite example data or execution expressions supplied by the model.
    normalize_endpoint_payloads(answers);
}

/// Pins `schema_version` to the answers schema this build reads.
///
/// The version names the FORMAT of the answers document, not anything about
/// the package, so the model has nothing to choose it from — and it guesses:
/// asked to update an existing package it wrote `1.0` and then `1`, which the
/// validator refused on every attempt, repair pass included. A version the
/// validator already accepts (the current one or `0.4`) is left as written.
fn normalize_schema_version(answers: &mut serde_json::Value) {
    let Some(map) = answers.as_object_mut() else {
        return;
    };
    let current = crate::default_schema().schema_version.to_string();
    let accepted = map
        .get("schema_version")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|version| version == current || version == "0.4");
    if !accepted {
        map.insert(
            "schema_version".to_string(),
            serde_json::Value::String(current),
        );
    }
}

/// Drops field rules that constrain nothing or cannot apply to the field's type.
///
/// A model answering against the draft schema tends to fill EVERY rule
/// property: `precision: 0` on a uuid, `after: ""` on a string. The validator
/// rightly refuses those, and because the draft carries the same values into
/// `answers_from_draft`, the reviewed-draft fallback failed on them too. Only
/// values that are empty or illegal for the type are removed; a real rule on a
/// type that accepts it is kept as written.
fn strip_inapplicable_field_rules(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            let field_type = map
                .get("type")
                .or_else(|| map.get("type_name"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            if let Some(field_type) = field_type
                && let Some(serde_json::Value::Object(rules)) = map.get_mut("rules")
            {
                sanitize_field_rules(&field_type, rules);
                if rules.is_empty() {
                    map.remove("rules");
                }
            }
            for child in map.values_mut() {
                strip_inapplicable_field_rules(child);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                strip_inapplicable_field_rules(item);
            }
        }
        _ => {}
    }
}

fn sanitize_field_rules(field_type: &str, rules: &mut serde_json::Map<String, serde_json::Value>) {
    rules.retain(|_, value| match value {
        serde_json::Value::Null => false,
        serde_json::Value::String(text) => !text.trim().is_empty(),
        _ => true,
    });
    // A model answering against the draft schema fills every property, and a
    // `max_length` of 0 is its "no limit" filler: a string can never be
    // required to be at least 1 character and at most 0, so the validator
    // refused the whole document (`min_length must be less than or equal to
    // max_length`) and the reviewed-draft fallback failed on it too. A zero
    // `max_length` constrains nothing meaningful, so drop it. `min_length: 0`
    // is a legitimate rule and stays.
    if rules
        .get("max_length")
        .and_then(serde_json::Value::as_u64)
        .is_some_and(|limit| limit == 0)
    {
        rules.remove("max_length");
    }
    if field_type != "decimal" {
        rules.remove("precision");
        rules.remove("scale");
    }
    if !matches!(field_type, "string" | "uuid" | "email" | "url" | "enum") {
        rules.remove("min_length");
        rules.remove("max_length");
        rules.remove("pattern");
    }
    if !matches!(field_type, "date" | "time" | "datetime" | "timestamp") {
        rules.remove("before");
        rules.remove("after");
    }
}

fn normalize_answers_json_value(value: &mut serde_json::Value, path: &mut Vec<String>) {
    if path.first().is_some_and(|key| key == "agent_endpoints")
        && path
            .iter()
            .any(|key| matches!(key.as_str(), "execution" | "input" | "expected_output"))
    {
        return;
    }
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                path.push(key.clone());
                normalize_answers_json_value(child, path);
                path.pop();
            }
            if answer_path_expects_string(path)
                && let Some(text) = localized_or_named_string(value)
            {
                *value = serde_json::Value::String(text);
            }
        }
        serde_json::Value::Array(items) => {
            let expects_string_items = answer_path_expects_string_array(path);
            let object_array_kind = answer_path_expects_object_array(path);
            path.push("[]".to_string());
            for item in items.iter_mut() {
                if let Some(kind) = object_array_kind
                    && let Some(text) = stringish_json_value(item)
                {
                    *item = object_array_item_from_string(kind, &text);
                }
                normalize_answers_json_value(item, path);
                if expects_string_items && let Some(text) = localized_or_named_string(item) {
                    *item = serde_json::Value::String(text);
                }
            }
            path.pop();
        }
        serde_json::Value::String(text) if answer_path_expects_string_array(path) => {
            let text = text.trim();
            if !text.is_empty() {
                *value =
                    serde_json::Value::Array(vec![serde_json::Value::String(text.to_string())]);
            }
        }
        _ => {}
    }
}

#[derive(Debug, Clone, Default)]
struct RecordFieldCatalog {
    fields_by_record: BTreeMap<String, Vec<RecordFieldInfo>>,
}

#[derive(Debug, Clone)]
struct RecordFieldInfo {
    name: String,
    type_name: Option<String>,
}

impl RecordFieldCatalog {
    fn record_names(&self) -> Vec<String> {
        self.fields_by_record.keys().cloned().collect()
    }

    fn primary_field(&self, record: &str) -> Option<String> {
        let fields = self.fields_by_record.get(record)?;
        fields
            .iter()
            .find(|field| field.name == "id" || field.name == format!("{record}_id"))
            .or_else(|| fields.iter().find(|field| field.name.ends_with("_id")))
            .or_else(|| fields.first())
            .map(|field| field.name.clone())
    }

    fn time_field(&self, record: &str) -> Option<String> {
        let fields = self.fields_by_record.get(record)?;
        fields
            .iter()
            .find(|field| {
                matches!(
                    field.type_name.as_deref(),
                    Some("datetime" | "date" | "time" | "timestamp")
                )
            })
            .or_else(|| {
                fields.iter().find(|field| {
                    field.name.ends_with("_at")
                        || field.name.ends_with("_date")
                        || field.name.contains("time")
                })
            })
            .map(|field| field.name.clone())
    }

    fn status_or_primary_field(&self, record: &str) -> Option<String> {
        let fields = self.fields_by_record.get(record)?;
        fields
            .iter()
            .find(|field| field.name == "status")
            .map(|field| field.name.clone())
            .or_else(|| self.primary_field(record))
    }
}

fn normalize_answers_document_defaults(answers: &mut serde_json::Value) {
    let record_fields = collect_record_field_catalog(answers);
    let record_names = record_fields.record_names();
    normalize_package_defaults(answers);
    normalize_missing_names(answers);
    normalize_named_collection_shape(answers, "policies");
    normalize_operational_indexes_defaults(answers);
    normalize_record_field_references(answers, &record_fields);
    normalize_metric_items(answers, &record_names, &record_fields);
    normalize_metric_dependencies(answers);
    normalize_projection_modes(answers);
    normalize_provider_categories(answers);
    normalize_metric_filter_operators(answers);
    normalize_declared_policy_references(answers);
    normalize_migration_backfills(answers, &record_fields);
}

/// The projection modes the answers schema accepts.
const PROJECTION_MODES: [&str; 2] = ["current-state", "audit-trail"];

/// Replaces a projection mode the schema does not know with `current-state`.
///
/// The mode names how a read model is kept, and a model describing a read
/// model reaches for words like `eventual`. The validator refuses the whole
/// document over it, repair pass included, although `current-state` is the
/// default the author never chose against.
fn normalize_projection_modes(answers: &mut serde_json::Value) {
    let Some(projections) = answers
        .get_mut("projections")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return;
    };
    let fix = |mode: &mut serde_json::Value| {
        let known = mode
            .as_str()
            .is_some_and(|text| PROJECTION_MODES.contains(&text));
        if !known && !mode.is_null() {
            *mode = serde_json::Value::String("current-state".to_string());
        }
    };
    if let Some(mode) = projections.get_mut("mode") {
        fix(mode);
    }
    if let Some(items) = projections
        .get_mut("items")
        .and_then(serde_json::Value::as_array_mut)
    {
        for item in items {
            if let Some(mode) = item.get_mut("mode") {
                fix(mode);
            }
        }
    }
}

/// Provider categories are constants, not choices: the wizard accepts exactly
/// one value for each.
const PROVIDER_CATEGORIES: [(&str, &str); 2] = [
    ("storage_category", "storage"),
    ("external_ref_category", "external-ref"),
];

/// Replaces a provider category the schema does not know with its only valid
/// value.
///
/// A model describing storage reaches for the backend kind (`sql`, `postgres`)
/// instead of the category `storage`. The validator refused the whole document
/// over it, repair pass included, because the schema never said the value was
/// fixed.
fn normalize_provider_categories(answers: &mut serde_json::Value) {
    let Some(providers) = answers
        .get_mut("providers")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return;
    };
    for (key, valid) in PROVIDER_CATEGORIES {
        if let Some(value) = providers.get_mut(key)
            && !value.is_null()
            && value.as_str() != Some(valid)
        {
            *value = serde_json::Value::String(valid.to_string());
        }
    }
}

/// Gives a metric filter without an `operator` the draft default, `equals`.
///
/// `DraftMetricFilter` already defaults a missing operator to `equals`; the
/// answers document did not, so a model that wrote only `field` and `value`
/// failed the parse (`missing field operator`).
fn normalize_metric_filter_operators(answers: &mut serde_json::Value) {
    let Some(items) = answers
        .pointer_mut("/metrics/items")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    for metric in items {
        let Some(filters) = metric
            .get_mut("filters")
            .and_then(serde_json::Value::as_array_mut)
        else {
            continue;
        };
        for filter in filters {
            if let Some(map) = filter.as_object_mut()
                && !map.contains_key("operator")
            {
                map.insert(
                    "operator".to_string(),
                    serde_json::Value::String("equals".to_string()),
                );
            }
        }
    }
}

fn collect_record_field_catalog(answers: &serde_json::Value) -> RecordFieldCatalog {
    let mut catalog = RecordFieldCatalog::default();
    let Some(records) = answers
        .pointer("/records/items")
        .and_then(serde_json::Value::as_array)
    else {
        return catalog;
    };

    for record in records {
        let Some(record_name) = record
            .get("name")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        let fields = record
            .get("fields")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|field| {
                let name = field
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|name| !name.is_empty())?
                    .to_string();
                let type_name = field
                    .get("type")
                    .or_else(|| field.get("type_name"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|type_name| !type_name.is_empty())
                    .map(str::to_string);
                Some(RecordFieldInfo { name, type_name })
            })
            .collect::<Vec<_>>();
        catalog
            .fields_by_record
            .insert(record_name.to_string(), fields);
    }
    catalog
}

fn normalize_package_defaults(answers: &mut serde_json::Value) {
    let Some(package) = answers
        .get_mut("package")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return;
    };
    if package
        .get("name")
        .and_then(serde_json::Value::as_str)
        .is_none_or(|name| name.trim().is_empty())
    {
        package.insert(
            "name".to_string(),
            serde_json::Value::String("prompt-generated-sor".to_string()),
        );
    }
    if package
        .get("version")
        .and_then(serde_json::Value::as_str)
        .is_none_or(|version| version.trim().is_empty())
    {
        package.insert(
            "version".to_string(),
            serde_json::Value::String("0.1.0".to_string()),
        );
    }
}

fn normalize_missing_names(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            let missing_name = map
                .get("name")
                .and_then(serde_json::Value::as_str)
                .is_none_or(|name| name.trim().is_empty());
            if missing_name && let Some(name) = inferred_object_name(map) {
                map.insert("name".to_string(), serde_json::Value::String(name));
            }
            for (key, child) in map.iter_mut() {
                // These objects use ids or arbitrary business keys, not the
                // named-collection convention. Injecting `name` corrupts
                // operational indexes and executable/example payloads.
                if !matches!(
                    key.as_str(),
                    "operational_indexes" | "execution" | "examples"
                ) {
                    normalize_missing_names(child);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for (index, item) in items.iter_mut().enumerate() {
                if let serde_json::Value::Object(map) = item {
                    let missing_name = map
                        .get("name")
                        .and_then(serde_json::Value::as_str)
                        .is_none_or(|name| name.trim().is_empty());
                    if missing_name {
                        let name = inferred_object_name(map)
                            .unwrap_or_else(|| format!("item_{}", index + 1));
                        map.insert("name".to_string(), serde_json::Value::String(name));
                    }
                }
                normalize_missing_names(item);
            }
        }
        _ => {}
    }
}

fn inferred_object_name(map: &serde_json::Map<String, serde_json::Value>) -> Option<String> {
    for key in ["id", "title", "label", "description", "intent"] {
        if let Some(text) = map.get(key).and_then(serde_json::Value::as_str) {
            let name = slug_identifier(text);
            if name != "item" {
                return Some(name);
            }
        }
    }
    None
}

fn normalize_record_field_references(
    answers: &mut serde_json::Value,
    record_fields: &RecordFieldCatalog,
) {
    let Some(records) = answers
        .pointer_mut("/records/items")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    for record in records.iter_mut() {
        let current_record = record
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string();
        let Some(fields) = record
            .get_mut("fields")
            .and_then(serde_json::Value::as_array_mut)
        else {
            continue;
        };
        for field in fields {
            let Some(field_map) = field.as_object_mut() else {
                continue;
            };
            if !field_map.contains_key("references")
                && let Some(reference) =
                    inferred_field_reference(field_map, record_fields, &current_record)
            {
                field_map.insert("references".to_string(), reference);
            }
            let Some(reference) = field_map
                .get_mut("references")
                .and_then(serde_json::Value::as_object_mut)
            else {
                continue;
            };
            let Some(record) = reference
                .get("record")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|record| !record.is_empty())
            else {
                field_map.remove("references");
                continue;
            };
            let has_field = reference
                .get("field")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|field| !field.trim().is_empty());
            if has_field {
                continue;
            }
            let field = record_fields
                .primary_field(record)
                .unwrap_or_else(|| "id".to_string());
            reference.insert("field".to_string(), serde_json::Value::String(field));
        }
    }
}

fn inferred_field_reference(
    field_map: &serde_json::Map<String, serde_json::Value>,
    record_fields: &RecordFieldCatalog,
    current_record: &str,
) -> Option<serde_json::Value> {
    let field_name = field_map
        .get("name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)?;
    let type_name = field_map
        .get("type")
        .or_else(|| field_map.get("type_name"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    if !matches!(type_name, "uuid" | "string" | "") || !field_name.ends_with("_id") {
        return None;
    }
    let record = field_name.trim_end_matches("_id");
    if record.is_empty() || record == current_record {
        return None;
    }
    let target_field = record_fields.primary_field(record)?;
    Some(serde_json::json!({
        "record": record,
        "field": target_field
    }))
}

fn normalize_metric_items(
    answers: &mut serde_json::Value,
    record_names: &[String],
    record_fields: &RecordFieldCatalog,
) {
    let Some(items) = answers
        .pointer_mut("/metrics/items")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };

    for metric in items {
        let Some(map) = metric.as_object_mut() else {
            continue;
        };

        let explicit_source_record = string_field(map, "source_record")
            .or_else(|| string_field(map, "record"))
            .or_else(|| {
                map.get("source")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            });
        let source_record = explicit_source_record.clone().or_else(|| {
            let source = map.get("source")?.as_object()?;
            let kind = source.get("kind").and_then(serde_json::Value::as_str)?;
            if kind == "record" {
                return source
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
            }
            None
        });
        let inferred_source_record = source_record.clone().or_else(|| {
            map.get("source")
                .is_none()
                .then(|| record_names.first().cloned())
                .flatten()
        });

        let needs_source_object = map
            .get("source")
            .and_then(serde_json::Value::as_object)
            .and_then(|source| source.get("name"))
            .and_then(serde_json::Value::as_str)
            .is_none_or(|name| name.trim().is_empty());
        if needs_source_object && let Some(source_record) = &inferred_source_record {
            map.insert(
                "source".to_string(),
                serde_json::json!({ "kind": "record", "name": source_record }),
            );
        }

        let aggregate = string_field(map, "aggregate")
            .or_else(|| string_field(map, "aggregation"))
            .or_else(|| string_field(map, "measure"));
        let measure_missing = map
            .get("measure")
            .and_then(serde_json::Value::as_object)
            .and_then(|measure| measure.get("aggregate"))
            .and_then(serde_json::Value::as_str)
            .is_none_or(|aggregate| aggregate.trim().is_empty());
        if measure_missing && let Some(aggregate) = aggregate {
            let field = string_field(map, "field");
            map.insert(
                "measure".to_string(),
                serde_json::json!({ "aggregate": aggregate, "field": field }),
            );
        }

        let time_field = string_field(map, "time_field")
            .or_else(|| string_field(map, "date_field"))
            .or_else(|| string_field(map, "timestamp_field"))
            .or_else(|| {
                source_record
                    .as_deref()
                    .and_then(|record| record_fields.time_field(record))
            })
            .unwrap_or_else(|| "occurred_at".to_string());
        let grain = string_field(map, "grain").unwrap_or_else(|| "month".to_string());
        match map.get_mut("time") {
            Some(serde_json::Value::Object(time)) => {
                let has_grain = time
                    .get("grain")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|grain| !grain.trim().is_empty());
                if !has_grain {
                    time.insert("grain".to_string(), serde_json::Value::String(grain));
                }
                if time
                    .get("field")
                    .and_then(serde_json::Value::as_str)
                    .is_none_or(|field| field.trim().is_empty())
                {
                    time.insert("field".to_string(), serde_json::Value::String(time_field));
                }
            }
            Some(serde_json::Value::String(field)) if !field.trim().is_empty() => {
                let field = field.clone();
                map.insert(
                    "time".to_string(),
                    serde_json::json!({ "field": field, "grain": grain }),
                );
            }
            Some(_) => {}
            None => {
                map.insert(
                    "time".to_string(),
                    serde_json::json!({ "field": time_field, "grain": grain }),
                );
            }
        }
        normalize_metric_filters(map, source_record.as_deref(), record_fields);
    }
}

fn normalize_metric_filters(
    metric: &mut serde_json::Map<String, serde_json::Value>,
    source_record: Option<&str>,
    record_fields: &RecordFieldCatalog,
) {
    let Some(filters) = metric
        .get_mut("filters")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    let inferred_field = source_record
        .and_then(|record| record_fields.status_or_primary_field(record))
        .unwrap_or_else(|| "status".to_string());
    for filter in filters {
        let Some(filter) = filter.as_object_mut() else {
            continue;
        };
        if filter
            .get("field")
            .and_then(serde_json::Value::as_str)
            .is_none_or(|field| field.trim().is_empty())
        {
            filter.insert(
                "field".to_string(),
                serde_json::Value::String(inferred_field.clone()),
            );
        }
        if filter
            .get("operator")
            .and_then(serde_json::Value::as_str)
            .is_none_or(|operator| operator.trim().is_empty())
        {
            filter.insert(
                "operator".to_string(),
                serde_json::Value::String("equals".to_string()),
            );
        }
        if let Some(operator) = filter
            .get("operator")
            .and_then(serde_json::Value::as_str)
            .and_then(canonical_metric_filter_operator)
        {
            filter.insert("operator".to_string(), serde_json::json!(operator));
        }
    }
}

fn canonical_metric_filter_operator(operator: &str) -> Option<&'static str> {
    match operator.trim().to_ascii_lowercase().as_str() {
        "eq" | "=" | "==" | "equals" => Some("equals"),
        "ne" | "neq" | "!=" | "<>" | "not_equals" => Some("not_equals"),
        ">" | "gt" => Some("gt"),
        ">=" | "ge" | "gte" => Some("gte"),
        "<" | "lt" => Some("lt"),
        "<=" | "le" | "lte" => Some("lte"),
        "in" => Some("in"),
        "not_in" => Some("not_in"),
        "exists" => Some("exists"),
        "not_exists" => Some("not_exists"),
        _ => None,
    }
}

fn normalize_metric_dependencies(answers: &mut serde_json::Value) {
    let Some(metrics) = answers
        .pointer_mut("/metrics/items")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    let metric_names = metrics
        .iter()
        .filter_map(|metric| metric.get("name").and_then(serde_json::Value::as_str))
        .map(str::to_string)
        .collect::<Vec<_>>();
    for (index, metric_value) in metrics.iter_mut().enumerate() {
        let Some(metric) = metric_value.as_object_mut() else {
            continue;
        };
        let metric_name = metric
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string();
        let known_dependencies = metric
            .get("depends_on")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .filter(|dependency| metric_names.iter().any(|name| name == dependency))
            .filter(|dependency| *dependency != metric_name)
            .map(|dependency| serde_json::Value::String(dependency.to_string()))
            .collect::<Vec<_>>();
        if !known_dependencies.is_empty() {
            metric.insert(
                "depends_on".to_string(),
                serde_json::Value::Array(known_dependencies),
            );
            continue;
        }

        let formula_present = metric
            .get("formula")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|formula| !formula.trim().is_empty());
        if !formula_present {
            metric.insert("depends_on".to_string(), serde_json::json!([]));
            continue;
        }

        let fallback_dependencies = metric_names
            .iter()
            .take(index)
            .filter(|name| *name != &metric_name)
            .rev()
            .take(3)
            .cloned()
            .map(serde_json::Value::String)
            .collect::<Vec<_>>();
        metric.insert(
            "depends_on".to_string(),
            serde_json::Value::Array(fallback_dependencies),
        );
    }
}

fn normalize_declared_policy_references(answers: &mut serde_json::Value) {
    let mut policy_names = declared_policy_names(answers);

    for policy in referenced_policy_names(answers) {
        if policy.trim().is_empty() || policy_names.iter().any(|name| name == &policy) {
            continue;
        }
        policy_names.push(policy.clone());
        ensure_array_object(answers, "policies").push(serde_json::json!({
            "name": policy,
            "description": "Auto-declared policy referenced by generated authorization metadata."
        }));
    }
}

fn declared_policy_names(answers: &serde_json::Value) -> Vec<String> {
    answers
        .get("policies")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|policy| match policy {
            serde_json::Value::String(name) => Some(name.as_str()),
            serde_json::Value::Object(map) => map.get("name").and_then(serde_json::Value::as_str),
            _ => None,
        })
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>()
}

fn normalize_named_collection_shape(answers: &mut serde_json::Value, key: &str) {
    let Some(map) = answers.as_object_mut() else {
        return;
    };
    if let Some(items) = map
        .get(key)
        .and_then(serde_json::Value::as_object)
        .and_then(|collection| collection.get("items"))
        .and_then(serde_json::Value::as_array)
        .cloned()
    {
        map.insert(key.to_string(), serde_json::Value::Array(items));
    }
    let Some(items) = map.get_mut(key).and_then(serde_json::Value::as_array_mut) else {
        return;
    };
    for item in items {
        if let serde_json::Value::String(name) = item {
            let name = name.clone();
            *item = serde_json::json!({
                "name": name,
                "description": null
            });
        }
    }
}

fn normalize_operational_indexes_defaults(answers: &mut serde_json::Value) {
    let Some(indexes) = answers
        .get_mut("operational_indexes")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return;
    };
    let missing_schema = indexes
        .get("schema")
        .and_then(serde_json::Value::as_str)
        .is_none_or(|schema| schema.trim().is_empty());
    if missing_schema {
        indexes.insert(
            "schema".to_string(),
            serde_json::Value::String("greentic.sorla.operational-indexes.v1".to_string()),
        );
    }
}

fn referenced_policy_names(answers: &serde_json::Value) -> Vec<String> {
    let mut names = Vec::new();
    collect_string_array_at_suffix(answers, &["authorization", "policies"], &mut names);
    collect_string_array_at_suffix(answers, &["backing", "policies"], &mut names);
    collect_string_array_at_suffix(answers, &["access", "read", "policies"], &mut names);
    collect_string_array_at_suffix(answers, &["access", "create", "policies"], &mut names);
    collect_string_array_at_suffix(answers, &["access", "update", "policies"], &mut names);
    collect_string_array_at_suffix(answers, &["access", "delete", "policies"], &mut names);
    names.sort();
    names.dedup();
    names
}

fn collect_string_array_at_suffix(
    value: &serde_json::Value,
    suffix: &[&str],
    names: &mut Vec<String>,
) {
    fn visit(
        value: &serde_json::Value,
        suffix: &[&str],
        path: &mut Vec<String>,
        names: &mut Vec<String>,
    ) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, child) in map {
                    path.push(key.clone());
                    if path_ends_with(path, suffix)
                        && let Some(items) = child.as_array()
                    {
                        names.extend(
                            items
                                .iter()
                                .filter_map(serde_json::Value::as_str)
                                .map(str::trim)
                                .filter(|name| !name.is_empty())
                                .map(str::to_string),
                        );
                    }
                    visit(child, suffix, path, names);
                    path.pop();
                }
            }
            serde_json::Value::Array(items) => {
                path.push("[]".to_string());
                for item in items {
                    visit(item, suffix, path, names);
                }
                path.pop();
            }
            _ => {}
        }
    }

    visit(value, suffix, &mut Vec::new(), names);
}

fn ensure_array_object<'a>(
    value: &'a mut serde_json::Value,
    key: &str,
) -> &'a mut Vec<serde_json::Value> {
    if !value.get(key).is_some_and(serde_json::Value::is_array)
        && let Some(map) = value.as_object_mut()
    {
        map.insert(key.to_string(), serde_json::json!([]));
    }
    value
        .get_mut(key)
        .and_then(serde_json::Value::as_array_mut)
        .expect("array should be present after insertion")
}

fn normalize_migration_backfills(
    answers: &mut serde_json::Value,
    record_fields: &RecordFieldCatalog,
) {
    let Some(items) = answers
        .pointer_mut("/migrations/items")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    for backfill in items
        .iter_mut()
        .filter_map(|item| item.get_mut("backfills"))
        .filter_map(serde_json::Value::as_array_mut)
        .flat_map(|backfills| backfills.iter_mut())
    {
        let Some(backfill) = backfill.as_object_mut() else {
            continue;
        };
        if backfill
            .get("field")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|field| !field.trim().is_empty())
        {
            continue;
        }
        let Some(record) = backfill
            .get("record")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|record| !record.is_empty())
        else {
            backfill.insert(
                "field".to_string(),
                serde_json::Value::String("id".to_string()),
            );
            continue;
        };
        let field = record_fields
            .status_or_primary_field(record)
            .unwrap_or_else(|| "id".to_string());
        backfill.insert("field".to_string(), serde_json::Value::String(field));
    }
}

fn string_field(map: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<String> {
    map.get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn answer_path_expects_string(path: &[String]) -> bool {
    let Some(key) = path.last().map(String::as_str) else {
        return false;
    };

    if matches!(
        key,
        "source" | "target" | "time" | "window" | "measure" | "match"
    ) {
        return false;
    }

    if matches!(
        key,
        "schema_version"
            | "flow"
            | "output_dir"
            | "locale"
            | "storage_category"
            | "external_ref_category"
            | "default_source"
            | "external_ref_system"
            | "provider_category"
            | "default_risk"
            | "default_approval"
            | "schema"
            | "name"
            | "version"
            | "i18n_key"
            | "id"
            | "label"
            | "description"
            | "type"
            | "type_name"
            | "authority"
            | "system"
            | "key"
            | "record"
            | "field"
            | "kind"
            | "from"
            | "to"
            | "concept"
            | "relationship"
            | "provider"
            | "permission"
            | "direction"
            | "event"
            | "stream"
            | "title"
            | "intent"
            | "risk"
            | "approval"
            | "category"
            | "operator"
            | "grain"
            | "mode"
            | "unit"
            | "formula"
            | "aggregate"
            | "compatibility"
            | "idempotence_key"
            | "notes"
            | "reason"
    ) {
        return true;
    }

    key == "source" && path_matches(path, &["records", "items", "[]", "source"])
}

fn answer_path_expects_string_array(path: &[String]) -> bool {
    let Some(key) = path.last().map(String::as_str) else {
        return false;
    };
    matches!(
        key,
        "hints"
            | "enum_values"
            | "extends"
            | "required_capabilities"
            | "capabilities"
            | "ids"
            | "exports"
            | "side_effects"
            | "dimensions"
            | "depends_on"
            | "projection_updates"
            | "artifacts"
            | "any_of"
            | "all_of"
    ) || path_ends_with(path, &["grants"])
        || path_ends_with(path, &["access", "read", "roles"])
        || path_ends_with(path, &["access", "create", "roles"])
        || path_ends_with(path, &["access", "update", "roles"])
        || path_ends_with(path, &["access", "delete", "roles"])
        || path_ends_with(path, &["authorization", "policies"])
        || path_ends_with(path, &["backing", "actions"])
        || path_ends_with(path, &["backing", "events"])
        || path_ends_with(path, &["backing", "flows"])
        || path_ends_with(path, &["backing", "policies"])
        || path_ends_with(path, &["backing", "approvals"])
}

#[derive(Debug, Clone, Copy)]
enum ObjectArrayKind {
    OntologyConcept,
    OntologyRelationship,
    OntologyConstraint,
    ProviderRequirement,
    PolicyHook,
}

fn answer_path_expects_object_array(path: &[String]) -> Option<ObjectArrayKind> {
    if path_matches(path, &["ontology", "concepts"]) {
        Some(ObjectArrayKind::OntologyConcept)
    } else if path_matches(path, &["ontology", "relationships"]) {
        Some(ObjectArrayKind::OntologyRelationship)
    } else if path_matches(path, &["ontology", "constraints"]) {
        Some(ObjectArrayKind::OntologyConstraint)
    } else if path_ends_with(path, &["provider_requirements"]) {
        Some(ObjectArrayKind::ProviderRequirement)
    } else if path_ends_with(path, &["policy_hooks"]) {
        Some(ObjectArrayKind::PolicyHook)
    } else {
        None
    }
}

fn object_array_item_from_string(kind: ObjectArrayKind, text: &str) -> serde_json::Value {
    match kind {
        ObjectArrayKind::OntologyConcept => serde_json::json!({
            "id": slug_identifier(text),
            "kind": "entity",
            "description": text
        }),
        ObjectArrayKind::OntologyRelationship => serde_json::json!({
            "id": slug_identifier(text),
            "from": "source",
            "to": "target",
            "label": text
        }),
        ObjectArrayKind::OntologyConstraint => serde_json::json!({
            "id": slug_identifier(text),
            "applies_to": {
                "concept": slug_identifier(text)
            }
        }),
        ObjectArrayKind::ProviderRequirement => serde_json::json!({
            "category": slug_identifier(text),
            "capabilities": []
        }),
        ObjectArrayKind::PolicyHook => serde_json::json!({
            "policy": slug_identifier(text),
            "reason": text
        }),
    }
}

fn path_matches(path: &[String], pattern: &[&str]) -> bool {
    path.len() == pattern.len()
        && path
            .iter()
            .map(String::as_str)
            .zip(pattern.iter().copied())
            .all(|(left, right)| left == right)
}

fn path_ends_with(path: &[String], suffix: &[&str]) -> bool {
    path.len() >= suffix.len()
        && path[path.len() - suffix.len()..]
            .iter()
            .map(String::as_str)
            .zip(suffix.iter().copied())
            .all(|(left, right)| left == right)
}

fn stringish_json_value(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(text) => {
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_string())
        }
        serde_json::Value::Object(_) => localized_or_named_string(value),
        _ => None,
    }
}

fn localized_or_named_string(value: &serde_json::Value) -> Option<String> {
    let map = value.as_object()?;
    for key in [
        "en",
        "default",
        "value",
        "text",
        "label",
        "name",
        "title",
        "description",
        "id",
    ] {
        if let Some(text) = map.get(key).and_then(serde_json::Value::as_str) {
            let text = text.trim();
            if !text.is_empty() {
                return Some(text.to_string());
            }
        }
    }
    let mut string_values = map
        .values()
        .filter_map(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let only = string_values.next()?;
    if string_values.next().is_none() {
        return Some(only.to_string());
    }
    None
}

fn slug_identifier(value: &str) -> String {
    let mut slug = String::new();
    let mut previous_underscore = false;
    for ch in value.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
            previous_underscore = false;
        } else if !previous_underscore && !slug.is_empty() {
            slug.push('_');
            previous_underscore = true;
        }
    }
    while slug.ends_with('_') {
        slug.pop();
    }
    if slug.is_empty() {
        "item".to_string()
    } else {
        slug
    }
}

fn answer_generation_system_prompt(_wizard_schema: &str) -> String {
    format!(
        r#"Objective: generate the final answers.json that greentic-sorla wizard will consume to create a System of Record package.

Use the completed plan/draft and follow-up answers. Return JSON only.

Where the schema expects a string, return a plain string, not a localized object such as {{"en":"Label"}}. Keep localized text in i18n catalogs, not inside answers.json scalar fields.

A high-quality answers.json:
- Satisfies the wizard --schema exactly.
- Preserves the customer intent and avoids unrelated example domains.
- Defines a stable package name and version.
- Sets output_dir to the default prompt-generated output path unless the caller overwrites it.
- Generates the latest SoRLa shape: English base names and descriptions in answers/sorla.yaml, stable i18n_key metadata for package, roles, records, fields, events, projections, metrics, ontology concepts/relationships, and agent endpoints, with translations kept in i18n/en.json, i18n/es.json, and later greentic-i18n catalogs instead of separate localized sorla.yaml files.
- Defines roles when different user groups can perform different work. Put role ids in top-level roles, record CRUD permissions in records.items[].access, and endpoint requirements in agent_endpoints.items[].authorization. Do not hide role requirements inside execution.authorization.
- Includes records for each durable business entity, with useful required fields and sensitive markers where appropriate.
- Uses semantic scalar record field types: uuid for stable identifiers, email for email addresses, url for links, datetime for timestamps, date or time for date-only or time-only values, and string only for unconstrained text. Prefer datetime over the legacy timestamp alias.
- Adds record-field rules when useful: unique for primary identifiers, min/max for numeric bounds, min_length/max_length/pattern for text constraints, precision/scale for decimal money or measures, and before/after for date, time, or datetime bounds.
- Keeps rules on record fields only; do not put rules under agent_endpoints.items[].inputs or outputs.
- Sets records.external_ref_system when records.default_source is external or hybrid; use a concise generic value such as external-system when the exact upstream system is not known.
- For hybrid records, marks each field with authority local or external, and includes at least one local and one external field.
- Uses events for immutable business facts and lifecycle moments, not every ordinary field update.
- Uses projections/read models when the customer needs to show lists, rankings, dashboards, or searchable views; each projection should name a source_event that exists in events.items.
- Uses metrics.items for KPIs and reporting measures. Define safe aggregate metrics over records/events and formula metrics only as simple arithmetic over named metrics with depends_on.
- Uses actions for business operations users or agents should request.
- Provides explicit agent_endpoints.items for agent-facing actions, with required inputs before optional ones, actual typed outputs, backing references, and at least one realistic example consistent with those schemas. Do not rely on name-only action inference to invent contracts.
- The structured response carries arbitrary endpoint payloads as JSON-encoded strings: execution_json for an explicit executable plan with native steps and a return object covering every declared output, and examples[].input_json / expected_output_json for example objects. They are decoded into execution, input, and expected_output before compilation. Include all required input values and output fields in examples. Never use empty or invented placeholder contracts to silence validation.
- For agent-exposed business operations with non-trivial side effects, include explicit operational_indexes for uniqueness/idempotency constraints and agent_endpoints.items[].execution plans so sorla.yaml is the durable source of truth, not generator heuristics. Use generic steps such as find_one, create, delete_where, increment_where, query with order_by, and when guards.
- Prefer operation_json for record operations. Its schema is: kind=create|get|query|update|transition, record=exact record name, collection=explicit collection, inputs=[{{name,type,required,sensitive}}], select=[existing field names], aliases=an optional output-name to source-field map, where={{field: literal or $input.name}}, values={{field: literal or $input.name or $generated.uuid or $now}}, related=[{{name,record,collection,select,where}}]. A related predicate uses $record.field to join to the required parent result. Read-only get/query may not contain mutation values. Get/update/transition require a unique key predicate using required inputs. Query inputs must include required integer limit and offset. Typed where predicates are AND equality only; direct optional input predicates are omitted when absent/null, and total is computed before pagination. For substring search or OR across code/name, use explicit native query plus calculate/filter/contains; do not disguise text search as equality or make optional filters required. The compiler derives schemas and return mappings from actual record types; keep endpoint inputs/outputs consistent with the derived contract and supply matching examples. Never invent a success for unsupported pricing, reservation or provider behavior: custom operations require explicit supported native execution or precise capability diagnostics.
- For graph traversal and derived calculations use explicit execution_json with native named steps, not operation_json CRUD. Query actual typed records, then use traverse_graph (edges=$steps.query.items, start=$input.start_id, optional target=$input.end_id, from_field/to_field/id_field, direction=outgoing|incoming|both, max_depth<=64, max_nodes<=10000, max_edges<=100000, max_paths<=1000). Results contain nodes, edges, paths (nodes/edges/edge_ids/hops/cost), node_count, edge_count, path_count, truncated. Always declare and return boolean truncated. Without target it computes reachability; with target it enumerates bounded simple paths, avoiding cycles. Weighted paths sort by cost within the bounded result set; do not claim global weighted-shortest completeness when truncated.
- calculate steps take value as a JSON expression and expose $steps.alias.value. Expressions use {{"$calc":"function","args":[...]}}. Functions: add, subtract, multiply, divide, count, sum, avg, min, max, abs, floor, ceil, round, eq, ne, gt, gte, lt, lte, and, or, not, if, coalesce, map, filter, pluck, distinct, flatten, concat, contains, difference, any, all, get, sort, date_diff_seconds, to_json, join. References: $input.name, $steps.alias.path, $now; map/filter bind $item/$index and nested collection scopes expose $parent. get/pluck take dot field paths. sort takes array, field path (empty for scalars), asc|desc. date_diff_seconds subtracts two RFC3339 timestamps. to_json serializes computed objects/arrays; join takes string array and separator. Empty min/max/avg return null; handle missing data explicitly. Derive values from actual inputs/results, never placeholder success metrics. calculate and traverse_graph are read-only and valid inside record_query plans.
- Native validate_value evaluates a typed value against JSON Schema and returns valid (boolean), errors (array of path/schema_path/message), and truncated (boolean). Use execution_json with steps=[{{"op":"validate_value","as":"checked","schema":{{...}},"value":"$input.value"}}] and return={{"valid":"$steps.checked.valid","errors":"$steps.checked.errors"}}. Schemas may be literal objects, JSON-encoded strings, or references to a schema stored on a record read by a preceding find_one/query step. Schema keyword values can reference prior results. Encode type, enum, minimum/maximum, multipleOf for increments, pattern, items/minItems/maxItems/uniqueItems for multi-values, required and other JSON Schema constraints. Preserve supplied value types; never stringify numbers/booleans to pass validation. Use actual record field identities and explicit constraint mappings; never guess a dynamic definition's fields or omit constraints. Use record field rules for fixed validation, and validate_value for supplied or record-driven schemas before requesting an external evaluator. Arbitrary pricing and transactions still require supported backing.
- Native query steps accept limit and offset expressions. Return paginated data from $steps.result.items and limit/offset/total from that same query result; its total is calculated before paging with identical filters. Do not invent separate count predicates.
- Uses policies and approvals for ranking rules, fraud checks, additional permission gates, risky changes, or human review. Authorization roles decide who may invoke or mutate; approvals decide whether a permitted action still needs review.
- Keeps provider requirements abstract and capability-oriented, not hardcoded to a vendor.
- Avoids empty placeholder names like record, field, action, event whenever the plan contains domain-specific names.

Quality bar:
{quality_rubric}

The output must validate against the Greentic SoRLa wizard schema enforced by the API response_format and local validation."#,
        quality_rubric = sorla_quality_rubric()
    )
}

fn sorla_quality_rubric() -> &'static str {
    "- Cover the complete business loop even when the prompt is brief: owned records, relationship keys, lifecycle statuses/defaults, create/update operations, immutable events, read models, metrics, roles, approvals, migrations, provider requirements, and agent endpoints where useful.\n- Make metric filters match records that generated create flows and seed/demo data can actually produce. If a metric filters status=active/open/settled, the corresponding record-create default or emitted output must set that status.\n- Add foreign-key style fields needed by metrics and projections, for example tenant_id, tenancy_id, unit_id, building_id, owner_id, customer_id, campaign_id, or product_id, and mark references when the target record is known.\n- Prefer deterministic conventional lifecycle values when the prompt implies them: active for current memberships/leases/subscriptions, open for work requests/cases/tickets, settled for recorded completed payments, pending for requested-but-not-finalized money movement, cancelled/closed/completed for terminal states.\n- Include seed/demo-compatible required fields and defaults so generated packs can demonstrate non-zero metrics without hidden manual edits.\n- Ask follow-up questions only where a wrong assumption would change ownership, lifecycle, money recognition, permissions, or reporting."
}

fn answer_generation_user_prompt(
    business_prompt: &str,
    answers: &[PromptAnswer],
    draft: &SorDesignDraft,
) -> String {
    format!(
        "Customer prompt:\n{business_prompt}\n\nFollow-up answers:\n{}\n\nDetailed plan/draft:\n{}",
        serde_json::to_string(answers).unwrap_or_else(|_| "[]".to_string()),
        serde_json::to_string(draft).unwrap_or_else(|_| "{}".to_string())
    )
}

fn answer_repair_system_prompt(_wizard_schema: &str) -> String {
    format!(
        r#"Objective: regenerate answers.json so greentic-sorla wizard can use it to create the intended System of Record package.

Return JSON only. The previous generated answers failed validation; use the original prompt, follow-up answers, detailed plan/draft, and validation error to produce a complete corrected answers.json. Preserve the customer's business intent and domain-specific content. Prefer fixing structure, missing required fields, invalid enum values, bad references, and schema mismatches. Do not wrap the JSON in markdown.

Where the schema expects a string, return a plain string, not a localized object such as {{"en":"Label"}}. Keep localized text in i18n catalogs, not inside answers.json scalar fields.

Apply this quality bar when repair requires filling missing business semantics:
{quality_rubric}

Endpoint parser warnings are generation failures: fix missing outputs and examples without dropping existing operations. Use explicit agent_endpoints.items with real typed outputs, backing references, and required inputs before optional ones. Arbitrary payloads use JSON-encoded strings in execution_json and examples[].input_json / expected_output_json; these are decoded before compilation.

{native_guidance}

The repaired answers must satisfy the Greentic SoRLa wizard schema enforced by the API response_format and local validation."#,
        quality_rubric = sorla_quality_rubric(),
        native_guidance = record_operation_guidance()
    )
}

fn answer_repair_user_prompt(
    business_prompt: &str,
    answers: &[PromptAnswer],
    draft: &SorDesignDraft,
    validation_error: &str,
) -> String {
    format!(
        "Customer prompt:\n{business_prompt}\n\nFollow-up answers:\n{}\n\nDetailed plan/draft:\n{}\n\nValidation errors from previous generated answers:\n{validation_error}\n\nRegenerate the complete answers.json from the draft, correcting those errors. Do not copy invalid references or malformed structures from the previous output.",
        serde_json::to_string(answers).unwrap_or_else(|_| "[]".to_string()),
        serde_json::to_string(draft).unwrap_or_else(|_| "{}".to_string())
    )
}

fn wizard_answers_schema_json() -> String {
    serde_json::to_string_pretty(&wizard_answers_schema_value())
        .unwrap_or_else(|_| "{}".to_string())
}

fn wizard_answers_schema_value() -> serde_json::Value {
    crate::schema_for_answers().unwrap_or_else(|_| serde_json::json!({ "type": "object" }))
}

fn openai_strict_json_schema(mut schema: serde_json::Value) -> serde_json::Value {
    normalize_openai_strict_schema_value(&mut schema);
    schema
}

fn normalize_openai_strict_schema_value(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            if schema_type_includes_object(map.get("type")) {
                map.insert(
                    "additionalProperties".to_string(),
                    serde_json::Value::Bool(false),
                );
                map.entry("properties".to_string())
                    .or_insert_with(|| serde_json::json!({}));
            }
            let required = map
                .get("properties")
                .and_then(serde_json::Value::as_object)
                .map(|properties| {
                    properties
                        .keys()
                        .cloned()
                        .map(serde_json::Value::String)
                        .collect::<Vec<_>>()
                });
            if let Some(required) = required {
                map.insert("required".to_string(), serde_json::Value::Array(required));
            }
            if let Some(properties) = map
                .get_mut("properties")
                .and_then(serde_json::Value::as_object_mut)
            {
                for child in properties.values_mut() {
                    normalize_openai_strict_schema_value(child);
                }
            }
            if let Some(items) = map.get_mut("items") {
                normalize_openai_strict_schema_value(items);
            }
            for key in ["anyOf", "oneOf", "allOf"] {
                if let Some(items) = map.get_mut(key).and_then(serde_json::Value::as_array_mut) {
                    for item in items {
                        normalize_openai_strict_schema_value(item);
                    }
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                normalize_openai_strict_schema_value(item);
            }
        }
        _ => {}
    }
}

fn schema_type_includes_object(value: Option<&serde_json::Value>) -> bool {
    match value {
        Some(serde_json::Value::String(type_name)) => type_name == "object",
        Some(serde_json::Value::Array(type_names)) => type_names
            .iter()
            .any(|type_name| type_name.as_str() == Some("object")),
        _ => false,
    }
}

fn draft_named_item_schema(extra: &[(&str, serde_json::Value)]) -> serde_json::Value {
    let mut properties = serde_json::Map::from_iter([
        ("name".to_string(), serde_json::json!({ "type": "string" })),
        (
            "description".to_string(),
            serde_json::json!({ "type": ["string", "null"] }),
        ),
    ]);
    for (key, value) in extra {
        properties.insert((*key).to_string(), value.clone());
    }
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "properties": properties
    })
}

fn authoring_output_schema_json() -> serde_json::Value {
    let named_item_schema = draft_named_item_schema(&[]);
    let relationship_schema = draft_named_item_schema(&[
        ("from", serde_json::json!({ "type": "string" })),
        ("to", serde_json::json!({ "type": "string" })),
    ]);
    let action_schema = draft_named_item_schema(&[(
        "risk",
        serde_json::json!({ "type": "string", "enum": ["low", "medium", "high"] }),
    )]);
    let approval_schema =
        draft_named_item_schema(&[("required", serde_json::json!({ "type": "boolean" }))]);
    let metric_filter_schema = serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "field": { "type": "string" },
            "operator": { "type": "string" },
            "value": { "type": ["string", "number", "integer", "boolean", "null"] }
        }
    });
    let metric_schema = draft_named_item_schema(&[
        ("label", serde_json::json!({ "type": ["string", "null"] })),
        (
            "source_record",
            serde_json::json!({ "type": ["string", "null"] }),
        ),
        (
            "aggregate",
            serde_json::json!({ "type": ["string", "null"] }),
        ),
        ("field", serde_json::json!({ "type": ["string", "null"] })),
        (
            "time_field",
            serde_json::json!({ "type": ["string", "null"] }),
        ),
        ("grain", serde_json::json!({ "type": ["string", "null"] })),
        ("unit", serde_json::json!({ "type": ["string", "null"] })),
        (
            "dimensions",
            serde_json::json!({ "type": "array", "items": { "type": "string" } }),
        ),
        ("formula", serde_json::json!({ "type": ["string", "null"] })),
        (
            "depends_on",
            serde_json::json!({ "type": "array", "items": { "type": "string" } }),
        ),
        (
            "filters",
            serde_json::json!({ "type": "array", "items": metric_filter_schema }),
        ),
    ]);
    let provider_requirement_schema = serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "category": { "type": "string" },
            "capability": { "type": ["string", "null"] },
            "description": { "type": ["string", "null"] }
        }
    });

    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "assistant_message": { "type": "string" },
            "assumptions": {
                "type": "array",
                "items": {
                    "anyOf": [
                        { "type": "string" },
                        {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "id": { "type": "string" },
                                "text": { "type": "string" },
                                "confidence": { "type": "string", "enum": ["low", "medium", "high"] }
                            },
                            "required": ["id", "text", "confidence"]
                        }
                    ]
                }
            },
            "draft": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "summary": { "type": "string" },
                    "records": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "name": { "type": "string" },
                                "description": { "type": ["string", "null"] },
                                "fields": {
                                    "type": "array",
                                    "items": {
                                        "type": "object",
                                        "additionalProperties": false,
                                        "properties": {
                                            "name": { "type": "string" },
                                            "type_name": { "type": "string" },
                                            "type": { "type": "string" },
                                            "required": { "type": "boolean" },
                                            "sensitive": { "type": "boolean" },
                                            "description": { "type": ["string", "null"] },
                                            "rules": {
                                                "type": "object",
                                                "additionalProperties": true,
                                                "properties": {
                                                    "min": { "type": ["number", "integer", "string"] },
                                                    "max": { "type": ["number", "integer", "string"] },
                                                    "min_length": { "type": "integer" },
                                                    "max_length": { "type": "integer" },
                                                    "pattern": { "type": "string" },
                                                    "precision": { "type": "integer" },
                                                    "scale": { "type": "integer" },
                                                    "before": { "type": "string" },
                                                    "after": { "type": "string" },
                                                    "unique": { "type": "boolean" }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    },
                    "relationships": { "type": "array", "items": relationship_schema },
                    "actions": { "type": "array", "items": action_schema },
                    "events": { "type": "array", "items": draft_named_item_schema(&[("record", serde_json::json!({"type":["string","null"]}))]) },
                    "projections": { "type": "array", "items": draft_named_item_schema(&[("record",serde_json::json!({"type":["string","null"]})),("source_event",serde_json::json!({"type":["string","null"]}))]) },
                    "metrics": { "type": "array", "items": metric_schema },
                    "policies": { "type": "array", "items": named_item_schema },
                    "approvals": { "type": "array", "items": approval_schema },
                    "migrations": { "type": "array", "items": named_item_schema },
                    "provider_requirements": { "type": "array", "items": provider_requirement_schema }
                }
            },
            "questions": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "id": { "type": "string" },
                        "text": { "type": "string" },
                        "help": { "type": ["string", "null"] },
                        "answer_kind": {
                            "type": "object",
                            "additionalProperties": true,
                            "properties": {
                                "kind": { "type": "string", "enum": ["free-text", "boolean", "single-choice", "multi-choice"] },
                                "choices": { "type": "array", "items": { "type": "string" } }
                            },
                            "required": ["kind"]
                        },
                        "required": { "type": "boolean" },
                        "risk": { "type": "string", "enum": ["low", "medium", "high"] },
                        "depends_on": { "type": "array", "items": { "type": "string" } }
                    },
                    "required": ["id", "text", "answer_kind"]
                }
            }
        },
        "required": ["assistant_message", "draft", "questions"]
    })
}

fn answers_response_schema_json() -> serde_json::Value {
    let mut schema: serde_json::Value = serde_json::from_str(
        r#"{
  "type": "object",
  "additionalProperties": true,
  "properties": {
    "schema_version": { "type": "string" },
    "flow": { "type": "string", "enum": ["create", "update"] },
    "output_dir": { "type": "string" },
    "locale": { "type": ["string", "null"] },
    "package": {
      "type": "object",
      "additionalProperties": true,
      "properties": {
        "name": { "type": "string" },
        "version": { "type": "string" }
      }
    },
    "providers": {
      "type": "object",
      "additionalProperties": true,
      "properties": {
        "storage_category": { "type": "string", "enum": ["storage"] },
        "external_ref_category": { "type": "string", "enum": ["external-ref"] },
        "hints": { "type": "array", "items": { "type": "string" } }
      }
    },
    "records": {
      "type": "object",
      "additionalProperties": true,
      "properties": {
        "default_source": { "type": "string" },
        "external_ref_system": { "type": "string" },
        "items": {
          "type": "array",
          "items": {
            "type": "object",
            "additionalProperties": true,
            "properties": {
              "name": { "type": "string" },
              "source": { "type": "string" },
              "fields": {
                "type": "array",
                "items": {
                  "type": "object",
                  "additionalProperties": true,
                  "properties": {
                    "name": { "type": "string" },
                    "type": { "type": "string" },
                    "required": { "type": "boolean" },
                    "sensitive": { "type": "boolean" },
                    "default": { "type": ["string", "number", "boolean", "null"] },
                    "authority": { "type": "string", "enum": ["local", "external"] },
                    "description": { "type": ["string", "null"] },
                    "enum_values": { "type": "array", "items": { "type": "string" } },
                    "references": {
                      "type": "object",
                      "additionalProperties": true,
                      "properties": {
                        "record": { "type": "string" },
                        "field": { "type": "string" }
                      }
                    }
                  }
                }
              }
            }
          }
        }
      }
    },
    "roles": {
      "type": "array",
      "items": {
        "type": "object",
        "additionalProperties": true,
        "properties": {
          "id": { "type": "string" },
          "i18n_key": { "type": ["string", "null"] },
          "label": { "type": ["string", "null"] },
          "description": { "type": ["string", "null"] },
          "grants": { "type": "array", "items": { "type": "string" } }
        }
      }
    },
    "actions": { "type": "array", "items": { "type": "object", "additionalProperties": true } },
    "events": { "type": "object", "additionalProperties": true },
    "projections": {
      "type": "object",
      "additionalProperties": true,
      "properties": {
        "mode": { "type": "string" },
        "items": {
          "type": "array",
          "items": {
            "type": "object",
            "additionalProperties": true,
            "properties": {
              "name": { "type": "string" },
              "record": { "type": "string" },
              "source_event": { "type": "string" },
              "mode": { "type": "string" }
            }
          }
        }
      }
    },
    "operational_indexes": { "type": "object", "additionalProperties": true },
    "metrics": {
      "type": "object",
      "additionalProperties": true,
      "properties": {
        "enabled": { "type": "boolean" },
        "items": {
          "type": "array",
          "items": {
            "type": "object",
            "additionalProperties": true,
            "properties": {
              "name": { "type": "string" },
              "label": { "type": ["string", "null"] },
              "description": { "type": ["string", "null"] },
              "source": {
                "type": ["object", "null"],
                "additionalProperties": true,
                "properties": {
                  "kind": { "type": "string", "enum": ["record", "event", "projection"] },
                  "name": { "type": "string" }
                }
              },
              "measure": {
                "type": ["object", "null"],
                "additionalProperties": true,
                "properties": {
                  "aggregate": { "type": "string", "enum": ["count", "sum", "average", "min", "max", "count_distinct"] },
                  "field": { "type": ["string", "null"] }
                }
              },
              "filters": { "type": "array", "items": { "type": "object", "additionalProperties": true } },
              "time": { "type": ["object", "null"], "additionalProperties": true },
              "window": { "type": ["object", "null"], "additionalProperties": true },
              "unit": { "type": ["string", "null"] },
              "dimensions": { "type": "array", "items": { "type": "string" } },
              "formula": { "type": ["string", "null"] },
              "depends_on": { "type": "array", "items": { "type": "string" } },
              "target": { "type": ["object", "null"], "additionalProperties": true }
            }
          }
        }
      }
    },
    "policies": { "type": "array", "items": { "type": "object", "additionalProperties": true } },
    "approvals": { "type": "array", "items": { "type": "object", "additionalProperties": true } },
    "migrations": { "type": "object", "additionalProperties": true },
    "agent_endpoints": {
      "type": "object",
      "additionalProperties": true,
      "properties": {
        "enabled": { "type": "boolean" },
        "ids": { "type": "array", "items": { "type": "string" } },
        "default_risk": { "type": "string" },
        "default_approval": { "type": "string" },
        "exports": { "type": "array", "items": { "type": "string" } },
        "provider_category": { "type": "string" },
        "items": {
          "type": "array",
          "items": {
            "type": "object",
            "additionalProperties": true,
            "properties": {
              "id": { "type": "string" },
              "i18n_key": { "type": ["string", "null"] },
              "title": { "type": "string" },
              "intent": { "type": "string" },
              "description": { "type": ["string", "null"] },
              "inputs": {
                "type": "array",
                "items": {
                  "type": "object",
                  "additionalProperties": true,
                  "properties": {
                    "name": { "type": "string" },
                    "type": { "type": "string" },
                    "required": { "type": "boolean" },
                    "sensitive": { "type": "boolean" },
                    "description": { "type": ["string", "null"] }
                  },
                  "required": ["name", "type"]
                }
              },
              "outputs": {
                "type": "array",
                "items": {
                  "type": "object",
                  "additionalProperties": true,
                  "properties": {
                    "name": { "type": "string" },
                    "type": { "type": "string" },
                    "description": { "type": ["string", "null"] }
                  },
                  "required": ["name", "type"]
                }
              },
              "side_effects": { "type": "array", "items": { "type": "string" } },
              "risk": { "type": ["string", "null"], "enum": ["low", "medium", "high", null] },
              "approval": { "type": ["string", "null"], "enum": ["none", "optional", "required", "policy-driven", null] },
              "backing": {
                "type": "object",
                "properties": {
                  "actions": { "type": "array", "items": { "type": "string" } },
                  "events": { "type": "array", "items": { "type": "string" } },
                  "flows": { "type": "array", "items": { "type": "string" } },
                  "policies": { "type": "array", "items": { "type": "string" } },
                  "approvals": { "type": "array", "items": { "type": "string" } }
                }
              },
              "agent_visibility": {
                "type": "object",
                "properties": {
                  "openapi": { "type": "boolean" },
                  "arazzo": { "type": "boolean" },
                  "mcp": { "type": "boolean" },
                  "llms_txt": { "type": "boolean" }
                }
              },
              "operation_json": {
                "type": ["string", "null"],
                "description": "JSON-encoded typed record operation contract (create/get/query/update/transition), or null for an explicit custom native execution plan. The compiler derives inputs, output types, nested schemas and persisted return mappings from the contract."
              },
              "execution_json": {
                "type": ["string", "null"],
                "description": "JSON-encoded native execution plan with steps and explicit returns. Use operation_json for standard record operations; use an explicit native plan for supported custom behavior."
              },
              "examples": {
                "type": "array",
                "minItems": 1,
                "items": {
                  "type": "object",
                  "properties": {
                    "name": { "type": "string" },
                    "summary": { "type": "string" },
                    "input_json": { "type": "string", "description": "JSON-encoded example input object matching the endpoint inputs." },
                    "expected_output_json": { "type": "string", "description": "JSON-encoded expected response object matching the endpoint outputs." }
                  }
                }
              },
              "authorization": {
                "type": "object",
                "additionalProperties": true,
                "properties": {
                  "roles": {
                    "type": ["object", "null"],
                    "additionalProperties": true,
                    "properties": {
                      "any_of": { "type": "array", "items": { "type": "string" } },
                      "all_of": { "type": "array", "items": { "type": "string" } }
                    }
                  },
                  "policies": { "type": "array", "items": { "type": "string" } }
                }
              }
            },
            "required": ["id", "title", "intent"]
          }
        }
      }
    },
    "output": { "type": "object", "additionalProperties": true }
  },
  "required": ["schema_version", "flow", "output_dir", "package", "providers", "records", "actions", "events", "projections", "policies", "approvals", "migrations", "agent_endpoints", "output"]
}"#,
    )
    .expect("answers response schema should be valid JSON");
    // Empty object schemas become closed objects in strict mode. Actions must
    // admit names and field contracts so endpoint backing references can resolve.
    let endpoint =
        &schema["properties"]["agent_endpoints"]["properties"]["items"]["items"]["properties"];
    let inputs = endpoint["inputs"].clone();
    let outputs = endpoint["outputs"].clone();
    // A present role constraint must contain a real restriction. Match the
    // parser instead of inviting strict-output models to emit two empty lists.
    let role_names = serde_json::json!({"type":"array","items":{"type":"string"}});
    let nonempty_role_names =
        serde_json::json!({"type":"array","items":{"type":"string"},"minItems":1});
    schema["properties"]["agent_endpoints"]["properties"]["items"]["items"]["properties"]["authorization"]
        ["properties"]["roles"] = serde_json::json!({
        "description":"Use null when no role constraint is specified. Otherwise use declared role ids with at least one nonempty any_of or all_of list. Never remove an existing restriction or invent role ids.",
        "anyOf":[
            {"type":"null"},
            {"type":"object","properties":{"any_of":nonempty_role_names,"all_of":role_names}},
            {"type":"object","properties":{"any_of":role_names,"all_of":nonempty_role_names}}
        ]
    });
    schema["properties"]["actions"]["items"] = serde_json::json!({
        "type":"object", "properties": {
            "name":{"type":"string"},
            "description":{"type":["string","null"]},
            "risk":{"type":["string","null"],"enum":["low","medium","high",null]},
            "input_fields":inputs, "output_fields":outputs
        }
    });
    for name in ["policies", "approvals"] {
        schema["properties"][name]["items"] = serde_json::json!({
            "type":"object", "properties":{
                "name":{"type":"string"}, "description":{"type":["string","null"]}
            }
        });
    }
    schema["properties"]["events"] = serde_json::json!({
        "type":"object", "properties":{
            "enabled":{"type":"boolean"},
            "items":{"type":"array","items":{"type":"object","properties":{
                "name":{"type":"string"}, "record":{"type":"string"},
                "kind":{"type":["string","null"]},
                "emits":{"type":"array","items":{"type":"object","properties":{
                    "name":{"type":"string"}, "type":{"type":"string"}
                }}}
            }}}
        }
    });
    schema["properties"]["operational_indexes"] = serde_json::json!({
        "type":"object", "properties":{
            "schema":{"type":"string","enum":["greentic.sorla.operational-indexes.v1"]},
            "indexes":{"type":"array","items":{"type":"object","properties":{
                "id":{"type":"string"}, "record":{"type":"string"},
                "kind":{"type":"string","enum":["exact","composite","text"]},
                "fields":{"type":"array","items":{"type":"string"}},
                "unique":{"type":"boolean"}
            }}},
            "query_requirements":{"type":"array","items":{"type":"object","properties":{
                "id":{"type":"string"},
                "used_by":{"type":"object","properties":{
                    "agent_endpoint":{"type":["string","null"]},
                    "projection":{"type":["string","null"]},
                    "view":{"type":["string","null"]}
                }},
                "requires_index":{"type":["string","null"]},
                "scan_ok":{"type":"boolean"}
            }}}
        }
    });
    // Strict structured outputs must be able to preserve native field rules,
    // permissions and metric predicates; closed empty objects cannot do so.
    let rules = serde_json::json!({"type":"object","properties":{
        "unique":{"type":"boolean"},"min":{"type":["number","string","null"]},"max":{"type":["number","string","null"]},
        "min_length":{"type":["integer","null"]},"max_length":{"type":["integer","null"]},
        "pattern":{"type":["string","null"]},"precision":{"type":["integer","null"]},"scale":{"type":["integer","null"]},
        "before":{"type":["string","null"]},"after":{"type":["string","null"]}
    }});
    schema["properties"]["records"]["properties"]["items"]["items"]["properties"]["fields"]["items"]
        ["properties"]["rules"] = rules;
    let access_rule = serde_json::json!({"type":["object","null"],"properties":{"roles":{"type":"array","items":{"type":"string"}},"policies":{"type":"array","items":{"type":"string"}}}});
    schema["properties"]["records"]["properties"]["items"]["items"]["properties"]["access"] = serde_json::json!({"type":"object","properties":{"read":access_rule,"create":access_rule,"update":access_rule,"delete":access_rule}});
    schema["properties"]["metrics"]["properties"]["items"]["items"]["properties"]["filters"]["items"] = serde_json::json!({"type":"object","properties":{"field":{"type":"string"},"operator":{"type":"string"},"value":{"type":["string","number","boolean","null"]}}});
    let metric = &mut schema["properties"]["metrics"]["properties"]["items"]["items"]["properties"];
    metric["time"] = serde_json::json!({"type":["object","null"],"properties":{"field":{"type":"string"},"grain":{"type":"string"}}});
    metric["window"] = serde_json::json!({"type":["object","null"],"properties":{"mode":{"type":"string"},"size":{"type":"integer"},"unit":{"type":"string"}}});
    metric["target"] = serde_json::json!({"type":["object","null"],"properties":{"operator":{"type":"string"},"value":{"type":["string","number","boolean","null"]},"unit":{"type":["string","null"]}}});
    schema["properties"]["migrations"]["properties"] =
        serde_json::json!({"compatibility":{"type":"string"}});
    schema["properties"]["output"]["properties"] =
        serde_json::json!({"include_agent_tools":{"type":"boolean"}});
    schema
}

fn fallback_model_output(prompt: &str) -> PromptModelOutput {
    let draft = draft_for_prompt(prompt, &[]);
    let questions = fallback_questions_for_prompt(prompt);
    PromptModelOutput {
        assistant_message: if questions.is_empty() {
            "I found an initial system-of-record shape and can propose a draft design plan."
                .to_string()
        } else {
            "I found an initial system-of-record shape and need a few decisions.".to_string()
        },
        assumptions: assumptions_for_prompt(prompt),
        draft,
        questions,
    }
}

fn fallback_questions_for_prompt(prompt: &str) -> Vec<PromptQuestion> {
    let normalized = normalize_text(prompt);
    if wants_metrics(&normalized) {
        return metric_question_graph(&normalized);
    }
    if normalized.contains("tenant") || normalized.contains("landlord") {
        return landlord_tenant_question_graph();
    }
    if normalized.contains("waiting") || normalized.contains("waitlist") {
        return vec![
            PromptQuestion {
                id: "waiting_list.scope".to_string(),
                text: "Can a person join more than one lab waiting list at the same time?"
                    .to_string(),
                help: None,
                answer_kind: PromptAnswerKind::Boolean,
                required: true,
                risk: PromptQuestionRisk::Low,
                depends_on: Vec::new(),
            },
            PromptQuestion {
                id: "referral_codes.ranking_rule".to_string(),
                text: "Should referrals always move someone up, or should there be caps or fraud checks?"
                    .to_string(),
                help: None,
                answer_kind: PromptAnswerKind::FreeText,
                required: true,
                risk: PromptQuestionRisk::Medium,
                depends_on: vec!["waiting_list.scope".to_string()],
            },
        ];
    }
    generic_quality_question_graph()
}

fn generic_quality_question_graph() -> Vec<PromptQuestion> {
    vec![
        PromptQuestion {
            id: "records.identity".to_string(),
            text: "Which real-world things need stable records in this system?".to_string(),
            help: None,
            answer_kind: PromptAnswerKind::FreeText,
            required: true,
            risk: PromptQuestionRisk::Low,
            depends_on: Vec::new(),
        },
        PromptQuestion {
            id: "workflow.lifecycle".to_string(),
            text: "Which lifecycle states matter for those records, and what should new records default to?"
                .to_string(),
            help: Some(
                "Examples: active memberships, open requests, pending approvals, settled payments, closed cases."
                    .to_string(),
            ),
            answer_kind: PromptAnswerKind::FreeText,
            required: true,
            risk: PromptQuestionRisk::Medium,
            depends_on: vec!["records.identity".to_string()],
        },
        PromptQuestion {
            id: "users.roles".to_string(),
            text: "Which user roles should be able to create, update, approve, or view records?"
                .to_string(),
            help: None,
            answer_kind: PromptAnswerKind::FreeText,
            required: true,
            risk: PromptQuestionRisk::Medium,
            depends_on: vec!["records.identity".to_string()],
        },
        PromptQuestion {
            id: "reporting.metrics".to_string(),
            text: "Which metrics should the generated pack prove with demo data, and which dimensions should they group by?"
                .to_string(),
            help: Some(
                "Include money recognition rules and status filters if revenue, payments, or completion rates matter."
                    .to_string(),
            ),
            answer_kind: PromptAnswerKind::FreeText,
            required: false,
            risk: PromptQuestionRisk::Medium,
            depends_on: vec!["workflow.lifecycle".to_string()],
        },
        PromptQuestion {
            id: "integrations.authority".to_string(),
            text: "Are any records mastered by external systems, or should this SoR be the source of truth?"
                .to_string(),
            help: None,
            answer_kind: PromptAnswerKind::SingleChoice {
                choices: vec![
                    "system of record".to_string(),
                    "external source".to_string(),
                    "hybrid".to_string(),
                ],
            },
            required: false,
            risk: PromptQuestionRisk::Medium,
            depends_on: vec!["records.identity".to_string()],
        },
    ]
}

fn metric_question_graph(normalized_prompt: &str) -> Vec<PromptQuestion> {
    let mut questions = vec![PromptQuestion {
        id: "metrics.grain".to_string(),
        text: "Should these metrics be daily, weekly, monthly, or reported at multiple grains?"
            .to_string(),
        help: None,
        answer_kind: PromptAnswerKind::MultiChoice {
            choices: vec![
                "day".to_string(),
                "week".to_string(),
                "month".to_string(),
                "quarter".to_string(),
                "year".to_string(),
            ],
        },
        required: true,
        risk: PromptQuestionRisk::Low,
        depends_on: Vec::new(),
    }];
    if normalized_prompt.contains("revenue") {
        questions.push(PromptQuestion {
            id: "metrics.revenue_source".to_string(),
            text: "Which record or event represents recognized revenue, and which field is the monetary amount?"
                .to_string(),
            help: Some("Include statuses such as paid, settled, booked, refunded, or draft if they matter.".to_string()),
            answer_kind: PromptAnswerKind::FreeText,
            required: true,
            risk: PromptQuestionRisk::Medium,
            depends_on: vec!["metrics.grain".to_string()],
        });
    }
    if normalized_prompt.contains("cost") || normalized_prompt.contains("costs") {
        questions.push(PromptQuestion {
            id: "metrics.cost_source".to_string(),
            text: "Where should costs come from: invoices, campaigns, labour, subscriptions, or manual entries?"
                .to_string(),
            help: None,
            answer_kind: PromptAnswerKind::MultiChoice {
                choices: vec![
                    "invoices".to_string(),
                    "campaigns".to_string(),
                    "labour".to_string(),
                    "subscriptions".to_string(),
                    "manual entries".to_string(),
                ],
            },
            required: true,
            risk: PromptQuestionRisk::Medium,
            depends_on: vec!["metrics.grain".to_string()],
        });
    }
    if normalized_prompt.contains("gross") && normalized_prompt.contains("margin") {
        questions.push(PromptQuestion {
            id: "metrics.gross_margin".to_string(),
            text: "Should gross margin be reported as an amount, a ratio, or a percentage?"
                .to_string(),
            help: None,
            answer_kind: PromptAnswerKind::SingleChoice {
                choices: vec![
                    "amount".to_string(),
                    "ratio".to_string(),
                    "percentage".to_string(),
                ],
            },
            required: true,
            risk: PromptQuestionRisk::Medium,
            depends_on: vec!["metrics.grain".to_string()],
        });
    }
    if normalized_prompt.contains("conversion") {
        questions.push(PromptQuestion {
            id: "metrics.conversion_rate".to_string(),
            text: "What counts as a visitor or session, and what counts as a conversion?"
                .to_string(),
            help: None,
            answer_kind: PromptAnswerKind::FreeText,
            required: true,
            risk: PromptQuestionRisk::Medium,
            depends_on: vec!["metrics.grain".to_string()],
        });
    }
    questions.push(PromptQuestion {
        id: "metrics.dimensions".to_string(),
        text: "Which dimensions should metrics break down by, such as product, campaign, customer, or region?"
            .to_string(),
        help: None,
        answer_kind: PromptAnswerKind::MultiChoice {
            choices: vec![
                "product".to_string(),
                "campaign".to_string(),
                "customer".to_string(),
                "region".to_string(),
            ],
        },
        required: false,
        risk: PromptQuestionRisk::Low,
        depends_on: vec!["metrics.grain".to_string()],
    });
    questions
}

fn next_questions_for_session(session: &PromptSessionState) -> Vec<PromptQuestion> {
    for question in session.questions.clone() {
        if session
            .answers_so_far
            .iter()
            .any(|answer| answer.question_id == question.id)
        {
            continue;
        }
        if dependencies_are_met(&question, &session.answers_so_far) {
            return vec![question];
        }
    }
    Vec::new()
}

fn dependencies_are_met(question: &PromptQuestion, answers: &[PromptAnswer]) -> bool {
    question.depends_on.iter().all(|dependency| {
        answers
            .iter()
            .any(|answer| answer.question_id == *dependency)
    })
}

fn landlord_tenant_question_graph() -> Vec<PromptQuestion> {
    vec![
        PromptQuestion {
            id: "lease.multiple_tenants".to_string(),
            text: "Can a lease have more than one tenant?".to_string(),
            help: None,
            answer_kind: PromptAnswerKind::Boolean,
            required: true,
            risk: PromptQuestionRisk::Low,
            depends_on: Vec::new(),
        },
        PromptQuestion {
            id: "lease.liability".to_string(),
            text: "Should tenant liability be joint, individual, or both?".to_string(),
            help: None,
            answer_kind: PromptAnswerKind::SingleChoice {
                choices: vec![
                    "joint".to_string(),
                    "individual".to_string(),
                    "both".to_string(),
                ],
            },
            required: true,
            risk: PromptQuestionRisk::Medium,
            depends_on: vec!["lease.multiple_tenants".to_string()],
        },
        PromptQuestion {
            id: "payments.immutable".to_string(),
            text: "Should payments be immutable ledger-style events?".to_string(),
            help: None,
            answer_kind: PromptAnswerKind::Boolean,
            required: true,
            risk: PromptQuestionRisk::Medium,
            depends_on: vec!["lease.liability".to_string()],
        },
        PromptQuestion {
            id: "maintenance.uses_suppliers".to_string(),
            text: "Do maintenance requests involve external suppliers?".to_string(),
            help: None,
            answer_kind: PromptAnswerKind::Boolean,
            required: true,
            risk: PromptQuestionRisk::Medium,
            depends_on: vec!["payments.immutable".to_string()],
        },
        PromptQuestion {
            id: "supplier.approval_required".to_string(),
            text: "Does supplier work require approval?".to_string(),
            help: None,
            answer_kind: PromptAnswerKind::Boolean,
            required: true,
            risk: PromptQuestionRisk::High,
            depends_on: vec!["maintenance.uses_suppliers".to_string()],
        },
    ]
}

fn parse_answer_value(kind: &PromptAnswerKind, message: &str) -> PromptAnswerValue {
    match kind {
        PromptAnswerKind::FreeText => PromptAnswerValue::FreeText(message.trim().to_string()),
        PromptAnswerKind::Boolean => PromptAnswerValue::Boolean(is_affirmative(message)),
        PromptAnswerKind::SingleChoice { choices } => {
            let normalized = normalize_text(message);
            let choice = choices
                .iter()
                .find(|choice| normalized.contains(&normalize_text(choice)))
                .cloned()
                .unwrap_or_else(|| choices.first().cloned().unwrap_or_default());
            PromptAnswerValue::SingleChoice(choice)
        }
        PromptAnswerKind::MultiChoice { choices } => {
            let normalized = normalize_text(message);
            let selected = choices
                .iter()
                .filter(|choice| normalized.contains(&normalize_text(choice)))
                .cloned()
                .collect::<Vec<_>>();
            PromptAnswerValue::MultiChoice(selected)
        }
    }
}

fn should_generate_now(message: &str) -> bool {
    matches!(
        normalize_text(message).as_str(),
        "generate answers" | "generate answer" | "done" | "skip" | "finish"
    )
}

fn is_affirmative(message: &str) -> bool {
    let normalized = normalize_text(message);
    [
        "yes", "true", "y", "required", "requires", "require", "use", "uses", "multiple",
    ]
    .iter()
    .any(|word| normalized.split_whitespace().any(|token| token == *word))
}

fn normalize_text(input: &str) -> String {
    input
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_lowercase()
            } else {
                ' '
            }
        })
        .collect::<String>()
}

fn wants_metrics(normalized: &str) -> bool {
    [
        "metric",
        "metrics",
        "kpi",
        "kpis",
        "track",
        "dashboard",
        "report",
        "click",
        "clicks",
        "revenue",
        "cost",
        "costs",
        "gross margin",
        "conversion",
        "roas",
        "cac",
        "mrr",
        "churn",
    ]
    .iter()
    .any(|term| normalized.contains(term))
}

fn assumptions_for_prompt(prompt: &str) -> Vec<PromptAssumption> {
    let mut assumptions = vec![PromptAssumption {
        id: "durable-records".to_string(),
        text: "The business prompt describes durable system-of-record data.".to_string(),
        confidence: PromptAssumptionConfidence::High,
    }];

    let normalized = normalize_text(prompt);
    if normalized.contains("tenant") || normalized.contains("landlord") {
        assumptions.push(PromptAssumption {
            id: "landlord-tenant-domain".to_string(),
            text: "The domain likely needs landlord, tenant, property, lease, payment, and maintenance records.".to_string(),
            confidence: PromptAssumptionConfidence::High,
        });
    }
    if normalized.contains("waiting") || normalized.contains("waitlist") {
        assumptions.push(PromptAssumption {
            id: "waiting-list-domain".to_string(),
            text: "The domain needs lab-scoped waiting lists, people, referral codes, and ranking history.".to_string(),
            confidence: PromptAssumptionConfidence::High,
        });
    }
    if wants_metrics(&normalized) {
        assumptions.push(PromptAssumption {
            id: "metrics-domain".to_string(),
            text: "The prompt asks for metrics or KPIs that should be modeled as validated metric definitions.".to_string(),
            confidence: PromptAssumptionConfidence::High,
        });
    }
    assumptions
}

fn draft_for_prompt(prompt: &str, answers: &[PromptAnswer]) -> SorDesignDraft {
    let normalized = normalize_text(prompt);
    if wants_metrics(&normalized) {
        return metrics_draft(&normalized, answers);
    }
    if normalized.contains("tenant") || normalized.contains("landlord") {
        return landlord_tenant_draft(answers);
    }
    if normalized.contains("waiting") || normalized.contains("waitlist") {
        return waiting_list_draft(answers);
    }

    SorDesignDraft {
        summary: "Prompt-generated system of record".to_string(),
        records: vec![record("case", "Business case", &[field("id", "string")])],
        ..SorDesignDraft::default()
    }
}

fn metrics_draft(normalized_prompt: &str, answers: &[PromptAnswer]) -> SorDesignDraft {
    let grain = metric_grain_answer(answers).unwrap_or_else(|| "month".to_string());
    let dimensions = metric_dimensions_answer(answers);
    let include_clicks =
        normalized_prompt.contains("click") || normalized_prompt.contains("clicks");
    let include_revenue = normalized_prompt.contains("revenue")
        || normalized_prompt.contains("roas")
        || normalized_prompt.contains("mrr")
        || normalized_prompt.contains("gross margin");
    let include_cost =
        normalized_prompt.contains("cost") || normalized_prompt.contains("gross margin");
    let include_gross_margin = normalized_prompt.contains("gross margin");

    let mut records = Vec::new();
    let mut events = Vec::new();
    let mut metrics = Vec::new();

    if include_clicks {
        records.push(record(
            "click",
            "Tracked click or interaction",
            &[
                field("id", "uuid"),
                field("clicked_at", "datetime"),
                field("campaign", "string"),
                field("product", "string"),
                field("customer", "string"),
                field("region", "string"),
            ],
        ));
        events.push(DraftEvent {
            record: None,
            name: "click_tracked".to_string(),
            description: Some("A click was tracked.".to_string()),
        });
        metrics.push(metric_count(
            "clicks",
            "Clicks",
            "click",
            "clicked_at",
            &grain,
            &dimensions,
        ));
    }

    if include_revenue {
        records.push(record(
            "order",
            "Revenue-bearing order",
            &[
                field("id", "uuid"),
                field("amount", "decimal"),
                field("status", "string"),
                field("recognized_at", "datetime"),
                field("campaign", "string"),
                field("product", "string"),
                field("customer", "string"),
                field("region", "string"),
            ],
        ));
        events.push(DraftEvent {
            record: None,
            name: "revenue_recognized".to_string(),
            description: Some("Revenue was recognized for an order.".to_string()),
        });
        metrics.push(DraftMetric {
            name: "revenue".to_string(),
            label: Some("Revenue".to_string()),
            description: Some("Recognized revenue over time.".to_string()),
            source_record: Some("order".to_string()),
            aggregate: Some("sum".to_string()),
            field: Some("amount".to_string()),
            time_field: Some("recognized_at".to_string()),
            grain: Some(grain.clone()),
            unit: Some("GBP".to_string()),
            dimensions: dimensions.clone(),
            formula: None,
            depends_on: Vec::new(),
            filters: vec![DraftMetricFilter {
                field: "status".to_string(),
                operator: "equals".to_string(),
                value: Some(serde_json::json!("paid")),
            }],
        });
    }

    if include_cost {
        records.push(record(
            "cost",
            "Cost entry",
            &[
                field("id", "uuid"),
                field("amount", "decimal"),
                field("incurred_at", "datetime"),
                field("campaign", "string"),
                field("product", "string"),
                field("customer", "string"),
                field("region", "string"),
            ],
        ));
        events.push(DraftEvent {
            record: None,
            name: "cost_incurred".to_string(),
            description: Some("A cost was incurred.".to_string()),
        });
        metrics.push(DraftMetric {
            name: "cost".to_string(),
            label: Some("Cost".to_string()),
            description: Some("Costs over time.".to_string()),
            source_record: Some("cost".to_string()),
            aggregate: Some("sum".to_string()),
            field: Some("amount".to_string()),
            time_field: Some("incurred_at".to_string()),
            grain: Some(grain.clone()),
            unit: Some("GBP".to_string()),
            dimensions: dimensions.clone(),
            formula: None,
            depends_on: Vec::new(),
            filters: Vec::new(),
        });
    }

    if include_gross_margin {
        metrics.push(DraftMetric {
            name: "gross_margin".to_string(),
            label: Some("Gross Margin".to_string()),
            description: Some("Revenue minus cost.".to_string()),
            source_record: None,
            aggregate: None,
            field: None,
            time_field: None,
            grain: None,
            unit: Some("GBP".to_string()),
            dimensions,
            formula: Some("revenue - cost".to_string()),
            depends_on: vec!["revenue".to_string(), "cost".to_string()],
            filters: Vec::new(),
        });
    }

    if records.is_empty() {
        records.push(record(
            "metric_event",
            "Metric source event",
            &[
                field("id", "uuid"),
                field("value", "decimal"),
                field("occurred_at", "datetime"),
            ],
        ));
        metrics.push(DraftMetric {
            name: "tracked_metric".to_string(),
            label: Some("Tracked Metric".to_string()),
            description: Some("Generic metric value over time.".to_string()),
            source_record: Some("metric_event".to_string()),
            aggregate: Some("sum".to_string()),
            field: Some("value".to_string()),
            time_field: Some("occurred_at".to_string()),
            grain: Some(grain),
            unit: None,
            dimensions: Vec::new(),
            formula: None,
            depends_on: Vec::new(),
            filters: Vec::new(),
        });
    }

    for (event, record) in events.iter_mut().zip(records.iter()) {
        event.record = Some(record.name.clone());
    }
    let primary_source = metrics
        .iter()
        .find_map(|metric| metric.source_record.clone());
    if events.is_empty()
        && let Some(source) = &primary_source
    {
        events.push(DraftEvent {
            record: Some(source.clone()),
            name: format!("{source}_recorded"),
            description: Some("A metric source record was recorded.".to_string()),
        });
    }
    let primary_event = events
        .iter()
        .find(|event| event.record == primary_source)
        .map(|event| event.name.clone());
    SorDesignDraft {
        summary: "Metrics and KPI system of record".to_string(),
        records,
        events,
        projections: vec![DraftProjection {
            record: primary_source,
            source_event: primary_event,
            name: "metrics_dashboard".to_string(),
            description: Some("Dashboard projection for metric reporting.".to_string()),
        }],
        metrics,
        ..SorDesignDraft::default()
    }
}

fn metric_count(
    name: &str,
    label: &str,
    source_record: &str,
    time_field: &str,
    grain: &str,
    dimensions: &[String],
) -> DraftMetric {
    DraftMetric {
        name: name.to_string(),
        label: Some(label.to_string()),
        description: Some(format!("{label} over time.")),
        source_record: Some(source_record.to_string()),
        aggregate: Some("count".to_string()),
        field: None,
        time_field: Some(time_field.to_string()),
        grain: Some(grain.to_string()),
        unit: None,
        dimensions: dimensions.to_vec(),
        formula: None,
        depends_on: Vec::new(),
        filters: Vec::new(),
    }
}

fn waiting_list_draft(_answers: &[PromptAnswer]) -> SorDesignDraft {
    SorDesignDraft {
        summary: "Greentic lab waiting list system of record".to_string(),
        records: vec![
            record(
                "lab",
                "Greentic lab that owns a separate waiting list",
                &[field("id", "uuid"), field("name", "string")],
            ),
            record(
                "person",
                "Person joining one or more waiting lists",
                &[
                    field("id", "uuid"),
                    field("email", "email"),
                    field("display_name", "string"),
                ],
            ),
            record(
                "waiting_list_entry",
                "Person's position and state on a lab waiting list",
                &[
                    field("id", "uuid"),
                    field("lab_id", "uuid"),
                    field("person_id", "uuid"),
                    field("status", "string"),
                    field("rank_score", "integer"),
                ],
            ),
            record(
                "referral_code",
                "Referral code that can improve waiting list rank",
                &[
                    field("id", "uuid"),
                    field("code", "string"),
                    field("owner_person_id", "uuid"),
                    field("lab_id", "uuid"),
                ],
            ),
            record(
                "referral",
                "Accepted referral between two people",
                &[
                    field("id", "uuid"),
                    field("referral_code_id", "uuid"),
                    field("referred_person_id", "uuid"),
                ],
            ),
        ],
        actions: vec![
            DraftAction {
                name: "join_waiting_list".to_string(),
                description: Some(
                    "Join a lab waiting list, optionally with a referral code.".to_string(),
                ),
                risk: super::DraftRisk::Low,
            },
            DraftAction {
                name: "leave_waiting_list".to_string(),
                description: Some("Leave a lab waiting list.".to_string()),
                risk: super::DraftRisk::Low,
            },
            DraftAction {
                name: "apply_referral_code".to_string(),
                description: Some("Apply a referral code and update ranking inputs.".to_string()),
                risk: super::DraftRisk::Medium,
            },
        ],
        events: vec![
            DraftEvent {
                record: None,
                name: "waiting_list_joined".to_string(),
                description: None,
            },
            DraftEvent {
                record: None,
                name: "waiting_list_left".to_string(),
                description: None,
            },
            DraftEvent {
                record: None,
                name: "referral_accepted".to_string(),
                description: None,
            },
        ],
        projections: vec![DraftProjection {
            record: None,
            source_event: None,
            name: "visible_waiting_list".to_string(),
            description: Some("Public or member-facing view of waiting list position.".to_string()),
        }],
        policies: vec![DraftPolicy {
            name: "referral_ranking_policy".to_string(),
            description: Some("Controls how referrals affect waiting list ordering.".to_string()),
        }],
        ..SorDesignDraft::default()
    }
}

fn landlord_tenant_draft(answers: &[PromptAnswer]) -> SorDesignDraft {
    let supplier_approval = boolean_answer(answers, "supplier.approval_required").unwrap_or(true);
    SorDesignDraft {
        summary: "Landlord tenant property management system of record".to_string(),
        records: vec![
            record(
                "landlord",
                "Property owner",
                &[field("id", "uuid"), field("name", "string")],
            ),
            record(
                "tenant",
                "Lease tenant",
                &[field("id", "uuid"), field("name", "string")],
            ),
            record(
                "property",
                "Managed property",
                &[field("id", "uuid"), field("address", "string")],
            ),
            record(
                "lease",
                "Rental lease",
                &[field("id", "uuid"), field("status", "string")],
            ),
            record(
                "payment",
                "Rent payment",
                &[field("id", "uuid"), field("amount", "decimal")],
            ),
            record(
                "maintenance_request",
                "Maintenance request",
                &[field("id", "uuid"), field("status", "string")],
            ),
            record(
                "supplier",
                "Maintenance supplier",
                &[field("id", "uuid"), field("name", "string")],
            ),
        ],
        actions: vec![DraftAction {
            name: "approve_supplier_work".to_string(),
            description: Some("Approve supplier work for a maintenance request.".to_string()),
            risk: super::DraftRisk::Medium,
        }],
        events: vec![
            DraftEvent {
                record: None,
                name: "lease_started".to_string(),
                description: None,
            },
            DraftEvent {
                record: None,
                name: "payment_recorded".to_string(),
                description: None,
            },
            DraftEvent {
                record: None,
                name: "maintenance_request_opened".to_string(),
                description: None,
            },
        ],
        projections: vec![DraftProjection {
            record: None,
            source_event: None,
            name: "active_leases".to_string(),
            description: None,
        }],
        policies: vec![DraftPolicy {
            name: "supplier_work_policy".to_string(),
            description: Some("Controls supplier work authorization.".to_string()),
        }],
        approvals: if supplier_approval {
            vec![DraftApproval {
                name: "supplier_work_approval".to_string(),
                description: Some("Requires approval before supplier work proceeds.".to_string()),
                required: true,
            }]
        } else {
            Vec::new()
        },
        ..SorDesignDraft::default()
    }
}

fn record(name: &str, description: &str, fields: &[DraftField]) -> DraftRecord {
    DraftRecord {
        name: name.to_string(),
        description: Some(description.to_string()),
        fields: fields.to_vec(),
    }
}

fn field(name: &str, type_name: &str) -> DraftField {
    DraftField {
        default: None,
        name: name.to_string(),
        type_name: type_name.to_string(),
        required: true,
        sensitive: false,
        description: None,
        rules: None,
    }
}

fn boolean_answer(answers: &[PromptAnswer], question_id: &str) -> Option<bool> {
    answers.iter().find_map(|answer| {
        if answer.question_id == question_id
            && let PromptAnswerValue::Boolean(value) = answer.value
        {
            return Some(value);
        }
        None
    })
}

fn metric_grain_answer(answers: &[PromptAnswer]) -> Option<String> {
    answers.iter().find_map(|answer| {
        if answer.question_id != "metrics.grain" {
            return None;
        }
        match &answer.value {
            PromptAnswerValue::SingleChoice(value) => Some(value.clone()),
            PromptAnswerValue::MultiChoice(values) => values.first().cloned(),
            PromptAnswerValue::FreeText(value) => {
                let normalized = normalize_text(value);
                ["day", "week", "month", "quarter", "year"]
                    .into_iter()
                    .find(|grain| normalized.contains(grain))
                    .map(str::to_string)
            }
            PromptAnswerValue::Boolean(_) => None,
        }
    })
}

fn metric_dimensions_answer(answers: &[PromptAnswer]) -> Vec<String> {
    answers
        .iter()
        .find_map(|answer| {
            if answer.question_id != "metrics.dimensions" {
                return None;
            }
            match &answer.value {
                PromptAnswerValue::MultiChoice(values) => Some(values.clone()),
                PromptAnswerValue::SingleChoice(value) => Some(vec![value.clone()]),
                PromptAnswerValue::FreeText(value) => {
                    let normalized = normalize_text(value);
                    Some(
                        ["product", "campaign", "customer", "region"]
                            .into_iter()
                            .filter(|dimension| normalized.contains(dimension))
                            .map(str::to_string)
                            .collect(),
                    )
                }
                PromptAnswerValue::Boolean(_) => None,
            }
        })
        .unwrap_or_else(|| vec!["product".to_string(), "campaign".to_string()])
}

fn answers_from_draft(draft: &SorDesignDraft) -> serde_json::Value {
    let records = draft
        .records
        .iter()
        .map(|record| {
            serde_json::json!({
                "name": record.name,
                "source": "native",
                "fields": record.fields.iter().map(|field| {
                    let mut field_value = serde_json::json!({
                        "name": field.name,
                        "type": field.type_name,
                        "required": field.required,
                        "sensitive": field.sensitive,
                        "description": field.description
                    });
                    let rules = field
                        .rules
                        .clone()
                        .or_else(|| inferred_field_rules(&record.name, field));
                    if let Some(default)=&field.default { field_value["default"]=default.clone(); }
                    for relationship in &draft.relationships {
                        if relationship.from == format!("{}.{}", record.name, field.name)
                            && let Some((target_record,target_field))=relationship.to.split_once('.') {
                                field_value["references"] = serde_json::json!({"record":target_record,"field":target_field});
                            }
                    }
                    if let Some(rules) = rules
                        && let Some(object) = field_value.as_object_mut()
                    {
                        object.insert("rules".to_string(), rules);
                    }
                    field_value
                }).collect::<Vec<_>>()
            })
        })
        .collect::<Vec<_>>();
    let event_items = draft
        .events
        .iter()
        .map(|event| {
            let record = event
                .record
                .as_deref()
                .unwrap_or_else(|| infer_event_record(&event.name, draft));
            serde_json::json!({
                "name": event.name,
                "record": record,
                "kind": "domain",
                "emits": [{ "name": format!("{record}_id"), "type": "uuid" }]
            })
        })
        .collect::<Vec<_>>();
    let projection_items = draft.projections.iter().map(|projection| {
        let matches = draft.records.iter().filter(|record| projection.name.starts_with(&format!("{}_", record.name))).collect::<Vec<_>>();
        let record = projection.record.as_deref().or_else(|| if matches.len()==1 { Some(matches[0].name.as_str()) } else { None })
            .or_else(|| if event_items.len()==1 { event_items[0]["record"].as_str() } else { None }).unwrap_or("");
        let events = event_items.iter().filter(|event| event["record"]==record).collect::<Vec<_>>();
        let source = projection.source_event.as_deref().or_else(|| if events.len()==1 { events[0]["name"].as_str() } else { None }).unwrap_or("");
        serde_json::json!({"name":projection.name,"record":record,"source_event":source,"mode":"current-state"})
    }).collect::<Vec<_>>();
    let metric_items = draft
        .metrics
        .iter()
        .map(metric_answer_value)
        .collect::<Vec<_>>();

    serde_json::json!({
        "schema_version": "0.5",
        "flow": "create",
        "output_dir": "target/greentic-sorla-prompt-generated",
        "package": {
            "name": "prompt-generated-sor",
            "version": "0.1.0"
        },
        "providers": {
            "storage_category": "storage",
            "hints": ["prompt-authoring"]
        },
        "records": {
            "default_source": "native",
            "items": records
        },
        "actions": draft.actions.iter().map(|action| serde_json::json!({ "name": action.name, "description":action.description, "risk":action.risk })).collect::<Vec<_>>(),
        "events": {
            "enabled": !event_items.is_empty(),
            "items": event_items
        },
        "projections": {
            "mode": "current-state",
            "items": projection_items
        },
        "metrics": {
            "enabled": !metric_items.is_empty(),
            "items": metric_items
        },
        "policies": draft.policies.iter().map(|policy| serde_json::json!({ "name": policy.name })).collect::<Vec<_>>(),
        "approvals": draft.approvals.iter().map(|approval| serde_json::json!({ "name": approval.name })).collect::<Vec<_>>(),
        "migrations": {
            "compatibility": "additive"
        },
        "agent_endpoints": {
            "enabled": false,
            "ids": Vec::<String>::new(),
            "default_risk": "medium",
            "default_approval": "policy-driven",
            "exports": ["openapi", "arazzo", "mcp", "llms_txt"],
            "provider_category": "storage"
        },
        "output": {
            "include_agent_tools": true
        }
    })
}

fn inferred_field_rules(record_name: &str, field: &DraftField) -> Option<serde_json::Value> {
    let name = field.name.as_str();
    match field.type_name.as_str() {
        "uuid" if name == "id" || name == format!("{record_name}_id") => {
            Some(serde_json::json!({ "unique": true }))
        }
        "email" => Some(serde_json::json!({ "max_length": 320 })),
        "url" => Some(serde_json::json!({ "max_length": 2048 })),
        "decimal" if matches!(name, "amount" | "revenue" | "cost" | "value") => {
            Some(serde_json::json!({ "min": 0, "precision": 12, "scale": 2 }))
        }
        "integer" if name.contains("count") || name.contains("score") || name.contains("rank") => {
            Some(serde_json::json!({ "min": 0 }))
        }
        "string" if matches!(name, "name" | "display_name") => {
            Some(serde_json::json!({ "min_length": 1, "max_length": 160 }))
        }
        "string" if name.contains("code") => {
            Some(serde_json::json!({ "min_length": 1, "max_length": 64 }))
        }
        "string" if name == "status" => Some(serde_json::json!({ "max_length": 64 })),
        _ => None,
    }
}

#[cfg(test)]
fn waiting_list_answers_from_draft() -> serde_json::Value {
    serde_json::json!({
        "schema_version": "0.5",
        "flow": "create",
        "output_dir": "target/greentic-sorla-prompt-generated",
        "package": {
            "name": "prompt-generated-sor",
            "version": "0.1.0"
        },
        "providers": {
            "storage_category": "storage",
            "hints": ["prompt-authoring"]
        },
        "records": {
            "default_source": "native",
            "items": [
                {
                    "name": "lab",
                    "source": "native",
                    "fields": [
                        { "name": "lab_id", "type": "uuid", "required": true, "sensitive": false, "rules": { "unique": true } },
                        { "name": "name", "type": "string", "required": true, "sensitive": false, "rules": { "min_length": 1, "max_length": 160 } }
                    ]
                },
                {
                    "name": "waiting_list_entry",
                    "source": "native",
                    "fields": [
                        { "name": "entry_id", "type": "uuid", "required": true, "sensitive": false, "rules": { "unique": true } },
                        { "name": "lab_id", "type": "uuid", "required": true, "sensitive": false, "references": { "record": "lab", "field": "lab_id" } },
                        { "name": "user_id", "type": "uuid", "required": true, "sensitive": false },
                        { "name": "email", "type": "email", "required": true, "sensitive": false, "rules": { "max_length": 320 } },
                        { "name": "name", "type": "string", "required": true, "sensitive": false, "rules": { "min_length": 1, "max_length": 160 } },
                        { "name": "invitation_code", "type": "string", "required": true, "sensitive": false, "rules": { "min_length": 6, "max_length": 64 } },
                        { "name": "invited_by_code", "type": "string", "required": false, "sensitive": false, "rules": { "min_length": 6, "max_length": 64 } },
                        { "name": "referrer_entry_id", "type": "uuid", "required": false, "sensitive": false },
                        { "name": "referred_count", "type": "integer", "required": true, "sensitive": false, "rules": { "min": 0 } },
                        { "name": "joined_at", "type": "datetime", "required": true, "sensitive": false }
                    ]
                }
            ]
        },
        "record_hierarchy": {
            "lab": { "main": true },
            "waiting_list_entry": { "parent": "lab", "field": "lab_id" }
        },
        "actions": [
            { "name": "join_waiting_list", "description": "Add a user to a lab waiting list once by email, optionally using an invitation code.", "risk": "medium" },
            { "name": "leave_waiting_list", "description": "Remove a user from a lab waiting list by email.", "risk": "medium" },
            { "name": "show_waiting_list", "description": "Retrieve the ordered waiting list for a lab.", "risk": "low" },
            { "name": "retrieve_invitation_code", "description": "Retrieve the existing invitation code for an entry.", "risk": "low" }
        ],
        "events": { "enabled": false, "items": [] },
        "projections": { "mode": "current-state", "items": [] },
        "operational_indexes": {
            "schema": "greentic.sorla.operational-indexes.v1",
            "indexes": [
                {
                    "id": "waiting_list_entry_lab_email_unique",
                    "record": "waiting_list_entry",
                    "kind": "composite",
                    "unique": true,
                    "fields": ["lab_id", "email"]
                },
                {
                    "id": "waiting_list_entry_lab_invitation_code_unique",
                    "record": "waiting_list_entry",
                    "kind": "composite",
                    "unique": true,
                    "fields": ["lab_id", "invitation_code"]
                }
            ],
            "query_requirements": [
                {
                    "id": "join_waiting_list_idempotency",
                    "used_by": { "agent_endpoint": "join_waiting_list" },
                    "requires_index": "waiting_list_entry_lab_email_unique"
                }
            ]
        },
        "metrics": {
            "enabled": true,
            "items": [
                {
                    "name": "number_in_waiting_list",
                    "label": "Number in waiting list",
                    "source": { "kind": "record", "name": "waiting_list_entry" },
                    "measure": { "aggregate": "count" },
                    "dimensions": ["lab_id"]
                }
            ]
        },
        "policies": [],
        "approvals": [],
        "migrations": { "compatibility": "additive" },
        "agent_endpoints": {
            "enabled": true,
            "default_risk": "medium",
            "default_approval": "policy-driven",
            "exports": ["openapi", "arazzo", "mcp", "llms_txt"],
            "provider_category": "storage",
            "items": [
                {
                    "id": "join_waiting_list",
                    "title": "Join waiting list",
                    "intent": "Add a user to a lab waiting list once by email, optionally using an invitation code, and return their invitation code and current list metrics.",
                    "inputs": [
                        { "name": "lab_id", "type": "uuid", "required": true },
                        { "name": "email", "type": "email", "required": true },
                        { "name": "name", "type": "string", "required": true },
                        { "name": "invited_by_code", "type": "string", "required": false }
                    ],
                    "outputs": [
                        { "name": "entry_id", "type": "string" },
                        { "name": "invitation_code", "type": "string" },
                        { "name": "position", "type": "integer" },
                        { "name": "number_in_waiting_list", "type": "integer" }
                    ],
                    "side_effects": ["action.join_waiting_list"],
                    "backing": { "actions": ["join_waiting_list"] },
                    "execution": {
                        "kind": "record_mutation",
                        "action": "join_waiting_list",
                        "idempotency": "return_existing",
                        "target": "waiting_list_entries",
                        "constraints": {
                            "idempotency": {
                                "mode": "return_existing",
                                "index": "waiting_list_entry_lab_email_unique",
                                "fields": ["lab_id", "email"]
                            },
                            "unique": [
                                {
                                    "index": "waiting_list_entry_lab_email_unique",
                                    "record": "waiting_list_entry",
                                    "kind": "composite",
                                    "fields": ["lab_id", "email"]
                                },
                                {
                                    "index": "waiting_list_entry_lab_invitation_code_unique",
                                    "record": "waiting_list_entry",
                                    "kind": "composite",
                                    "fields": ["lab_id", "invitation_code"]
                                }
                            ]
                        },
                        "steps": [
                            {
                                "op": "find_one",
                                "as": "referrer",
                                "entity": "waiting_list_entry",
                                "collection": "waiting_list_entries",
                                "where": {
                                    "lab_id": "$input.lab_id",
                                    "invitation_code": "$input.invited_by_code"
                                },
                                "required": true,
                                "when": { "present": "$input.invited_by_code" }
                            },
                            {
                                "op": "create",
                                "as": "entry",
                                "entity": "waiting_list_entry",
                                "collection": "waiting_list_entries",
                                "input": {
                                    "email": "$input.email",
                                    "entry_id": "$generated.entry_id",
                                    "invitation_code": "$generated.invitation_code",
                                    "invited_by_code": "$input.invited_by_code",
                                    "joined_at": "$now",
                                    "lab_id": "$input.lab_id",
                                    "name": "$input.name",
                                    "referred_count": 0,
                                    "referrer_entry_id": "$steps.referrer.data.entry_id",
                                    "user_id": "$generated.uuid"
                                }
                            },
                            {
                                "op": "increment_where",
                                "as": "referrer_increment",
                                "entity": "waiting_list_entry",
                                "collection": "waiting_list_entries",
                                "where": {
                                    "lab_id": "$input.lab_id",
                                    "invitation_code": "$input.invited_by_code"
                                },
                                "increments": { "referred_count": 1 },
                                "when": {
                                    "all": [
                                        { "present": "$input.invited_by_code" },
                                        { "equals": ["$steps.entry.created", true] }
                                    ]
                                }
                            },
                            {
                                "op": "query",
                                "as": "waiting_list",
                                "entity": "waiting_list_entry",
                                "collection": "waiting_list_entries",
                                "where": { "lab_id": "$input.lab_id" },
                                "order_by": [
                                    { "field": "referred_count", "direction": "desc" },
                                    { "field": "joined_at", "direction": "asc" }
                                ]
                            }
                        ],
                        "return": {
                            "entry_id": "$steps.entry.record.data.entry_id",
                            "invitation_code": "$steps.entry.record.data.invitation_code",
                            "number_in_waiting_list": "$steps.waiting_list.count",
                            "position": "$steps.waiting_list.count"
                        }
                    }
                },
                {
                    "id": "leave_waiting_list",
                    "title": "Leave waiting list",
                    "intent": "Remove a user from a lab waiting list by email and decrement the referrer count if their invitation was used.",
                    "inputs": [
                        { "name": "lab_id", "type": "string", "required": true },
                        { "name": "email", "type": "email", "required": true }
                    ],
                    "outputs": [
                        { "name": "deleted_count", "type": "integer" }
                    ],
                    "side_effects": ["action.leave_waiting_list"],
                    "backing": { "actions": ["leave_waiting_list"] },
                    "execution": {
                        "kind": "record_mutation",
                        "action": "leave_waiting_list",
                        "target": "waiting_list_entries",
                        "steps": [
                            {
                                "op": "find_one",
                                "as": "leaving_entry",
                                "entity": "waiting_list_entry",
                                "collection": "waiting_list_entries",
                                "where": {
                                    "email": "$input.email",
                                    "lab_id": "$input.lab_id"
                                },
                                "required": true
                            },
                            {
                                "op": "delete_where",
                                "as": "leave",
                                "entity": "waiting_list_entry",
                                "collection": "waiting_list_entries",
                                "where": {
                                    "email": "$input.email",
                                    "lab_id": "$input.lab_id"
                                }
                            },
                            {
                                "op": "increment_where",
                                "as": "referrer_decrement",
                                "entity": "waiting_list_entry",
                                "collection": "waiting_list_entries",
                                "where": {
                                    "entry_id": "$steps.leaving_entry.data.referrer_entry_id",
                                    "lab_id": "$input.lab_id"
                                },
                                "increments": { "referred_count": -1 },
                                "when": {
                                    "all": [
                                        { "present": "$steps.leaving_entry.data.referrer_entry_id" },
                                        { "equals": ["$steps.leave.deleted_count", 1] }
                                    ]
                                }
                            }
                        ],
                        "return": { "deleted_count": "$steps.leave.deleted_count" }
                    }
                },
                {
                    "id": "show_waiting_list",
                    "title": "Show waiting list",
                    "intent": "Retrieve the ordered waiting list for a lab, sorted by referral count descending and join time ascending.",
                    "inputs": [
                        { "name": "lab_id", "type": "string", "required": true }
                    ],
                    "outputs": [
                        { "name": "entries", "type": "array" },
                        { "name": "count", "type": "integer" }
                    ],
                    "side_effects": ["action.show_waiting_list"],
                    "backing": { "actions": ["show_waiting_list"] },
                    "execution": {
                        "kind": "record_query",
                        "action": "show_waiting_list",
                        "target": "waiting_list_entries",
                        "steps": [
                            {
                                "op": "query",
                                "as": "waiting_list",
                                "entity": "waiting_list_entry",
                                "collection": "waiting_list_entries",
                                "where": { "lab_id": "$input.lab_id" },
                                "order_by": [
                                    { "field": "referred_count", "direction": "desc" },
                                    { "field": "joined_at", "direction": "asc" }
                                ]
                            }
                        ],
                        "return": {
                            "entries": "$steps.waiting_list.records",
                            "count": "$steps.waiting_list.count"
                        }
                    }
                },
                {
                    "id": "retrieve_invitation_code",
                    "title": "Retrieve invitation code",
                    "intent": "Retrieve an existing invitation code for an entry.",
                    "inputs": [
                        { "name": "entry_id", "type": "string", "required": true }
                    ],
                    "outputs": [
                        { "name": "invitation_code", "type": "string" }
                    ],
                    "side_effects": ["action.retrieve_invitation_code"],
                    "backing": { "actions": ["retrieve_invitation_code"] },
                    "execution": {
                        "kind": "record_query",
                        "action": "retrieve_invitation_code",
                        "target": "waiting_list_entries",
                        "steps": [
                            {
                                "op": "find_one",
                                "as": "entry",
                                "entity": "waiting_list_entry",
                                "collection": "waiting_list_entries",
                                "where": { "entry_id": "$input.entry_id" },
                                "required": true
                            }
                        ],
                        "return": { "invitation_code": "$steps.entry.data.invitation_code" }
                    }
                }
            ]
        },
        "output": {
            "include_agent_tools": true
        }
    })
}

fn infer_event_record<'a>(event_name: &str, draft: &'a SorDesignDraft) -> &'a str {
    let candidates = draft
        .records
        .iter()
        .filter(|record| {
            event_name == record.name || event_name.starts_with(&format!("{}_", record.name))
        })
        .collect::<Vec<_>>();
    if candidates.len() == 1 {
        candidates[0].name.as_str()
    } else if draft.records.len() == 1 {
        draft.records[0].name.as_str()
    } else {
        ""
    }
}

fn metric_answer_value(metric: &DraftMetric) -> serde_json::Value {
    let mut value = serde_json::json!({
        "name": metric.name,
        "label": metric.label,
        "description": metric.description,
        "filters": metric.filters.iter().map(|filter| {
            serde_json::json!({
                "field": filter.field,
                "operator": canonical_metric_filter_operator(&filter.operator)
                    .unwrap_or(&filter.operator),
                "value": filter.value
            })
        }).collect::<Vec<_>>(),
        "unit": metric.unit,
        "dimensions": metric.dimensions,
        "formula": metric.formula,
        "depends_on": metric.depends_on
    });
    if let Some(source_record) = &metric.source_record {
        value["source"] = serde_json::json!({
            "kind": "record",
            "name": source_record
        });
    }
    if let Some(aggregate) = &metric.aggregate {
        value["measure"] = serde_json::json!({
            "aggregate": aggregate,
            "field": metric.field
        });
    }
    if let (Some(time_field), Some(grain)) = (&metric.time_field, &metric.grain) {
        value["time"] = serde_json::json!({
            "field": time_field,
            "grain": grain
        });
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prompt::{LlmResponse, LlmResponseFormat};
    use std::cell::{Cell, RefCell};

    #[test]
    fn a_model_invented_schema_version_is_replaced_and_a_known_one_kept() {
        for invented in ["1.0", "1", "1.0.0"] {
            let mut answers = serde_json::json!({ "schema_version": invented });
            normalize_schema_version(&mut answers);
            assert_eq!(answers["schema_version"], "0.5", "from {invented}");
        }
        let mut missing = serde_json::json!({});
        normalize_schema_version(&mut missing);
        assert_eq!(missing["schema_version"], "0.5");
        for kept in ["0.5", "0.4"] {
            let mut answers = serde_json::json!({ "schema_version": kept });
            normalize_schema_version(&mut answers);
            assert_eq!(answers["schema_version"], kept);
        }
    }

    struct FakePromptLlm;

    fn assert_schema_response_format(format: Option<LlmResponseFormat>) {
        match format {
            Some(LlmResponseFormat::JsonSchema { schema, strict, .. }) => {
                assert!(schema.is_object());
                assert!(strict);
            }
            other => panic!("expected JSON schema response format, got {other:?}"),
        }
    }

    impl LlmCapability for FakePromptLlm {
        fn complete(&self, request: LlmRequest) -> Result<LlmResponse, SorlaError> {
            assert_schema_response_format(request.response_format);
            Ok(LlmResponse {
                content: "{}".to_string(),
                usage: None,
            })
        }
    }

    struct RepairPromptLlm {
        calls: Cell<usize>,
    }

    impl LlmCapability for RepairPromptLlm {
        fn complete(&self, request: LlmRequest) -> Result<LlmResponse, SorlaError> {
            assert_schema_response_format(request.response_format);
            self.calls.set(self.calls.get() + 1);
            Ok(LlmResponse {
                content: serde_json::json!({
                    "schema_version": "0.5",
                    "flow": "create",
                    "output_dir": "target/repaired",
                    "package": { "name": "repaired-sor", "version": "0.1.0" },
                    "providers": { "storage_category": "storage", "hints": [] },
                    "records": {
                        "default_source": "native",
                        "items": [{
                            "name": "case",
                            "source": "native",
                            "fields": [{ "name": "id", "type": "string", "required": true, "sensitive": false }]
                        }]
                    },
                    "actions": [],
                    "events": { "enabled": true, "items": [{"name":"orphan_event","record":"case","kind":"domain","emits":[{"name":"case_id","type":"string"}]}] },
                    "projections": { "mode": "current-state", "items": [{"name":"orphan_projection","record":"case","source_event":"orphan_event","mode":"current-state"}] },
                    "policies": [],
                    "approvals": [],
                    "migrations": { "compatibility": "additive" },
                    "agent_endpoints": {
                        "enabled": false,
                        "ids": [],
                        "default_risk": "medium",
                        "default_approval": "policy-driven",
                        "exports": ["openapi"],
                        "provider_category": "storage"
                    },
                    "output": { "include_agent_tools": true }
                })
                .to_string(),
                usage: None,
            })
        }
    }

    struct AuthoringRepairLlm {
        calls: Cell<usize>,
        system_prompts: RefCell<Vec<String>>,
    }

    impl LlmCapability for AuthoringRepairLlm {
        fn complete(&self, request: LlmRequest) -> Result<LlmResponse, SorlaError> {
            assert_schema_response_format(request.response_format);
            self.calls.set(self.calls.get() + 1);
            self.system_prompts.borrow_mut().push(request.system_prompt);
            let content = if self.calls.get() == 1 {
                serde_json::json!({ "records": [] }).to_string()
            } else {
                serde_json::json!({
                    "assistant_message": "I repaired the authoring draft.",
                    "assumptions": [],
                    "draft": {
                        "summary": "Waiting list system",
                        "records": [{
                            "name": "waiting_list_entry",
                            "description": "A person on a lab waiting list.",
                            "fields": [{ "name": "id", "type_name": "string", "required": true, "sensitive": false, "description": null }]
                        }],
                        "relationships": [],
                        "actions": [],
                        "events": [],
                        "projections": [],
                        "policies": [],
                        "approvals": [],
                        "migrations": [],
                        "provider_requirements": []
                    },
                    "questions": []
                })
                .to_string()
            };
            Ok(LlmResponse {
                content,
                usage: None,
            })
        }
    }

    struct PlannerQuestionLlm {
        calls: Cell<usize>,
    }

    impl LlmCapability for PlannerQuestionLlm {
        fn complete(&self, request: LlmRequest) -> Result<LlmResponse, SorlaError> {
            assert_schema_response_format(request.response_format);
            self.calls.set(self.calls.get() + 1);
            let question = if self.calls.get() == 1 {
                serde_json::json!({
                    "id": "scope.initial",
                    "text": "Which labs need a waiting list?",
                    "help": null,
                    "answer_kind": { "kind": "free-text" },
                    "required": true,
                    "risk": "low",
                    "depends_on": []
                })
            } else {
                assert!(request.system_prompt.contains("planning step"));
                serde_json::json!({
                    "id": "scope.visibility",
                    "text": "Should the visible waiting list show exact positions?",
                    "help": null,
                    "answer_kind": { "kind": "boolean" },
                    "required": true,
                    "risk": "medium",
                    "depends_on": []
                })
            };
            Ok(LlmResponse {
                content: serde_json::json!({
                    "assistant_message": "I need one more planning detail.",
                    "assumptions": [],
                    "draft": {
                        "summary": "Waiting list system",
                        "records": [{
                            "name": "waiting_list_entry",
                            "description": "A person on a lab waiting list.",
                            "fields": [{ "name": "id", "type_name": "string", "required": true, "sensitive": false, "description": null }]
                        }],
                        "relationships": [],
                        "actions": [],
                        "events": [],
                        "projections": [],
                        "policies": [],
                        "approvals": [],
                        "migrations": [],
                        "provider_requirements": []
                    },
                    "questions": [question]
                })
                .to_string(),
                usage: None,
            })
        }
    }

    struct RedraftAfterAnswerFailureLlm {
        calls: Cell<usize>,
        /// When false the planner refresh returns a draft with no records, so
        /// the deterministic answers are unavailable and the model is asked
        /// for answers a second time.
        refreshed_draft_has_records: bool,
        /// Set once the planner has been asked; answer calls before that
        /// return invalid answers, calls after it return valid ones.
        planner_called: Cell<bool>,
    }

    impl LlmCapability for RedraftAfterAnswerFailureLlm {
        fn complete(&self, request: LlmRequest) -> Result<LlmResponse, SorlaError> {
            assert_schema_response_format(request.response_format);
            self.calls.set(self.calls.get() + 1);
            let is_planner = request.system_prompt.contains("planning step");
            if is_planner {
                self.planner_called.set(true);
            }
            let content = match (is_planner, self.planner_called.get()) {
                (false, false) => serde_json::json!({
                    "schema_version": "0.5",
                    "flow": "create",
                    "output_dir": "target/invalid",
                    "package": { "name": "invalid-sor", "version": "0.1.0" },
                    "providers": { "storage_category": "storage", "hints": [] },
                    "records": {
                        "default_source": "native",
                        "items": [{
                            "name": "case",
                            "source": "native",
                            "fields": [{ "name": "id", "type": "string", "required": true, "sensitive": false }]
                        }]
                    },
                    "actions": [],
                    "events": { "enabled": false, "items": [] },
                    "projections": { "mode": "current-state", "items": [] },
                    "metrics": {
                        "enabled": true,
                        "items": [{
                            "name": "broken_formula",
                            "formula": "missing_metric / total",
                            "depends_on": ["MissingMetric"]
                        }]
                    },
                    "policies": [],
                    "approvals": [],
                    "migrations": { "compatibility": "additive" },
                    "agent_endpoints": {
                        "enabled": false,
                        "ids": [],
                        "default_risk": "medium",
                        "default_approval": "policy-driven",
                        "exports": ["openapi"],
                        "provider_category": "storage"
                    },
                    "output": { "include_agent_tools": true }
                }),
                (true, _) => {
                    serde_json::json!({
                        "assistant_message": "I refreshed the draft.",
                        "assumptions": [],
                        "draft": {
                            "summary": "Refreshed case system",
                            "records": if self.refreshed_draft_has_records {
                                serde_json::json!([{
                                    "name": "case",
                                    "description": "A case.",
                                    "fields": [{ "name": "id", "type_name": "string", "required": true, "sensitive": false, "description": null }]
                                }])
                            } else {
                                serde_json::json!([])
                            },
                            "relationships": [],
                            "actions": [],
                            "events": [],
                            "projections": [],
                            "metrics": [],
                            "policies": [],
                            "approvals": [],
                            "migrations": [],
                            "provider_requirements": []
                        },
                        "questions": []
                    })
                }
                (false, true) => serde_json::json!({
                    "schema_version": "0.5",
                    "flow": "create",
                    "output_dir": "target/redrafted",
                    "package": { "name": "redrafted-sor", "version": "0.1.0" },
                    "providers": { "storage_category": "storage", "hints": [] },
                    "records": {
                        "default_source": "native",
                        "items": [{
                            "name": "case",
                            "source": "native",
                            "fields": [{ "name": "id", "type": "string", "required": true, "sensitive": false }]
                        }]
                    },
                    "actions": [],
                    "events": { "enabled": false, "items": [] },
                    "projections": { "mode": "current-state", "items": [] },
                    "policies": [],
                    "approvals": [],
                    "migrations": { "compatibility": "additive" },
                    "agent_endpoints": {
                        "enabled": false,
                        "ids": [],
                        "default_risk": "medium",
                        "default_approval": "policy-driven",
                        "exports": ["openapi"],
                        "provider_category": "storage"
                    },
                    "output": { "include_agent_tools": true }
                }),
            };
            Ok(LlmResponse {
                content: content.to_string(),
                usage: None,
            })
        }
    }

    fn config() -> PromptSessionConfig {
        PromptSessionConfig {
            locale: Some("en".to_string()),
            schema_version: Some("0.5".to_string()),
            package_name_hint: Some("landlord-tenant-sor".to_string()),
            package_version_hint: Some("0.1.0".to_string()),
            llm: super::super::LlmCapabilityConfig {
                provider: "fake".to_string(),
                model: None,
                api_key: None,
                endpoint: None,
                capability_id: None,
            },
        }
    }

    #[test]
    fn prompt_session_advances_saves_and_resumes() {
        let engine = DefaultPromptAuthoringEngine::new(FakePromptLlm);
        let session = engine.start_session(config()).expect("session starts");
        assert_eq!(session.phase, PromptPhase::AwaitingBusinessPrompt);

        let output = engine
            .next_turn(PromptTurnInput {
                session,
                user_message: "We manage rental properties for landlords and tenants.".to_string(),
            })
            .expect("business prompt accepted");
        assert_eq!(output.session.phase, PromptPhase::AskingTargetedQuestions);
        assert_eq!(output.next_questions[0].id, "lease.multiple_tenants");

        let encoded = serde_json::to_string(&output.session).expect("session serializes");
        let resumed: PromptSessionState = serde_json::from_str(&encoded).expect("session resumes");
        assert_eq!(resumed.business_prompt, output.session.business_prompt);
    }

    #[test]
    fn follow_up_questions_adapt_to_previous_answers() {
        let engine = DefaultPromptAuthoringEngine::new(FakePromptLlm);
        let output = engine
            .next_turn(PromptTurnInput {
                session: engine.start_session(config()).unwrap(),
                user_message: "We manage rental properties for landlords and tenants.".to_string(),
            })
            .unwrap();
        let output = engine
            .next_turn(PromptTurnInput {
                session: output.session,
                user_message: "yes".to_string(),
            })
            .unwrap();

        assert_eq!(output.next_questions[0].id, "lease.liability");
    }

    #[test]
    fn uncompiled_landlord_draft_is_rejected_without_losing_its_entities() {
        let engine = DefaultPromptAuthoringEngine::new(FakePromptLlm);
        let mut output = engine
            .next_turn(PromptTurnInput {
                session: engine.start_session(config()).unwrap(),
                user_message: "We manage rental properties for landlords and tenants.".to_string(),
            })
            .unwrap();
        for answer in [
            "yes",
            "joint",
            "yes, payments are immutable",
            "yes, suppliers do the work",
            "supplier work requires approval",
        ] {
            output = engine
                .next_turn(PromptTurnInput {
                    session: output.session,
                    user_message: answer.to_string(),
                })
                .unwrap();
        }

        let draft = output.session.draft_model.clone().unwrap();
        assert!(engine.generate_answers(output.session).is_err());
        let answers = answers_from_draft(&draft);
        let record_names = answers["records"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|record| record["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        for expected in [
            "landlord",
            "tenant",
            "property",
            "lease",
            "payment",
            "maintenance_request",
            "supplier",
        ] {
            assert!(record_names.contains(&expected));
        }
        let event_names = answers["events"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|event| event["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert!(event_names.contains(&"lease_started"));
        assert!(event_names.contains(&"payment_recorded"));
        assert!(event_names.contains(&"maintenance_request_opened"));
        assert_eq!(answers["approvals"][0]["name"], "supplier_work_approval");
    }

    #[test]
    fn generic_prompt_answers_do_not_reference_landlord_records() {
        let engine = DefaultPromptAuthoringEngine::new(FakePromptLlm);
        let output = engine
            .next_turn(PromptTurnInput {
                session: engine.start_session(config()).unwrap(),
                user_message: "We handle customer onboarding cases.".to_string(),
            })
            .unwrap();
        let answers = engine
            .generate_answers(output.session)
            .expect("generic answers generate");
        crate::normalize_answers(answers.clone(), NormalizeOptions)
            .expect("generic answers validate");
        assert_eq!(answers["records"]["items"][0]["name"], "case");
        assert_eq!(answers["events"]["items"].as_array().unwrap().len(), 0);
        assert_eq!(answers["agent_endpoints"]["enabled"], false);
    }

    #[test]
    fn waiting_list_prompt_does_not_ask_lease_questions() {
        let engine = DefaultPromptAuthoringEngine::new(FakePromptLlm);
        let output = engine
            .next_turn(PromptTurnInput {
                session: engine.start_session(config()).unwrap(),
                user_message: "I want to create a system for waiting lists in which different greentic labs can have a separate waiting list. We also need referral codes so that if you refer many people you go up in the waiting list. We should also be able to show the waiting list. Leave the waiting list.".to_string(),
            })
            .unwrap();

        assert_eq!(output.next_questions[0].id, "waiting_list.scope");
        assert!(!output.next_questions[0].text.contains("lease"));
        let record_names = output
            .session
            .draft_model
            .as_ref()
            .unwrap()
            .records
            .iter()
            .map(|record| record.name.as_str())
            .collect::<Vec<_>>();
        assert!(record_names.contains(&"waiting_list_entry"));
        assert!(!record_names.contains(&"lease"));

        assert!(
            engine.generate_answers(output.session).is_err(),
            "a fake provider must not replace the reviewed design with a different template"
        );
        let answers = waiting_list_answers_from_draft();
        assert_eq!(
            answers["operational_indexes"]["indexes"][0]["id"],
            "waiting_list_entry_lab_email_unique"
        );
        assert_eq!(
            answers["agent_endpoints"]["items"][0]["execution"]["steps"][1]["input"]["user_id"],
            "$generated.uuid"
        );
        assert_eq!(
            answers["agent_endpoints"]["items"][0]["execution"]["steps"][1]["input"]["invitation_code"],
            "$generated.invitation_code"
        );
        assert_eq!(
            answers["agent_endpoints"]["items"][1]["execution"]["steps"][2]["op"],
            "increment_where"
        );
        crate::normalize_answers(answers, NormalizeOptions).expect("waiting-list answers validate");
    }

    #[test]
    fn metrics_prompt_asks_adaptive_kpi_questions() {
        let engine = DefaultPromptAuthoringEngine::new(FakePromptLlm);
        let output = engine
            .next_turn(PromptTurnInput {
                session: engine.start_session(config()).unwrap(),
                user_message:
                    "I want to track clicks, revenues, costs and KPIs monthly with gross margin."
                        .to_string(),
            })
            .unwrap();

        assert_eq!(output.next_questions[0].id, "metrics.grain");
        let questions = output.session.questions;
        assert!(
            questions
                .iter()
                .any(|question| question.id == "metrics.revenue_source")
        );
        assert!(
            questions
                .iter()
                .any(|question| question.id == "metrics.cost_source")
        );
        assert!(
            questions
                .iter()
                .any(|question| question.id == "metrics.gross_margin")
        );
        let draft = output.session.draft_model.as_ref().unwrap();
        assert!(draft.metrics.iter().any(|metric| metric.name == "clicks"));
        assert!(draft.metrics.iter().any(|metric| metric.name == "revenue"));
        assert!(draft.metrics.iter().any(|metric| metric.name == "cost"));
        assert!(
            draft
                .metrics
                .iter()
                .any(|metric| metric.name == "gross_margin")
        );
    }

    #[test]
    fn fake_prompt_generates_valid_metric_answers() {
        let engine = DefaultPromptAuthoringEngine::new(FakePromptLlm);
        let output = engine
            .next_turn(PromptTurnInput {
                session: engine.start_session(config()).unwrap(),
                user_message:
                    "Track clicks, revenue, costs, gross margin, ROAS and KPI dashboards monthly."
                        .to_string(),
            })
            .unwrap();

        let answers = engine
            .generate_answers(output.session)
            .expect("metric answers generate");
        crate::normalize_answers(answers.clone(), NormalizeOptions)
            .expect("metric answers validate");
        let metric_names = answers["metrics"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|metric| metric["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert!(metric_names.contains(&"clicks"));
        assert!(metric_names.contains(&"revenue"));
        assert!(metric_names.contains(&"cost"));
        assert!(metric_names.contains(&"gross_margin"));
        assert_eq!(
            answers["metrics"]["items"][3]["depends_on"],
            serde_json::json!(["revenue", "cost"])
        );
    }

    #[test]
    fn generate_answers_command_writes_from_current_draft() {
        let engine = DefaultPromptAuthoringEngine::new(FakePromptLlm);
        let output = engine
            .next_turn(PromptTurnInput {
                session: engine.start_session(config()).unwrap(),
                user_message: "We handle customer onboarding cases.".to_string(),
            })
            .unwrap();
        let output = engine
            .next_turn(PromptTurnInput {
                session: output.session,
                user_message: "generate answers".to_string(),
            })
            .unwrap();

        assert_eq!(output.session.phase, PromptPhase::Completed);
        assert!(output.answers_document.is_some());
    }

    #[test]
    fn malformed_authoring_output_is_repaired_with_structured_schema_context() {
        let llm = AuthoringRepairLlm {
            calls: Cell::new(0),
            system_prompts: RefCell::new(Vec::new()),
        };
        let engine = DefaultPromptAuthoringEngine::new(llm);
        let mut config = config();
        config.llm.provider = "openai".to_string();
        let output = engine
            .next_turn(PromptTurnInput {
                session: engine.start_session(config).unwrap(),
                user_message: "Create waiting lists per lab.".to_string(),
            })
            .unwrap();

        assert_eq!(output.assistant_message, "I repaired the authoring draft.");
        assert_eq!(
            output.session.draft_model.as_ref().unwrap().records[0].name,
            "waiting_list_entry"
        );
        assert_eq!(engine.llm.calls.get(), 3);
        let prompts = engine.llm.system_prompts.borrow();
        assert!(prompts[0].contains("structured output validation"));
        assert!(prompts[0].contains("records"));
        assert!(prompts[1].contains("response_format"));
        assert!(prompts[2].contains("structured output validation"));
        assert!(prompts[2].contains("planning step"));
    }

    #[test]
    fn authoring_questions_default_optional_metadata() {
        let output = parse_model_output(
            &serde_json::json!({
                "assistant_message": "I need one decision.",
                "assumptions": [],
                "draft": {
                    "summary": "Feature coverage test system",
                    "records": [],
                    "relationships": [],
                    "actions": [],
                    "events": [],
                    "projections": [],
                    "policies": [],
                    "approvals": [],
                    "migrations": [],
                    "provider_requirements": []
                },
                "questions": [{
                    "id": "scope.coverage",
                    "text": "Should the test include every supported operation?",
                    "answer_kind": { "kind": "boolean" }
                }]
            })
            .to_string(),
        )
        .expect("missing question metadata should default");

        assert!(output.questions[0].required);
        assert_eq!(output.questions[0].risk, PromptQuestionRisk::Medium);
        assert!(output.questions[0].depends_on.is_empty());
    }

    #[test]
    fn planner_updates_draft_without_late_interactive_questions() {
        let engine = DefaultPromptAuthoringEngine::new(PlannerQuestionLlm {
            calls: Cell::new(0),
        });
        let mut config = config();
        config.llm.provider = "openai".to_string();
        let output = engine
            .next_turn(PromptTurnInput {
                session: engine.start_session(config).unwrap(),
                user_message: "Create waiting lists per lab.".to_string(),
            })
            .unwrap();
        assert_eq!(output.next_questions[0].id, "scope.initial");

        let output = engine
            .next_turn(PromptTurnInput {
                session: output.session,
                user_message: "All labs need separate lists.".to_string(),
            })
            .unwrap();

        assert!(output.next_questions.is_empty());
        assert_eq!(output.session.phase, PromptPhase::ReviewingDomainModel);
        assert_eq!(engine.llm.calls.get(), 2);
    }

    #[test]
    fn substantial_draft_skips_planner_refresh_after_questions() {
        struct NoPlannerLlm;
        impl LlmCapability for NoPlannerLlm {
            fn complete(&self, _request: LlmRequest) -> Result<LlmResponse, SorlaError> {
                panic!("substantial drafts should not call the planner refresh")
            }
        }

        let engine = DefaultPromptAuthoringEngine::new(NoPlannerLlm);
        let session = PromptSessionState {
            session_id: "substantial-draft-session".to_string(),
            phase: PromptPhase::AskingTargetedQuestions,
            llm: Some(LlmCapabilityConfig {
                provider: "openai".to_string(),
                model: None,
                api_key: None,
                endpoint: None,
                capability_id: None,
            }),
            business_prompt: Some("Build GrowthFit.".to_string()),
            answers_so_far: Vec::new(),
            questions: vec![PromptQuestion {
                id: "scope.thresholds".to_string(),
                text: "What thresholds determine recommendations?".to_string(),
                help: None,
                answer_kind: PromptAnswerKind::FreeText,
                required: true,
                risk: PromptQuestionRisk::Medium,
                depends_on: Vec::new(),
            }],
            assumptions: Vec::new(),
            draft_model: Some(SorDesignDraft {
                summary: "GrowthFit validation system".to_string(),
                records: vec![
                    DraftRecord {
                        name: "idea".to_string(),
                        description: None,
                        fields: vec![DraftField {
                            default: None,
                            name: "idea_id".to_string(),
                            type_name: "uuid".to_string(),
                            required: true,
                            sensitive: false,
                            description: None,
                            rules: None,
                        }],
                    },
                    DraftRecord {
                        name: "experiment".to_string(),
                        description: None,
                        fields: vec![DraftField {
                            default: None,
                            name: "experiment_id".to_string(),
                            type_name: "uuid".to_string(),
                            required: true,
                            sensitive: false,
                            description: None,
                            rules: None,
                        }],
                    },
                ],
                ..SorDesignDraft::default()
            }),
            staged_answers: false,
            update_package: None,
        };

        let output = engine
            .next_turn(PromptTurnInput {
                session,
                user_message: "Build above 80, pivot below 50.".to_string(),
            })
            .expect("substantial draft should advance without planner");

        assert_eq!(output.session.phase, PromptPhase::ReviewingDomainModel);
        assert!(output.next_questions.is_empty());
    }

    #[test]
    fn model_output_accepts_string_assumptions() {
        let output = parse_model_output(
            &serde_json::json!({
                "assistant_message": "Planned.",
                "assumptions": [
                    "Each Greentic lab operates independently and maintains its own waiting list."
                ],
                "draft": {
                    "summary": "Waiting list system",
                    "records": [{
                        "name": "waiting_list_entry",
                        "description": "A waiting list entry.",
                        "fields": [{ "name": "id", "type_name": "string", "required": true, "sensitive": false, "description": null }]
                    }],
                    "relationships": [],
                    "actions": [],
                    "events": [],
                    "projections": [],
                    "policies": [],
                    "approvals": [],
                    "migrations": [],
                    "provider_requirements": []
                },
                "questions": []
            })
            .to_string(),
        )
        .unwrap();

        assert_eq!(output.assumptions[0].id, "llm-assumption-1");
        assert_eq!(
            output.assumptions[0].text,
            "Each Greentic lab operates independently and maintains its own waiting list."
        );
    }

    #[test]
    fn model_output_accepts_loose_assumption_objects() {
        let output = parse_model_output(
            &serde_json::json!({
                "assistant_message": "Planned.",
                "assumptions": [
                    {
                        "name": "coverage",
                        "assumption": "Made-up fields are acceptable for feature coverage.",
                        "certainty": "very likely"
                    },
                    {
                        "description": "All available features should be exercised.",
                        "risk": "high"
                    }
                ],
                "draft": {
                    "summary": "Feature coverage system",
                    "records": [],
                    "relationships": [],
                    "actions": [],
                    "events": [],
                    "projections": [],
                    "policies": [],
                    "approvals": [],
                    "migrations": [],
                    "provider_requirements": []
                },
                "questions": []
            })
            .to_string(),
        )
        .expect("loose assumption objects should normalize");

        assert_eq!(output.assumptions[0].id, "coverage");
        assert_eq!(
            output.assumptions[0].text,
            "Made-up fields are acceptable for feature coverage."
        );
        assert_eq!(
            output.assumptions[0].confidence,
            PromptAssumptionConfidence::Medium
        );
        assert_eq!(output.assumptions[1].id, "llm-assumption-2");
        assert_eq!(
            output.assumptions[1].confidence,
            PromptAssumptionConfidence::High
        );
    }

    #[test]
    fn model_output_defaults_missing_draft_summary() {
        let output = parse_model_output(
            &serde_json::json!({
                "assistant_message": "Planned.",
                "assumptions": [],
                "draft": {
                    "records": [{
                        "name": "user",
                        "fields": [{ "name": "email", "type": "string" }]
                    }]
                },
                "questions": []
            })
            .to_string(),
        )
        .unwrap();

        assert_eq!(output.draft.summary, "");
        assert_eq!(output.draft.records[0].fields[0].type_name, "string");
        assert!(output.draft.records[0].fields[0].required);
    }

    #[test]
    fn llm_prompts_explain_answers_json_objective() {
        let schema = r#"{"title":"schema-must-not-be-inlined"}"#;
        for prompt in [
            prompt_authoring_system_prompt(schema),
            planner_system_prompt(schema),
            answer_generation_system_prompt(schema),
            answer_repair_system_prompt(schema),
        ] {
            assert!(prompt.contains("answers.json"));
            assert!(prompt.contains("greentic-sorla wizard"));
            assert!(prompt.contains("System of Record"));
        }
        assert!(answer_generation_system_prompt(schema).contains("high-quality answers.json"));
        assert!(answer_generation_system_prompt(schema).contains("records"));
        assert!(answer_generation_system_prompt(schema).contains("projections"));
        assert!(planner_system_prompt(schema).contains("specialist review passes"));
        assert!(answer_generation_system_prompt(schema).contains("metric filters match records"));
        assert!(answer_generation_system_prompt(schema).contains("seed/demo-compatible"));
        assert!(answer_generation_system_prompt(schema).contains("return a plain string"));
        assert!(answer_repair_system_prompt(schema).contains("return a plain string"));
        assert!(prompt_authoring_repair_system_prompt(schema).contains("lifecycle status"));
        assert!(!answer_generation_system_prompt(schema).contains(schema));
        assert!(!answer_repair_system_prompt(schema).contains(schema));
        assert!(!planner_system_prompt(schema).contains(schema));
    }

    #[test]
    fn answer_repair_prompt_regenerates_from_draft_without_invalid_answer_blob() {
        let draft = SorDesignDraft {
            summary: "Compact growth system".to_string(),
            ..SorDesignDraft::default()
        };
        let prompt = answer_repair_user_prompt(
            "Build GrowthFit.",
            &[],
            &draft,
            "records.items[0].fields[0] is invalid",
        );

        assert!(prompt.contains("Detailed plan/draft"));
        assert!(prompt.contains("Compact growth system"));
        assert!(prompt.contains("Validation errors"));
        assert!(prompt.contains("Regenerate the complete answers.json"));
        assert!(!prompt.contains("Invalid answers JSON"));
    }

    #[test]
    fn staged_answer_generation_uses_draft_scaffold_without_llm() {
        struct NoAnswerLlm;
        impl LlmCapability for NoAnswerLlm {
            fn complete(&self, _request: LlmRequest) -> Result<LlmResponse, SorlaError> {
                panic!("staged draft scaffold should not call the answer LLM")
            }
        }

        let engine = DefaultPromptAuthoringEngine::new(NoAnswerLlm);
        let session = PromptSessionState {
            session_id: "staged-session".to_string(),
            phase: PromptPhase::ReadyToGenerateAnswers,
            llm: Some(LlmCapabilityConfig {
                provider: "openai".to_string(),
                model: None,
                api_key: None,
                endpoint: None,
                capability_id: None,
            }),
            business_prompt: Some("Build a validation system.".to_string()),
            answers_so_far: Vec::new(),
            questions: Vec::new(),
            assumptions: Vec::new(),
            draft_model: Some(metrics_draft("track revenue metrics", &[])),
            staged_answers: true,
            update_package: None,
        };

        let answers = engine
            .generate_answers(session)
            .expect("staged scaffold should validate");

        assert_eq!(answers["package"]["name"], "prompt-generated-sor");
        assert!(
            answers["records"]["items"]
                .as_array()
                .is_some_and(|records| !records.is_empty())
        );
    }

    #[test]
    fn fallback_questions_cover_lifecycle_roles_metrics_and_authority() {
        let questions =
            fallback_questions_for_prompt("Build an operations system for a service business");
        let ids = questions
            .iter()
            .map(|question| question.id.as_str())
            .collect::<Vec<_>>();

        assert_eq!(ids[0], "records.identity");
        assert!(ids.contains(&"workflow.lifecycle"));
        assert!(ids.contains(&"users.roles"));
        assert!(ids.contains(&"reporting.metrics"));
        assert!(ids.contains(&"integrations.authority"));
    }

    #[test]
    fn answer_response_schema_is_openai_json_schema_object() {
        let LlmResponseFormat::JsonSchema { schema, strict, .. } = answer_response_format() else {
            panic!("answers should request a JSON schema response format");
        };
        assert!(strict);
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["additionalProperties"], false);
        assert!(schema["properties"]["records"].is_object());
        assert!(schema["properties"]["metrics"].is_object());
        assert!(schema["properties"]["operational_indexes"].is_object());
        assert_eq!(
            schema["properties"]["agent_endpoints"]["additionalProperties"],
            false
        );
        assert!(
            schema["properties"]["agent_endpoints"]["properties"]["items"]["items"]["required"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("intent"))
        );
        assert_eq!(
            schema["properties"]["metrics"]["properties"]["items"]["items"]["properties"]["measure"]
                ["properties"]["aggregate"]["enum"][0],
            "count"
        );
        assert!(
            schema["properties"]["records"]["properties"]
                .as_object()
                .unwrap()
                .contains_key("external_ref_system")
        );
        assert_eq!(
            schema["properties"]["records"]["properties"]["items"]["items"]["properties"]["fields"]
                ["items"]["properties"]["authority"]["type"],
            "string"
        );
        assert!(
            schema["required"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("records"))
        );
    }

    #[test]
    fn answer_response_event_fields_match_parser_after_normalization() {
        let LlmResponseFormat::JsonSchema { schema, .. } = answer_response_format() else {
            panic!("answers should request a JSON schema response format");
        };
        let field_schema = &schema["properties"]["events"]["properties"]["items"]["items"]["properties"]
            ["emits"]["items"];
        assert_eq!(field_schema["type"], "object");
        assert_eq!(field_schema["additionalProperties"], false);
        assert_eq!(field_schema["properties"]["name"]["type"], "string");
        assert_eq!(field_schema["properties"]["type"]["type"], "string");
        let required = field_schema["required"].as_array().unwrap();
        assert!(required.contains(&serde_json::json!("name")));
        assert!(required.contains(&serde_json::json!("type")));

        let mut answers = serde_json::json!({
            "events": {"enabled": true, "items": [{
                "name": "product_published", "record": "product",
                "kind": "commercial_event",
                "emits": [{"name": "product_id", "type": "uuid"}]
            }]}
        });
        normalize_answers_json_for_validation(&mut answers);
        let events: crate::EventAnswers =
            serde_json::from_value(answers["events"].clone()).unwrap();
        assert_eq!(events.items[0].emits[0].name, "product_id");
        assert_eq!(events.items[0].emits[0].type_name, "uuid");
    }

    #[test]
    fn authoring_response_schema_uses_strict_structured_outputs() {
        let LlmResponseFormat::JsonSchema { schema, strict, .. } = authoring_response_format()
        else {
            panic!("authoring should request a JSON schema response format");
        };
        assert!(strict);
        assert_openai_strict_object_schemas(&schema);
    }

    #[test]
    fn answer_response_schema_uses_openai_strict_object_shapes() {
        let LlmResponseFormat::JsonSchema { schema, strict, .. } = answer_response_format() else {
            panic!("answers should request a JSON schema response format");
        };
        assert!(strict);
        assert_openai_strict_object_schemas(&schema);
    }

    fn assert_openai_strict_object_schemas(schema: &serde_json::Value) {
        match schema {
            serde_json::Value::Object(map) => {
                if schema_type_includes_object(map.get("type")) {
                    assert_eq!(
                        map.get("additionalProperties"),
                        Some(&serde_json::Value::Bool(false)),
                        "object schema must set additionalProperties false: {schema}"
                    );
                    if let Some(properties) =
                        map.get("properties").and_then(serde_json::Value::as_object)
                    {
                        let required = map
                            .get("required")
                            .and_then(serde_json::Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(serde_json::Value::as_str)
                            .map(str::to_string)
                            .collect::<std::collections::BTreeSet<_>>();
                        for key in properties.keys() {
                            assert!(
                                required.contains(key),
                                "strict object schema must require property `{key}`: {schema}"
                            );
                        }
                    }
                }
                for child in map.values() {
                    assert_openai_strict_object_schemas(child);
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    assert_openai_strict_object_schemas(item);
                }
            }
            _ => {}
        }
    }

    pub(super) fn endpoint_contract_answers() -> serde_json::Value {
        let mut answers = waiting_list_answers_from_draft();
        for endpoint in answers["agent_endpoints"]["items"].as_array_mut().unwrap() {
            let example_object = |fields: &serde_json::Value| {
                let mut object = serde_json::Map::new();
                for field in fields.as_array().unwrap() {
                    let value = match field["type"].as_str().unwrap() {
                        "integer" => serde_json::json!(1),
                        "array" => serde_json::json!([]),
                        "email" => serde_json::json!("operator@example.com"),
                        "uuid" => serde_json::json!("00000000-0000-4000-8000-000000000001"),
                        _ => serde_json::json!("example-value"),
                    };
                    object.insert(field["name"].as_str().unwrap().to_string(), value);
                }
                serde_json::Value::Object(object)
            };
            let input = example_object(&endpoint["inputs"]);
            let output = example_object(&endpoint["outputs"]);
            endpoint["examples"] = serde_json::json!([{
                "name":"representative-request", "summary":"A representative request and response.",
                "input_json":input.to_string(), "expected_output_json":output.to_string()
            }]);
            let execution = endpoint
                .as_object_mut()
                .unwrap()
                .remove("execution")
                .unwrap();
            endpoint["execution_json"] = serde_json::json!(execution.to_string());
        }
        answers
    }

    struct EndpointRepairLlm {
        calls: Cell<usize>,
        always_incomplete: bool,
    }

    impl LlmCapability for EndpointRepairLlm {
        fn complete(&self, request: LlmRequest) -> Result<LlmResponse, SorlaError> {
            let call = self.calls.get();
            self.calls.set(call + 1);
            let mut answers = endpoint_contract_answers();
            if call == 0 || self.always_incomplete {
                for endpoint in answers["agent_endpoints"]["items"].as_array_mut().unwrap() {
                    endpoint["outputs"] = serde_json::json!([]);
                    endpoint["examples"] = serde_json::json!([]);
                }
            } else {
                assert!(
                    request
                        .messages
                        .iter()
                        .any(|m| m.content.contains("has no examples"))
                );
                assert!(
                    request
                        .messages
                        .iter()
                        .any(|m| m.content.contains("has no outputs"))
                );
            }
            Ok(LlmResponse {
                content: answers.to_string(),
                usage: None,
            })
        }
    }

    fn staged_contract_draft() -> SorDesignDraft {
        serde_json::from_value(serde_json::json!({
            "summary":"Manage entries", "records":[{"name":"entry", "fields":[
                {"name":"id","type":"uuid","required":true},
                {"name":"caption","type":"string","required":true}
            ]}], "actions":[{"name":"insert"},{"name":"amend"},{"name":"fetch"},{"name":"browse"}]
        }))
        .unwrap()
    }

    fn typed_staged_contracts() -> Value {
        let items = [("insert","create"),("amend","update"),("fetch","get"),("browse","query")]
            .into_iter().map(|(id,kind)| {
                let mut inputs=Vec::new(); let mut input=serde_json::json!({});
                if matches!(kind,"get"|"update") {
                    inputs.push(serde_json::json!({"name":"id","type":"uuid","required":true}));
                    input["id"]=serde_json::json!("11111111-1111-4111-8111-111111111111");
                }
                if matches!(kind,"create"|"update") {
                    inputs.push(serde_json::json!({"name":"caption","type":"string","required":true}));
                    input["caption"]=serde_json::json!("Example");
                }
                if kind == "query" {
                    inputs.push(serde_json::json!({"name":"limit","type":"integer","required":false}));
                    inputs.push(serde_json::json!({"name":"offset","type":"integer","required":false}));
                }
                let mut operation=serde_json::json!({"kind":kind,"record":"entry","collection":"entries","inputs":inputs,"select":["id","caption"]});
                if matches!(kind,"get"|"update") { operation["where"]=serde_json::json!({"id":"$input.id"}); }
                if kind=="update" { operation["values"]=serde_json::json!({"caption":"$input.caption"}); }
                let output=if kind=="query" {serde_json::json!({"items":[],"limit":50,"offset":0,"total":0})}
                    else {serde_json::json!({"id":"11111111-1111-4111-8111-111111111111","caption":"Example"})};
                serde_json::json!({"id":id,"title":id,"intent":"Manage an entry","backing":{"actions":[id]},"operation_json":operation.to_string(),"inputs":[],"outputs":[],"execution_json":null,
                    "examples":[{"name":"example","summary":"An entry request","input_json":input.to_string(),"expected_output_json":output.to_string()}]})
            }).collect::<Vec<_>>();
        serde_json::json!({"enabled":true,"items":items})
    }

    struct StagedEndpointLlm {
        calls: Cell<usize>,
        drop_endpoint: bool,
    }

    impl LlmCapability for StagedEndpointLlm {
        fn complete(&self, request: LlmRequest) -> Result<LlmResponse, SorlaError> {
            self.calls.set(self.calls.get() + 1);
            let Some(LlmResponseFormat::JsonSchema { name, .. }) = request.response_format else {
                panic!("expected endpoint-only structured output");
            };
            assert_eq!(name, "greentic_sorla_endpoint_contract_batch");
            let mut endpoints = typed_staged_contracts();
            if self.drop_endpoint {
                endpoints["items"].as_array_mut().unwrap().pop();
            }
            Ok(LlmResponse {
                content: serde_json::json!({
                    "agent_endpoints":endpoints,
                    "records":{"items":[]}, "actions":[],
                })
                .to_string(),
                usage: None,
            })
        }
    }

    #[test]
    fn real_provider_completes_endpoints_on_both_deterministic_generation_paths() {
        for staged in [false, true] {
            let engine = DefaultPromptAuthoringEngine::new(StagedEndpointLlm {
                calls: Cell::new(0),
                drop_endpoint: false,
            });
            let mut session = engine.start_session(config()).unwrap();
            session.business_prompt = Some("Track a waiting list".into());
            session.llm.as_mut().unwrap().provider = "openai".into();
            session.staged_answers = staged;
            session.draft_model = Some(staged_contract_draft());
            let mut baseline = answers_from_draft(session.draft_model.as_ref().unwrap());
            normalize_answers_json_for_validation(&mut baseline);
            let answers = engine
                .generate_answers(session)
                .expect("complete the staged contracts");
            assert_eq!(engine.llm.calls.get(), 1);
            for (key, value) in baseline.as_object().unwrap() {
                if key != "agent_endpoints" {
                    assert_eq!(&answers[key], value, "reviewed {key} changed");
                }
            }
            validate_generated_answers_document(&answers).unwrap();
            assert_eq!(
                answers["agent_endpoints"]["items"]
                    .as_array()
                    .unwrap()
                    .len(),
                4
            );
        }
    }

    #[test]
    fn deterministic_generation_cannot_fall_back_to_dropped_or_incomplete_endpoints() {
        let engine = DefaultPromptAuthoringEngine::new(StagedEndpointLlm {
            calls: Cell::new(0),
            drop_endpoint: true,
        });
        let mut session = engine.start_session(config()).unwrap();
        session.business_prompt = Some("Track a waiting list".into());
        session.llm.as_mut().unwrap().provider = "openai".into();
        session.draft_model = Some(staged_contract_draft());
        let error = engine.generate_answers(session).unwrap_err();
        assert_eq!(engine.llm.calls.get(), endpoint_batches::MAX_BATCH_ATTEMPTS);
        assert!(error.contains("browse"), "{error}");
        assert!(error.contains("must retain"), "{error}");
    }

    #[test]
    fn endpoint_parser_warnings_trigger_repair_before_generated_answers_are_accepted() {
        let llm = EndpointRepairLlm {
            calls: Cell::new(0),
            always_incomplete: false,
        };
        let answers = generate_answers_with_repair(
            &llm,
            &default_llm_config(),
            "Build a waiting list",
            &[],
            &SorDesignDraft::default(),
        )
        .expect("endpoint contracts should be repaired");
        assert_eq!(llm.calls.get(), 2);
        let model = crate::normalize_answers(answers.clone(), NormalizeOptions).unwrap();
        let parsed = crate::parse_sorla_yaml(crate::ParseSorlaInput {
            source_yaml: model.source_yaml,
            source_path: None,
        })
        .unwrap();
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        assert_eq!(
            answers["agent_endpoints"]["items"][0]["examples"][0]["expected_output"]["position"],
            1
        );
    }

    #[test]
    fn incomplete_endpoint_contracts_are_rejected_after_bounded_repairs() {
        let llm = EndpointRepairLlm {
            calls: Cell::new(0),
            always_incomplete: true,
        };
        let error = generate_answers_with_repair(
            &llm,
            &default_llm_config(),
            "Build a waiting list",
            &[],
            &SorDesignDraft::default(),
        )
        .unwrap_err();
        assert_eq!(llm.calls.get(), 1 + MAX_ANSWER_REPAIRS);
        assert!(error.contains("has no examples"), "{error}");
        assert!(error.contains("has no outputs"), "{error}");
    }

    #[test]
    fn endpoint_normalization_preserves_canonical_execution_examples_and_indexes() {
        let mut answers = endpoint_contract_answers();
        normalize_answers_json_for_validation(&mut answers);
        let endpoint = answers["agent_endpoints"]["items"][0].clone();
        let indexes = answers["operational_indexes"].clone();
        normalize_answers_json_for_validation(&mut answers);
        assert_eq!(answers["agent_endpoints"]["items"][0], endpoint);
        assert_eq!(answers["operational_indexes"], indexes);
        validate_generated_answers_document(&answers).expect("native contracts remain valid");
    }

    #[test]
    fn strict_response_schema_allows_endpoint_examples_and_executable_contracts() {
        let LlmResponseFormat::JsonSchema { schema, .. } = answer_response_format() else {
            unreachable!()
        };
        let endpoint = &schema["properties"]["agent_endpoints"]["properties"]["items"]["items"];
        for key in [
            "outputs",
            "examples",
            "backing",
            "execution_json",
            "agent_visibility",
            "risk",
            "approval",
        ] {
            assert!(endpoint["properties"].get(key).is_some(), "missing {key}");
            assert!(
                endpoint["required"]
                    .as_array()
                    .unwrap()
                    .contains(&serde_json::json!(key))
            );
        }
        assert_eq!(
            endpoint["properties"]["examples"]["items"]["properties"]["input_json"]["type"],
            "string"
        );
        assert!(
            schema["properties"]["actions"]["items"]["properties"]
                .get("name")
                .is_some()
        );
        assert!(
            schema["properties"]["events"]["properties"]
                .get("items")
                .is_some()
        );
        assert!(
            schema["properties"]["operational_indexes"]["properties"]
                .get("indexes")
                .is_some()
        );
        assert!(endpoint["properties"].get("operation_json").is_some());
        let output = &endpoint["properties"]["outputs"]["items"]["properties"];
        assert!(output.get("required").is_none());
        assert!(output.get("sensitive").is_none());
        for kind in schema["properties"]["operational_indexes"]["properties"]["indexes"]["items"]["properties"]["kind"]["enum"].as_array().unwrap() {
            serde_json::from_value::<crate::sorla_ast::OperationalIndexKind>(kind.clone())
                .expect("strict schema index kind must exist in the language");
        }
        assert_openai_strict_object_schemas(&schema);
    }

    #[test]
    fn structured_generation_can_express_preserved_rules_permissions_and_metric_filters() {
        let schema = answers_response_schema_json();
        let fields = &schema["properties"]["records"]["properties"]["items"]["items"]["properties"]
            ["fields"]["items"]["properties"];
        assert!(fields["rules"]["properties"].get("unique").is_some());
        assert!(
            schema["properties"]["records"]["properties"]["items"]["items"]["properties"]["access"]
                ["properties"]
                .get("read")
                .is_some()
        );
        assert!(schema["properties"]["metrics"]["properties"]["items"]["items"]["properties"]["filters"]["items"]["properties"].get("value").is_some());
    }

    #[test]
    fn generated_fallback_endpoints_cannot_bypass_contract_validation() {
        let mut answers = endpoint_contract_answers();
        answers["agent_endpoints"]["items"] = serde_json::json!([]);
        answers["agent_endpoints"]["enabled"] = serde_json::json!(false);
        let error = validate_generated_answers_document(&answers).unwrap_err();
        assert!(error.contains("has no examples"), "{error}");
        assert!(error.contains("has no outputs"), "{error}");
    }

    #[test]
    fn invalid_answers_are_repaired_with_llm_before_returning() {
        let engine = DefaultPromptAuthoringEngine::new(RepairPromptLlm {
            calls: Cell::new(0),
        });
        let mut session = engine.start_session(config()).unwrap();
        session.business_prompt = Some("Repair a bad draft".to_string());
        session.llm = Some(LlmCapabilityConfig {
            provider: "openai".to_string(),
            model: None,
            api_key: None,
            endpoint: None,
            capability_id: None,
        });
        session.draft_model = Some(SorDesignDraft {
            summary: "Invalid draft".to_string(),
            records: Vec::new(),
            events: vec![DraftEvent {
                record: None,
                name: "orphan_event".to_string(),
                description: None,
            }],
            projections: vec![DraftProjection {
                record: None,
                source_event: None,
                name: "orphan_projection".to_string(),
                description: None,
            }],
            ..SorDesignDraft::default()
        });

        let answers = engine.generate_answers(session).expect("repair succeeds");
        crate::normalize_answers(answers.clone(), NormalizeOptions)
            .expect("repaired answers normalize");
        assert_eq!(answers["package"]["name"], "repaired-sor");
    }

    fn session_with_damaged_draft(
        engine: &DefaultPromptAuthoringEngine<RedraftAfterAnswerFailureLlm>,
    ) -> PromptSessionState {
        let mut session = engine.start_session(config()).unwrap();
        session.business_prompt = Some("Build a case system.".to_string());
        session.llm = Some(LlmCapabilityConfig {
            provider: "openai".to_string(),
            model: None,
            api_key: None,
            endpoint: None,
            capability_id: None,
        });
        session.draft_model = Some(SorDesignDraft {
            summary: "Damaged draft".to_string(),
            ..SorDesignDraft::default()
        });
        session
    }

    #[test]
    fn answer_generation_builds_from_the_refreshed_draft_after_exhausted_repair() {
        let engine = DefaultPromptAuthoringEngine::new(RedraftAfterAnswerFailureLlm {
            calls: Cell::new(0),
            refreshed_draft_has_records: true,
            planner_called: Cell::new(false),
        });
        let session = session_with_damaged_draft(&engine);

        let answers = engine
            .generate_answers(session)
            .expect("the refreshed draft yields valid answers");

        validate_answers_document(&answers).expect("refreshed-draft answers validate");
        // Not the model's answers: the refreshed draft is used directly.
        assert_eq!(answers["package"]["name"], "prompt-generated-sor");
        // One generation plus the repairs, then the planner refresh. The
        // second round of answer calls must not happen.
        assert_eq!(engine.llm.calls.get(), 1 + MAX_ANSWER_REPAIRS + 1);
    }

    #[test]
    fn answer_generation_asks_the_model_again_when_the_refreshed_draft_has_no_records() {
        let engine = DefaultPromptAuthoringEngine::new(RedraftAfterAnswerFailureLlm {
            calls: Cell::new(0),
            refreshed_draft_has_records: false,
            planner_called: Cell::new(false),
        });
        let session = session_with_damaged_draft(&engine);

        let answers = engine
            .generate_answers(session)
            .expect("the second round should succeed");

        assert_eq!(answers["package"]["name"], "redrafted-sor");
        // Generation, repair, planner refresh, then a second generation.
        assert_eq!(engine.llm.calls.get(), 1 + MAX_ANSWER_REPAIRS + 1 + 1);
    }

    struct AlwaysInvalidAnswersLlm {
        calls: Cell<usize>,
    }

    impl LlmCapability for AlwaysInvalidAnswersLlm {
        fn complete(&self, request: LlmRequest) -> Result<LlmResponse, SorlaError> {
            assert!(
                !request.system_prompt.contains("planning step"),
                "a valid draft must not trigger a planner refresh"
            );
            self.calls.set(self.calls.get() + 1);
            Ok(LlmResponse {
                content: serde_json::json!({
                    "records": { "default_source": "support_ticket_system", "items": [] }
                })
                .to_string(),
                usage: None,
            })
        }
    }

    #[test]
    fn a_draft_with_zero_length_limits_still_yields_deterministic_answers() {
        let ph = |max_length: u64, min_length: u64| {
            serde_json::json!({
                "after": "", "before": "", "max": "", "max_length": max_length,
                "min": "", "min_length": min_length, "pattern": "",
                "precision": 0, "scale": 0, "unique": false
            })
        };
        let mut question = field("question", "string");
        question.rules = Some(ph(0, 1));
        let draft = SorDesignDraft {
            summary: "Document review".to_string(),
            records: vec![record("document_review", "A review", &[question])],
            ..SorDesignDraft::default()
        };

        let answers = generate_staged_answers_from_draft(&draft)
            .expect("max_length 0 is a placeholder, not a limit");

        let rules = &answers["records"]["items"][0]["fields"][0]["rules"];
        assert!(rules.get("max_length").is_none());
    }

    #[test]
    fn an_unknown_projection_mode_becomes_current_state() {
        let mut answers = waiting_list_answers_from_draft();
        answers["projections"]["mode"] = serde_json::json!("eventual");
        if let Some(item) = answers["projections"]["items"].get_mut(0) {
            item["mode"] = serde_json::json!("eventual");
        }

        normalize_answers_json_for_validation(&mut answers);

        assert_eq!(answers["projections"]["mode"], "current-state");
        if let Some(item) = answers["projections"]["items"].get(0) {
            assert_eq!(item["mode"], "current-state");
        }
    }

    #[test]
    fn a_known_projection_mode_is_kept() {
        let mut answers = waiting_list_answers_from_draft();
        answers["projections"]["mode"] = serde_json::json!("audit-trail");

        normalize_answers_json_for_validation(&mut answers);

        assert_eq!(answers["projections"]["mode"], "audit-trail");
    }

    #[test]
    fn an_unknown_provider_category_becomes_its_only_valid_value() {
        let mut answers = waiting_list_answers_from_draft();
        answers["providers"]["storage_category"] = serde_json::json!("sql");
        answers["providers"]["external_ref_category"] = serde_json::json!("crm");

        normalize_answers_json_for_validation(&mut answers);

        assert_eq!(answers["providers"]["storage_category"], "storage");
        assert_eq!(
            answers["providers"]["external_ref_category"],
            "external-ref"
        );
    }

    #[test]
    fn a_missing_provider_category_stays_missing() {
        let mut answers = waiting_list_answers_from_draft();
        answers["providers"]
            .as_object_mut()
            .unwrap()
            .remove("external_ref_category");

        normalize_answers_json_for_validation(&mut answers);

        assert!(answers["providers"].get("external_ref_category").is_none());
    }

    #[test]
    fn a_metric_filter_without_an_operator_gets_equals() {
        let mut answers = waiting_list_answers_from_draft();
        answers["metrics"]["items"][0]["filters"] =
            serde_json::json!([{ "field": "status", "value": "paid" }]);

        normalize_metric_filter_operators(&mut answers);

        assert_eq!(
            answers["metrics"]["items"][0]["filters"][0]["operator"],
            "equals"
        );
    }

    #[test]
    fn answer_generation_uses_the_reviewed_draft_without_calling_the_model() {
        let engine = DefaultPromptAuthoringEngine::new(AlwaysInvalidAnswersLlm {
            calls: Cell::new(0),
        });
        let mut session = engine.start_session(config()).unwrap();
        session.business_prompt = Some("Track a waiting list.".to_string());
        session.llm = Some(LlmCapabilityConfig {
            provider: "openai".to_string(),
            model: None,
            api_key: None,
            endpoint: None,
            capability_id: None,
        });
        session.draft_model = Some(SorDesignDraft {
            summary: "Support ticket system of record".to_string(),
            records: vec![record(
                "ticket",
                "A support ticket",
                &[field("id", "uuid"), field("title", "string")],
            )],
            ..SorDesignDraft::default()
        });

        let answers = engine
            .generate_answers(session)
            .expect("the reviewed draft yields valid answers");

        validate_answers_document(&answers).expect("draft answers validate");
        // A draft with records is turned into answers deterministically, so a
        // reasoning model is never asked to rewrite the whole document.
        assert_eq!(engine.llm.calls.get(), 0);
    }

    #[test]
    fn generated_answers_normalizer_flattens_localized_string_maps() {
        let mut answers = waiting_list_answers_from_draft();
        answers["package"]["name"] = serde_json::json!({ "en": "waiting-list" });
        answers["actions"][0]["description"] =
            serde_json::json!({ "en": "Add a user to the waiting list." });
        answers["metrics"]["items"][0]["label"] = serde_json::json!({ "en": "Waiting list size" });
        answers["records"]["items"][0]["fields"][0]["description"] =
            serde_json::json!({ "en": "Stable entry identifier." });
        answers["agent_endpoints"]["items"][0]["side_effects"][0] =
            serde_json::json!({ "en": "action.join_waiting_list" });
        answers["agent_endpoints"]["items"][0]["authorization"] = serde_json::json!({
            "roles": {
                "any_of": "admin"
            }
        });
        answers["ontology"] = serde_json::json!({
            "concepts": ["Organization"],
            "relationships": [],
            "constraints": []
        });

        normalize_answers_json_for_validation(&mut answers);

        assert_eq!(answers["package"]["name"], "waiting-list");
        assert_eq!(
            answers["actions"][0]["description"],
            "Add a user to the waiting list."
        );
        assert_eq!(answers["metrics"]["items"][0]["label"], "Waiting list size");
        assert_eq!(
            answers["records"]["items"][0]["fields"][0]["description"],
            "Stable entry identifier."
        );
        assert_eq!(
            answers["agent_endpoints"]["items"][0]["side_effects"][0],
            "action.join_waiting_list"
        );
        assert_eq!(
            answers["agent_endpoints"]["items"][0]["authorization"]["roles"]["any_of"],
            serde_json::json!(["admin"])
        );
        assert_eq!(answers["ontology"]["concepts"][0]["id"], "organization");
        assert_eq!(answers["ontology"]["concepts"][0]["kind"], "entity");
        crate::normalize_answers(answers, NormalizeOptions)
            .expect("normalized answers should deserialize and validate");
    }

    #[test]
    fn answer_validation_reports_shape_errors_before_serde_stops() {
        let mut answers = waiting_list_answers_from_draft();
        answers["agent_endpoints"]["items"][0]
            .as_object_mut()
            .unwrap()
            .remove("intent");
        answers["agent_endpoints"]["items"][0]["inputs"][0]["name"] = serde_json::Value::Null;

        let error = validate_answers_document(&answers).expect_err("answers should be invalid");

        assert!(error.contains("agent_endpoints.items[0].intent: missing required string"));
        assert!(error.contains(
            "agent_endpoints.items[0].inputs[0].name: expected non-empty string, got null"
        ));
        assert!(error.contains("failed to parse answers document"));
    }

    #[test]
    fn answer_validation_reports_ontology_object_array_shape_errors() {
        let mut answers = waiting_list_answers_from_draft();
        answers["ontology"] = serde_json::json!({
            "concepts": [
                { "id": "organization" },
                42
            ],
            "relationships": [
                { "id": "owns", "from": "organization" }
            ],
            "constraints": []
        });

        let error = validate_answers_document(&answers).expect_err("answers should be invalid");

        assert!(error.contains("ontology.concepts[0].kind: missing required string"));
        assert!(error.contains("ontology.concepts[1]: expected object, got number"));
        assert!(error.contains("ontology.relationships[0].to: missing required string"));
    }

    #[test]
    fn generated_answers_normalizer_preserves_metric_source_objects() {
        let mut answers = answers_from_draft(&metrics_draft("track revenue metrics", &[]));
        let source_before = answers["metrics"]["items"][0]["source"].clone();

        normalize_answers_json_for_validation(&mut answers);

        assert_eq!(answers["metrics"]["items"][0]["source"], source_before);
        assert!(answers["metrics"]["items"][0]["source"]["kind"].is_string());
        assert!(answers["metrics"]["items"][0]["source"]["name"].is_string());
    }

    #[test]
    fn generated_answers_normalizer_fills_recoverable_llm_omissions() {
        let mut answers = answers_from_draft(&metrics_draft("track revenue metrics", &[]));
        answers["package"].as_object_mut().unwrap().remove("name");
        answers["metrics"]["items"][0]["time"]
            .as_object_mut()
            .unwrap()
            .remove("grain");
        answers["metrics"]["items"][0]["time"]
            .as_object_mut()
            .unwrap()
            .remove("field");
        answers["metrics"]["items"][0]["filters"][0]
            .as_object_mut()
            .unwrap()
            .remove("field");
        answers["records"]["items"][0]["fields"][0]["references"] = serde_json::json!({
            "record": "order"
        });
        answers["actions"] = serde_json::json!([
            { "title": "Approve campaign spend", "description": "Approve campaign spend before launch." }
        ]);

        normalize_answers_json_for_validation(&mut answers);

        assert_eq!(answers["package"]["name"], "prompt-generated-sor");
        assert_eq!(answers["metrics"]["items"][0]["time"]["grain"], "month");
        assert_eq!(
            answers["metrics"]["items"][0]["time"]["field"],
            "recognized_at"
        );
        assert_eq!(
            answers["metrics"]["items"][0]["filters"][0]["field"],
            "status"
        );
        assert_eq!(
            answers["records"]["items"][0]["fields"][0]["references"]["field"],
            "id"
        );
        assert_eq!(answers["actions"][0]["name"], "approve_campaign_spend");
        crate::normalize_answers(answers, NormalizeOptions)
            .expect("recoverable LLM omissions should validate after normalization");
    }

    #[test]
    fn generated_answers_normalizer_fills_missing_fields_without_record_context() {
        let mut answers = answers_from_draft(&metrics_draft("track revenue metrics", &[]));
        answers["metrics"]["items"] = serde_json::json!([
            {
                "name": "event_count",
                "source": { "kind": "event", "name": "unknown_event" },
                "measure": { "aggregate": "count" },
                "filters": [{ "operator": "equals", "value": "active" }],
                "time": { "grain": "day" }
            }
        ]);
        answers["records"]["items"][0]["fields"][0]["references"] = serde_json::json!({
            "record": "",
            "field": "order_id"
        });
        answers["migrations"] = serde_json::json!({
            "compatibility": "additive",
            "items": [{
                "name": "fill_missing_value",
                "backfills": [{ "record": "unknown_record", "default": "unknown" }]
            }]
        });

        normalize_answers_json_for_validation(&mut answers);

        assert_eq!(
            answers["metrics"]["items"][0]["time"]["field"],
            "occurred_at"
        );
        assert_eq!(
            answers["metrics"]["items"][0]["filters"][0]["field"],
            "status"
        );
        assert!(
            answers["records"]["items"][0]["fields"][0]
                .as_object()
                .unwrap()
                .get("references")
                .is_none()
        );
        assert_eq!(
            answers["migrations"]["items"][0]["backfills"][0]["field"],
            "id"
        );
        let error = crate::normalize_answers(answers, NormalizeOptions)
            .expect_err("semantic references may still be invalid");
        assert!(!error.contains("missing field `field`"));
    }

    #[test]
    fn generated_answers_normalizer_infers_conventional_record_references() {
        let mut answers = waiting_list_answers_from_draft();
        answers["records"]["items"][1]["fields"][1]
            .as_object_mut()
            .unwrap()
            .remove("references");

        normalize_answers_json_for_validation(&mut answers);

        assert_eq!(
            answers["records"]["items"][1]["fields"][1]["references"],
            serde_json::json!({
                "record": "lab",
                "field": "lab_id"
            })
        );
        crate::normalize_answers(answers, NormalizeOptions)
            .expect("inferred record reference should validate");
    }

    #[test]
    fn generated_answers_normalizer_rewrites_unknown_metric_dependencies() {
        let mut answers = answers_from_draft(&metrics_draft(
            "track revenue costs signup conversion metrics",
            &[],
        ));
        answers["metrics"]["items"] = serde_json::json!([
            {
                "name": "waitlist_signups",
                "source": { "kind": "record", "name": "order" },
                "measure": { "aggregate": "count" },
                "time": { "field": "recognized_at", "grain": "month" },
                "depends_on": []
            },
            {
                "name": "signup_conversion_rate",
                "formula": "waitlist_signups / visitors",
                "depends_on": ["ExperimentMetric"]
            }
        ]);

        normalize_answers_json_for_validation(&mut answers);

        assert_eq!(
            answers["metrics"]["items"][1]["depends_on"],
            serde_json::json!(["waitlist_signups"])
        );
        crate::normalize_answers(answers, NormalizeOptions)
            .expect("unknown metric dependencies should be normalized");
    }

    #[test]
    fn generated_answers_normalizer_declares_referenced_endpoint_policies() {
        let mut answers = waiting_list_answers_from_draft();
        answers["policies"] = serde_json::json!({ "items": [] });
        answers["agent_endpoints"]["items"][0]["authorization"] = serde_json::json!({
            "policies": ["tenant_isolation_policy"]
        });

        normalize_answers_json_for_validation(&mut answers);

        assert!(
            answers["policies"]
                .as_array()
                .unwrap()
                .iter()
                .any(|policy| policy["name"] == "tenant_isolation_policy")
        );
        crate::normalize_answers(answers, NormalizeOptions)
            .expect("referenced endpoint policies should be declared");
    }

    #[test]
    fn generated_answers_normalizer_fills_operational_indexes_schema() {
        let mut answers = waiting_list_answers_from_draft();
        answers["operational_indexes"]
            .as_object_mut()
            .unwrap()
            .remove("schema");

        normalize_answers_json_for_validation(&mut answers);

        assert_eq!(
            answers["operational_indexes"]["schema"],
            "greentic.sorla.operational-indexes.v1"
        );
        crate::normalize_answers(answers, NormalizeOptions)
            .expect("operational indexes schema should be defaulted");
    }
}

#[cfg(test)]
mod placeholder_rule_tests {
    use super::*;

    fn placeholder_rules() -> serde_json::Value {
        serde_json::json!({
            "after": "", "before": "", "max": "", "min": "", "pattern": "",
            "max_length": 1_000_000, "min_length": 0,
            "precision": 0, "scale": 0, "unique": true
        })
    }

    #[test]
    fn placeholder_rules_are_stripped_per_field_type() {
        let mut answers = serde_json::json!({
            "records": { "items": [{ "name": "ticket", "fields": [
                { "name": "id", "type": "uuid", "rules": placeholder_rules() },
                { "name": "created_at", "type": "datetime", "rules": placeholder_rules() },
                { "name": "amount", "type": "decimal",
                  "rules": { "precision": 12, "scale": 2, "after": "" } }
            ]}]}
        });
        strip_inapplicable_field_rules(&mut answers);
        let fields = &answers["records"]["items"][0]["fields"];
        assert_eq!(
            fields[0]["rules"],
            serde_json::json!({ "max_length": 1_000_000, "min_length": 0, "unique": true })
        );
        assert_eq!(fields[1]["rules"], serde_json::json!({ "unique": true }));
        assert_eq!(
            fields[2]["rules"],
            serde_json::json!({ "precision": 12, "scale": 2 })
        );
    }

    #[test]
    fn a_draft_whose_every_field_carries_placeholder_rules_still_falls_back() {
        let draft: SorDesignDraft = serde_json::from_value(serde_json::json!({
            "summary": "Support ticket ledger.",
            "records": [{
                "name": "ticket",
                "description": "A support ticket.",
                "fields": [
                    { "name": "id", "type_name": "uuid", "required": true,
                      "description": "Ticket id.", "rules": placeholder_rules() },
                    { "name": "title", "type_name": "string", "required": true,
                      "description": "Ticket title.", "rules": placeholder_rules() },
                    { "name": "created_at", "type_name": "datetime", "required": true,
                      "description": "When it was opened.", "rules": placeholder_rules() }
                ]
            }]
        }))
        .expect("draft");
        let answers = generate_staged_answers_from_draft(&draft)
            .expect("placeholder rules must not defeat the draft fallback");
        assert!(validate_answers_document(&answers).is_ok());
    }
}

#[cfg(test)]
#[path = "cpq_replay_tests.rs"]
mod cpq_replay_tests;

#[cfg(test)]
mod reviewed_base_regression_tests {
    use super::*;
    #[test]
    fn reviewed_asset_dependency_answers_base_preserves_reviewed_tables() {
        let draft: SorDesignDraft =
            serde_json::from_str(include_str!("fixtures/reviewed-asset-dependencies.json"))
                .unwrap();
        let answers = reviewed_answers_base(&draft).expect(
            "A reviewed schema must reach endpoint completion without a whole-model rewrite",
        );
        let original = serde_json::to_value(&draft).unwrap();
        assert!(design_preservation_errors(&answers, &original).is_empty());
        assert!(
            validate_generated_answers_preserving_design(&answers, &draft).is_err(),
            "Incomplete endpoint contracts must still be rejected at the public generation boundary"
        );
        assert!(
            answers["events"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["name"] == "dependency_deleted")
        );
        assert!(
            answers["projections"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["name"] == "dependency_removal_index")
        );
    }
}
