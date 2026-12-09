// Generated WIT bindings + world export glue are wasm-only. The native rlib
// build (used by the unit tests and the sibling integration tests) keeps the
// pure JSON-boundary API and never pulls in `wit-bindgen`'s wasm runtime.
#[cfg(target_arch = "wasm32")]
#[allow(warnings)]
mod bindings;
#[cfg(target_arch = "wasm32")]
mod component;

use base64::Engine as _;
use greentic_sorla_lib::prompt::{
    DefaultPromptAuthoringEngine, LlmCapability, LlmCapabilityConfig, PromptAuthoringEngine,
    PromptSessionConfig, PromptSessionState, PromptTurnInput, UpdatePackageRef,
};
// Only the native deterministic stub (`DesignerPromptLlm`) names these; the
// wasm build routes through `crate::component::HostLlm` instead.
#[cfg(not(target_arch = "wasm32"))]
use greentic_sorla_lib::prompt::{LlmRequest, LlmResponse};
use greentic_sorla_lib::{
    ApplyPatchInput, ConceptViewInput, ConceptViewMode, DEFAULT_DESIGNER_COMPONENT_OPERATION,
    DEFAULT_DESIGNER_COMPONENT_REF, DesignerNodeType, DesignerNodeTypeOptions, NormalizeOptions,
    NormalizedSorlaModel, PackBuildOptions, ParseSorlaInput, PreviewOptions, ProposePatchInput,
    RendererCapabilities, ValidateOptions, apply_sorla_patch, build_gtpack_entries,
    generate_concept_view, generate_preview,
    list_designer_node_types as list_designer_node_types_from_model, normalize_answers,
    parse_sorla_yaml, propose_patch_from_instruction,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DesignerExtensionManifest {
    #[serde(rename = "apiVersion")]
    pub api_version: &'static str,
    pub kind: &'static str,
    pub metadata: DesignerExtensionMetadata,
    pub engine: serde_json::Value,
    pub capabilities: serde_json::Value,
    pub runtime: serde_json::Value,
    pub contributions: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DesignerExtensionMetadata {
    pub id: &'static str,
    pub name: &'static str,
    pub version: &'static str,
    pub summary: &'static str,
    pub author: serde_json::Value,
    pub license: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DesignerTool {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema_json: String,
    pub output_schema_json: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PromptFragment {
    pub id: &'static str,
    pub priority: u16,
    pub content: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KnowledgeEntry {
    pub id: &'static str,
    pub title: &'static str,
    pub category: &'static str,
    pub tags: Vec<&'static str>,
    pub content_json: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GenerateModelRequest {
    pub prompt: String,
    #[serde(default)]
    pub constraints: GenerateConstraints,
    #[serde(default)]
    pub draft_json: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GenerateConstraints {
    #[serde(default = "default_true")]
    pub include_ontology: bool,
    #[serde(default = "default_true")]
    pub include_agent_endpoints: bool,
    #[serde(default)]
    pub include_retrieval_bindings: bool,
}

impl Default for GenerateConstraints {
    fn default() -> Self {
        Self {
            include_ontology: true,
            include_agent_endpoints: true,
            include_retrieval_bindings: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolOutput {
    pub status: &'static str,
    pub model: Option<NormalizedSorlaModel>,
    pub diagnostics: Vec<serde_json::Value>,
    pub questions: Vec<String>,
    pub preview: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ModelRequest {
    pub model: NormalizedSorlaModel,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ImproveModelRequest {
    pub model: NormalizedSorlaModel,
    pub instruction: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ListDesignerNodeTypesRequest {
    pub model: NormalizedSorlaModel,
    #[serde(default = "default_component_ref")]
    pub component_ref: String,
    #[serde(default = "default_operation")]
    pub operation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GenerateFlowNodeRequest {
    pub model: NormalizedSorlaModel,
    #[serde(default)]
    pub node_type_id: Option<String>,
    #[serde(default)]
    pub endpoint_id: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    pub step_id: String,
    #[serde(default)]
    pub value_mappings: BTreeMap<String, String>,
    #[serde(default = "default_component_ref")]
    pub component_ref: String,
    #[serde(default = "default_operation")]
    pub operation: String,
}

pub fn extension_manifest() -> DesignerExtensionManifest {
    DesignerExtensionManifest {
        api_version: "greentic.ai/v1",
        kind: "DesignExtension",
        metadata: DesignerExtensionMetadata {
            id: "greentic.sorla",
            name: "SoRLa Designer",
            version: env!("CARGO_PKG_VERSION"),
            summary: "YAML-first SoRLa design, validation, concept-view, patch, and pack tools.",
            author: serde_json::json!({ "name": "Greentic" }),
            license: "MIT",
        },
        engine: serde_json::json!({
            "greenticDesigner": ">=0.1",
            "extRuntime": "^0.1"
        }),
        capabilities: serde_json::json!({
            "offered": [
                { "id": "greentic:sorla/design", "version": "1.0.0" },
                { "id": "greentic:sorla/patch", "version": "1.0.0" }
            ],
            "required": []
        }),
        runtime: serde_json::json!({
            "component": "greentic_sorla_designer_extension.wasm",
            "permissions": {}
        }),
        contributions: serde_json::json!({
            "schemas": [],
            "nodeTypes": []
        }),
    }
}

pub fn list_tools() -> Vec<DesignerTool> {
    vec![
        tool(
            "parse_sorla_yaml",
            "Parse sorla.yaml into a stable design model.",
        ),
        tool(
            "generate_concept_view",
            "Generate a presentation-neutral concept view from sorla.yaml.",
        ),
        tool(
            "apply_sorla_patch",
            "Apply a semantic patch to sorla.yaml and return diff plus refreshed view.",
        ),
        tool(
            "propose_patch_from_instruction",
            "Ask an LLM capability to propose a semantic SoRLa patch.",
        ),
        tool(
            "validate_sorla_yaml",
            "Validate sorla.yaml and return diagnostics.",
        ),
        tool(
            "plan_gtpack_from_sorla_yaml",
            "Plan deterministic .gtpack entries from sorla.yaml for host packaging.",
        ),
        tool(
            "generate_model_from_prompt",
            "Generate a deterministic Sorla model draft from a prompt.",
        ),
        tool(
            "validate_model",
            "Validate a Sorla model and return diagnostics plus preview.",
        ),
        tool(
            "improve_model",
            "Apply deterministic improvements to a Sorla model draft.",
        ),
        tool(
            "explain_model",
            "Explain the Sorla model as structured sections.",
        ),
        tool(
            "generate_gtpack",
            "Generate deterministic Sorla pack-entry metadata from a normalized model.",
        ),
        tool(
            "start_prompt_session",
            "Start an interactive prompt-to-answers authoring session.",
        ),
        tool(
            "continue_prompt_session",
            "Advance an interactive prompt-to-answers authoring session.",
        ),
        tool(
            "generate_prompt_answers",
            "Generate wizard answers JSON from a completed prompt session.",
        ),
        tool(
            "list_designer_node_types",
            "List Designer node types generated from SoRLa agent endpoints.",
        ),
        tool(
            "generate_flow_node_from_node_type",
            "Generate a generic flow node from a locked SoRLa Designer node type.",
        ),
    ]
}

/// Runtime contexts per tool: chat-exposed tools advertise "flow" (the chat
/// loop's context); studio-only tools advertise "studio" so the designer's
/// chat tool-def builder filters them out while by-name invocation keeps
/// working for the /sorla studio routes.
pub fn tool_runtime_contexts(tool: &str) -> Vec<String> {
    match tool {
        "start_prompt_session"
        | "continue_prompt_session"
        | "generate_prompt_answers"
        | "parse_sorla_yaml"
        | "validate_sorla_yaml"
        | "propose_patch_from_instruction" => {
            vec!["flow".to_string()]
        }
        _ => vec!["studio".to_string()],
    }
}

/// LLM capability used by the prompt-authoring engine. On wasm the designer
/// host owns provider/model/credentials (resolved per tenant from the declared
/// `sorla_composer` role), so we delegate through the host's `llm` import. On
/// native (tests, CLI) we keep the deterministic in-crate stub so the existing
/// suites stay reproducible.
#[cfg(target_arch = "wasm32")]
fn prompt_llm() -> impl LlmCapability {
    crate::component::HostLlm
}

#[cfg(not(target_arch = "wasm32"))]
fn prompt_llm() -> impl LlmCapability {
    DesignerPromptLlm
}

fn tool(name: &'static str, description: &'static str) -> DesignerTool {
    DesignerTool {
        name,
        description,
        input_schema_json: serde_json::json!({
            "type": "object",
            "additionalProperties": true
        })
        .to_string(),
        output_schema_json: None,
    }
}

pub fn invoke_tool(name: &str, args_json: &str) -> Result<String, String> {
    let input = serde_json::from_str(args_json).map_err(|err| err.to_string())?;
    let output = match name {
        "parse_sorla_yaml" => parse_sorla_yaml_tool(input),
        "generate_concept_view" => generate_concept_view_tool(input),
        "apply_sorla_patch" => apply_sorla_patch_tool(input),
        "propose_patch_from_instruction" => propose_patch_from_instruction_tool(input),
        "validate_sorla_yaml" => validate_sorla_yaml(input),
        // `generate_gtpack_from_sorla_yaml` is the pre-rename name, kept as a
        // dispatch-only alias so a caller pinned to it does not break. Only
        // `plan_gtpack_from_sorla_yaml` is advertised in describe.json.
        "plan_gtpack_from_sorla_yaml" | "generate_gtpack_from_sorla_yaml" => {
            plan_gtpack_from_sorla_yaml(input)
        }
        "generate_model_from_prompt" => generate_model_from_prompt(input),
        "validate_model" => validate_model(input),
        "improve_model" => improve_model(input),
        "explain_model" => explain_model(input),
        "generate_gtpack" => generate_gtpack(input),
        "start_prompt_session" => start_prompt_session(input),
        "continue_prompt_session" => continue_prompt_session(input),
        "generate_prompt_answers" => generate_prompt_answers(input),
        "list_designer_node_types" => list_designer_node_types(input),
        "generate_flow_node_from_node_type" => generate_flow_node_from_node_type(input),
        other => {
            return Err(format!("unknown SoRLa Designer tool `{other}`"));
        }
    };
    serde_json::to_string(&output).map_err(|err| err.to_string())
}

pub fn system_prompt_fragments() -> Vec<PromptFragment> {
    vec![
        PromptFragment {
            id: "sorla.modelling.principles",
            priority: 10,
            content: "When generating Sorla models, prefer deterministic system-of-record structures: records, ontology concepts, relationships, actions, events, projections, policies, approvals, agent endpoints, and retrieval bindings. Never invent provider credentials. Return diagnostics and questions when requirements are ambiguous.",
        },
        PromptFragment {
            id: "sorla.ontology.rules",
            priority: 20,
            content: "Use generic ontology concepts and relationship types. Records describe storage shape; ontology describes business meaning. Relationships must reference existing concepts. Avoid domain-specific core fields unless they belong to the user's domain model.",
        },
        PromptFragment {
            id: "sorla.safety.rules",
            priority: 30,
            content: "Side-effectful actions require risk and approval metadata. Sensitive fields must be marked. High-risk agent endpoints should be approval-driven by default.",
        },
    ]
}

pub fn list_entries() -> Vec<KnowledgeEntry> {
    let entries = vec![
        knowledge_entry(
            "sorla-system-of-record-guide",
            "SoRLa system of record guide",
            &["system-of-record", "records"],
            serde_json::json!({
                "guidance": "Model durable business state as records, then layer events, projections, ontology, and agent endpoints around that state."
            }),
        ),
        knowledge_entry(
            "sorla-ontology-guide",
            "SoRLa ontology guide",
            &["ontology", "relationships"],
            serde_json::json!({
                "guidance": "Use ontology concepts for business meaning and relationships for graph semantics. Back concepts with records when storage shape exists."
            }),
        ),
        knowledge_entry(
            "sorla-agent-endpoint-guide",
            "SoRLa agent endpoint guide",
            &["agent-endpoints", "safety"],
            serde_json::json!({
                "guidance": "Agent endpoints need stable IDs, typed inputs and outputs, risk, approval metadata, and optional export surfaces."
            }),
        ),
        knowledge_entry(
            "sorla-retrieval-binding-guide",
            "SoRLa retrieval binding guide",
            &["retrieval", "evidence"],
            serde_json::json!({
                "guidance": "Retrieval bindings declare abstract evidence provider requirements and ontology scopes. They do not contain provider credentials."
            }),
        ),
        knowledge_entry(
            "sorla-policy-approval-guide",
            "SoRLa policy and approval guide",
            &["policy", "approval", "safety"],
            serde_json::json!({
                "guidance": "Policies and approvals document control points. High-risk or side-effectful operations should be approval-driven."
            }),
        ),
        knowledge_entry(
            "example-supplier-contract-risk",
            "Supplier contract risk example",
            &["example", "supplier", "contract", "risk", "ontology"],
            serde_json::json!({
                "answers": supplier_contract_answers(&GenerateModelRequest {
                    prompt: "supplier contract risk".to_string(),
                    constraints: GenerateConstraints::default(),
                    draft_json: None,
                })
            }),
        ),
        knowledge_entry(
            "example-customer-onboarding",
            "Customer onboarding example",
            &["example", "customer", "onboarding"],
            serde_json::json!({
                "answers": example_answers("customer-onboarding", "Customer", "OnboardingCase")
            }),
        ),
        knowledge_entry(
            "example-landlord-tenant",
            "Landlord tenant example",
            &["example", "landlord", "tenant"],
            serde_json::json!({
                "answers": example_answers("landlord-tenant", "Landlord", "Lease")
            }),
        ),
    ];
    entries
}

pub fn get_entry(id: &str) -> Option<KnowledgeEntry> {
    list_entries().into_iter().find(|entry| entry.id == id)
}

pub fn suggest_entries(query: &str, limit: usize) -> Vec<KnowledgeEntry> {
    let query_tokens = tokenize(query);
    let mut scored = list_entries()
        .into_iter()
        .map(|entry| {
            let tag_score = entry
                .tags
                .iter()
                .filter(|tag| query_tokens.iter().any(|token| token == **tag))
                .count()
                * 100;
            let title_tokens = tokenize(entry.title);
            let title_score = title_tokens
                .iter()
                .filter(|token| query_tokens.contains(token))
                .count()
                * 10;
            let category_score =
                usize::from(query_tokens.iter().any(|token| token == entry.category));
            (tag_score + title_score + category_score, entry)
        })
        .collect::<Vec<_>>();
    scored.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.id.cmp(right.1.id)));
    scored
        .into_iter()
        .filter(|(score, _)| *score > 0)
        .take(limit)
        .map(|(_, entry)| entry)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ParseSorlaYamlRequest {
    pub source_yaml: String,
    #[serde(default)]
    pub source_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GenerateConceptViewRequest {
    pub source_yaml: String,
    #[serde(default = "default_concept_view_mode")]
    pub mode: ConceptViewMode,
    #[serde(default)]
    pub renderer_capabilities: Option<RendererCapabilities>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PlanGtpackFromSorlaYamlRequest {
    pub source_yaml: String,
    pub pack_name: String,
    pub pack_version: String,
    /// When true, each pack entry carries its raw bytes as `content_base64`
    /// (STANDARD engine) so the host can ZIP directly without re-deriving the
    /// content. When false (default) only the deterministic metadata is returned
    /// and the host-packaging-required diagnostic is emitted.
    #[serde(default)]
    pub include_content: bool,
}

pub fn parse_sorla_yaml_tool(input: serde_json::Value) -> serde_json::Value {
    let request = match serde_json::from_value::<ParseSorlaYamlRequest>(input) {
        Ok(request) => request,
        Err(err) => return yaml_tool_error("designer.input", err.to_string()),
    };
    match parse_sorla_yaml(ParseSorlaInput {
        source_yaml: request.source_yaml,
        source_path: request.source_path.map(PathBuf::from),
    }) {
        Ok(output) => serde_json::json!({
            "model": output.model,
            "diagnostics": output.diagnostics,
            "source_hash": output.model.source.hash
        }),
        Err(err) => yaml_tool_error("sorla.parse", err),
    }
}

pub fn generate_concept_view_tool(input: serde_json::Value) -> serde_json::Value {
    let request = match serde_json::from_value::<GenerateConceptViewRequest>(input) {
        Ok(request) => request,
        Err(err) => return yaml_tool_error("designer.input", err.to_string()),
    };
    let parsed = match parse_sorla_yaml(ParseSorlaInput {
        source_yaml: request.source_yaml,
        source_path: None,
    }) {
        Ok(parsed) => parsed,
        Err(err) => return yaml_tool_error("sorla.parse", err),
    };
    match generate_concept_view(ConceptViewInput {
        model: parsed.model,
        mode: request.mode,
        renderer_capabilities: request.renderer_capabilities,
    }) {
        Ok(output) => serde_json::json!({
            "concept_view": output.view,
            "diagnostics": parsed.diagnostics
        }),
        Err(err) => yaml_tool_error("sorla.concept_view", err),
    }
}

pub fn apply_sorla_patch_tool(input: serde_json::Value) -> serde_json::Value {
    let request = match serde_json::from_value::<ApplyPatchInput>(input) {
        Ok(request) => request,
        Err(err) => return yaml_tool_error("designer.input", err.to_string()),
    };
    match apply_sorla_patch(request) {
        Ok(output) => serde_json::json!({
            "status": output.status,
            "updated_yaml": output.updated_yaml,
            "old_hash": output.old_hash,
            "new_hash": output.new_hash,
            "diagnostics": output.diagnostics,
            "concept_diff": output.diff,
            "concept_view": output.view
        }),
        Err(err) => yaml_tool_error("sorla.patch", err),
    }
}

pub fn propose_patch_from_instruction_tool(input: serde_json::Value) -> serde_json::Value {
    let request = match serde_json::from_value::<ProposePatchInput>(input) {
        Ok(request) => request,
        Err(err) => return yaml_tool_error("designer.input", err.to_string()),
    };
    match propose_patch_from_instruction(request, &prompt_llm()) {
        Ok(output) => serde_json::json!({
            "patch_proposal": output.patch,
            "explanation": output.explanation,
            "risks": output.risks,
            "preview_diff": output.preview_diff
        }),
        Err(err) => yaml_tool_error("sorla.patch.proposal", err),
    }
}

pub fn validate_sorla_yaml(input: serde_json::Value) -> serde_json::Value {
    let request = match serde_json::from_value::<ParseSorlaYamlRequest>(input) {
        Ok(request) => request,
        Err(err) => return yaml_tool_error("designer.input", err.to_string()),
    };
    let output = parse_sorla_yaml_tool(serde_json::json!({
        "source_yaml": request.source_yaml,
        "source_path": request.source_path
    }));
    let diagnostics = output
        .get("diagnostics")
        .cloned()
        .unwrap_or_else(|| serde_json::Value::Array(Vec::new()));
    let valid = diagnostics.as_array().is_some_and(|items| {
        items
            .iter()
            .all(|item| item.get("severity").and_then(|value| value.as_str()) != Some("error"))
    });
    serde_json::json!({
        "valid": valid,
        "diagnostics": diagnostics
    })
}

pub fn validate_content(content_type: &str, content_json: &str) -> serde_json::Value {
    let parsed = match serde_json::from_str::<serde_json::Value>(content_json) {
        Ok(parsed) => parsed,
        Err(err) => {
            return serde_json::json!({
                "valid": false,
                "diagnostics": [diagnostic_json("designer.content.invalid_json", err.to_string())]
            });
        }
    };
    match content_type {
        "application/vnd.greentic.sorla.yaml+json" | "greentic.sorla.yaml" | "sorla.yaml" => {
            validate_sorla_yaml(parsed)
        }
        other => serde_json::json!({
            "valid": false,
            "diagnostics": [diagnostic_json(
                "designer.content.unsupported",
                format!("unsupported content type `{other}`")
            )]
        }),
    }
}

pub fn plan_gtpack_from_sorla_yaml(input: serde_json::Value) -> serde_json::Value {
    let request = match serde_json::from_value::<PlanGtpackFromSorlaYamlRequest>(input) {
        Ok(request) => request,
        Err(err) => return artifact_error("designer.input", err.to_string()),
    };
    let parsed = match parse_sorla_yaml(ParseSorlaInput {
        source_yaml: request.source_yaml.clone(),
        source_path: None,
    }) {
        Ok(parsed) => parsed,
        Err(err) => return artifact_error("sorla.parse", err),
    };
    let package = parsed.model.package.clone();
    let model = NormalizedSorlaModel {
        package_name: package
            .as_ref()
            .map(|package| package.name.clone())
            .unwrap_or_else(|| request.pack_name.clone()),
        package_version: package
            .as_ref()
            .map(|package| package.version.clone())
            .unwrap_or_else(|| request.pack_version.clone()),
        locale: "en".to_string(),
        source_yaml: request.source_yaml,
        normalized_answers: serde_json::Value::Null,
    };
    let entries = match build_gtpack_entries(
        &model,
        PackBuildOptions {
            name: Some(request.pack_name.clone()),
            version: Some(request.pack_version.clone()),
        },
    ) {
        Ok(entries) => entries,
        Err(err) => return artifact_error("sorla.gtpack.entries", err),
    };
    pack_entries_output(
        request.pack_name,
        request.pack_version,
        entries,
        parsed.diagnostics,
        request.include_content,
    )
}

pub fn generate_model_from_prompt(input: serde_json::Value) -> serde_json::Value {
    let request = match serde_json::from_value::<GenerateModelRequest>(input) {
        Ok(request) => request,
        Err(err) => return error_output("designer.input", err.to_string()),
    };
    if request.prompt.trim().is_empty() {
        return error_output("designer.prompt.empty", "prompt must not be empty");
    }

    let answers = supplier_contract_answers(&request);
    let model = match normalize_answers(answers, NormalizeOptions) {
        Ok(model) => model,
        Err(err) => return error_output("sorla.normalize", err),
    };
    validated_output(model)
}

pub fn validate_model(input: serde_json::Value) -> serde_json::Value {
    let request = match serde_json::from_value::<ModelRequest>(input) {
        Ok(request) => request,
        Err(err) => return error_output("designer.input", err.to_string()),
    };
    validated_output(request.model)
}

pub fn improve_model(input: serde_json::Value) -> serde_json::Value {
    let request = match serde_json::from_value::<ImproveModelRequest>(input) {
        Ok(request) => request,
        Err(err) => return error_output("designer.input", err.to_string()),
    };
    let mut output = validated_output(request.model);
    if let Some(object) = output.as_object_mut() {
        object.insert(
            "changes".to_string(),
            serde_json::json!([{
                "kind": "noted-instruction",
                "instruction": request.instruction
            }]),
        );
    }
    output
}

pub fn explain_model(input: serde_json::Value) -> serde_json::Value {
    let request = match serde_json::from_value::<ModelRequest>(input) {
        Ok(request) => request,
        Err(err) => return error_output("designer.input", err.to_string()),
    };
    let preview = match generate_preview(&request.model, PreviewOptions) {
        Ok(preview) => preview,
        Err(err) => return error_output("sorla.preview", err),
    };
    serde_json::json!({
        "summary": format!(
            "{} {} has {} records and {} agent endpoints.",
            preview.summary.package_name,
            preview.summary.package_version,
            preview.summary.records,
            preview.summary.agent_endpoints
        ),
        "sections": preview.cards,
        "preview": preview
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GenerateGtpackRequest {
    /// A pre-normalized model. Optional for backward compatibility with existing
    /// callers; exactly one of `model` or `answers` must be provided.
    #[serde(default)]
    pub model: Option<NormalizedSorlaModel>,
    /// A completed prompt-session answers document. The designer's build route
    /// holds the session's `answers.json` rather than a normalized model, so this
    /// lets the host build a gtpack straight from it.
    #[serde(default)]
    pub answers: Option<serde_json::Value>,
    pub package: ArtifactPackage,
    #[serde(default)]
    pub options: ArtifactOptions,
    /// See `PlanGtpackFromSorlaYamlRequest::include_content`.
    #[serde(default)]
    pub include_content: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ArtifactPackage {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ArtifactOptions {
    #[serde(default = "default_true")]
    pub include_validation_metadata: bool,
    #[serde(default = "default_true")]
    pub include_designer_preview: bool,
}

impl Default for ArtifactOptions {
    fn default() -> Self {
        Self {
            include_validation_metadata: true,
            include_designer_preview: true,
        }
    }
}

pub fn generate_gtpack(input: serde_json::Value) -> serde_json::Value {
    let request = match serde_json::from_value::<GenerateGtpackRequest>(input) {
        Ok(request) => request,
        Err(err) => return artifact_error("designer.input", err.to_string()),
    };
    // Resolve the working model from exactly one of `model` (already normalized)
    // or `answers` (a completed prompt-session document, normalized here via the
    // same `normalize_answers` seam the wizard uses).
    let model = match (request.model, request.answers) {
        (Some(model), None) => model,
        (None, Some(answers)) => match normalize_answers(answers, NormalizeOptions) {
            Ok(model) => model,
            Err(err) => return artifact_error("sorla.normalize", err),
        },
        (Some(_), Some(_)) => {
            return artifact_error(
                "designer.input",
                "provide exactly one of `model` or `answers`, not both",
            );
        }
        (None, None) => {
            return artifact_error(
                "designer.input",
                "provide exactly one of `model` or `answers`",
            );
        }
    };
    let report = greentic_sorla_lib::validate_model(&model, ValidateOptions);
    if report.has_errors() {
        return serde_json::json!({
            "schema": "greentic.sorla.gtpack-plan.v1",
            "pack_id": request.package.name,
            "pack_version": request.package.version,
            "pack_entries": [],
            "diagnostics": report.diagnostics,
            "preview_json": null
        });
    }
    let preview = generate_preview(&model, PreviewOptions).ok();
    // Package coords precedence: the explicit request `package` always wins over
    // any coords carried inside an answers document, so the host controls the
    // final pack id/version regardless of how the model was sourced.
    let entries = match build_gtpack_entries(
        &model,
        PackBuildOptions {
            name: Some(request.package.name.clone()),
            version: Some(request.package.version.clone()),
        },
    ) {
        Ok(entries) => entries,
        Err(err) => return artifact_error("sorla.gtpack.entries", err),
    };
    let empty = Vec::new();
    let mut output = pack_entries_output(
        request.package.name,
        request.package.version,
        entries,
        report.diagnostics,
        request.include_content,
    );
    if let Some(object) = output.as_object_mut() {
        object.insert(
            "sorla_yaml".to_string(),
            serde_json::Value::String(model.source_yaml.clone()),
        );
        object.insert(
            "preview_json".to_string(),
            if request.options.include_designer_preview {
                serde_json::to_value(preview).unwrap_or(serde_json::Value::Null)
            } else {
                serde_json::Value::Null
            },
        );
        object.insert(
            "validation_json".to_string(),
            if request.options.include_validation_metadata {
                object
                    .get("diagnostics")
                    .cloned()
                    .unwrap_or(serde_json::Value::Array(empty))
            } else {
                serde_json::Value::Null
            },
        );
    }
    output
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct StartPromptSessionRequest {
    #[serde(default)]
    pub llm: Option<LlmCapabilityConfig>,
    #[serde(default)]
    pub locale: Option<String>,
    #[serde(default)]
    pub schema_version: Option<String>,
    #[serde(default)]
    pub package_name_hint: Option<String>,
    #[serde(default)]
    pub package_version_hint: Option<String>,
    #[serde(default)]
    pub business_prompt: Option<String>,
    /// When present, the session updates this existing `sorla.yaml` instead of
    /// authoring a greenfield package. The extension wraps it into the engine's
    /// business prompt and stamps generated answers with `flow: "update"`.
    #[serde(default)]
    pub existing_sorla_yaml: Option<String>,
}

/// Default LLM capability used when a designer caller omits `llm`. The host
/// resolves the concrete provider at runtime, so this sentinel only needs to
/// name the host seam.
fn host_llm_capability_config() -> LlmCapabilityConfig {
    // Mirror greentic-sorla-lib's `default_patch_llm_config`: name the host LLM
    // capability seam so the host can resolve a concrete provider at runtime.
    LlmCapabilityConfig {
        provider: "host".to_string(),
        model: None,
        api_key: None,
        endpoint: None,
        capability_id: Some(greentic_sorla_lib::prompt::DEFAULT_LLM_CAPABILITY_ID.to_string()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ContinuePromptSessionRequest {
    pub session: PromptSessionState,
    pub user_message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GeneratePromptAnswersRequest {
    pub session: PromptSessionState,
}

pub fn start_prompt_session(input: serde_json::Value) -> serde_json::Value {
    let request = match serde_json::from_value::<StartPromptSessionRequest>(input) {
        Ok(request) => request,
        Err(err) => return prompt_error("designer.input", err.to_string()),
    };
    let engine = DefaultPromptAuthoringEngine::new(prompt_llm());
    let config = PromptSessionConfig {
        locale: request.locale,
        schema_version: request.schema_version,
        package_name_hint: request.package_name_hint,
        package_version_hint: request.package_version_hint,
        llm: request.llm.unwrap_or_else(host_llm_capability_config),
    };

    // Update-of-existing flow: the designer hands us the current sorla.yaml, we
    // wrap it into the engine's business prompt and remember the package
    // coordinates so the generated answers can be stamped as an update.
    if let Some(existing_yaml) = request.existing_sorla_yaml {
        let parsed = match parse_sorla_yaml(ParseSorlaInput {
            source_yaml: existing_yaml.clone(),
            source_path: None,
        }) {
            Ok(parsed) => parsed,
            Err(err) => return prompt_error("sorla.prompt.update_target", err),
        };
        let package = match parsed.model.package.as_ref() {
            Some(package) => package,
            None => {
                return prompt_error(
                    "sorla.prompt.update_target",
                    "existing sorla.yaml must declare a package name and version to update",
                );
            }
        };
        let update_ref = UpdatePackageRef {
            name: package.name.clone(),
            version: package.version.clone(),
        };
        let prompt = match request.business_prompt {
            Some(prompt) if !prompt.trim().is_empty() => prompt,
            _ => {
                return prompt_error(
                    "sorla.prompt.update_target",
                    "business_prompt describing the requested change is required when updating an existing package",
                );
            }
        };
        let wrapped = greentic_sorla_lib::prompt_update_business_prompt_text(
            &prompt,
            &update_ref.name,
            &update_ref.version,
            &existing_yaml,
            "session",
        );
        let mut session = match engine.start_session(config) {
            Ok(session) => session,
            Err(err) => return prompt_error("sorla.prompt.start", err),
        };
        session.update_package = Some(update_ref);
        return prompt_turn_json(engine.next_turn(PromptTurnInput {
            session,
            user_message: wrapped,
        }));
    }

    let session = match engine.start_session(config) {
        Ok(session) => session,
        Err(err) => return prompt_error("sorla.prompt.start", err),
    };
    if let Some(prompt) = request.business_prompt {
        return prompt_turn_json(engine.next_turn(PromptTurnInput {
            session,
            user_message: prompt,
        }));
    }
    serde_json::json!({
        "status": "needs_input",
        "session": session,
        "assistant_message": "Describe the System of Record you want to create.",
        "questions": [],
        "design_plan": null,
        "answers_json": null,
        "diagnostics": []
    })
}

pub fn continue_prompt_session(input: serde_json::Value) -> serde_json::Value {
    let request = match serde_json::from_value::<ContinuePromptSessionRequest>(input) {
        Ok(request) => request,
        Err(err) => return prompt_error("designer.input", err.to_string()),
    };
    let engine = DefaultPromptAuthoringEngine::new(prompt_llm());
    prompt_turn_json(engine.next_turn(PromptTurnInput {
        session: request.session,
        user_message: request.user_message,
    }))
}

pub fn generate_prompt_answers(input: serde_json::Value) -> serde_json::Value {
    let request = match serde_json::from_value::<GeneratePromptAnswersRequest>(input) {
        Ok(request) => request,
        Err(err) => return prompt_error("designer.input", err.to_string()),
    };
    let engine = DefaultPromptAuthoringEngine::new(prompt_llm());
    match engine.generate_answers(request.session.clone()) {
        Ok(mut answers) => {
            if let Some(pkg) = &request.session.update_package {
                answers["flow"] = serde_json::Value::String("update".into());
                answers["package"] = serde_json::json!({
                    "name": pkg.name,
                    "version": pkg.version
                });
            }
            let mut session = request.session;
            greentic_sorla_lib::prompt::clear_obsolete_capability_questions(&mut session);
            let diagnostics = greentic_sorla_lib::prompt::deferred_operation_diagnostics(&answers);
            serde_json::json!({
                "status": "valid",
                "session": session,
                "answers_json": answers,
                "diagnostics": diagnostics
            })
        }
        Err(err) => prompt_generation_error(request.session, err),
    }
}

fn prompt_generation_error(session: PromptSessionState, err: String) -> serde_json::Value {
    if let Some(output) =
        greentic_sorla_lib::prompt::generation_clarification(session.clone(), &err)
    {
        let mut result = prompt_turn_json(Ok(output));
        result["previous_design_preserved"] = serde_json::json!(true);
        return result;
    }
    let mut error = prompt_error("sorla.prompt.answers", err);
    error["status"] = serde_json::json!("error");
    error["design_plan"] =
        serde_json::to_value(&session.draft_model).unwrap_or(serde_json::Value::Null);
    error["session"] = serde_json::to_value(&session).unwrap_or(serde_json::Value::Null);
    error["previous_design_preserved"] = serde_json::json!(true);
    error
}

#[cfg(test)]
#[path = "prompt_generation_tests.rs"]
mod prompt_generation_tests;

/// Deterministic stub LLM used only by the native build (tests, CLI). The wasm
/// component routes through the designer host's `llm` import instead — see
/// `prompt_llm` and `crate::component::HostLlm`.
#[cfg(not(target_arch = "wasm32"))]
struct DesignerPromptLlm;

#[cfg(not(target_arch = "wasm32"))]
impl LlmCapability for DesignerPromptLlm {
    fn complete(&self, request: LlmRequest) -> Result<LlmResponse, greentic_sorla_lib::SorlaError> {
        if request.system_prompt.contains("semantic patches") {
            return Ok(LlmResponse {
                content: serde_json::json!({
                    "patch": {
                        "schema": "greentic.sorla.patch.v1",
                        "source": {
                            "kind": "sorla-yaml",
                            "path": null,
                            "base_hash": ""
                        },
                        "author": null,
                        "intent": "LLM-assisted patch proposal",
                        "operations": [{
                            "op": "add_field",
                            "record": "property",
                            "field": {
                                "name": "postcode",
                                "type": "string",
                                "required": false
                            }
                        }]
                    },
                    "explanation": "Adds a postcode field to the property record."
                })
                .to_string(),
                usage: None,
            });
        }
        Ok(LlmResponse {
            content: "{}".to_string(),
            usage: None,
        })
    }
}

fn prompt_turn_json(
    output: Result<greentic_sorla_lib::prompt::PromptTurnOutput, greentic_sorla_lib::SorlaError>,
) -> serde_json::Value {
    match output {
        Ok(output) => serde_json::json!({
            "status": if output.answers_document.is_some() { "valid" } else { "needs_input" },
            "session": output.session,
            "assistant_message": output.assistant_message,
            "questions": output.next_questions,
            "design_plan": output.design_plan,
            "answers_json": output.answers_document,
            "diagnostics": output.answers_document.as_ref()
                .map(greentic_sorla_lib::prompt::deferred_operation_diagnostics)
                .unwrap_or_else(|| serde_json::json!([]))
        }),
        Err(err) => prompt_error("sorla.prompt.turn", err),
    }
}

fn prompt_error(code: &str, message: impl Into<String>) -> serde_json::Value {
    serde_json::json!({
        "status": "needs_input",
        "session": null,
        "assistant_message": null,
        "questions": [],
        "design_plan": null,
        "answers_json": null,
        "diagnostics": [{
            "severity": "error",
            "code": code,
            "message": message.into(),
            "path": null,
            "suggestion": null
        }]
    })
}

pub fn list_designer_node_types(input: serde_json::Value) -> serde_json::Value {
    let request = match serde_json::from_value::<ListDesignerNodeTypesRequest>(input) {
        Ok(request) => request,
        Err(err) => return node_type_error("designer.input", err.to_string()),
    };
    match list_designer_node_types_from_model(
        &request.model,
        DesignerNodeTypeOptions {
            component_ref: request.component_ref,
            operation: request.operation,
        },
    ) {
        Ok(document) => serde_json::json!({
            "nodeTypes": document.node_types,
            "diagnostics": []
        }),
        Err(err) => node_type_error("sorla.designer_node_types", err),
    }
}

pub fn generate_flow_node_from_node_type(input: serde_json::Value) -> serde_json::Value {
    let request = match serde_json::from_value::<GenerateFlowNodeRequest>(input) {
        Ok(request) => request,
        Err(err) => return flow_node_error("designer.input", err.to_string()),
    };
    let document = match list_designer_node_types_from_model(
        &request.model,
        DesignerNodeTypeOptions {
            component_ref: request.component_ref.clone(),
            operation: request.operation.clone(),
        },
    ) {
        Ok(document) => document,
        Err(err) => return flow_node_error("sorla.designer_node_types", err),
    };
    let node_type = match select_node_type(&document.node_types, &request) {
        Ok(node_type) => node_type,
        Err(output) => return output,
    };

    let required_inputs = required_input_names(node_type);
    let missing = required_inputs
        .iter()
        .filter(|name| !request.value_mappings.contains_key(*name))
        .cloned()
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        return serde_json::json!({
            "flowNode": null,
            "diagnostics": missing
                .into_iter()
                .map(|name| serde_json::json!({
                    "severity": "error",
                    "code": "designer.mapping.missing_required_input",
                    "message": format!("missing mapping for required input `{name}`"),
                    "path": format!("value_mappings.{name}"),
                    "suggestion": "Map the required endpoint input before generating a flow node."
                }))
                .collect::<Vec<_>>()
        });
    }

    let endpoint_ref = node_type
        .config_schema
        .get("properties")
        .and_then(|properties| properties.get("endpoint_ref"))
        .and_then(|endpoint_ref| endpoint_ref.get("const"))
        .cloned()
        .unwrap_or_else(|| serde_json::to_value(&node_type.metadata.endpoint).unwrap());
    let flow_node = serde_json::json!({
        "schema": "greentic.designer.flow-node.v1",
        "id": request.step_id,
        "type": node_type.id.clone(),
        "binding": node_type.binding.clone(),
        "config": {
            "endpoint_ref": endpoint_ref
        },
        "inputs": request.value_mappings,
        "routing": node_type.default_routing.clone(),
        "metadata": {
            "source": "greentic-sorla-designer-extension",
            "endpoint_id": node_type.metadata.endpoint.id.clone(),
            "package": node_type.metadata.endpoint.package.clone(),
            "version": node_type.metadata.endpoint.version.clone(),
            "contract_hash": node_type.metadata.endpoint.contract_hash.clone(),
            "component_ref": node_type.binding.component.reference.clone(),
            "operation": node_type.binding.operation.clone(),
            "risk": node_type.metadata.risk.clone(),
            "approval": node_type.metadata.approval.clone()
        }
    });
    serde_json::json!({
        "flowNode": flow_node,
        "diagnostics": []
    })
}

fn select_node_type<'a>(
    node_types: &'a [DesignerNodeType],
    request: &GenerateFlowNodeRequest,
) -> Result<&'a DesignerNodeType, serde_json::Value> {
    if let Some(node_type_id) = request.node_type_id.as_deref() {
        return node_types
            .iter()
            .find(|node_type| node_type.id == node_type_id)
            .ok_or_else(|| {
                flow_node_error(
                    "designer.node_type.unknown",
                    format!("unknown node type `{node_type_id}`"),
                )
            });
    }
    if let Some(endpoint_id) = request.endpoint_id.as_deref() {
        return node_types
            .iter()
            .find(|node_type| node_type.metadata.endpoint.id == endpoint_id)
            .ok_or_else(|| {
                flow_node_error(
                    "designer.endpoint.unknown",
                    format!("unknown endpoint `{endpoint_id}`"),
                )
            });
    }
    if let Some(label) = request.label.as_deref() {
        let normalized = label.trim().to_ascii_lowercase();
        let matches = node_types
            .iter()
            .filter(|node_type| node_type.label.to_ascii_lowercase() == normalized)
            .collect::<Vec<_>>();
        return match matches.as_slice() {
            [node_type] => Ok(*node_type),
            [] => Err(flow_node_error(
                "designer.label.unknown",
                format!("unknown node label `{label}`"),
            )),
            _ => Err(flow_node_error(
                "designer.label.ambiguous",
                format!("ambiguous node label `{label}`"),
            )),
        };
    }
    Err(flow_node_error(
        "designer.node_type.selection_missing",
        "provide node_type_id, endpoint_id, or label",
    ))
}

fn required_input_names(node_type: &DesignerNodeType) -> BTreeSet<String> {
    node_type
        .input_schema
        .get("required")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .map(ToString::to_string)
        .collect()
}

fn node_type_error(code: &str, message: impl Into<String>) -> serde_json::Value {
    serde_json::json!({
        "nodeTypes": [],
        "diagnostics": [{
            "severity": "error",
            "code": code,
            "message": message.into(),
            "path": null,
            "suggestion": null
        }]
    })
}

fn flow_node_error(code: &str, message: impl Into<String>) -> serde_json::Value {
    serde_json::json!({
        "flowNode": null,
        "diagnostics": [{
            "severity": "error",
            "code": code,
            "message": message.into(),
            "path": null,
            "suggestion": null
        }]
    })
}

fn yaml_tool_error(code: &str, message: impl Into<String>) -> serde_json::Value {
    serde_json::json!({
        "diagnostics": [diagnostic_json(code, message)],
    })
}

fn artifact_error(code: &str, message: impl Into<String>) -> serde_json::Value {
    serde_json::json!({
        "pack_entries": [],
        "diagnostics": [{
            "severity": "error",
            "code": code,
            "message": message.into(),
            "path": null,
            "suggestion": null
        }],
        "preview_json": null
    })
}

fn pack_entries_output(
    pack_id: String,
    pack_version: String,
    entries: Vec<greentic_sorla_lib::PackEntry>,
    mut diagnostics: Vec<greentic_sorla_lib::SorlaDiagnostic>,
    include_content: bool,
) -> serde_json::Value {
    // With content bytes attached the host can ZIP the entries directly, so the
    // host-packaging-required warning only applies to the metadata-only path.
    if !include_content {
        diagnostics.insert(0, greentic_sorla_lib::SorlaDiagnostic {
            severity: greentic_sorla_lib::DiagnosticSeverity::Warning,
            code: "sorla.gtpack.host_packaging_required".to_string(),
            message: "WASM extension returned deterministic pack entries; host/native packaging must produce ZIP bytes.".to_string(),
            path: None,
            suggestion: Some("Package the returned entries with the native greentic-sorla-lib pack-zip feature when .gtpack bytes are required.".to_string()),
        });
    }
    let pack_entries = entries
        .iter()
        .map(|entry| {
            let mut value = serde_json::json!({
                "path": entry.path,
                "sha256": entry.sha256,
                "size": entry.bytes.len()
            });
            if include_content {
                value["content_base64"] = serde_json::Value::String(
                    base64::engine::general_purpose::STANDARD.encode(&entry.bytes),
                );
            }
            value
        })
        .collect::<Vec<_>>();
    serde_json::json!({
        "schema": "greentic.sorla.gtpack-plan.v1",
        "pack_id": pack_id,
        "pack_version": pack_version,
        "pack_entries": pack_entries,
        "diagnostics": diagnostics
    })
}

fn diagnostic_json(code: &str, message: impl Into<String>) -> serde_json::Value {
    serde_json::json!({
        "severity": "error",
        "code": code,
        "message": message.into(),
        "path": null,
        "suggestion": null
    })
}

fn validated_output(model: NormalizedSorlaModel) -> serde_json::Value {
    let report = greentic_sorla_lib::validate_model(&model, ValidateOptions);
    let preview = generate_preview(&model, PreviewOptions)
        .ok()
        .and_then(|preview| serde_json::to_value(preview).ok());
    serde_json::json!({
        "status": if report.has_errors() { "needs_input" } else { "valid" },
        "model": model,
        "diagnostics": report.diagnostics,
        "questions": [],
        "preview": preview
    })
}

fn error_output(code: &str, message: impl Into<String>) -> serde_json::Value {
    serde_json::json!({
        "status": "needs_input",
        "model": null,
        "diagnostics": [{
            "severity": "error",
            "code": code,
            "message": message.into(),
            "path": null,
            "suggestion": null
        }],
        "questions": [],
        "preview": null
    })
}

fn supplier_contract_answers(request: &GenerateModelRequest) -> serde_json::Value {
    let include_agent_endpoints = request.constraints.include_agent_endpoints;
    let include_ontology = request.constraints.include_ontology;
    serde_json::json!({
        "schema_version": "0.5",
        "flow": "create",
        "output_dir": ".",
        "locale": "en",
        "package": {
            "name": "supplier-contract-risk",
            "version": "0.1.0"
        },
        "providers": {
            "storage_category": "storage",
            "external_ref_category": "external-ref"
        },
        "records": {
            "default_source": "native",
            "items": [
                {
                    "name": "Supplier",
                    "fields": [
                        {"name": "id", "type": "string", "required": true},
                        {"name": "name", "type": "string", "required": true},
                        {"name": "risk_rating", "type": "string", "required": false}
                    ]
                },
                {
                    "name": "Contract",
                    "fields": [
                        {"name": "id", "type": "string", "required": true},
                        {"name": "supplier_id", "type": "string", "required": true, "references": {"record": "Supplier", "field": "id"}},
                        {"name": "status", "type": "string", "required": true}
                    ]
                },
                {
                    "name": "EvidenceDocument",
                    "fields": [
                        {"name": "id", "type": "string", "required": true},
                        {"name": "contract_id", "type": "string", "required": true, "references": {"record": "Contract", "field": "id"}},
                        {"name": "uri", "type": "string", "required": true}
                    ]
                }
            ]
        },
        "ontology": if include_ontology {
            serde_json::json!({
                "schema": "greentic.sorla.ontology.v1",
                "concepts": [
                    {"id": "supplier", "kind": "entity", "backed_by": {"record": "Supplier"}},
                    {"id": "contract", "kind": "entity", "backed_by": {"record": "Contract"}},
                    {"id": "evidence_document", "kind": "entity", "backed_by": {"record": "EvidenceDocument"}}
                ],
                "relationships": [
                    {"id": "contract_has_supplier", "from": "contract", "to": "supplier"}
                ]
            })
        } else {
            serde_json::Value::Null
        },
        "agent_endpoints": if include_agent_endpoints {
            serde_json::json!({
                "enabled": true,
                "items": [{
                    "id": "add_evidence",
                    "title": "Add evidence",
                    "intent": "Attach evidence to a supplier contract.",
                    "inputs": [
                        {"name": "contract_id", "type": "string", "required": true},
                        {"name": "uri", "type": "string", "required": true}
                    ],
                    "outputs": [
                        {"name": "evidence_id", "type": "string"}
                    ],
                    "risk": "medium",
                    "approval": "policy-driven"
                }]
            })
        } else {
            serde_json::json!({"enabled": false})
        }
    })
}

fn example_answers(package_name: &str, record_a: &str, record_b: &str) -> serde_json::Value {
    serde_json::json!({
        "schema_version": "0.5",
        "flow": "create",
        "output_dir": ".",
        "locale": "en",
        "package": {
            "name": package_name,
            "version": "0.1.0"
        },
        "providers": {
            "storage_category": "storage"
        },
        "records": {
            "default_source": "native",
            "items": [
                {
                    "name": record_a,
                    "fields": [
                        {"name": "id", "type": "string", "required": true},
                        {"name": "name", "type": "string", "required": true}
                    ]
                },
                {
                    "name": record_b,
                    "fields": [
                        {"name": "id", "type": "string", "required": true},
                        {"name": "status", "type": "string", "required": true}
                    ]
                }
            ]
        }
    })
}

fn knowledge_entry(
    id: &'static str,
    title: &'static str,
    tags: &[&'static str],
    content_json: serde_json::Value,
) -> KnowledgeEntry {
    KnowledgeEntry {
        id,
        title,
        category: "sorla",
        tags: tags.to_vec(),
        content_json,
    }
}

fn tokenize(input: &str) -> Vec<String> {
    input
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-')
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(|token| token.to_ascii_lowercase())
        .collect()
}

fn default_true() -> bool {
    true
}

fn default_component_ref() -> String {
    DEFAULT_DESIGNER_COMPONENT_REF.to_string()
}

fn default_operation() -> String {
    DEFAULT_DESIGNER_COMPONENT_OPERATION.to_string()
}

fn default_concept_view_mode() -> ConceptViewMode {
    ConceptViewMode::Designer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_exports_expected_tools() {
        let manifest = extension_manifest();
        assert_eq!(manifest.api_version, "greentic.ai/v1");
        assert_eq!(manifest.kind, "DesignExtension");
        let tools = list_tools()
            .into_iter()
            .map(|tool| tool.name)
            .collect::<Vec<_>>();
        assert_eq!(
            tools,
            vec![
                "parse_sorla_yaml",
                "generate_concept_view",
                "apply_sorla_patch",
                "propose_patch_from_instruction",
                "validate_sorla_yaml",
                "plan_gtpack_from_sorla_yaml",
                "generate_model_from_prompt",
                "validate_model",
                "improve_model",
                "explain_model",
                "generate_gtpack",
                "start_prompt_session",
                "continue_prompt_session",
                "generate_prompt_answers",
                "list_designer_node_types",
                "generate_flow_node_from_node_type"
            ]
        );
    }

    #[test]
    fn describe_json_parses_against_contract() {
        // This previously deserialized describe.json into
        // `greentic_extension_sdk_contract::DescribeJson`, but every stable
        // release of that crate (1.1.0, 1.1.1) transitively exact-pins
        // `greentic-types =1.2.0-research.1` — a research-lane version that
        // cannot coexist with this workspace's stable greentic-types. Until the
        // designer SDK ships a clean stable contract crate, validate the same
        // describe.json invariants structurally against the raw JSON shape.
        let raw = include_str!("../describe.json");
        let parsed: serde_json::Value =
            serde_json::from_str(raw).expect("describe.json is valid JSON");
        assert_eq!(parsed["apiVersion"], "greentic.ai/v2");
        assert_eq!(parsed["metadata"]["id"], "greentic.sorla");
        // `compat` is the sole source of version constraints; the `engine` block
        // is deprecated and `gtdx lint` rejects a describe that still carries it
        // (`E_ENGINE_DEPRECATED`). Note this is the *describe* engine block —
        // `extension_manifest()` keeps its own `engine` for the v1 WIT manifest.
        assert!(
            parsed.get("engine").is_none(),
            "describe.json must not carry the deprecated engine block"
        );
        assert_eq!(parsed["compat"]["min_designer_version"], ">=1.2.0");
        assert_eq!(parsed["compat"]["min_runner_version"], "^0.12.0");
        assert_eq!(parsed["compat"]["contract_version"], "1.2.0");
        // The host `llm` import is the only privileged seam this extension uses,
        // so the sole declared permission is the `sorla_composer` LLM role
        // (the camelCase `llmRoles` wire key).
        assert_eq!(
            parsed["runtime"]["permissions"]["llmRoles"],
            serde_json::json!(["sorla_composer"])
        );
        // No network or secret seams are requested (absent or empty).
        let network = &parsed["runtime"]["permissions"]["network"];
        assert!(network.is_null() || network.as_array().is_some_and(|a| a.is_empty()));
        let secrets = &parsed["runtime"]["permissions"]["secrets"];
        assert!(secrets.is_null() || secrets.as_array().is_some_and(|a| a.is_empty()));
        // All 16 design-time tools must be advertised in the canonical order.
        let described_tools: Vec<String> = parsed["contributions"]["tools"]
            .as_array()
            .expect("contributions.tools is an array")
            .iter()
            .map(|tool| {
                tool["name"]
                    .as_str()
                    .expect("tool name is a string")
                    .to_string()
            })
            .collect();
        let listed_tools = list_tools()
            .into_iter()
            .map(|tool| tool.name)
            .collect::<Vec<_>>();
        assert_eq!(described_tools, listed_tools);
    }

    #[test]
    fn legacy_gtpack_yaml_tool_name_still_dispatches() {
        // `plan_gtpack_from_sorla_yaml` was renamed from
        // `generate_gtpack_from_sorla_yaml` to clear `E_TOOL_NAMING` (the old
        // name was a prefix of `generate_gtpack` on a `_` boundary). The old
        // name stays dispatchable so a caller pinned to it does not break, but
        // it is deliberately absent from describe.json and `list_tools`.
        let args = serde_json::json!({
            "source_yaml": "package:\n  name: alias-demo\n  version: 0.1.0\n",
            "pack_name": "alias-demo",
            "pack_version": "0.1.0"
        })
        .to_string();

        let renamed =
            invoke_tool("plan_gtpack_from_sorla_yaml", &args).expect("new name dispatches");
        let legacy = invoke_tool("generate_gtpack_from_sorla_yaml", &args)
            .expect("old name still dispatches");
        assert_eq!(renamed, legacy);

        // The alias is dispatch-only: it must not be advertised anywhere.
        assert!(
            !list_tools()
                .iter()
                .any(|tool| tool.name == "generate_gtpack_from_sorla_yaml"),
            "the legacy name must not be advertised in list_tools"
        );
        let parsed: serde_json::Value =
            serde_json::from_str(include_str!("../describe.json")).expect("describe.json parses");
        let names: Vec<&str> = parsed["contributions"]["tools"]
            .as_array()
            .expect("contributions.tools is an array")
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert!(names.contains(&"plan_gtpack_from_sorla_yaml"));
        assert!(!names.contains(&"generate_gtpack_from_sorla_yaml"));
    }

    #[test]
    fn describe_json_tool_exports_are_fully_qualified() {
        // `gtdx lint` rejects a bare member name such as "invoke-tool"
        // (`E_EXPORT_FORM`): each `export` must be a fully-qualified
        // `greentic:extension-design/<interface>.<member>` reference. The
        // interface and member here mirror `wit/world.wit`, which exports
        // `greentic:extension-design/tools@0.2.0`, and `component.rs`, which
        // implements `tools::Guest::invoke_tool`. The version suffix is not
        // part of the reference — the runtime resolves the interface version
        // itself.
        let parsed: serde_json::Value =
            serde_json::from_str(include_str!("../describe.json")).expect("describe.json parses");
        let tools = parsed["contributions"]["tools"]
            .as_array()
            .expect("contributions.tools is an array");
        for tool in tools {
            let name = tool["name"].as_str().expect("tool name is a string");
            assert_eq!(
                tool["export"].as_str(),
                Some("greentic:extension-design/tools.invoke-tool"),
                "{name} must declare a fully-qualified export"
            );
        }
    }

    #[test]
    fn describe_json_declares_full_tool_metadata() {
        // For a `greentic.ai/v2` extension the runtime never calls the wasm
        // `list-tools` export: describe.json is the only source of tool
        // metadata. A field omitted here is absent for the tool's whole life,
        // so every advertised tool must carry description, input_schema, and
        // capabilities — and capabilities must stay in lockstep with
        // `tool_runtime_contexts`.
        let parsed: serde_json::Value =
            serde_json::from_str(include_str!("../describe.json")).expect("describe.json parses");
        let tools = parsed["contributions"]["tools"]
            .as_array()
            .expect("contributions.tools is an array");
        for tool in tools {
            let name = tool["name"].as_str().expect("tool name is a string");

            let description = tool["description"]
                .as_str()
                .unwrap_or_else(|| panic!("{name} must declare a description"));
            assert!(
                !description.trim().is_empty(),
                "{name} must declare a non-empty description"
            );

            // `input_schema` is a JSON Schema serialized as a *string*, not a
            // JSON object — a raw object does not decode against the contract.
            let schema = tool["input_schema"]
                .as_str()
                .unwrap_or_else(|| panic!("{name} must declare an input_schema string"));
            let schema: serde_json::Value = serde_json::from_str(schema)
                .unwrap_or_else(|err| panic!("{name} input_schema must be valid JSON: {err}"));
            assert_eq!(
                schema["type"], "object",
                "{name} input_schema must describe an object"
            );

            let capabilities = tool["capabilities"]
                .as_array()
                .unwrap_or_else(|| panic!("{name} must declare capabilities"))
                .iter()
                .map(|value| value.as_str().expect("capability is a string").to_string())
                .collect::<Vec<_>>();
            assert_eq!(
                capabilities,
                tool_runtime_contexts(name),
                "{name} describe capabilities must match tool_runtime_contexts"
            );
        }
    }

    #[test]
    fn tool_runtime_contexts_split_chat_and_studio_tools() {
        // The six chat-loop tools advertise the "flow" context; everything else
        // is studio-only. Keep this list in lockstep with `tool_runtime_contexts`.
        let flow_tools = [
            "start_prompt_session",
            "continue_prompt_session",
            "generate_prompt_answers",
            "parse_sorla_yaml",
            "validate_sorla_yaml",
            "propose_patch_from_instruction",
        ];
        for tool in flow_tools {
            assert_eq!(
                tool_runtime_contexts(tool),
                vec!["flow".to_string()],
                "{tool} should be a flow (chat) tool"
            );
        }

        // Every advertised tool resolves to a non-empty context list, and any
        // tool not in the flow set is studio-only.
        for tool in list_tools() {
            let contexts = tool_runtime_contexts(tool.name);
            assert!(
                !contexts.is_empty(),
                "{} must advertise at least one runtime context",
                tool.name
            );
            if !flow_tools.contains(&tool.name) {
                assert_eq!(
                    contexts,
                    vec!["studio".to_string()],
                    "{} should be studio-only",
                    tool.name
                );
            }
        }
    }

    #[test]
    fn yaml_first_tools_parse_view_validate_patch_and_dispatch() {
        let source_yaml = r#"
package:
  name: designer-yaml-demo
  version: 0.1.0
records:
  - name: property
    source: native
    fields:
      - name: property_id
        type: string
        required: true
"#
        .trim_start();
        let parsed = parse_sorla_yaml_tool(serde_json::json!({
            "source_yaml": source_yaml,
            "source_path": "sorla.yaml"
        }));
        assert_eq!(parsed["diagnostics"].as_array().unwrap().len(), 0);
        assert!(
            parsed["source_hash"]
                .as_str()
                .unwrap()
                .starts_with("sha256:")
        );

        let viewed = generate_concept_view_tool(serde_json::json!({
            "source_yaml": source_yaml,
            "mode": "designer",
            "renderer_capabilities": {
                "cards": true,
                "tables": true,
                "graphs": true,
                "forms": true,
                "charts": false,
                "cli_tables": false
            }
        }));
        assert_eq!(
            viewed["concept_view"]["schema"],
            "greentic.sorla.concept-view.v1"
        );

        let valid = validate_content(
            "sorla.yaml",
            &serde_json::json!({ "source_yaml": source_yaml }).to_string(),
        );
        assert_eq!(valid["valid"], true);

        let patched = apply_sorla_patch_tool(serde_json::json!({
            "source_yaml": source_yaml,
            "patch": {
                "schema": "greentic.sorla.patch.v1",
                "source": {
                    "kind": "sorla-yaml",
                    "path": "sorla.yaml",
                    "base_hash": parsed["source_hash"]
                },
                "author": null,
                "intent": "add postcode",
                "operations": [{
                    "op": "add_field",
                    "record": "property",
                    "field": {
                        "name": "postcode",
                        "type": "string",
                        "required": false
                    }
                }]
            }
        }));
        assert_eq!(patched["status"], "applied");
        assert!(
            patched["updated_yaml"]
                .as_str()
                .unwrap()
                .contains("postcode")
        );

        let proposed = propose_patch_from_instruction_tool(serde_json::json!({
            "source_yaml": source_yaml,
            "instruction": "Add postcode to the property record"
        }));
        assert_eq!(
            proposed["patch_proposal"]["operations"][0]["op"],
            "add_field"
        );
        assert_eq!(proposed["preview_diff"]["changes"][0]["kind"], "added");

        let dispatched = invoke_tool(
            "generate_concept_view",
            &serde_json::json!({ "source_yaml": source_yaml }).to_string(),
        )
        .expect("tool dispatches");
        assert!(dispatched.contains("concept_view"));
    }

    #[test]
    fn prompt_session_tools_emit_structured_turns_and_answers() {
        let start = start_prompt_session(serde_json::json!({
            "llm": {
                "provider": "fake"
            },
            "business_prompt": "We manage rental properties for landlords and tenants."
        }));
        assert_eq!(start["status"], "needs_input");
        assert_eq!(start["questions"][0]["id"], "lease.multiple_tenants");
        assert_eq!(start["answers_json"], serde_json::Value::Null);

        let mut turn = start;
        for answer in [
            "yes",
            "joint",
            "yes, payments are immutable",
            "yes, suppliers do the work",
            "supplier work requires approval",
        ] {
            turn = continue_prompt_session(serde_json::json!({
                "session": turn["session"].clone(),
                "user_message": answer
            }));
        }
        assert_eq!(turn["status"], "needs_input");
        assert!(turn["design_plan"]["records"].as_array().unwrap().len() >= 6);

        let generated = generate_prompt_answers(serde_json::json!({
            "session": turn["session"].clone()
        }));
        assert_eq!(generated["status"], "error");
        assert!(generated["answers_json"].is_null());
        assert_eq!(generated["session"], turn["session"]);
        assert_eq!(generated["design_plan"], turn["session"]["draft_model"]);
        assert_eq!(generated["previous_design_preserved"], true);
        assert_eq!(generated["diagnostics"][0]["code"], "sorla.prompt.answers");
        assert!(generated["questions"].as_array().unwrap().is_empty());

        let rendered = serde_json::to_string(&generated).unwrap();
        assert!(!rendered.contains("secret"));
        assert!(!rendered.contains("api_key"));
    }

    #[test]
    fn prompt_session_update_flow_stamps_answers() {
        let existing_yaml = r#"
package:
  name: designer-yaml-demo
  version: 0.1.0
records:
  - name: property
    source: native
    fields:
      - name: property_id
        type: string
        required: true
"#
        .trim_start();

        let start = start_prompt_session(serde_json::json!({
            "llm": { "provider": "fake" },
            "business_prompt": "Add a postcode field to the property record.",
            "existing_sorla_yaml": existing_yaml
        }));
        assert_eq!(start["status"], "needs_input");
        assert!(start["session"]["update_package"].is_object());
        assert_eq!(
            start["session"]["update_package"]["name"],
            "designer-yaml-demo"
        );
        assert_eq!(start["session"]["update_package"]["version"], "0.1.0");
        assert!(
            start["session"]["business_prompt"]
                .as_str()
                .unwrap()
                .contains("Update the existing Greentic SoRLa package")
        );

        // Drive the session to completion using the deterministic fake engine.
        let mut turn = start;
        for answer in [
            "yes",
            "joint",
            "yes, payments are immutable",
            "yes, suppliers do the work",
            "supplier work requires approval",
        ] {
            turn = continue_prompt_session(serde_json::json!({
                "session": turn["session"].clone(),
                "user_message": answer
            }));
        }
        // The update target rides through every turn.
        assert_eq!(
            turn["session"]["update_package"]["name"],
            "designer-yaml-demo"
        );

        let generated = generate_prompt_answers(serde_json::json!({
            "session": turn["session"].clone()
        }));
        assert_eq!(generated["status"], "valid");
        assert_eq!(generated["answers_json"]["flow"], "update");
        assert_eq!(
            generated["answers_json"]["package"]["name"],
            "designer-yaml-demo"
        );
        assert_eq!(generated["answers_json"]["package"]["version"], "0.1.0");
    }

    #[test]
    fn prompt_generation_returns_valid_model() {
        let output = generate_model_from_prompt(serde_json::json!({
            "prompt": "Create supplier contract risk management"
        }));
        assert_eq!(output["status"], "valid");
        assert_eq!(output["model"]["package_name"], "supplier-contract-risk");
        assert!(output["preview"]["summary"]["records"].as_u64().unwrap() >= 3);
    }

    #[test]
    fn validate_model_rejects_invalid_model() {
        let output = validate_model(serde_json::json!({
            "model": {
                "package_name": "bad",
                "package_version": "0.1.0",
                "locale": "en",
                "source_yaml": "not: [valid",
                "normalized_answers": {}
            }
        }));
        assert_eq!(output["status"], "needs_input");
        assert_eq!(output["diagnostics"][0]["severity"], "error");
    }

    #[test]
    fn explain_model_is_stable() {
        let generated = generate_model_from_prompt(serde_json::json!({
            "prompt": "Create supplier contract risk management"
        }));
        let explained = explain_model(serde_json::json!({
            "model": generated["model"].clone()
        }));
        let first = serde_json::to_string_pretty(&explained).unwrap();
        let second = serde_json::to_string_pretty(&explained).unwrap();
        assert_eq!(first, second);
        assert!(
            explained["summary"]
                .as_str()
                .unwrap()
                .contains("supplier-contract-risk")
        );
    }

    #[test]
    fn prompt_fragments_and_knowledge_are_stable_and_safe() {
        let fragments = system_prompt_fragments();
        assert_eq!(
            fragments
                .iter()
                .map(|fragment| fragment.priority)
                .collect::<Vec<_>>(),
            vec![10, 20, 30]
        );
        let entries = list_entries();
        assert_eq!(entries.len(), 8);
        assert_eq!(entries[0].id, "sorla-system-of-record-guide");
        for text in fragments
            .iter()
            .map(|fragment| fragment.content.to_string())
            .chain(entries.iter().map(|entry| entry.content_json.to_string()))
        {
            let lower = text.to_ascii_lowercase();
            assert!(!lower.contains("secret"));
            assert!(!lower.contains("password"));
            assert!(!lower.contains("tenant_id"));
        }
    }

    #[test]
    fn get_and_suggest_entries_are_deterministic() {
        let entry = get_entry("example-supplier-contract-risk").expect("entry exists");
        assert_eq!(entry.title, "Supplier contract risk example");

        let first = suggest_entries("supplier contract ontology", 3);
        let second = suggest_entries("supplier contract ontology", 3);
        assert_eq!(first, second);
        assert_eq!(first[0].id, "example-supplier-contract-risk");
    }

    #[test]
    fn example_entries_validate_with_sorla_lib() {
        for entry in list_entries() {
            let Some(answers) = entry.content_json.get("answers").cloned() else {
                continue;
            };
            let model = greentic_sorla_lib::normalize_answers(answers, NormalizeOptions)
                .unwrap_or_else(|err| panic!("{} should normalize: {err}", entry.id));
            let report = greentic_sorla_lib::validate_model(&model, ValidateOptions);
            assert!(
                !report.has_errors(),
                "{} should validate: {report:?}",
                entry.id
            );
        }
    }

    #[test]
    fn generate_gtpack_returns_deterministic_artifact_entries() {
        let generated = generate_model_from_prompt(serde_json::json!({
            "prompt": "Create supplier contract risk management"
        }));
        let artifact = generate_gtpack(serde_json::json!({
            "model": generated["model"].clone(),
            "package": {
                "name": "supplier-contract-risk",
                "version": "0.1.0"
            }
        }));
        assert_eq!(artifact["schema"], "greentic.sorla.gtpack-plan.v1");
        assert!(artifact["pack_entries"].as_array().unwrap().len() > 5);
        assert_eq!(
            artifact["diagnostics"][0]["code"],
            "sorla.gtpack.host_packaging_required"
        );
        let first = serde_json::to_string_pretty(&artifact).unwrap();
        let second = serde_json::to_string_pretty(&artifact).unwrap();
        assert_eq!(first, second);
        assert!(!first.to_ascii_lowercase().contains("password"));
        assert!(!first.to_ascii_lowercase().contains("tenant_id"));
    }

    #[test]
    fn generate_gtpack_includes_content_when_requested() {
        // Reuse the same YAML fixture the other gtpack-from-yaml flows exercise.
        let fixture_yaml = r#"
package:
  name: designer-yaml-demo
  version: 0.1.0
records:
  - name: property
    source: native
    fields:
      - name: property_id
        type: string
        required: true
"#
        .trim_start();

        let out = invoke_tool(
            "plan_gtpack_from_sorla_yaml",
            &serde_json::json!({
                "source_yaml": fixture_yaml,
                "pack_name": "designer-yaml-demo",
                "pack_version": "0.1.0",
                "include_content": true
            })
            .to_string(),
        )
        .expect("ok");
        let out: serde_json::Value = serde_json::from_str(&out).unwrap();
        let entry = &out["pack_entries"][0];
        let encoded = entry["content_base64"].as_str().expect("content_base64");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .expect("STANDARD base64 decodes");
        assert_eq!(entry["size"].as_u64().unwrap() as usize, bytes.len());
        // With content the host can package directly, so the warning is dropped.
        let codes: Vec<&str> = out["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|d| d["code"].as_str())
            .collect();
        assert!(!codes.contains(&"sorla.gtpack.host_packaging_required"));

        // Without include_content, content_base64 must be absent and the
        // host-packaging-required diagnostic returns.
        let out = invoke_tool(
            "plan_gtpack_from_sorla_yaml",
            &serde_json::json!({
                "source_yaml": fixture_yaml,
                "pack_name": "designer-yaml-demo",
                "pack_version": "0.1.0"
            })
            .to_string(),
        )
        .expect("ok");
        let out: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(out["pack_entries"][0]["content_base64"].is_null());
        assert_eq!(
            out["diagnostics"][0]["code"],
            "sorla.gtpack.host_packaging_required"
        );
    }

    #[test]
    fn generate_gtpack_accepts_answers_document() {
        let answers = supplier_contract_answers(&GenerateModelRequest {
            prompt: "Create supplier contract risk management".to_string(),
            constraints: GenerateConstraints::default(),
            draft_json: None,
        });
        let out = invoke_tool(
            "generate_gtpack",
            &serde_json::json!({
                "answers": answers,
                "package": { "name": "supplier-contract", "version": "0.1.0" },
                "include_content": true
            })
            .to_string(),
        )
        .expect("ok");
        let out: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(out["schema"], "greentic.sorla.gtpack-plan.v1");
        assert!(out["sorla_yaml"].as_str().is_some());
        assert!(out["pack_entries"][0]["content_base64"].as_str().is_some());
    }

    #[test]
    fn lists_designer_node_types_from_generated_model() {
        let generated = generate_model_from_prompt(serde_json::json!({
            "prompt": "Create supplier contract risk management"
        }));
        let output = list_designer_node_types(serde_json::json!({
            "model": generated["model"].clone()
        }));
        assert_eq!(output["diagnostics"].as_array().unwrap().len(), 0);
        assert_eq!(output["nodeTypes"].as_array().unwrap().len(), 1);
        assert_eq!(
            output["nodeTypes"][0]["id"],
            "sorla.agent-endpoint.add_evidence"
        );
        assert!(
            output["nodeTypes"][0]["metadata"]["endpoint"]["contract_hash"]
                .as_str()
                .unwrap()
                .starts_with("sha256:")
        );
    }

    #[test]
    fn generates_flow_node_from_node_type_with_locked_endpoint_ref() {
        let generated = generate_model_from_prompt(serde_json::json!({
            "prompt": "Create supplier contract risk management"
        }));
        let output = generate_flow_node_from_node_type(serde_json::json!({
            "model": generated["model"].clone(),
            "node_type_id": "sorla.agent-endpoint.add_evidence",
            "step_id": "add_evidence_step",
            "value_mappings": {
                "contract_id": "$.state.contract_id",
                "uri": "$.state.uri"
            }
        }));
        assert_eq!(output["diagnostics"].as_array().unwrap().len(), 0);
        assert_eq!(output["flowNode"]["id"], "add_evidence_step");
        assert_eq!(
            output["flowNode"]["config"]["endpoint_ref"]["id"],
            "add_evidence"
        );
        assert!(output.to_string().contains("invoke_locked_action"));
        assert!(!output.to_string().contains("free_text"));
        assert_eq!(
            output["flowNode"]["metadata"]["endpoint_id"],
            "add_evidence"
        );
        assert!(
            output["flowNode"]["metadata"]["contract_hash"]
                .as_str()
                .unwrap()
                .starts_with("sha256:")
        );
    }

    #[test]
    fn generates_flow_node_by_endpoint_id_and_label() {
        let generated = generate_model_from_prompt(serde_json::json!({
            "prompt": "Create supplier contract risk management"
        }));
        let by_endpoint = generate_flow_node_from_node_type(serde_json::json!({
            "model": generated["model"].clone(),
            "endpoint_id": "add_evidence",
            "step_id": "add_evidence_by_endpoint",
            "value_mappings": {
                "contract_id": "$.state.contract_id",
                "uri": "$.state.uri"
            }
        }));
        assert_eq!(by_endpoint["diagnostics"].as_array().unwrap().len(), 0);
        assert_eq!(
            by_endpoint["flowNode"]["type"],
            "sorla.agent-endpoint.add_evidence"
        );

        let by_label = generate_flow_node_from_node_type(serde_json::json!({
            "model": generated["model"].clone(),
            "label": "Add Evidence",
            "step_id": "add_evidence_by_label",
            "value_mappings": {
                "contract_id": "$.state.contract_id",
                "uri": "$.state.uri"
            }
        }));
        assert_eq!(by_label["diagnostics"].as_array().unwrap().len(), 0);
        assert_eq!(
            by_label["flowNode"]["metadata"]["operation"],
            "invoke_locked_action"
        );
    }

    #[test]
    fn flow_node_generation_reports_selection_diagnostics() {
        let generated = generate_model_from_prompt(serde_json::json!({
            "prompt": "Create supplier contract risk management"
        }));
        let missing = generate_flow_node_from_node_type(serde_json::json!({
            "model": generated["model"].clone(),
            "step_id": "add_evidence_step",
            "value_mappings": {}
        }));
        assert_eq!(missing["flowNode"], serde_json::Value::Null);
        assert_eq!(
            missing["diagnostics"][0]["code"],
            "designer.node_type.selection_missing"
        );

        let unknown_endpoint = generate_flow_node_from_node_type(serde_json::json!({
            "model": generated["model"].clone(),
            "endpoint_id": "unknown_endpoint",
            "step_id": "add_evidence_step",
            "value_mappings": {}
        }));
        assert_eq!(
            unknown_endpoint["diagnostics"][0]["code"],
            "designer.endpoint.unknown"
        );
    }

    #[test]
    fn node_type_label_selection_reports_ambiguous_labels() {
        let generated = generate_model_from_prompt(serde_json::json!({
            "prompt": "Create supplier contract risk management"
        }));
        let document = list_designer_node_types_from_model(
            &serde_json::from_value(generated["model"].clone()).expect("model parses"),
            DesignerNodeTypeOptions::default(),
        )
        .expect("node types generated");
        let first = document.node_types[0].clone();
        let mut second = first.clone();
        second.id = "sorla.agent-endpoint.add_evidence_duplicate".to_string();
        second.metadata.endpoint.id = "add_evidence_duplicate".to_string();
        let request = GenerateFlowNodeRequest {
            model: serde_json::from_value(generated["model"].clone()).expect("model parses"),
            node_type_id: None,
            endpoint_id: None,
            label: Some(first.label.clone()),
            step_id: "ambiguous".to_string(),
            value_mappings: BTreeMap::new(),
            component_ref: default_component_ref(),
            operation: default_operation(),
        };
        let err = select_node_type(&[first, second], &request).expect_err("label is ambiguous");
        assert_eq!(err["diagnostics"][0]["code"], "designer.label.ambiguous");
    }

    #[test]
    fn flow_node_generation_reports_missing_required_mapping() {
        let generated = generate_model_from_prompt(serde_json::json!({
            "prompt": "Create supplier contract risk management"
        }));
        let output = generate_flow_node_from_node_type(serde_json::json!({
            "model": generated["model"].clone(),
            "node_type_id": "sorla.agent-endpoint.add_evidence",
            "step_id": "add_evidence_step",
            "value_mappings": {
                "contract_id": "$.state.contract_id"
            }
        }));
        assert_eq!(output["flowNode"], serde_json::Value::Null);
        assert_eq!(
            output["diagnostics"][0]["code"],
            "designer.mapping.missing_required_input"
        );
    }

    #[test]
    fn generate_gtpack_refuses_invalid_model() {
        let artifact = generate_gtpack(serde_json::json!({
            "model": {
                "package_name": "bad",
                "package_version": "0.1.0",
                "locale": "en",
                "source_yaml": "not: [valid",
                "normalized_answers": {}
            },
            "package": {
                "name": "bad",
                "version": "0.1.0"
            }
        }));
        assert_eq!(artifact["pack_entries"].as_array().unwrap().len(), 0);
        assert_eq!(artifact["diagnostics"][0]["severity"], "error");
    }
}
