#![cfg_attr(
    any(not(feature = "cli"), not(feature = "pack-zip")),
    allow(dead_code, unused_imports)
)]
#![recursion_limit = "512"]

use clap::{ArgAction, Args, Parser, Subcommand};
#[cfg(feature = "cli")]
use greentic_qa_lib::{
    AnswerProvider, I18nConfig, QaLibError, ResolvedI18nMap, WizardDriver, WizardFrontend,
    WizardRunConfig,
};
use greentic_sorla_ir::lower_package;
use greentic_sorla_lang::ast as sorla_ast;
use greentic_sorla_lang::parser::parse_package;
pub use greentic_sorla_pack::{
    AgentEndpointActionCatalogDocument, DEFAULT_DESIGNER_COMPONENT_OPERATION,
    DEFAULT_DESIGNER_COMPONENT_REF, DesignerNodeType, DesignerNodeTypesDocument,
};
use greentic_sorla_pack::{
    DesignerNodeTypeGenerationOptions, PROVIDER_BINDINGS_TEMPLATE_FILENAME,
    RUNTIME_TEMPLATE_FILENAME, SORX_COMPATIBILITY_SCHEMA, SORX_EXPOSURE_POLICY_SCHEMA,
    SORX_VALIDATION_SCHEMA, START_SCHEMA_FILENAME, SorlaGtpackInspection, SorlaGtpackOptions,
    agent_endpoint_contract_warnings, build_handoff_artifacts_from_yaml,
    generate_agent_endpoint_action_catalog_from_ir, generate_designer_node_types_from_ir,
    generate_sorx_validation_manifest_from_ir, ontology_schema_json,
    retrieval_bindings_schema_json, sorx_validation_schema_json,
};
#[cfg(not(feature = "pack-manifest"))]
use greentic_sorla_pack::{POLICY_RULES_PATH, POLICY_RULES_SCHEMA_PATH, ROLE_ASSIGNMENTS_PATH};
#[cfg(feature = "pack-zip")]
use greentic_sorla_pack::{build_sorla_gtpack, doctor_sorla_gtpack, inspect_sorla_gtpack};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

mod embedded_i18n {
    include!(concat!(env!("OUT_DIR"), "/embedded_i18n.rs"));
}

pub mod compiler;
pub mod prompt;

use crate::prompt::PromptAuthoringEngine;

const GENERATED_BEGIN: &str = "# --- BEGIN GREENTIC-SORLA GENERATED ---";
const GENERATED_END: &str = "# --- END GREENTIC-SORLA GENERATED ---";
const LOCK_FILENAME: &str = "answers.lock.json";
const GENERATED_PACKAGE_FILENAME: &str = "sorla.generated.yaml";
const LEGACY_PACKAGE_MANIFEST_FILENAME: &str = "package-manifest.json";
const LAUNCHER_HANDOFF_FILENAME: &str = "launcher-handoff.json";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NormalizeOptions;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ValidateOptions;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreviewOptions;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackBuildOptions {
    pub name: Option<String>,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyAnswersInput {
    pub answers: serde_json::Value,
    pub pack_out: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyAnswersOutput {
    pub mode: String,
    pub output_dir: String,
    pub package_name: String,
    pub locale: String,
    pub written_files: Vec<String>,
    pub pack_path: Option<String>,
    pub change_history_path: Option<String>,
    pub preserved_user_content: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackFromAnswersInput {
    pub answers: serde_json::Value,
    pub output_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackFromAnswersOutput {
    pub gtpack_path: PathBuf,
    pub summary: PackBuildResult,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignerNodeTypeOptions {
    pub component_ref: String,
    pub operation: String,
}

impl Default for DesignerNodeTypeOptions {
    fn default() -> Self {
        Self {
            component_ref: DEFAULT_DESIGNER_COMPONENT_REF.to_string(),
            operation: DEFAULT_DESIGNER_COMPONENT_OPERATION.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedSorlaModel {
    pub package_name: String,
    pub package_version: String,
    pub locale: String,
    pub source_yaml: String,
    pub normalized_answers: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseSorlaInput {
    pub source_yaml: String,
    pub source_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParseSorlaOutput {
    pub model: SorlaDesignModel,
    pub diagnostics: Vec<SorlaDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaSourceRef {
    pub kind: SorlaSourceKind,
    pub path: Option<String>,
    pub hash: String,
    pub schema_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SorlaSourceKind {
    SorlaYaml,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaDesignModel {
    pub source: SorlaSourceRef,
    pub package: Option<SorlaPackageView>,
    pub roles: Vec<SorlaRoleView>,
    pub records: Vec<SorlaRecordView>,
    pub relationships: Vec<SorlaRelationshipView>,
    pub events: Vec<SorlaEventView>,
    pub projections: Vec<SorlaProjectionView>,
    pub metrics: Vec<SorlaMetricView>,
    pub policies: Vec<SorlaNamedView>,
    pub approvals: Vec<SorlaNamedView>,
    pub agent_endpoints: Vec<SorlaAgentEndpointView>,
    pub provider_requirements: Vec<SorlaProviderRequirementView>,
    pub diagnostics: Vec<SorlaDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaPackageView {
    pub name: String,
    pub version: String,
    pub i18n_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaRoleView {
    pub id: String,
    pub i18n_key: Option<String>,
    pub label: Option<String>,
    pub description: Option<String>,
    pub grants: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaRecordView {
    pub name: String,
    pub i18n_key: Option<String>,
    pub label: String,
    pub description: Option<String>,
    pub source: String,
    pub source_location: Option<String>,
    pub sensitive: bool,
    pub pii: bool,
    pub external_ref: Option<SorlaExternalRefView>,
    #[serde(default, skip_serializing_if = "SorlaRecordAccessView::is_empty")]
    pub access: SorlaRecordAccessView,
    pub fields: Vec<SorlaFieldView>,
    pub references: Vec<SorlaFieldReferenceView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SorlaRecordAccessView {
    pub read: Option<SorlaAccessRuleView>,
    pub create: Option<SorlaAccessRuleView>,
    pub update: Option<SorlaAccessRuleView>,
    pub delete: Option<SorlaAccessRuleView>,
}

impl SorlaRecordAccessView {
    fn is_empty(&self) -> bool {
        self.read.is_none()
            && self.create.is_none()
            && self.update.is_none()
            && self.delete.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SorlaAccessRuleView {
    pub roles: Vec<String>,
    pub policies: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaExternalRefView {
    pub system: String,
    pub key: String,
    pub authoritative: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaFieldView {
    pub name: String,
    pub i18n_key: Option<String>,
    pub label: String,
    #[serde(rename = "type")]
    pub type_name: String,
    pub required: bool,
    pub sensitive: bool,
    pub enum_values: Vec<String>,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub default: serde_json::Value,
    #[serde(
        default,
        skip_serializing_if = "SorlaFieldValidationRulesView::is_empty"
    )]
    pub rules: SorlaFieldValidationRulesView,
    pub authority: Option<String>,
    pub references: Option<SorlaFieldReferenceView>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SorlaFieldValidationRulesView {
    pub min: Option<serde_json::Value>,
    pub max: Option<serde_json::Value>,
    pub min_length: Option<u32>,
    pub max_length: Option<u32>,
    pub pattern: Option<String>,
    pub precision: Option<u32>,
    pub scale: Option<u32>,
    pub before: Option<String>,
    pub after: Option<String>,
    pub unique: bool,
}

impl SorlaFieldValidationRulesView {
    fn is_empty(&self) -> bool {
        self.min.is_none()
            && self.max.is_none()
            && self.min_length.is_none()
            && self.max_length.is_none()
            && self.pattern.is_none()
            && self.precision.is_none()
            && self.scale.is_none()
            && self.before.is_none()
            && self.after.is_none()
            && !self.unique
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaFieldReferenceView {
    pub record: String,
    pub field: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaRelationshipView {
    pub id: String,
    pub label: Option<String>,
    pub from: String,
    pub to: String,
    pub source: String,
    pub cardinality: Option<SorlaRelationshipCardinalityView>,
    pub backed_by: Option<SorlaRelationshipBackingView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaRelationshipCardinalityView {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaRelationshipBackingView {
    pub record: String,
    pub from_field: Option<String>,
    pub to_field: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaEventView {
    pub name: String,
    pub i18n_key: Option<String>,
    pub record: String,
    pub kind: String,
    pub emits: Vec<SorlaEventFieldView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaEventFieldView {
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaProjectionView {
    pub name: String,
    pub i18n_key: Option<String>,
    pub record: String,
    pub source_event: String,
    pub mode: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaMetricView {
    pub name: String,
    pub i18n_key: Option<String>,
    pub label: String,
    pub description: Option<String>,
    pub source: Option<String>,
    pub aggregate: Option<String>,
    pub formula: Option<String>,
    pub unit: Option<String>,
    pub dimensions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaNamedView {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaAgentEndpointView {
    pub id: String,
    pub i18n_key: Option<String>,
    pub title: String,
    pub intent: String,
    pub description: Option<String>,
    pub inputs: Vec<SorlaAgentEndpointInputView>,
    pub outputs: Vec<SorlaAgentEndpointOutputView>,
    pub side_effects: Vec<String>,
    pub risk: String,
    pub approval: String,
    #[serde(
        default,
        skip_serializing_if = "SorlaEndpointAuthorizationView::is_empty"
    )]
    pub authorization: SorlaEndpointAuthorizationView,
    pub provider_requirements: Vec<SorlaProviderRequirementView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SorlaEndpointAuthorizationView {
    pub roles: Option<SorlaEndpointRoleRequirementView>,
    pub policies: Vec<String>,
    pub conditions: Vec<serde_json::Value>,
}

impl SorlaEndpointAuthorizationView {
    fn is_empty(&self) -> bool {
        self.roles.is_none() && self.policies.is_empty() && self.conditions.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SorlaEndpointRoleRequirementView {
    pub any_of: Vec<String>,
    pub all_of: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaAgentEndpointInputView {
    pub name: String,
    pub i18n_key: Option<String>,
    #[serde(rename = "type")]
    pub type_name: String,
    pub required: bool,
    pub description: Option<String>,
    pub enum_values: Vec<String>,
    pub sensitive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaAgentEndpointOutputView {
    pub name: String,
    pub i18n_key: Option<String>,
    #[serde(rename = "type")]
    pub type_name: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaProviderRequirementView {
    pub category: String,
    pub capabilities: Vec<String>,
}

pub const CONCEPT_VIEW_SCHEMA: &str = "greentic.sorla.concept-view.v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConceptViewInput {
    pub model: SorlaDesignModel,
    pub mode: ConceptViewMode,
    pub renderer_capabilities: Option<RendererCapabilities>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConceptViewOutput {
    pub view: ConceptViewModel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConceptViewMode {
    Overview,
    Review,
    Edit,
    Cli,
    Designer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RendererCapabilities {
    pub cards: bool,
    pub tables: bool,
    pub graphs: bool,
    pub forms: bool,
    pub charts: bool,
    pub cli_tables: bool,
}

impl Default for RendererCapabilities {
    fn default() -> Self {
        Self {
            cards: true,
            tables: true,
            graphs: true,
            forms: true,
            charts: false,
            cli_tables: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConceptViewModel {
    pub schema: String,
    pub source: SorlaSourceRef,
    pub title: String,
    pub subtitle: Option<String>,
    pub summary: Option<String>,
    pub status: ConceptViewStatus,
    pub sections: Vec<ConceptSection>,
    pub actions: Vec<ConceptAction>,
    pub artifacts: Vec<ConceptArtifact>,
    pub diagnostics: Vec<SorlaDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConceptViewStatus {
    Valid,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConceptSection {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub summary: Option<String>,
    pub items: Vec<ConceptItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConceptItem {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub summary: Option<String>,
    pub properties: BTreeMap<String, serde_json::Value>,
    pub actions: Vec<ConceptAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConceptAction {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub patch_template: Option<String>,
    pub target: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConceptArtifact {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub path: Option<String>,
}

pub const SORLA_PATCH_SCHEMA: &str = "greentic.sorla.patch.v1";
pub const CONCEPT_DIFF_SCHEMA: &str = "greentic.sorla.concept-diff.v1";
pub const SORLA_CHANGE_HISTORY_SCHEMA: &str = "greentic.sorla.change-history.v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyPatchInput {
    pub source_yaml: String,
    pub patch: SorlaPatch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyPatchOutput {
    pub status: String,
    pub updated_yaml: String,
    pub old_hash: String,
    pub new_hash: String,
    pub diagnostics: Vec<SorlaDiagnostic>,
    pub diff: ConceptDiff,
    pub view: ConceptViewModel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposePatchInput {
    pub source_yaml: String,
    pub instruction: String,
    pub llm: Option<prompt::LlmCapabilityConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposePatchOutput {
    pub patch: SorlaPatch,
    pub explanation: String,
    pub risks: Vec<PatchRisk>,
    pub preview_diff: Option<ConceptDiff>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchRisk {
    pub level: String,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaPatch {
    pub schema: String,
    pub source: SorlaPatchSource,
    pub author: Option<SorlaPatchAuthor>,
    pub intent: Option<String>,
    pub operations: Vec<SorlaPatchOperation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaPatchSource {
    pub kind: SorlaSourceKind,
    pub path: Option<String>,
    pub base_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaPatchAuthor {
    pub id: Option<String>,
    pub name: Option<String>,
    pub kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SorlaPatchOperation {
    AddRecord {
        record: SorlaPatchRecord,
    },
    RenameRecord {
        from: String,
        to: String,
    },
    DeleteRecord {
        name: String,
    },
    AddField {
        record: String,
        field: SorlaPatchField,
    },
    UpdateField {
        record: String,
        name: String,
        #[serde(default)]
        type_name: Option<String>,
        #[serde(default)]
        required: Option<bool>,
        #[serde(default)]
        sensitive: Option<bool>,
        #[serde(default)]
        enum_values: Option<Vec<String>>,
        #[serde(default)]
        rules: Option<SorlaFieldValidationRulesView>,
        #[serde(default)]
        references: Option<Option<SorlaFieldReferenceView>>,
    },
    RemoveField {
        record: String,
        name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaPatchRecord {
    pub name: String,
    #[serde(default)]
    pub i18n_key: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub fields: Vec<SorlaPatchField>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaPatchField {
    pub name: String,
    #[serde(default)]
    pub i18n_key: Option<String>,
    #[serde(rename = "type")]
    pub type_name: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub sensitive: bool,
    #[serde(default)]
    pub enum_values: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "SorlaFieldValidationRulesView::is_empty"
    )]
    pub rules: SorlaFieldValidationRulesView,
    #[serde(default)]
    pub references: Option<SorlaFieldReferenceView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConceptDiff {
    pub schema: String,
    pub changes: Vec<ConceptChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConceptChange {
    pub kind: ConceptChangeKind,
    pub target: String,
    pub label: String,
    pub before: Option<serde_json::Value>,
    pub after: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaChangeHistoryEntry {
    pub schema: String,
    pub source_path: String,
    pub mode: String,
    pub old_hash: String,
    pub new_hash: String,
    pub diff: ConceptDiff,
    pub rollback: SorlaRollbackSnapshot,
    pub before_yaml: String,
    pub after_yaml: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaRollbackSnapshot {
    pub strategy: String,
    pub restore_hash: String,
    pub restore_yaml: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConceptChangeKind {
    Added,
    Updated,
    Removed,
    Renamed,
    Conflict,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SorlaDiagnostic {
    pub severity: DiagnosticSeverity,
    pub code: String,
    pub message: String,
    pub path: Option<String>,
    pub suggestion: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiagnosticSeverity {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SorlaValidationReport {
    pub diagnostics: Vec<SorlaDiagnostic>,
}

impl SorlaValidationReport {
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == DiagnosticSeverity::Error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SorlaPreview {
    pub summary: SorlaPreviewSummary,
    pub cards: Vec<SorlaPreviewCard>,
    pub graph: Option<SorlaPreviewGraph>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SorlaPreviewSummary {
    pub package_name: String,
    pub package_version: String,
    pub records: usize,
    pub events: usize,
    pub projections: usize,
    pub metrics: usize,
    pub agent_endpoints: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SorlaPreviewCard {
    pub title: String,
    pub items: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SorlaPreviewGraph {
    pub nodes: usize,
    pub edges: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PackBuildBytes {
    pub filename: String,
    #[serde(skip_serializing)]
    pub bytes: Vec<u8>,
    pub sha256: String,
    pub metadata: PackBuildMetadata,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PackBuildMetadata {
    pub pack_id: String,
    pub pack_version: String,
    pub sorla_package_name: String,
    pub sorla_package_version: String,
    pub ir_hash: String,
    pub assets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PackEntry {
    pub path: String,
    #[serde(skip_serializing)]
    pub bytes: Vec<u8>,
    pub sha256: String,
}

pub type SorlaError = String;
pub type PackBuildResult = greentic_sorla_pack::SorlaGtpackBuildSummary;

#[cfg(not(feature = "pack-zip"))]
fn build_sorla_gtpack(_options: &SorlaGtpackOptions) -> Result<PackBuildResult, String> {
    Err("gtpack ZIP byte generation requires the `pack-zip` feature; use build_gtpack_entries for wasm-safe planning".to_string())
}

#[cfg(not(feature = "pack-zip"))]
fn inspect_sorla_gtpack(_path: &Path) -> Result<SorlaGtpackInspection, String> {
    Err("gtpack inspection from ZIP files requires the `pack-zip` feature".to_string())
}

#[cfg(not(feature = "pack-zip"))]
fn doctor_sorla_gtpack(
    _path: &Path,
) -> Result<greentic_sorla_pack::SorlaGtpackDoctorReport, String> {
    Err("gtpack doctor from ZIP files requires the `pack-zip` feature".to_string())
}

#[derive(Debug, Parser)]
#[command(
    name = "greentic-sorla",
    about = "Wizard-first tooling for Greentic SoRLa source layouts and handoff artifacts.",
    long_about = "greentic-sorla is a wizard-first tool for authoring SoRLa source layouts, extension handoff artifacts, and deterministic handoff packs.\n\nSupported product surface:\n  greentic-sorla wizard --schema\n  greentic-sorla wizard --answers <file>\n  greentic-sorla wizard --answers <file> --pack-out <file.gtpack>\n  greentic-sorla prompt --answers-out answers.json --llm-provider <provider>\n  greentic-sorla prompt --sorla-yaml <file> --answers-out answers.json --llm-provider <provider>\n  greentic-sorla pack <file> --name <name> --version <version> --out <file.gtpack>\n",
    after_help = "Internal helper commands may exist, but the supported UX is the wizard flow plus deterministic pack handoff."
)]
pub struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Generate wizard schema or apply a saved answers document.
    Wizard(WizardArgs),
    /// Interactively turn a business prompt into wizard answers JSON.
    Prompt(PromptArgs),
    /// Render and patch sorla.yaml using the shared Designer model.
    Design(DesignArgs),
    /// Build, inspect, or doctor deterministic SoRLa gtpack handoff artifacts.
    Pack(PackArgs),
    #[command(name = "__inspect-product-shape", hide = true)]
    InspectProductShape,
}

#[derive(Debug, Args)]
struct DesignArgs {
    #[command(subcommand)]
    command: DesignCommand,
}

#[derive(Debug, Subcommand)]
enum DesignCommand {
    /// Render a concept view from sorla.yaml.
    View(DesignViewArgs),
    /// Apply a semantic patch JSON file to sorla.yaml.
    Patch(DesignPatchArgs),
    /// Add a field to a record through the semantic patch engine.
    AddField(DesignAddFieldArgs),
    /// Ask an LLM capability to propose a semantic patch.
    ProposePatch(DesignProposePatchArgs),
    /// Validate sorla.yaml and print diagnostics.
    Validate(DesignValidateArgs),
}

#[derive(Debug, Args)]
struct DesignViewArgs {
    #[arg(value_name = "SORLA_YAML")]
    input: PathBuf,
    #[arg(long, action = ArgAction::SetTrue)]
    json: bool,
}

#[derive(Debug, Args)]
struct DesignPatchArgs {
    #[arg(value_name = "SORLA_YAML")]
    input: PathBuf,
    #[arg(long, value_name = "PATCH_JSON")]
    patch: PathBuf,
    #[arg(long, action = ArgAction::SetTrue)]
    dry_run: bool,
    #[arg(long, action = ArgAction::SetTrue)]
    force: bool,
}

#[derive(Debug, Args)]
struct DesignAddFieldArgs {
    #[arg(value_name = "SORLA_YAML")]
    input: PathBuf,
    #[arg(long)]
    record: String,
    #[arg(long)]
    name: String,
    #[arg(long = "type")]
    type_name: String,
    #[arg(long, action = ArgAction::SetTrue)]
    required: bool,
    #[arg(long, action = ArgAction::SetTrue)]
    sensitive: bool,
    #[arg(long, action = ArgAction::SetTrue)]
    dry_run: bool,
}

#[derive(Debug, Args)]
struct DesignProposePatchArgs {
    #[arg(value_name = "SORLA_YAML")]
    input: PathBuf,
    #[arg(value_name = "INSTRUCTION")]
    instruction: String,
    #[arg(long, value_name = "PATCH_JSON")]
    out: Option<PathBuf>,
    #[arg(long)]
    llm_provider: Option<String>,
    #[arg(long)]
    llm_model: Option<String>,
    #[arg(long)]
    llm_endpoint: Option<String>,
    #[arg(long)]
    llm_capability_id: Option<String>,
}

#[derive(Debug, Args)]
struct DesignValidateArgs {
    #[arg(value_name = "SORLA_YAML")]
    input: PathBuf,
}

#[derive(Args)]
struct PromptArgs {
    /// Business prompt to use instead of asking interactively.
    #[arg(value_name = "PROMPT", conflicts_with = "prompt_file")]
    prompt_text: Option<String>,
    /// File to read the initial business prompt from.
    #[arg(long = "prompt", value_name = "FILE", conflicts_with = "prompt_text")]
    prompt_file: Option<PathBuf>,
    /// File to write generated answers JSON to.
    #[arg(long, value_name = "FILE", default_value = "answers.json")]
    answers_out: PathBuf,
    /// Existing sorla.yaml to update instead of creating a new package.
    #[arg(long, value_name = "FILE")]
    sorla_yaml: Option<PathBuf>,
    /// Resume a saved prompt session state.
    #[arg(long, value_name = "FILE")]
    resume: Option<PathBuf>,
    /// File to write prompt session state to after each turn.
    #[arg(long, value_name = "FILE")]
    session_out: Option<PathBuf>,
    /// Locale used for prompt session metadata.
    #[arg(long)]
    locale: Option<String>,
    /// LLM provider identifier to resolve.
    #[arg(long)]
    llm_provider: Option<String>,
    /// LLM model identifier.
    #[arg(long)]
    llm_model: Option<String>,
    /// Development-only inline LLM API key.
    #[arg(long)]
    llm_api_key: Option<String>,
    /// LLM endpoint URL.
    #[arg(long)]
    llm_endpoint: Option<String>,
    /// Greentic LLM capability ID to resolve.
    #[arg(long)]
    llm_capability_id: Option<String>,
    /// Suppress prompt progress messages; only errors and normal command output are shown.
    #[arg(long, action = ArgAction::SetTrue)]
    only_errors: bool,
    /// Generate answers from the draft in staged/sectional mode when possible.
    #[arg(long, action = ArgAction::SetTrue)]
    staged: bool,
}

impl std::fmt::Debug for PromptArgs {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PromptArgs")
            .field("prompt_text", &self.prompt_text)
            .field("prompt_file", &self.prompt_file)
            .field("answers_out", &self.answers_out)
            .field("sorla_yaml", &self.sorla_yaml)
            .field("resume", &self.resume)
            .field("session_out", &self.session_out)
            .field("locale", &self.locale)
            .field("llm_provider", &self.llm_provider)
            .field("llm_model", &self.llm_model)
            .field(
                "llm_api_key",
                &self.llm_api_key.as_ref().map(|_| "<redacted>"),
            )
            .field("llm_endpoint", &self.llm_endpoint)
            .field("llm_capability_id", &self.llm_capability_id)
            .field("only_errors", &self.only_errors)
            .field("staged", &self.staged)
            .finish()
    }
}

#[derive(Debug, Args)]
struct WizardArgs {
    /// Emit the wizard schema as deterministic JSON.
    #[arg(long, action = ArgAction::SetTrue)]
    schema: bool,
    /// Locale used for wizard schema metadata and interactive prompts.
    #[arg(long)]
    locale: Option<String>,
    /// Apply a saved answers document.
    #[arg(long, value_name = "FILE")]
    answers: Option<PathBuf>,
    /// Write compiler diagnostics produced while applying answers.
    #[arg(long, value_name = "FILE")]
    diagnostics_out: Option<PathBuf>,
    /// Override the deterministic .gtpack path generated next to sorla.yaml.
    #[arg(long, value_name = "FILE")]
    pack_out: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct PackArgs {
    /// SoRLa YAML input to package.
    #[arg(value_name = "FILE")]
    input: Option<PathBuf>,
    /// Pack name to write into the gtpack manifest.
    #[arg(long)]
    name: Option<String>,
    /// Pack semantic version.
    #[arg(long)]
    version: Option<String>,
    /// Output .gtpack path.
    #[arg(long, value_name = "FILE")]
    out: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<PackCommand>,
}

#[derive(Debug, Subcommand)]
enum PackCommand {
    /// Validate a generated SoRLa gtpack.
    Doctor(PackPathArgs),
    /// Inspect a generated SoRLa gtpack as deterministic JSON.
    Inspect(PackPathArgs),
    /// Emit deterministic JSON schemas for SORX handoff metadata.
    Schema(PackSchemaArgs),
    /// Inspect embedded SORX validation metadata as deterministic JSON.
    ValidationInspect(PackPathArgs),
    /// Validate embedded SORX validation metadata using pack doctor checks.
    ValidationDoctor(PackPathArgs),
}

#[derive(Debug, Args)]
struct PackSchemaArgs {
    #[command(subcommand)]
    command: PackSchemaCommand,
}

#[derive(Debug, Subcommand)]
enum PackSchemaCommand {
    /// Emit the greentic.sorx.validation.v1 schema.
    Validation,
    /// Emit the greentic.sorx.exposure-policy.v1 schema.
    ExposurePolicy,
    /// Emit the greentic.sorx.compatibility.v1 schema.
    Compatibility,
    /// Emit the greentic.sorla.ontology.v1 schema.
    Ontology,
    /// Emit the greentic.sorla.retrieval-bindings.v1 schema.
    RetrievalBindings,
}

#[derive(Debug, Args)]
struct PackPathArgs {
    /// .gtpack file to inspect or validate.
    #[arg(value_name = "FILE")]
    path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SchemaFlow {
    Create,
    Update,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WizardSchema {
    pub schema_version: &'static str,
    pub wizard_version: &'static str,
    pub package_version: &'static str,
    pub locale: String,
    pub fallback_locale: &'static str,
    pub supported_modes: Vec<SchemaFlow>,
    pub provider_repo: &'static str,
    pub generated_content_strategy: &'static str,
    pub user_content_strategy: &'static str,
    pub artifact_references: Vec<&'static str>,
    pub sections: Vec<WizardSection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WizardSection {
    pub id: &'static str,
    pub title_key: &'static str,
    pub description_key: &'static str,
    pub flows: Vec<SchemaFlow>,
    pub questions: Vec<WizardQuestion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WizardQuestion {
    pub id: &'static str,
    pub label_key: &'static str,
    pub help_key: Option<&'static str>,
    pub kind: WizardQuestionKind,
    pub required: bool,
    pub default_value: Option<&'static str>,
    pub choices: Vec<WizardChoice>,
    pub visibility: Option<SchemaVisibility>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WizardQuestionKind {
    Text,
    TextList,
    Boolean,
    SingleSelect,
    MultiSelect,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WizardChoice {
    pub value: &'static str,
    pub label_key: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SchemaVisibility {
    pub depends_on: &'static str,
    pub equals: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ExecutionSummary {
    mode: &'static str,
    output_dir: String,
    package_name: String,
    locale: String,
    written_files: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pack_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    change_history_path: Option<String>,
    preserved_user_content: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AnswersDocument {
    schema_version: String,
    flow: String,
    output_dir: String,
    #[serde(default)]
    locale: Option<String>,
    #[serde(default)]
    package: Option<PackageAnswers>,
    #[serde(default)]
    providers: Option<ProviderAnswers>,
    #[serde(default)]
    records: Option<RecordAnswers>,
    #[serde(default)]
    ontology: Option<OntologyAnswers>,
    #[serde(default)]
    semantic_aliases: Option<SemanticAliasesAnswer>,
    #[serde(default)]
    entity_linking: Option<EntityLinkingAnswer>,
    #[serde(default)]
    retrieval_bindings: Option<RetrievalBindingsAnswer>,
    #[serde(default)]
    actions: Vec<NamedAnswer>,
    #[serde(default)]
    events: Option<EventAnswers>,
    #[serde(default)]
    projections: Option<ProjectionAnswers>,
    #[serde(default)]
    operational_indexes: Option<serde_json::Value>,
    #[serde(default)]
    record_hierarchy: BTreeMap<String, RecordHierarchyAnswer>,
    #[serde(default)]
    roles: Vec<RoleAnswer>,
    #[serde(default)]
    metrics: Option<MetricAnswers>,
    #[serde(default)]
    provider_requirements: Vec<ProviderRequirementAnswer>,
    #[serde(default)]
    policies: Vec<NamedAnswer>,
    #[serde(default)]
    approvals: Vec<NamedAnswer>,
    #[serde(default)]
    migrations: Option<MigrationAnswers>,
    #[serde(default)]
    agent_endpoints: Option<AgentEndpointAnswers>,
    #[serde(default)]
    output: Option<OutputAnswers>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct PackageAnswers {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    i18n_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct ProviderAnswers {
    #[serde(default)]
    storage_category: Option<String>,
    #[serde(default)]
    external_ref_category: Option<String>,
    #[serde(default)]
    hints: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct RecordAnswers {
    #[serde(default)]
    default_source: Option<String>,
    #[serde(default)]
    external_ref_system: Option<String>,
    #[serde(default)]
    items: Vec<RecordItemAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct RecordHierarchyAnswer {
    #[serde(default)]
    main: bool,
    #[serde(default)]
    parent: Option<String>,
    #[serde(default)]
    field: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct RecordItemAnswer {
    name: String,
    #[serde(default)]
    i18n_key: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    external_ref: Option<ExternalRefAnswer>,
    #[serde(default)]
    access: RecordAccessAnswer,
    #[serde(default)]
    fields: Vec<FieldAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct RoleAnswer {
    id: String,
    #[serde(default)]
    i18n_key: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    grants: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct RecordAccessAnswer {
    #[serde(default)]
    read: Option<AccessRuleAnswer>,
    #[serde(default)]
    create: Option<AccessRuleAnswer>,
    #[serde(default)]
    update: Option<AccessRuleAnswer>,
    #[serde(default)]
    delete: Option<AccessRuleAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct AccessRuleAnswer {
    #[serde(default)]
    roles: Vec<String>,
    #[serde(default)]
    policies: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct ExternalRefAnswer {
    system: String,
    key: String,
    #[serde(default)]
    authoritative: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct FieldAnswer {
    name: String,
    #[serde(default)]
    i18n_key: Option<String>,
    #[serde(rename = "type", alias = "type_name")]
    type_name: String,
    #[serde(default)]
    required: Option<bool>,
    #[serde(default)]
    optional: Option<bool>,
    #[serde(default)]
    sensitive: Option<bool>,
    #[serde(default)]
    enum_values: Vec<String>,
    #[serde(default)]
    default: serde_json::Value,
    #[serde(default)]
    rules: SorlaFieldValidationRulesView,
    #[serde(default)]
    references: Option<FieldReferenceAnswer>,
    #[serde(default)]
    authority: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct FieldReferenceAnswer {
    record: String,
    field: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct OntologyAnswers {
    #[serde(default)]
    schema: Option<String>,
    #[serde(default)]
    concepts: Vec<OntologyConceptAnswer>,
    #[serde(default)]
    relationships: Vec<OntologyRelationshipAnswer>,
    #[serde(default)]
    constraints: Vec<OntologyConstraintAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct OntologyConceptAnswer {
    id: String,
    kind: String,
    #[serde(default)]
    i18n_key: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    extends: Vec<String>,
    #[serde(default)]
    backed_by: Option<OntologyBackingAnswer>,
    #[serde(default)]
    sensitivity: Option<OntologySensitivityAnswer>,
    #[serde(default)]
    policy_hooks: Vec<OntologyPolicyHookAnswer>,
    #[serde(default)]
    provider_requirements: Vec<ProviderRequirementAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct OntologyRelationshipAnswer {
    id: String,
    #[serde(default)]
    i18n_key: Option<String>,
    #[serde(default)]
    label: Option<String>,
    from: String,
    to: String,
    #[serde(default)]
    cardinality: Option<OntologyCardinalityAnswer>,
    #[serde(default)]
    backed_by: Option<OntologyBackingAnswer>,
    #[serde(default)]
    sensitivity: Option<OntologySensitivityAnswer>,
    #[serde(default)]
    policy_hooks: Vec<OntologyPolicyHookAnswer>,
    #[serde(default)]
    provider_requirements: Vec<ProviderRequirementAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct OntologyCardinalityAnswer {
    from: String,
    to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct OntologyBackingAnswer {
    record: String,
    #[serde(default)]
    from_field: Option<String>,
    #[serde(default)]
    to_field: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct OntologySensitivityAnswer {
    #[serde(default)]
    classification: Option<String>,
    #[serde(default)]
    pii: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct OntologyPolicyHookAnswer {
    policy: String,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct OntologyConstraintAnswer {
    id: String,
    applies_to: OntologyConstraintTargetAnswer,
    #[serde(default)]
    requires_policy: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct OntologyConstraintTargetAnswer {
    concept: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct SemanticAliasesAnswer {
    #[serde(default)]
    concepts: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    relationships: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct EntityLinkingAnswer {
    #[serde(default)]
    strategies: Vec<EntityLinkingStrategyAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct EntityLinkingStrategyAnswer {
    id: String,
    applies_to: String,
    #[serde(default)]
    source_type: Option<String>,
    #[serde(rename = "match")]
    match_fields: EntityLinkingMatchAnswer,
    confidence: serde_json::Number,
    #[serde(default)]
    sensitivity: Option<OntologySensitivityAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct EntityLinkingMatchAnswer {
    source_field: String,
    target_field: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct RetrievalBindingsAnswer {
    #[serde(default)]
    schema: Option<String>,
    #[serde(default)]
    providers: Vec<RetrievalProviderAnswer>,
    #[serde(default)]
    scopes: Vec<RetrievalScopeAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct RetrievalProviderAnswer {
    id: String,
    category: String,
    #[serde(default)]
    required_capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct RetrievalScopeAnswer {
    id: String,
    applies_to: RetrievalScopeTargetAnswer,
    provider: String,
    #[serde(default)]
    filters: Option<RetrievalFilterAnswer>,
    #[serde(default)]
    permission: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct RetrievalScopeTargetAnswer {
    #[serde(default)]
    concept: Option<String>,
    #[serde(default)]
    relationship: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct RetrievalFilterAnswer {
    #[serde(default)]
    entity_scope: Option<EntityScopeAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct EntityScopeAnswer {
    #[serde(default)]
    include_self: Option<bool>,
    #[serde(default)]
    include_related: Vec<RelationshipTraversalAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct RelationshipTraversalAnswer {
    relationship: String,
    direction: String,
    max_depth: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct EventAnswers {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    items: Vec<EventItemAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct EventItemAnswer {
    name: String,
    #[serde(default)]
    i18n_key: Option<String>,
    record: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    emits: Vec<EventFieldAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct EventFieldAnswer {
    name: String,
    #[serde(rename = "type")]
    type_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct ProjectionAnswers {
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    items: Vec<ProjectionItemAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct ProjectionItemAnswer {
    name: String,
    #[serde(default)]
    i18n_key: Option<String>,
    record: String,
    #[serde(default)]
    source_event: String,
    #[serde(default)]
    mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct MetricAnswers {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    items: Vec<MetricItemAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct MetricItemAnswer {
    name: String,
    #[serde(default)]
    i18n_key: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    source: Option<MetricSourceAnswer>,
    #[serde(default)]
    measure: Option<MetricMeasureAnswer>,
    #[serde(default)]
    filters: Vec<MetricFilterAnswer>,
    #[serde(default)]
    time: Option<MetricTimeAnswer>,
    #[serde(default)]
    window: Option<MetricWindowAnswer>,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default)]
    dimensions: Vec<String>,
    #[serde(default)]
    formula: Option<String>,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    target: Option<MetricTargetAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct MetricSourceAnswer {
    kind: String,
    name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct MetricMeasureAnswer {
    aggregate: String,
    #[serde(default)]
    field: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct MetricFilterAnswer {
    field: String,
    operator: String,
    #[serde(default)]
    value: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct MetricTimeAnswer {
    field: String,
    grain: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct MetricWindowAnswer {
    mode: String,
    size: u32,
    unit: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct MetricTargetAnswer {
    operator: String,
    value: serde_json::Value,
    #[serde(default)]
    unit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct MigrationAnswers {
    #[serde(default)]
    compatibility: Option<String>,
    #[serde(default)]
    items: Vec<MigrationItemAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct MigrationItemAnswer {
    name: String,
    #[serde(default)]
    compatibility: Option<String>,
    #[serde(default)]
    projection_updates: Vec<String>,
    #[serde(default)]
    backfills: Vec<MigrationBackfillAnswer>,
    #[serde(default)]
    idempotence_key: Option<String>,
    #[serde(default)]
    notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct MigrationBackfillAnswer {
    record: String,
    field: String,
    #[serde(default)]
    default: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct ProviderRequirementAnswer {
    category: String,
    #[serde(default)]
    capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct NamedAnswer {
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    input_fields: Vec<FieldAnswer>,
    #[serde(default)]
    output_fields: Vec<FieldAnswer>,
    #[serde(default)]
    risk: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct AgentEndpointAnswers {
    #[serde(default)]
    enabled: Option<bool>,
    /// Host-authored native-only scope may keep logical actions without exports.
    /// None preserves legacy action inference for ordinary wizard documents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    infer_from_actions: Option<bool>,
    #[serde(default)]
    ids: Option<Vec<String>>,
    #[serde(default)]
    default_risk: Option<String>,
    #[serde(default)]
    default_approval: Option<String>,
    #[serde(default)]
    exports: Option<Vec<String>>,
    #[serde(default)]
    provider_category: Option<String>,
    #[serde(default)]
    items: Vec<AgentEndpointItemAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct AgentEndpointItemAnswer {
    id: String,
    #[serde(default)]
    i18n_key: Option<String>,
    title: String,
    intent: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    inputs: Vec<FieldAnswer>,
    #[serde(default)]
    outputs: Vec<FieldAnswer>,
    #[serde(default)]
    side_effects: Vec<String>,
    #[serde(default)]
    emits: Option<AgentEndpointEmitAnswer>,
    #[serde(default)]
    risk: Option<String>,
    #[serde(default)]
    approval: Option<String>,
    #[serde(default)]
    provider_requirements: Vec<ProviderRequirementAnswer>,
    #[serde(default)]
    backing: AgentEndpointBackingAnswer,
    #[serde(default)]
    authorization: EndpointAuthorizationAnswer,
    #[serde(default)]
    agent_visibility: Option<AgentVisibilityAnswer>,
    #[serde(default)]
    examples: Vec<AgentEndpointExampleAnswer>,
    #[serde(default)]
    execution: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct EndpointAuthorizationAnswer {
    #[serde(default)]
    roles: Option<EndpointRoleRequirementAnswer>,
    #[serde(default)]
    policies: Vec<String>,
    #[serde(default)]
    conditions: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct EndpointRoleRequirementAnswer {
    #[serde(default)]
    any_of: Vec<String>,
    #[serde(default)]
    all_of: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct AgentEndpointEmitAnswer {
    event: String,
    stream: String,
    #[serde(default)]
    payload: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct AgentEndpointBackingAnswer {
    #[serde(default)]
    actions: Vec<String>,
    #[serde(default)]
    events: Vec<String>,
    #[serde(default)]
    flows: Vec<String>,
    #[serde(default)]
    policies: Vec<String>,
    #[serde(default)]
    approvals: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct AgentVisibilityAnswer {
    #[serde(default)]
    openapi: Option<bool>,
    #[serde(default)]
    arazzo: Option<bool>,
    #[serde(default)]
    mcp: Option<bool>,
    #[serde(default)]
    llms_txt: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct AgentEndpointExampleAnswer {
    name: String,
    summary: String,
    #[serde(default)]
    input: serde_json::Value,
    #[serde(default)]
    expected_output: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct OutputAnswers {
    #[serde(default)]
    include_agent_tools: Option<bool>,
    #[serde(default)]
    artifacts: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ResolvedAnswers {
    schema_version: String,
    flow: String,
    output_dir: String,
    locale: String,
    package_name: String,
    package_version: String,
    package_i18n_key: Option<String>,
    storage_category: String,
    external_ref_category: Option<String>,
    provider_hints: Vec<String>,
    default_source: String,
    external_ref_system: Option<String>,
    #[serde(default)]
    roles: Vec<RoleAnswer>,
    #[serde(default)]
    record_items: Vec<RecordItemAnswer>,
    #[serde(default)]
    record_hierarchy: BTreeMap<String, RecordHierarchyAnswer>,
    #[serde(default)]
    ontology: Option<OntologyAnswers>,
    #[serde(default)]
    semantic_aliases: Option<SemanticAliasesAnswer>,
    #[serde(default)]
    entity_linking: Option<EntityLinkingAnswer>,
    #[serde(default)]
    retrieval_bindings: Option<RetrievalBindingsAnswer>,
    #[serde(default)]
    actions: Vec<NamedAnswer>,
    #[serde(default)]
    event_items: Vec<EventItemAnswer>,
    #[serde(default)]
    projection_items: Vec<ProjectionItemAnswer>,
    #[serde(default)]
    operational_indexes: Option<serde_json::Value>,
    #[serde(default)]
    metric_items: Vec<MetricItemAnswer>,
    #[serde(default)]
    provider_requirements: Vec<ProviderRequirementAnswer>,
    #[serde(default)]
    policies: Vec<NamedAnswer>,
    #[serde(default)]
    approvals: Vec<NamedAnswer>,
    #[serde(default)]
    migration_items: Vec<MigrationItemAnswer>,
    events_enabled: bool,
    projection_mode: String,
    compatibility_mode: String,
    #[serde(default)]
    agent_endpoints_enabled: bool,
    #[serde(default)]
    agent_endpoint_ids: Vec<String>,
    #[serde(default = "default_agent_endpoint_risk")]
    agent_endpoint_default_risk: String,
    #[serde(default = "default_agent_endpoint_approval")]
    agent_endpoint_default_approval: String,
    #[serde(default)]
    agent_endpoint_exports: Vec<String>,
    #[serde(default)]
    agent_endpoint_provider_category: Option<String>,
    #[serde(default)]
    agent_endpoint_items: Vec<AgentEndpointItemAnswer>,
    include_agent_tools: bool,
    artifacts: Vec<String>,
}

pub fn main() -> std::process::ExitCode {
    match run(std::env::args_os()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            std::process::ExitCode::from(2)
        }
    }
}

pub fn schema_for_answers() -> Result<serde_json::Value, SorlaError> {
    serde_json::to_value(default_schema()).map_err(|err| err.to_string())
}

pub fn apply_answers(input: ApplyAnswersInput) -> Result<ApplyAnswersOutput, SorlaError> {
    let answers = answers_document_from_input(input.answers)?;
    apply_answers_document(answers, input.pack_out).map(ApplyAnswersOutput::from)
}

#[cfg(feature = "pack-zip")]
pub fn pack_from_answers(input: PackFromAnswersInput) -> Result<PackFromAnswersOutput, SorlaError> {
    let model = normalize_answers(input.answers, NormalizeOptions)?;
    let summary = build_gtpack_file(&model, &input.output_path, PackBuildOptions::default())?;
    Ok(PackFromAnswersOutput {
        gtpack_path: input.output_path,
        summary,
    })
}

pub fn normalize_answers(
    input: serde_json::Value,
    _options: NormalizeOptions,
) -> Result<NormalizedSorlaModel, SorlaError> {
    let answers = answers_document_from_input(input)?;
    let schema = default_schema();
    validate_answers_document(&answers, &schema)?;
    let resolved = match answers.flow.as_str() {
        "create" => resolve_create_answers(&answers)?,
        "update" => {
            let output_dir = PathBuf::from(&answers.output_dir);
            let lock_path = output_dir
                .join(".greentic-sorla")
                .join("generated")
                .join(LOCK_FILENAME);
            let previous = read_lock_file(&lock_path)?;
            resolve_update_answers(&answers, previous)?
        }
        _ => unreachable!("validated earlier"),
    };
    let source_yaml = render_package_yaml(&resolved);
    let normalized_answers = serde_json::to_value(&resolved).map_err(|err| err.to_string())?;
    Ok(NormalizedSorlaModel {
        package_name: resolved.package_name,
        package_version: resolved.package_version,
        locale: resolved.locale,
        source_yaml,
        normalized_answers,
    })
}

fn answers_document_from_input(input: serde_json::Value) -> Result<AnswersDocument, SorlaError> {
    if prompt::is_answers_v2_json(&input) {
        let answers: prompt::AnswersV2 = serde_json::from_value(input)
            .map_err(|err| format!("failed to parse answers v2 document: {err}"))?;
        prompt::validate_answers_v2(&answers)
            .map_err(|err| format!("failed to validate answers v2 document: {err}"))?;
        return answers_document_from_v2(&answers);
    }
    serde_json::from_value(input).map_err(|err| format!("failed to parse answers document: {err}"))
}

fn diagnostics_for_answers_input(
    input: &serde_json::Value,
) -> Result<Vec<compiler::CompileDiagnostic>, SorlaError> {
    if !prompt::is_answers_v2_json(input) {
        return Ok(Vec::new());
    }
    let answers: prompt::AnswersV2 = serde_json::from_value(input.clone())
        .map_err(|err| format!("failed to parse answers v2 document: {err}"))?;
    prompt::validate_answers_v2(&answers)
        .map_err(|err| format!("failed to validate answers v2 document: {err}"))?;
    compiler::compile_answers_v2(&answers)
        .map(|plan| plan.diagnostics)
        .map_err(|err| err.to_string())
}

fn answers_document_from_v2(answers: &prompt::AnswersV2) -> Result<AnswersDocument, SorlaError> {
    let plan = compiler::compile_answers_v2(answers).map_err(|err| err.to_string())?;
    let package_name = v2_package_name(answers, &plan);
    let record_items = plan
        .records
        .iter()
        .map(v2_record_item_answer)
        .collect::<Vec<_>>();
    let record_hierarchy = infer_record_hierarchy_answers(&record_items);
    let actions = plan
        .actions
        .iter()
        .map(|action| NamedAnswer {
            name: action.name.clone(),
            ..NamedAnswer::default()
        })
        .collect::<Vec<_>>();
    let events = if plan.events.is_empty() {
        None
    } else {
        Some(EventAnswers {
            enabled: Some(true),
            items: plan
                .events
                .iter()
                .filter_map(|event| {
                    event.record.as_ref().map(|record| EventItemAnswer {
                        name: event.name.clone(),
                        i18n_key: None,
                        record: record.clone(),
                        kind: Some("domain".to_string()),
                        emits: Vec::new(),
                    })
                })
                .collect(),
        })
    };
    let projections = if plan.projections.is_empty() {
        None
    } else {
        Some(ProjectionAnswers {
            mode: Some("current-state".to_string()),
            items: plan
                .projections
                .iter()
                .filter_map(|projection| {
                    projection
                        .record
                        .as_ref()
                        .map(|record| ProjectionItemAnswer {
                            name: projection.name.clone(),
                            i18n_key: None,
                            record: record.clone(),
                            source_event: plan
                                .events
                                .iter()
                                .find(|event| event.record.as_deref() == Some(record))
                                .map(|event| event.name.clone())
                                .unwrap_or_default(),
                            mode: Some("current-state".to_string()),
                        })
                })
                .collect(),
        })
    };
    let metrics = if plan.metrics.is_empty() {
        None
    } else {
        Some(MetricAnswers {
            enabled: Some(true),
            items: plan
                .metrics
                .iter()
                .map(|metric| MetricItemAnswer {
                    name: metric.name.clone(),
                    i18n_key: None,
                    label: Some(title_from_identifier(&metric.name)),
                    description: None,
                    source: metric.record.as_ref().map(|record| MetricSourceAnswer {
                        kind: "record".to_string(),
                        name: record.clone(),
                    }),
                    measure: Some(MetricMeasureAnswer {
                        aggregate: "count".to_string(),
                        field: None,
                    }),
                    filters: Vec::new(),
                    time: None,
                    window: None,
                    unit: None,
                    dimensions: Vec::new(),
                    formula: None,
                    depends_on: Vec::new(),
                    target: None,
                })
                .collect(),
        })
    };
    Ok(AnswersDocument {
        schema_version: default_schema().schema_version.to_string(),
        flow: match answers.mode {
            prompt::AnswersMode::Create => "create",
            prompt::AnswersMode::Update => "update",
        }
        .to_string(),
        output_dir: format!("target/{package_name}-generated"),
        locale: Some("en".to_string()),
        package: Some(PackageAnswers {
            name: Some(package_name.clone()),
            version: Some("0.1.0".to_string()),
            i18n_key: None,
        }),
        providers: Some(ProviderAnswers {
            storage_category: Some("storage".to_string()),
            external_ref_category: None,
            hints: None,
        }),
        records: Some(RecordAnswers {
            default_source: Some("native".to_string()),
            external_ref_system: None,
            items: record_items,
        }),
        ontology: None,
        semantic_aliases: None,
        entity_linking: None,
        retrieval_bindings: None,
        actions,
        events,
        projections,
        operational_indexes: None,
        record_hierarchy,
        roles: Vec::new(),
        metrics,
        provider_requirements: Vec::new(),
        policies: plan
            .policies
            .iter()
            .map(|policy| NamedAnswer {
                name: policy.name.clone(),
                ..NamedAnswer::default()
            })
            .collect(),
        approvals: Vec::new(),
        migrations: Some(MigrationAnswers {
            compatibility: Some("additive".to_string()),
            items: plan
                .migrations
                .iter()
                .map(|migration| MigrationItemAnswer {
                    name: migration.name.clone(),
                    compatibility: Some(migration.compatibility.clone()),
                    projection_updates: Vec::new(),
                    backfills: Vec::new(),
                    idempotence_key: None,
                    notes: None,
                })
                .collect(),
        }),
        agent_endpoints: Some(AgentEndpointAnswers {
            infer_from_actions: None,
            enabled: Some(true),
            ids: Some(
                plan.agent_endpoints
                    .iter()
                    .map(|endpoint| endpoint.id.clone())
                    .collect(),
            ),
            default_risk: Some("medium".to_string()),
            default_approval: Some("policy-driven".to_string()),
            exports: Some(vec![
                "openapi".to_string(),
                "arazzo".to_string(),
                "mcp".to_string(),
                "llms_txt".to_string(),
            ]),
            provider_category: Some("storage".to_string()),
            items: Vec::new(),
        }),
        output: None,
    })
}

fn v2_record_item_answer(record: &compiler::RecordPlan) -> RecordItemAnswer {
    let mut fields = record
        .fields
        .iter()
        .map(|field| FieldAnswer {
            name: field.name.clone(),
            i18n_key: None,
            type_name: field.field_type.clone(),
            required: Some(field.required),
            optional: None,
            sensitive: None,
            enum_values: field.values.clone(),
            default: serde_json::Value::Null,
            rules: SorlaFieldValidationRulesView::default(),
            references: None,
            authority: None,
            description: field.description.clone(),
        })
        .collect::<Vec<_>>();
    if !fields.iter().any(|field| field.name == "id") {
        fields.insert(
            0,
            FieldAnswer {
                name: "id".to_string(),
                i18n_key: None,
                type_name: "uuid".to_string(),
                required: Some(true),
                optional: None,
                sensitive: None,
                enum_values: Vec::new(),
                default: serde_json::Value::Null,
                rules: SorlaFieldValidationRulesView {
                    unique: true,
                    ..SorlaFieldValidationRulesView::default()
                },
                references: None,
                authority: None,
                description: None,
            },
        );
    }
    for relationship in &record.relationships {
        if fields.iter().any(|field| field.name == relationship.name) {
            continue;
        }
        fields.push(FieldAnswer {
            name: relationship.name.clone(),
            i18n_key: None,
            type_name: "uuid".to_string(),
            required: Some(relationship.required),
            optional: None,
            sensitive: None,
            enum_values: Vec::new(),
            default: serde_json::Value::Null,
            rules: SorlaFieldValidationRulesView::default(),
            references: Some(FieldReferenceAnswer {
                record: relationship.target.clone(),
                field: "id".to_string(),
            }),
            authority: None,
            description: None,
        });
    }
    RecordItemAnswer {
        name: record.name.clone(),
        i18n_key: None,
        source: Some("native".to_string()),
        external_ref: None,
        access: RecordAccessAnswer::default(),
        fields,
    }
}

fn v2_package_name(answers: &prompt::AnswersV2, plan: &compiler::ExpandedSorlaPlan) -> String {
    let seed = answers
        .intent
        .summary
        .as_deref()
        .or_else(|| plan.records.first().map(|record| record.name.as_str()))
        .unwrap_or("semantic-sorla");
    let slug = slugify_identifier(seed);
    if slug.ends_with("-sor") {
        slug
    } else {
        format!("{slug}-sor")
    }
}

fn slugify_identifier(input: &str) -> String {
    let mut slug = String::new();
    let mut previous_dash = false;
    for ch in input.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
            previous_dash = false;
        } else if !previous_dash && !slug.is_empty() {
            slug.push('-');
            previous_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "semantic-sorla".to_string()
    } else {
        slug
    }
}

pub fn parse_sorla_yaml(input: ParseSorlaInput) -> Result<ParseSorlaOutput, SorlaError> {
    let source = SorlaSourceRef {
        kind: SorlaSourceKind::SorlaYaml,
        path: input
            .source_path
            .as_ref()
            .map(|path| path.display().to_string()),
        hash: format!("sha256:{}", sha256_hex_public(input.source_yaml.as_bytes())),
        schema_version: None,
    };

    let parsed = match parse_package(&input.source_yaml) {
        Ok(parsed) => parsed,
        Err(message) => {
            let diagnostics = vec![SorlaDiagnostic {
                severity: DiagnosticSeverity::Error,
                code: "sorla.parse".to_string(),
                message,
                path: input
                    .source_path
                    .as_ref()
                    .map(|path| path.display().to_string()),
                suggestion: Some(
                    "Fix the SoRLa YAML syntax or schema fields and parse again.".to_string(),
                ),
            }];
            let model = empty_design_model(source, diagnostics.clone());
            return Ok(ParseSorlaOutput { model, diagnostics });
        }
    };

    let ir = lower_package(&parsed.package);
    let mut diagnostics = parsed
        .warnings
        .iter()
        .map(|warning| SorlaDiagnostic {
            severity: DiagnosticSeverity::Warning,
            code: "sorla.parse.warning".to_string(),
            message: warning.message.clone(),
            path: Some(warning.path.clone()),
            suggestion: Some("Update the YAML to the normalized SoRLa shape.".to_string()),
        })
        .collect::<Vec<_>>();
    diagnostics.extend(metric_diagnostics_from_package(&parsed.package));
    diagnostics.extend(agent_endpoint_diagnostics_from_ir(&ir));
    diagnostics.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then(left.code.cmp(&right.code))
            .then(left.message.cmp(&right.message))
    });

    let model = design_model_from_package(source, &parsed.package, diagnostics.clone());
    Ok(ParseSorlaOutput { model, diagnostics })
}

fn metric_diagnostics_from_package(package: &sorla_ast::Package) -> Vec<SorlaDiagnostic> {
    validate_package_metrics(package)
        .into_iter()
        .map(|message| SorlaDiagnostic {
            severity: DiagnosticSeverity::Error,
            code: "sorla.metrics.validation".to_string(),
            message,
            path: Some("metrics".to_string()),
            suggestion: Some(
                "Update metric source, measure, filters, time grain, or dependencies.".to_string(),
            ),
        })
        .collect()
}

fn agent_endpoint_diagnostics_from_ir(ir: &greentic_sorla_ir::CanonicalIr) -> Vec<SorlaDiagnostic> {
    agent_endpoint_contract_warnings(ir)
        .into_iter()
        .map(|warning| SorlaDiagnostic {
            severity: DiagnosticSeverity::Warning,
            code: warning.code,
            message: warning.message,
            path: Some(format!("agent_endpoints.{}", warning.endpoint_id)),
            suggestion: Some(
                "Add explicit executable backing for the endpoint, align declared outputs with generated returns, or simplify the endpoint description."
                    .to_string(),
            ),
        })
        .collect()
}

fn validate_package_metrics(package: &sorla_ast::Package) -> Vec<String> {
    let record_fields = package
        .records
        .iter()
        .map(|record| {
            (
                record.name.clone(),
                record
                    .fields
                    .iter()
                    .map(|field| field.name.clone())
                    .collect::<BTreeSet<_>>(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let event_names = package
        .events
        .iter()
        .map(|event| event.name.clone())
        .collect::<BTreeSet<_>>();
    let projection_names = package
        .projections
        .iter()
        .map(|projection| projection.name.clone())
        .collect::<BTreeSet<_>>();
    let metric_names = package
        .metrics
        .iter()
        .map(|metric| metric.name.clone())
        .collect::<BTreeSet<_>>();
    let mut errors = Vec::new();
    let mut seen = BTreeSet::new();
    let mut dependencies = BTreeMap::<String, Vec<String>>::new();

    for (index, metric) in package.metrics.iter().enumerate() {
        let path = format!("metrics[{index}]");
        if !seen.insert(metric.name.clone()) {
            errors.push(format!("{path}.name duplicates metric `{}`", metric.name));
        }
        let is_formula = metric
            .formula
            .as_ref()
            .is_some_and(|value| !value.trim().is_empty());
        if is_formula {
            if metric.depends_on.is_empty() {
                errors.push(format!("{path}.depends_on is required for formula metrics"));
            }
            dependencies.insert(metric.name.clone(), metric.depends_on.clone());
        } else {
            let Some(source) = &metric.source else {
                errors.push(format!("{path}.source is required for aggregate metrics"));
                continue;
            };
            if !["record", "event", "projection"].contains(&source.kind.as_str()) {
                errors.push(format!(
                    "{path}.source.kind has unsupported value `{}`",
                    source.kind
                ));
            }
            match source.kind.as_str() {
                "record" if !record_fields.contains_key(&source.name) => {
                    errors.push(format!(
                        "{path}.source.name points to unknown record `{}`",
                        source.name
                    ));
                }
                "event" if !event_names.contains(&source.name) => {
                    errors.push(format!(
                        "{path}.source.name points to unknown event `{}`",
                        source.name
                    ));
                }
                "projection" if !projection_names.contains(&source.name) => {
                    errors.push(format!(
                        "{path}.source.name points to unknown projection `{}`",
                        source.name
                    ));
                }
                _ => {}
            }
            let Some(measure) = &metric.measure else {
                errors.push(format!("{path}.measure is required for aggregate metrics"));
                continue;
            };
            if ![
                "count",
                "sum",
                "avg",
                "average",
                "min",
                "max",
                "distinct_count",
                "count_distinct",
            ]
            .contains(&measure.aggregate.as_str())
            {
                errors.push(format!(
                    "{path}.measure.aggregate has unsupported value `{}`",
                    measure.aggregate
                ));
            }
            if measure.aggregate != "count"
                && measure.field.as_deref().unwrap_or("").trim().is_empty()
            {
                errors.push(format!(
                    "{path}.measure.field is required for `{}` metrics",
                    measure.aggregate
                ));
            }
            if source.kind == "record"
                && let Some(field) = &measure.field
                && let Some(fields) = record_fields.get(&source.name)
                && !fields.contains(field)
            {
                errors.push(format!(
                    "{path}.measure.field points to unknown field `{field}` on record `{}`",
                    source.name
                ));
            }
            if source.kind == "record"
                && let Some(fields) = record_fields.get(&source.name)
            {
                for dimension in &metric.dimensions {
                    if !fields.contains(dimension) {
                        errors.push(format!(
                            "{path}.dimensions contains unknown field `{dimension}` on record `{}`",
                            source.name
                        ));
                    }
                }
            }
        }
        for (filter_index, filter) in metric.filters.iter().enumerate() {
            if ![
                "equals",
                "not_equals",
                "in",
                "not_in",
                "gt",
                "gte",
                "lt",
                "lte",
                "exists",
                "not_exists",
            ]
            .contains(&filter.operator.as_str())
            {
                errors.push(format!(
                    "{path}.filters[{filter_index}].operator has unsupported value `{}`",
                    filter.operator
                ));
            }
        }
        if let Some(time) = &metric.time
            && !["hour", "day", "week", "month", "quarter", "year"].contains(&time.grain.as_str())
        {
            errors.push(format!(
                "{path}.time.grain has unsupported value `{}`",
                time.grain
            ));
        }
        if let Some(window) = &metric.window {
            if window.size == 0 {
                errors.push(format!("{path}.window.size must be greater than 0"));
            }
            if !["hours", "days", "weeks", "months", "quarters", "years"]
                .contains(&window.unit.as_str())
            {
                errors.push(format!(
                    "{path}.window.unit has unsupported value `{}`",
                    window.unit
                ));
            }
        }
        if let Some(target) = &metric.target
            && ![">", ">=", "<", "<=", "==", "!="].contains(&target.operator.as_str())
        {
            errors.push(format!(
                "{path}.target.operator has unsupported value `{}`",
                target.operator
            ));
        }
    }
    for (metric, depends_on) in &dependencies {
        for dependency in depends_on {
            if !metric_names.contains(dependency) {
                errors.push(format!(
                    "metric `{metric}` depends_on unknown metric `{dependency}`"
                ));
            }
        }
    }
    errors.extend(metric_dependency_cycles(&dependencies));
    errors
}

fn metric_dependency_cycles(dependencies: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    fn visit(
        metric: &str,
        dependencies: &BTreeMap<String, Vec<String>>,
        visiting: &mut Vec<String>,
        visited: &mut BTreeSet<String>,
        errors: &mut Vec<String>,
    ) {
        if visited.contains(metric) {
            return;
        }
        if visiting.iter().any(|item| item == metric) {
            let mut cycle = visiting.clone();
            cycle.push(metric.to_string());
            errors.push(format!(
                "metric dependency cycle detected: {}",
                cycle.join(" -> ")
            ));
            return;
        }
        visiting.push(metric.to_string());
        for dependency in dependencies.get(metric).cloned().unwrap_or_default() {
            if dependencies.contains_key(&dependency) {
                visit(&dependency, dependencies, visiting, visited, errors);
            }
        }
        visiting.pop();
        visited.insert(metric.to_string());
    }

    let mut visited = BTreeSet::new();
    let mut errors = Vec::new();
    for metric in dependencies.keys() {
        visit(
            metric,
            dependencies,
            &mut Vec::new(),
            &mut visited,
            &mut errors,
        );
    }
    errors.sort();
    errors.dedup();
    errors
}

fn empty_design_model(
    source: SorlaSourceRef,
    diagnostics: Vec<SorlaDiagnostic>,
) -> SorlaDesignModel {
    SorlaDesignModel {
        source,
        package: None,
        roles: Vec::new(),
        records: Vec::new(),
        relationships: Vec::new(),
        events: Vec::new(),
        projections: Vec::new(),
        metrics: Vec::new(),
        policies: Vec::new(),
        approvals: Vec::new(),
        agent_endpoints: Vec::new(),
        provider_requirements: Vec::new(),
        diagnostics,
    }
}

fn design_model_from_package(
    source: SorlaSourceRef,
    package: &sorla_ast::Package,
    diagnostics: Vec<SorlaDiagnostic>,
) -> SorlaDesignModel {
    let mut records = package
        .records
        .iter()
        .map(record_view)
        .collect::<Vec<SorlaRecordView>>();
    records.sort_by(|left, right| left.name.cmp(&right.name));

    let mut roles = package
        .roles
        .iter()
        .map(role_view)
        .collect::<Vec<SorlaRoleView>>();
    roles.sort_by(|left, right| left.id.cmp(&right.id));

    let mut relationships = explicit_relationship_views(package);
    relationships.extend(field_relationship_views(package));
    relationships.sort_by(|left, right| left.id.cmp(&right.id));

    let mut events = package
        .events
        .iter()
        .map(event_view)
        .collect::<Vec<SorlaEventView>>();
    events.sort_by(|left, right| left.name.cmp(&right.name));

    let mut projections = package
        .projections
        .iter()
        .map(projection_view)
        .collect::<Vec<SorlaProjectionView>>();
    projections.sort_by(|left, right| left.name.cmp(&right.name));

    let mut metrics = package
        .metrics
        .iter()
        .map(metric_view)
        .collect::<Vec<SorlaMetricView>>();
    metrics.sort_by(|left, right| left.name.cmp(&right.name));

    let mut policies = package
        .policies
        .iter()
        .map(policy_named_view)
        .collect::<Vec<SorlaNamedView>>();
    policies.sort_by(|left, right| left.name.cmp(&right.name));

    let mut approvals = package
        .approvals
        .iter()
        .map(named_view)
        .collect::<Vec<SorlaNamedView>>();
    approvals.sort_by(|left, right| left.name.cmp(&right.name));

    let mut agent_endpoints = package
        .agent_endpoints
        .iter()
        .map(agent_endpoint_view)
        .collect::<Vec<SorlaAgentEndpointView>>();
    agent_endpoints.sort_by(|left, right| left.id.cmp(&right.id));

    let mut provider_requirements = package
        .provider_requirements
        .iter()
        .map(provider_requirement_view)
        .collect::<Vec<SorlaProviderRequirementView>>();
    provider_requirements.sort_by(|left, right| left.category.cmp(&right.category));

    SorlaDesignModel {
        source,
        package: Some(SorlaPackageView {
            name: package.package.name.clone(),
            version: package.package.version.clone(),
            i18n_key: package.package.i18n_key.clone(),
        }),
        roles,
        records,
        relationships,
        events,
        projections,
        metrics,
        policies,
        approvals,
        agent_endpoints,
        provider_requirements,
        diagnostics,
    }
}

fn role_view(role: &sorla_ast::RoleDecl) -> SorlaRoleView {
    let mut grants = role.grants.clone();
    grants.sort();
    SorlaRoleView {
        id: role.id.clone(),
        i18n_key: role.i18n_key.clone(),
        label: role.label.clone(),
        description: role.description.clone(),
        grants,
    }
}

fn record_view(record: &sorla_ast::Record) -> SorlaRecordView {
    let mut fields = record
        .fields
        .iter()
        .map(field_view)
        .collect::<Vec<SorlaFieldView>>();
    fields.sort_by(|left, right| left.name.cmp(&right.name));
    let references = fields
        .iter()
        .filter_map(|field| field.references.clone())
        .collect::<Vec<_>>();
    let sensitive = fields.iter().any(|field| field.sensitive);
    SorlaRecordView {
        name: record.name.clone(),
        i18n_key: record.i18n_key.clone(),
        label: human_label(&record.name),
        description: None,
        source: record
            .source
            .as_ref()
            .map(serde_enum_string)
            .unwrap_or_else(|| "native".to_string()),
        source_location: None,
        sensitive,
        pii: sensitive,
        external_ref: record
            .external_ref
            .as_ref()
            .map(|external_ref| SorlaExternalRefView {
                system: external_ref.system.clone(),
                key: external_ref.key.clone(),
                authoritative: external_ref.authoritative,
            }),
        access: record_access_view(&record.access),
        fields,
        references,
    }
}

fn record_access_view(access: &sorla_ast::RecordAccess) -> SorlaRecordAccessView {
    SorlaRecordAccessView {
        read: access.read.as_ref().map(access_rule_view),
        create: access.create.as_ref().map(access_rule_view),
        update: access.update.as_ref().map(access_rule_view),
        delete: access.delete.as_ref().map(access_rule_view),
    }
}

fn access_rule_view(rule: &sorla_ast::AccessRule) -> SorlaAccessRuleView {
    let mut roles = rule.roles.clone();
    roles.sort();
    let mut policies = rule.policies.clone();
    policies.sort();
    SorlaAccessRuleView { roles, policies }
}

fn field_view(field: &sorla_ast::Field) -> SorlaFieldView {
    SorlaFieldView {
        name: field.name.clone(),
        i18n_key: field.i18n_key.clone(),
        label: human_label(&field.name),
        type_name: field.type_name.clone(),
        required: field.required,
        sensitive: field.sensitive,
        enum_values: field.enum_values.clone(),
        default: field.default.clone(),
        rules: field_rules_view(&field.rules),
        authority: field.authority.as_ref().map(serde_enum_string),
        references: field
            .references
            .as_ref()
            .map(|reference| SorlaFieldReferenceView {
                record: reference.record.clone(),
                field: reference.field.clone(),
            }),
        description: None,
    }
}

fn field_rules_view(rules: &sorla_ast::FieldValidationRules) -> SorlaFieldValidationRulesView {
    SorlaFieldValidationRulesView {
        min: rules.min.clone(),
        max: rules.max.clone(),
        min_length: rules.min_length,
        max_length: rules.max_length,
        pattern: rules.pattern.clone(),
        precision: rules.precision,
        scale: rules.scale,
        before: rules.before.clone(),
        after: rules.after.clone(),
        unique: rules.unique,
    }
}

fn field_rules_ast(rules: &SorlaFieldValidationRulesView) -> sorla_ast::FieldValidationRules {
    sorla_ast::FieldValidationRules {
        min: rules.min.clone(),
        max: rules.max.clone(),
        min_length: rules.min_length,
        max_length: rules.max_length,
        pattern: rules.pattern.clone(),
        precision: rules.precision,
        scale: rules.scale,
        before: rules.before.clone(),
        after: rules.after.clone(),
        unique: rules.unique,
    }
}

fn explicit_relationship_views(package: &sorla_ast::Package) -> Vec<SorlaRelationshipView> {
    package
        .ontology
        .as_ref()
        .map(|ontology| {
            ontology
                .relationships
                .iter()
                .map(|relationship| SorlaRelationshipView {
                    id: relationship.id.clone(),
                    label: relationship.label.clone(),
                    from: relationship.from.clone(),
                    to: relationship.to.clone(),
                    source: "ontology".to_string(),
                    cardinality: relationship.cardinality.as_ref().map(|cardinality| {
                        SorlaRelationshipCardinalityView {
                            from: serde_enum_string(&cardinality.from),
                            to: serde_enum_string(&cardinality.to),
                        }
                    }),
                    backed_by: relationship.backed_by.as_ref().map(|backing| {
                        SorlaRelationshipBackingView {
                            record: backing.record.clone(),
                            from_field: backing.from_field.clone(),
                            to_field: backing.to_field.clone(),
                        }
                    }),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn field_relationship_views(package: &sorla_ast::Package) -> Vec<SorlaRelationshipView> {
    package
        .records
        .iter()
        .flat_map(|record| {
            record.fields.iter().filter_map(|field| {
                field
                    .references
                    .as_ref()
                    .map(|reference| SorlaRelationshipView {
                        id: format!(
                            "field-ref.{}.{}.{}.{}",
                            record.name, field.name, reference.record, reference.field
                        ),
                        label: Some(format!(
                            "{} {} references {} {}",
                            human_label(&record.name),
                            human_label(&field.name),
                            human_label(&reference.record),
                            human_label(&reference.field)
                        )),
                        from: record.name.clone(),
                        to: reference.record.clone(),
                        source: "field-reference".to_string(),
                        cardinality: None,
                        backed_by: Some(SorlaRelationshipBackingView {
                            record: record.name.clone(),
                            from_field: Some(field.name.clone()),
                            to_field: Some(reference.field.clone()),
                        }),
                    })
            })
        })
        .collect()
}

fn event_view(event: &sorla_ast::EventDecl) -> SorlaEventView {
    let mut emits = event
        .emits
        .iter()
        .map(|field| SorlaEventFieldView {
            name: field.name.clone(),
            type_name: field.type_name.clone(),
        })
        .collect::<Vec<_>>();
    emits.sort_by(|left, right| left.name.cmp(&right.name));
    SorlaEventView {
        name: event.name.clone(),
        i18n_key: event.i18n_key.clone(),
        record: event.record.clone(),
        kind: serde_enum_string(&event.kind),
        emits,
    }
}

fn projection_view(projection: &sorla_ast::ProjectionDecl) -> SorlaProjectionView {
    SorlaProjectionView {
        name: projection.name.clone(),
        i18n_key: projection.i18n_key.clone(),
        record: projection.record.clone(),
        source_event: projection.source_event.clone(),
        mode: serde_enum_string(&projection.mode),
    }
}

fn metric_view(metric: &sorla_ast::MetricDecl) -> SorlaMetricView {
    SorlaMetricView {
        name: metric.name.clone(),
        i18n_key: metric.i18n_key.clone(),
        label: metric
            .label
            .clone()
            .unwrap_or_else(|| human_label(&metric.name)),
        description: metric.description.clone(),
        source: metric
            .source
            .as_ref()
            .map(|source| format!("{}:{}", source.kind, source.name)),
        aggregate: metric
            .measure
            .as_ref()
            .map(|measure| measure.aggregate.clone()),
        formula: metric.formula.clone(),
        unit: metric.unit.clone(),
        dimensions: metric.dimensions.clone(),
    }
}

fn named_view(block: &sorla_ast::NamedBlock) -> SorlaNamedView {
    SorlaNamedView {
        name: block.name.clone(),
    }
}

fn policy_named_view(block: &sorla_ast::PolicyDecl) -> SorlaNamedView {
    SorlaNamedView {
        name: block.name.clone(),
    }
}

fn provider_requirement_view(
    requirement: &sorla_ast::ProviderRequirement,
) -> SorlaProviderRequirementView {
    let mut capabilities = requirement.capabilities.clone();
    capabilities.sort();
    SorlaProviderRequirementView {
        category: requirement.category.clone(),
        capabilities,
    }
}

fn agent_endpoint_view(endpoint: &sorla_ast::AgentEndpointDecl) -> SorlaAgentEndpointView {
    let mut inputs = endpoint
        .inputs
        .iter()
        .map(|input| SorlaAgentEndpointInputView {
            name: input.name.clone(),
            i18n_key: input.i18n_key.clone(),
            type_name: input.type_name.clone(),
            required: input.required,
            description: input.description.clone(),
            enum_values: input.enum_values.clone(),
            sensitive: input.sensitive,
        })
        .collect::<Vec<_>>();
    inputs.sort_by(|left, right| left.name.cmp(&right.name));

    let mut outputs = endpoint
        .outputs
        .iter()
        .map(|output| SorlaAgentEndpointOutputView {
            name: output.name.clone(),
            i18n_key: output.i18n_key.clone(),
            type_name: output.type_name.clone(),
            description: output.description.clone(),
        })
        .collect::<Vec<_>>();
    outputs.sort_by(|left, right| left.name.cmp(&right.name));

    let mut provider_requirements = endpoint
        .provider_requirements
        .iter()
        .map(provider_requirement_view)
        .collect::<Vec<_>>();
    provider_requirements.sort_by(|left, right| left.category.cmp(&right.category));

    let mut side_effects = endpoint.side_effects.clone();
    side_effects.sort();

    SorlaAgentEndpointView {
        id: endpoint.id.clone(),
        i18n_key: endpoint.i18n_key.clone(),
        title: endpoint.title.clone(),
        intent: endpoint.intent.clone(),
        description: endpoint.description.clone(),
        inputs,
        outputs,
        side_effects,
        risk: serde_enum_string(&endpoint.risk),
        approval: serde_enum_string(&endpoint.approval),
        authorization: endpoint_authorization_view(&endpoint.authorization),
        provider_requirements,
    }
}

fn endpoint_authorization_view(
    authorization: &sorla_ast::EndpointAuthorization,
) -> SorlaEndpointAuthorizationView {
    let roles = authorization.roles.as_ref().map(|roles| {
        let mut any_of = roles.any_of.clone();
        any_of.sort();
        let mut all_of = roles.all_of.clone();
        all_of.sort();
        SorlaEndpointRoleRequirementView { any_of, all_of }
    });
    let mut policies = authorization.policies.clone();
    policies.sort();
    SorlaEndpointAuthorizationView {
        roles,
        policies,
        conditions: authorization.conditions.clone(),
    }
}

fn serde_enum_string<T>(value: &T) -> String
where
    T: Serialize,
{
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(ToOwned::to_owned))
        .unwrap_or_else(|| "unknown".to_string())
}

fn human_label(name: &str) -> String {
    name.split(['_', '-'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn generate_concept_view(input: ConceptViewInput) -> Result<ConceptViewOutput, SorlaError> {
    let capabilities = input.renderer_capabilities.unwrap_or_default();
    let model = input.model;
    let title = model
        .package
        .as_ref()
        .map(|package| human_label(&package.name))
        .unwrap_or_else(|| "SoRLa package".to_string());
    let subtitle = model
        .package
        .as_ref()
        .map(|package| format!("{} {}", package.name, package.version));
    let status = concept_status(&model.diagnostics);
    let summary = Some(format!(
        "{} records, {} relationships, {} events, {} projections, {} agent endpoints",
        model.records.len(),
        model.relationships.len(),
        model.events.len(),
        model.projections.len(),
        model.agent_endpoints.len()
    ));

    let mut sections = Vec::new();
    sections.push(overview_section(&model));
    sections.push(records_section(&model));
    if capabilities.graphs && !model.relationships.is_empty() {
        sections.push(relationships_section(&model, "graph"));
    } else if !model.relationships.is_empty() {
        sections.push(relationships_section(&model, "relationship-list"));
    }
    if !model.events.is_empty() {
        sections.push(events_section(&model));
    }
    if !model.projections.is_empty() {
        sections.push(projections_section(&model));
    }
    if !model.metrics.is_empty() {
        sections.push(metrics_section(&model));
    }
    if !model.policies.is_empty() {
        sections.push(named_section(
            "policies",
            "policy-list",
            "Policies",
            "policy-card",
            &model.policies,
        ));
    }
    if !model.approvals.is_empty() {
        sections.push(named_section(
            "approvals",
            "approval-flow",
            "Approvals",
            "approval-card",
            &model.approvals,
        ));
    }
    if !model.agent_endpoints.is_empty() {
        sections.push(agent_endpoints_section(&model));
    }
    if !model.diagnostics.is_empty() {
        sections.push(diagnostics_section(&model));
    }

    let mut artifacts = vec![
        ConceptArtifact {
            id: "sorla-yaml".to_string(),
            label: "SoRLa YAML".to_string(),
            kind: "source".to_string(),
            path: model.source.path.clone(),
        },
        ConceptArtifact {
            id: "gtpack-entries".to_string(),
            label: "Deterministic gtpack entries".to_string(),
            kind: "pack-plan".to_string(),
            path: None,
        },
    ];
    artifacts.sort_by(|left, right| left.id.cmp(&right.id));
    sections.push(artifacts_section(&artifacts));

    let mut actions = concept_actions(&model, &input.mode);
    actions.sort_by(|left, right| left.id.cmp(&right.id));

    Ok(ConceptViewOutput {
        view: ConceptViewModel {
            schema: CONCEPT_VIEW_SCHEMA.to_string(),
            source: model.source,
            title,
            subtitle,
            summary,
            status,
            sections,
            actions,
            artifacts,
            diagnostics: model.diagnostics,
        },
    })
}

pub fn render_concept_view_cli(view: &ConceptViewModel) -> String {
    let mut lines = Vec::new();
    lines.push(view.title.clone());
    lines.push(format!("Status: {}", serde_enum_string(&view.status)));
    if let Some(summary) = &view.summary {
        lines.push(String::new());
        lines.push(summary.clone());
    }
    for section in &view.sections {
        if section.items.is_empty() && section.summary.is_none() {
            continue;
        }
        lines.push(String::new());
        lines.push(format!("{}:", section.title));
        if let Some(summary) = &section.summary {
            lines.push(format!("  {summary}"));
        }
        for item in &section.items {
            lines.push(format!("  {}", item.title));
            if let Some(summary) = &item.summary {
                lines.push(format!("    {summary}"));
            }
            for (key, value) in &item.properties {
                if let Some(text) = concept_property_text(value) {
                    lines.push(format!("    {key}: {text}"));
                }
            }
        }
    }
    if !view.diagnostics.is_empty() {
        lines.push(String::new());
        lines.push("Diagnostics:".to_string());
        for diagnostic in &view.diagnostics {
            lines.push(format!(
                "  {} {}: {}",
                serde_enum_string(&diagnostic.severity),
                diagnostic.code,
                diagnostic.message
            ));
        }
    }
    lines.push(String::new());
    lines.join("\n")
}

fn concept_property_text(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Null => None,
        serde_json::Value::Bool(value) => Some(value.to_string()),
        serde_json::Value::Number(value) => Some(value.to_string()),
        serde_json::Value::String(value) if value.is_empty() => None,
        serde_json::Value::String(value) => Some(value.clone()),
        serde_json::Value::Array(values) if values.is_empty() => None,
        serde_json::Value::Array(values) => Some(
            values
                .iter()
                .filter_map(concept_property_text)
                .collect::<Vec<_>>()
                .join(", "),
        ),
        serde_json::Value::Object(values) if values.is_empty() => None,
        serde_json::Value::Object(values) => Some(
            values
                .iter()
                .filter_map(|(key, value)| {
                    concept_property_text(value).map(|text| format!("{key}={text}"))
                })
                .collect::<Vec<_>>()
                .join(", "),
        ),
    }
}

fn concept_status(diagnostics: &[SorlaDiagnostic]) -> ConceptViewStatus {
    if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == DiagnosticSeverity::Error)
    {
        ConceptViewStatus::Error
    } else if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == DiagnosticSeverity::Warning)
    {
        ConceptViewStatus::Warning
    } else {
        ConceptViewStatus::Valid
    }
}

fn overview_section(model: &SorlaDesignModel) -> ConceptSection {
    let mut properties = BTreeMap::new();
    properties.insert(
        "records".to_string(),
        serde_json::json!(model.records.len()),
    );
    properties.insert(
        "relationships".to_string(),
        serde_json::json!(model.relationships.len()),
    );
    properties.insert("events".to_string(), serde_json::json!(model.events.len()));
    properties.insert(
        "projections".to_string(),
        serde_json::json!(model.projections.len()),
    );
    properties.insert(
        "agent_endpoints".to_string(),
        serde_json::json!(model.agent_endpoints.len()),
    );
    ConceptSection {
        id: "overview".to_string(),
        kind: "overview".to_string(),
        title: "Overview".to_string(),
        summary: None,
        items: vec![ConceptItem {
            id: "overview.summary".to_string(),
            kind: "summary-card".to_string(),
            title: "Package summary".to_string(),
            summary: None,
            properties,
            actions: Vec::new(),
        }],
    }
}

fn records_section(model: &SorlaDesignModel) -> ConceptSection {
    ConceptSection {
        id: "records".to_string(),
        kind: "entity-grid".to_string(),
        title: "Records".to_string(),
        summary: Some(format!("{} records", model.records.len())),
        items: model.records.iter().map(record_item).collect(),
    }
}

fn record_item(record: &SorlaRecordView) -> ConceptItem {
    let mut properties = BTreeMap::new();
    properties.insert("name".to_string(), serde_json::json!(record.name));
    properties.insert("source".to_string(), serde_json::json!(record.source));
    properties.insert("fields".to_string(), serde_json::json!(record.fields));
    properties.insert("sensitive".to_string(), serde_json::json!(record.sensitive));
    ConceptItem {
        id: format!("record.{}", record.name),
        kind: "record-card".to_string(),
        title: record.label.clone(),
        summary: Some(format!("{} fields", record.fields.len())),
        properties,
        actions: vec![ConceptAction {
            id: format!("add_field.{}", record.name),
            label: "Add field".to_string(),
            kind: "patch_template".to_string(),
            patch_template: Some("add_field".to_string()),
            target: serde_json::json!({ "record": record.name }),
        }],
    }
}

fn relationships_section(model: &SorlaDesignModel, kind: &str) -> ConceptSection {
    ConceptSection {
        id: "relationships".to_string(),
        kind: kind.to_string(),
        title: "Relationships".to_string(),
        summary: Some(format!("{} relationships", model.relationships.len())),
        items: model
            .relationships
            .iter()
            .map(|relationship| {
                let mut properties = BTreeMap::new();
                properties.insert("from".to_string(), serde_json::json!(relationship.from));
                properties.insert("to".to_string(), serde_json::json!(relationship.to));
                properties.insert("source".to_string(), serde_json::json!(relationship.source));
                ConceptItem {
                    id: format!("relationship.{}", relationship.id),
                    kind: "relationship-edge".to_string(),
                    title: relationship
                        .label
                        .clone()
                        .unwrap_or_else(|| relationship.id.clone()),
                    summary: Some(format!("{} -> {}", relationship.from, relationship.to)),
                    properties,
                    actions: Vec::new(),
                }
            })
            .collect(),
    }
}

fn events_section(model: &SorlaDesignModel) -> ConceptSection {
    ConceptSection {
        id: "events".to_string(),
        kind: "timeline".to_string(),
        title: "Events".to_string(),
        summary: Some(format!("{} events", model.events.len())),
        items: model
            .events
            .iter()
            .map(|event| {
                let mut properties = BTreeMap::new();
                properties.insert("record".to_string(), serde_json::json!(event.record));
                properties.insert("kind".to_string(), serde_json::json!(event.kind));
                properties.insert("emits".to_string(), serde_json::json!(event.emits));
                ConceptItem {
                    id: format!("event.{}", event.name),
                    kind: "event-card".to_string(),
                    title: human_label(&event.name),
                    summary: Some(format!("Record {}", event.record)),
                    properties,
                    actions: Vec::new(),
                }
            })
            .collect(),
    }
}

fn projections_section(model: &SorlaDesignModel) -> ConceptSection {
    ConceptSection {
        id: "projections".to_string(),
        kind: "projection-list".to_string(),
        title: "Projections".to_string(),
        summary: Some(format!("{} projections", model.projections.len())),
        items: model
            .projections
            .iter()
            .map(|projection| {
                let mut properties = BTreeMap::new();
                properties.insert("record".to_string(), serde_json::json!(projection.record));
                properties.insert(
                    "source_event".to_string(),
                    serde_json::json!(projection.source_event),
                );
                properties.insert("mode".to_string(), serde_json::json!(projection.mode));
                ConceptItem {
                    id: format!("projection.{}", projection.name),
                    kind: "projection-card".to_string(),
                    title: human_label(&projection.name),
                    summary: Some(format!(
                        "{} from {}",
                        projection.record, projection.source_event
                    )),
                    properties,
                    actions: Vec::new(),
                }
            })
            .collect(),
    }
}

fn metrics_section(model: &SorlaDesignModel) -> ConceptSection {
    ConceptSection {
        id: "metrics".to_string(),
        kind: "metric-board".to_string(),
        title: "Metrics".to_string(),
        summary: Some(format!("{} metrics", model.metrics.len())),
        items: model
            .metrics
            .iter()
            .map(|metric| {
                let mut properties = BTreeMap::new();
                properties.insert("name".to_string(), serde_json::json!(metric.name));
                ConceptItem {
                    id: format!("metric.{}", metric.name),
                    kind: "metric-card".to_string(),
                    title: human_label(&metric.name),
                    summary: metric.description.clone(),
                    properties,
                    actions: Vec::new(),
                }
            })
            .collect(),
    }
}

fn named_section(
    id: &str,
    section_kind: &str,
    title: &str,
    item_kind: &str,
    items: &[SorlaNamedView],
) -> ConceptSection {
    ConceptSection {
        id: id.to_string(),
        kind: section_kind.to_string(),
        title: title.to_string(),
        summary: Some(format!("{} {}", items.len(), title.to_lowercase())),
        items: items
            .iter()
            .map(|item| {
                let mut properties = BTreeMap::new();
                properties.insert("name".to_string(), serde_json::json!(item.name));
                ConceptItem {
                    id: format!("{id}.{}", item.name),
                    kind: item_kind.to_string(),
                    title: human_label(&item.name),
                    summary: None,
                    properties,
                    actions: Vec::new(),
                }
            })
            .collect(),
    }
}

fn agent_endpoints_section(model: &SorlaDesignModel) -> ConceptSection {
    ConceptSection {
        id: "agent-endpoints".to_string(),
        kind: "agent-endpoint-list".to_string(),
        title: "Agent endpoints".to_string(),
        summary: Some(format!("{} endpoints", model.agent_endpoints.len())),
        items: model
            .agent_endpoints
            .iter()
            .map(|endpoint| {
                let mut properties = BTreeMap::new();
                properties.insert("id".to_string(), serde_json::json!(endpoint.id));
                properties.insert("intent".to_string(), serde_json::json!(endpoint.intent));
                properties.insert("inputs".to_string(), serde_json::json!(endpoint.inputs));
                properties.insert("outputs".to_string(), serde_json::json!(endpoint.outputs));
                properties.insert("risk".to_string(), serde_json::json!(endpoint.risk));
                properties.insert("approval".to_string(), serde_json::json!(endpoint.approval));
                ConceptItem {
                    id: format!("agent-endpoint.{}", endpoint.id),
                    kind: "agent-endpoint-card".to_string(),
                    title: endpoint.title.clone(),
                    summary: endpoint.description.clone(),
                    properties,
                    actions: vec![ConceptAction {
                        id: format!("edit_agent_endpoint.{}", endpoint.id),
                        label: "Edit endpoint".to_string(),
                        kind: "patch_template".to_string(),
                        patch_template: Some("update_agent_endpoint".to_string()),
                        target: serde_json::json!({ "agent_endpoint": endpoint.id }),
                    }],
                }
            })
            .collect(),
    }
}

fn diagnostics_section(model: &SorlaDesignModel) -> ConceptSection {
    ConceptSection {
        id: "diagnostics".to_string(),
        kind: "diagnostics".to_string(),
        title: "Diagnostics".to_string(),
        summary: Some(format!("{} diagnostics", model.diagnostics.len())),
        items: model
            .diagnostics
            .iter()
            .enumerate()
            .map(|(index, diagnostic)| {
                let mut properties = BTreeMap::new();
                properties.insert(
                    "severity".to_string(),
                    serde_json::json!(diagnostic.severity),
                );
                properties.insert("code".to_string(), serde_json::json!(diagnostic.code));
                properties.insert("path".to_string(), serde_json::json!(diagnostic.path));
                ConceptItem {
                    id: format!("diagnostic.{index}"),
                    kind: "diagnostic-card".to_string(),
                    title: diagnostic.code.clone(),
                    summary: Some(diagnostic.message.clone()),
                    properties,
                    actions: Vec::new(),
                }
            })
            .collect(),
    }
}

fn artifacts_section(artifacts: &[ConceptArtifact]) -> ConceptSection {
    ConceptSection {
        id: "artifacts".to_string(),
        kind: "artifacts".to_string(),
        title: "Artifacts".to_string(),
        summary: Some(format!("{} artifacts", artifacts.len())),
        items: artifacts
            .iter()
            .map(|artifact| {
                let mut properties = BTreeMap::new();
                properties.insert("kind".to_string(), serde_json::json!(artifact.kind));
                properties.insert("path".to_string(), serde_json::json!(artifact.path));
                ConceptItem {
                    id: format!("artifact.{}", artifact.id),
                    kind: "artifact-card".to_string(),
                    title: artifact.label.clone(),
                    summary: artifact.path.clone(),
                    properties,
                    actions: Vec::new(),
                }
            })
            .collect(),
    }
}

fn concept_actions(model: &SorlaDesignModel, mode: &ConceptViewMode) -> Vec<ConceptAction> {
    if matches!(mode, ConceptViewMode::Overview | ConceptViewMode::Review) {
        return Vec::new();
    }
    let mut actions = vec![ConceptAction {
        id: "add_record".to_string(),
        label: "Add record".to_string(),
        kind: "patch_template".to_string(),
        patch_template: Some("add_record".to_string()),
        target: serde_json::json!({}),
    }];
    actions.extend(model.records.iter().map(|record| ConceptAction {
        id: format!("add_field.{}", record.name),
        label: format!("Add field to {}", record.label),
        kind: "patch_template".to_string(),
        patch_template: Some("add_field".to_string()),
        target: serde_json::json!({ "record": record.name }),
    }));
    actions
}

pub fn apply_sorla_patch(input: ApplyPatchInput) -> Result<ApplyPatchOutput, SorlaError> {
    if input.patch.schema != SORLA_PATCH_SCHEMA {
        return Err(format!(
            "unsupported patch schema `{}`; expected `{}`",
            input.patch.schema, SORLA_PATCH_SCHEMA
        ));
    }
    if input.patch.source.kind != SorlaSourceKind::SorlaYaml {
        return Err("unsupported patch source kind".to_string());
    }
    if input.patch.operations.is_empty() {
        return Err("patch must contain at least one operation".to_string());
    }

    let old_hash = format!("sha256:{}", sha256_hex_public(input.source_yaml.as_bytes()));
    if input.patch.source.base_hash != old_hash {
        return Err(format!(
            "base_hash_mismatch: base_hash={}, current_hash={}, resolution=refresh_required",
            input.patch.source.base_hash, old_hash
        ));
    }

    let mut parsed = parse_package(&input.source_yaml)
        .map_err(|message| format!("failed to parse source YAML before patching: {message}"))?;
    let mut changes = Vec::new();
    for operation in &input.patch.operations {
        apply_patch_operation(&mut parsed.package, operation, &mut changes)?;
    }
    sort_package_for_render(&mut parsed.package);
    let updated_yaml = render_canonical_sorla_yaml(&parsed.package)?;
    parse_package(&updated_yaml)
        .map_err(|message| format!("patch produced invalid SoRLa YAML: {message}"))?;
    let new_hash = format!("sha256:{}", sha256_hex_public(updated_yaml.as_bytes()));
    let parsed_design = parse_sorla_yaml(ParseSorlaInput {
        source_yaml: updated_yaml.clone(),
        source_path: input.patch.source.path.as_ref().map(PathBuf::from),
    })?;
    let view = generate_concept_view(ConceptViewInput {
        model: parsed_design.model,
        mode: ConceptViewMode::Review,
        renderer_capabilities: None,
    })?
    .view;
    Ok(ApplyPatchOutput {
        status: "applied".to_string(),
        updated_yaml,
        old_hash,
        new_hash,
        diagnostics: parsed_design.diagnostics,
        diff: ConceptDiff {
            schema: CONCEPT_DIFF_SCHEMA.to_string(),
            changes,
        },
        view,
    })
}

pub fn propose_patch_from_instruction(
    input: ProposePatchInput,
    llm: &dyn prompt::LlmCapability,
) -> Result<ProposePatchOutput, SorlaError> {
    if input.instruction.trim().is_empty() {
        return Err("patch instruction must not be empty".to_string());
    }
    let parsed = parse_sorla_yaml(ParseSorlaInput {
        source_yaml: input.source_yaml.clone(),
        source_path: None,
    })?;
    let package_summary = parsed
        .model
        .package
        .as_ref()
        .map(|package| format!("{} {}", package.name, package.version))
        .unwrap_or_else(|| "unknown package".to_string());
    let records = parsed
        .model
        .records
        .iter()
        .map(|record| record.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let llm_config = input.llm.unwrap_or_else(default_patch_llm_config);
    let request = prompt::LlmRequest {
        provider: llm_config.provider,
        model: llm_config.model,
        api_key: llm_config.api_key,
        endpoint: llm_config.endpoint,
        system_prompt: "You propose SoRLa semantic patches only. Return JSON with a `patch` object using schema greentic.sorla.patch.v1, plus optional `explanation`. Use add/update/delete operations instead of raw YAML rewrites so the caller can journal additions, modifications, deletions, and rollback data. Preserve existing domain quality: lifecycle defaults must stay aligned with metric filters and generated create flows; relationship and metric dimension fields must remain on the records that metrics query. Do not return raw YAML or credentials.".to_string(),
        messages: vec![prompt::LlmMessage {
            role: prompt::LlmRole::User,
            content: format!(
                "Package: {package_summary}\nRecords: {records}\nCurrent source hash: {}\nInstruction: {}\nReturn only semantic patch JSON.",
                parsed.model.source.hash,
                input.instruction
            ),
        }],
        response_format: Some(prompt::LlmResponseFormat::Json),
    };
    let response = llm.complete(request)?;
    let (mut patch, explanation) = parse_patch_proposal_response(&response.content)?;
    patch.source.base_hash = parsed.model.source.hash;
    patch.source.kind = SorlaSourceKind::SorlaYaml;
    if patch.schema.is_empty() {
        patch.schema = SORLA_PATCH_SCHEMA.to_string();
    }
    let risks = patch_risks(&patch);
    let preview = apply_sorla_patch(ApplyPatchInput {
        source_yaml: input.source_yaml,
        patch: patch.clone(),
    })?;
    Ok(ProposePatchOutput {
        patch,
        explanation,
        risks,
        preview_diff: Some(preview.diff),
    })
}

fn default_patch_llm_config() -> prompt::LlmCapabilityConfig {
    prompt::LlmCapabilityConfig {
        provider: "host".to_string(),
        model: None,
        api_key: None,
        endpoint: None,
        capability_id: Some(prompt::DEFAULT_LLM_CAPABILITY_ID.to_string()),
    }
}

fn parse_patch_proposal_response(content: &str) -> Result<(SorlaPatch, String), SorlaError> {
    let value: serde_json::Value = serde_json::from_str(content)
        .map_err(|err| format!("LLM patch proposal was not valid JSON: {err}"))?;
    if value.get("schema").and_then(serde_json::Value::as_str) == Some(SORLA_PATCH_SCHEMA) {
        let patch: SorlaPatch = serde_json::from_value(value)
            .map_err(|err| format!("LLM patch proposal was not a SorLa patch: {err}"))?;
        return Ok((patch, "Semantic patch proposed.".to_string()));
    }
    let patch_value = value
        .get("patch")
        .or_else(|| value.get("patch_proposal"))
        .cloned()
        .ok_or_else(|| "LLM patch proposal must contain a `patch` object".to_string())?;
    let patch: SorlaPatch = serde_json::from_value(patch_value)
        .map_err(|err| format!("LLM patch proposal was not a SorLa patch: {err}"))?;
    let explanation = value
        .get("explanation")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("Semantic patch proposed.")
        .to_string();
    Ok((patch, explanation))
}

fn patch_risks(patch: &SorlaPatch) -> Vec<PatchRisk> {
    let mut risks = Vec::new();
    for operation in &patch.operations {
        match operation {
            SorlaPatchOperation::DeleteRecord { name } => risks.push(PatchRisk {
                level: "high".to_string(),
                code: "delete_record".to_string(),
                message: format!("Deletes record `{name}`."),
            }),
            SorlaPatchOperation::RemoveField { record, name } => risks.push(PatchRisk {
                level: "medium".to_string(),
                code: "remove_field".to_string(),
                message: format!("Removes field `{name}` from record `{record}`."),
            }),
            SorlaPatchOperation::AddField { record, field } if field.sensitive => {
                risks.push(PatchRisk {
                    level: "medium".to_string(),
                    code: "sensitive_field".to_string(),
                    message: format!(
                        "Adds sensitive field `{}` to record `{record}`.",
                        field.name
                    ),
                });
            }
            SorlaPatchOperation::UpdateField {
                record,
                name,
                sensitive: Some(true),
                ..
            } => risks.push(PatchRisk {
                level: "medium".to_string(),
                code: "sensitive_field".to_string(),
                message: format!("Marks field `{name}` on record `{record}` as sensitive."),
            }),
            _ => {}
        }
    }
    risks
}

fn apply_patch_operation(
    package: &mut sorla_ast::Package,
    operation: &SorlaPatchOperation,
    changes: &mut Vec<ConceptChange>,
) -> Result<(), SorlaError> {
    match operation {
        SorlaPatchOperation::AddRecord { record } => {
            validate_sorla_identifier("record", &record.name)?;
            if package.records.iter().any(|item| item.name == record.name) {
                return Err(format!("record `{}` already exists", record.name));
            }
            for field in &record.fields {
                validate_sorla_identifier("field", &field.name)?;
            }
            let record_ast = patch_record_to_ast(record)?;
            package.records.push(record_ast.clone());
            changes.push(ConceptChange {
                kind: ConceptChangeKind::Added,
                target: format!("record.{}", record.name),
                label: format!("Added record {}", record.name),
                before: None,
                after: Some(json_value(&record_ast)?),
            });
        }
        SorlaPatchOperation::RenameRecord { from, to } => {
            validate_sorla_identifier("record", to)?;
            if package.records.iter().any(|item| item.name == *to) {
                return Err(format!("record `{to}` already exists"));
            }
            let record = package
                .records
                .iter_mut()
                .find(|record| record.name == *from)
                .ok_or_else(|| format!("record `{from}` not found"))?;
            let before = json_value(&record)?;
            record.name = to.clone();
            changes.push(ConceptChange {
                kind: ConceptChangeKind::Renamed,
                target: format!("record.{to}"),
                label: format!("Renamed record {from} to {to}"),
                before: Some(before),
                after: Some(json_value(&record)?),
            });
        }
        SorlaPatchOperation::DeleteRecord { name } => {
            let index = package
                .records
                .iter()
                .position(|record| record.name == *name)
                .ok_or_else(|| format!("record `{name}` not found"))?;
            let removed = package.records.remove(index);
            changes.push(ConceptChange {
                kind: ConceptChangeKind::Removed,
                target: format!("record.{name}"),
                label: format!("Removed record {name}"),
                before: Some(json_value(&removed)?),
                after: None,
            });
        }
        SorlaPatchOperation::AddField { record, field } => {
            validate_sorla_identifier("field", &field.name)?;
            let target_record = find_record_mut(package, record)?;
            if target_record
                .fields
                .iter()
                .any(|item| item.name == field.name)
            {
                return Err(format!(
                    "field `{}` already exists on record `{record}`",
                    field.name
                ));
            }
            let field_ast = patch_field_to_ast(field);
            target_record.fields.push(field_ast.clone());
            changes.push(ConceptChange {
                kind: ConceptChangeKind::Added,
                target: format!("record.{record}.field.{}", field.name),
                label: format!("Added field {} to {record}", field.name),
                before: None,
                after: Some(json_value(&field_ast)?),
            });
        }
        SorlaPatchOperation::UpdateField {
            record,
            name,
            type_name,
            required,
            sensitive,
            enum_values,
            rules,
            references,
        } => {
            let target_record = find_record_mut(package, record)?;
            let field = target_record
                .fields
                .iter_mut()
                .find(|field| field.name == *name)
                .ok_or_else(|| format!("field `{name}` not found on record `{record}`"))?;
            let before = json_value(&field)?;
            if let Some(type_name) = type_name {
                field.type_name = type_name.clone();
            }
            if let Some(required) = required {
                field.required = *required;
            }
            if let Some(sensitive) = sensitive {
                field.sensitive = *sensitive;
            }
            if let Some(enum_values) = enum_values {
                field.enum_values = enum_values.clone();
            }
            if let Some(rules) = rules {
                field.rules = field_rules_ast(rules);
            }
            if let Some(references) = references {
                field.references = references
                    .as_ref()
                    .map(|reference| sorla_ast::FieldReference {
                        record: reference.record.clone(),
                        field: reference.field.clone(),
                    });
            }
            changes.push(ConceptChange {
                kind: ConceptChangeKind::Updated,
                target: format!("record.{record}.field.{name}"),
                label: format!("Updated field {name} on {record}"),
                before: Some(before),
                after: Some(json_value(&field)?),
            });
        }
        SorlaPatchOperation::RemoveField { record, name } => {
            let target_record = find_record_mut(package, record)?;
            let index = target_record
                .fields
                .iter()
                .position(|field| field.name == *name)
                .ok_or_else(|| format!("field `{name}` not found on record `{record}`"))?;
            let removed = target_record.fields.remove(index);
            changes.push(ConceptChange {
                kind: ConceptChangeKind::Removed,
                target: format!("record.{record}.field.{name}"),
                label: format!("Removed field {name} from {record}"),
                before: Some(json_value(&removed)?),
                after: None,
            });
        }
    }
    Ok(())
}

fn validate_sorla_identifier(kind: &str, value: &str) -> Result<(), SorlaError> {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return Err(format!("{kind} name must not be empty"));
    };
    if !(first.is_ascii_lowercase() || first == '_') {
        return Err(format!(
            "{kind} name `{value}` must start with a lowercase ASCII letter or underscore"
        ));
    }
    if chars.any(|ch| !(ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')) {
        return Err(format!(
            "{kind} name `{value}` must contain only lowercase ASCII letters, digits, or underscores"
        ));
    }
    Ok(())
}

fn patch_record_to_ast(record: &SorlaPatchRecord) -> Result<sorla_ast::Record, SorlaError> {
    let source = match record.source.as_deref().unwrap_or("native") {
        "native" => sorla_ast::RecordSource::Native,
        "external" => sorla_ast::RecordSource::External,
        "hybrid" => sorla_ast::RecordSource::Hybrid,
        other => return Err(format!("unsupported record source `{other}`")),
    };
    Ok(sorla_ast::Record {
        name: record.name.clone(),
        i18n_key: record.i18n_key.clone(),
        source: Some(source),
        external_ref: None,
        access: sorla_ast::RecordAccess::default(),
        fields: record.fields.iter().map(patch_field_to_ast).collect(),
    })
}

fn patch_field_to_ast(field: &SorlaPatchField) -> sorla_ast::Field {
    sorla_ast::Field {
        name: field.name.clone(),
        i18n_key: field.i18n_key.clone(),
        type_name: field.type_name.clone(),
        required: field.required,
        sensitive: field.sensitive,
        enum_values: field.enum_values.clone(),
        default: serde_json::Value::Null,
        rules: field_rules_ast(&field.rules),
        authority: None,
        references: field
            .references
            .as_ref()
            .map(|reference| sorla_ast::FieldReference {
                record: reference.record.clone(),
                field: reference.field.clone(),
            }),
    }
}

fn find_record_mut<'a>(
    package: &'a mut sorla_ast::Package,
    name: &str,
) -> Result<&'a mut sorla_ast::Record, SorlaError> {
    package
        .records
        .iter_mut()
        .find(|record| record.name == name)
        .ok_or_else(|| format!("record `{name}` not found"))
}

fn sort_package_for_render(package: &mut sorla_ast::Package) {
    package
        .records
        .sort_by(|left, right| left.name.cmp(&right.name));
    for record in &mut package.records {
        record
            .fields
            .sort_by(|left, right| left.name.cmp(&right.name));
    }
    package
        .events
        .sort_by(|left, right| left.name.cmp(&right.name));
    package
        .projections
        .sort_by(|left, right| left.name.cmp(&right.name));
    package
        .metrics
        .sort_by(|left, right| left.name.cmp(&right.name));
    package
        .policies
        .sort_by(|left, right| left.name.cmp(&right.name));
    package
        .approvals
        .sort_by(|left, right| left.name.cmp(&right.name));
    package
        .provider_requirements
        .sort_by(|left, right| left.category.cmp(&right.category));
    package
        .agent_endpoints
        .sort_by(|left, right| left.id.cmp(&right.id));
}

fn render_canonical_sorla_yaml(package: &sorla_ast::Package) -> Result<String, SorlaError> {
    let mut yaml = serde_yaml::to_string(package)
        .map_err(|err| format!("failed to render patched SoRLa YAML: {err}"))?;
    if !yaml.ends_with('\n') {
        yaml.push('\n');
    }
    Ok(yaml)
}

fn json_value<T: Serialize>(value: &T) -> Result<serde_json::Value, SorlaError> {
    serde_json::to_value(value).map_err(|err| err.to_string())
}

pub fn validate_model(
    model: &NormalizedSorlaModel,
    _options: ValidateOptions,
) -> SorlaValidationReport {
    let parse_report = parse_sorla_yaml(ParseSorlaInput {
        source_yaml: model.source_yaml.clone(),
        source_path: None,
    });
    if let Ok(parsed) = &parse_report
        && parsed
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == DiagnosticSeverity::Error)
    {
        return SorlaValidationReport {
            diagnostics: parsed.diagnostics.clone(),
        };
    }
    match build_handoff_artifacts_from_yaml(&model.source_yaml) {
        Ok(_) => SorlaValidationReport {
            diagnostics: parse_report
                .map(|parsed| parsed.diagnostics)
                .unwrap_or_default(),
        },
        Err(message) => SorlaValidationReport {
            diagnostics: vec![SorlaDiagnostic {
                severity: DiagnosticSeverity::Error,
                code: "sorla.validation".to_string(),
                message,
                path: None,
                suggestion: Some("Update the SoRLa model and run validation again.".to_string()),
            }],
        },
    }
}

pub fn generate_preview(
    model: &NormalizedSorlaModel,
    _options: PreviewOptions,
) -> Result<SorlaPreview, SorlaError> {
    let artifacts = build_handoff_artifacts_from_yaml(&model.source_yaml)?;
    let ir = artifacts.ir;
    let ontology_nodes = ir
        .ontology
        .as_ref()
        .map(|ontology| ontology.concepts.len())
        .unwrap_or(0);
    let ontology_edges = ir
        .ontology
        .as_ref()
        .map(|ontology| ontology.relationships.len())
        .unwrap_or(0);
    Ok(SorlaPreview {
        summary: SorlaPreviewSummary {
            package_name: ir.package.name.clone(),
            package_version: ir.package.version.clone(),
            records: ir.records.len(),
            events: ir.events.len(),
            projections: ir.projections.len(),
            metrics: ir.metrics.len(),
            agent_endpoints: ir.agent_endpoints.len(),
        },
        cards: {
            let mut cards = vec![
                SorlaPreviewCard {
                    title: "Records".to_string(),
                    items: ir
                        .records
                        .iter()
                        .map(|record| record.name.clone())
                        .collect(),
                },
                SorlaPreviewCard {
                    title: "Agent endpoints".to_string(),
                    items: ir
                        .agent_endpoints
                        .iter()
                        .map(|endpoint| endpoint.id.clone())
                        .collect(),
                },
            ];
            if !ir.metrics.is_empty() {
                cards.push(SorlaPreviewCard {
                    title: "Metrics".to_string(),
                    items: ir
                        .metrics
                        .iter()
                        .map(|metric| metric.name.clone())
                        .collect(),
                });
            }
            cards
        },
        graph: Some(SorlaPreviewGraph {
            nodes: ir.records.len() + ontology_nodes,
            edges: ir.projections.len() + ontology_edges,
        }),
    })
}

pub fn list_designer_node_types(
    model: &NormalizedSorlaModel,
    options: DesignerNodeTypeOptions,
) -> Result<DesignerNodeTypesDocument, SorlaError> {
    let artifacts = build_handoff_artifacts_from_yaml(&model.source_yaml)?;
    generate_designer_node_types_from_ir(
        &artifacts.ir,
        &DesignerNodeTypeGenerationOptions {
            component_ref: options.component_ref,
            operation: options.operation,
        },
    )
}

pub fn agent_endpoint_action_catalog(
    model: &NormalizedSorlaModel,
) -> Result<AgentEndpointActionCatalogDocument, SorlaError> {
    let artifacts = build_handoff_artifacts_from_yaml(&model.source_yaml)?;
    generate_agent_endpoint_action_catalog_from_ir(&artifacts.ir)
}

#[cfg(feature = "pack-zip")]
pub fn build_gtpack_bytes(
    model: &NormalizedSorlaModel,
    options: PackBuildOptions,
) -> Result<PackBuildBytes, SorlaError> {
    let filename = format!(
        "{}.gtpack",
        options
            .name
            .clone()
            .unwrap_or_else(|| model.package_name.clone())
    );
    let temp_path = unique_temp_path(&filename);
    let summary = build_gtpack_file(model, &temp_path, options)?;
    let bytes = fs::read(&temp_path).map_err(|err| {
        format!(
            "failed to read generated gtpack {}: {err}",
            temp_path.display()
        )
    })?;
    let _ = fs::remove_file(&temp_path);
    Ok(PackBuildBytes {
        filename,
        sha256: sha256_hex_public(&bytes),
        bytes,
        metadata: PackBuildMetadata {
            pack_id: summary.name,
            pack_version: summary.version,
            sorla_package_name: summary.sorla_package_name,
            sorla_package_version: summary.sorla_package_version,
            ir_hash: summary.ir_hash,
            assets: summary.assets,
        },
    })
}

/// Every entry of the `.gtpack` for `model`, for a host to zip.
///
/// With `pack-manifest` (which `wasm` and `pack-zip` both enable) this is the
/// COMPLETE pack the CLI writes — `manifest.cbor`, `pack.cbor`,
/// `manifest.json` and `pack.lock.cbor` included — built by the same
/// function, so the designer extension and `greentic-sorla wizard --pack-out`
/// cannot produce different archives. Every SORX runtime opens a pack through
/// `greentic-pack-lib`, which refuses one without `manifest.cbor`.
#[cfg(feature = "pack-manifest")]
pub fn build_gtpack_entries(
    model: &NormalizedSorlaModel,
    options: PackBuildOptions,
) -> Result<Vec<PackEntry>, SorlaError> {
    let artifacts = greentic_sorla_pack::build_artifacts_from_yaml(&model.source_yaml)?;
    let name = options.name.unwrap_or_else(|| model.package_name.clone());
    let version = options
        .version
        .unwrap_or_else(|| model.package_version.clone());
    let built =
        greentic_sorla_pack::build_sorla_gtpack_entries(&name, &version, &artifacts, Vec::new())?;
    Ok(built
        .entries
        .into_iter()
        .map(|(path, bytes)| PackEntry {
            sha256: sha256_hex_public(&bytes),
            path,
            bytes,
        })
        .collect())
}

/// Without `pack-manifest` only the SoRLa assets can be planned: there is no
/// encoder for `manifest.cbor`, so the result is NOT an openable pack.
#[cfg(not(feature = "pack-manifest"))]
pub fn build_gtpack_entries(
    model: &NormalizedSorlaModel,
    _options: PackBuildOptions,
) -> Result<Vec<PackEntry>, SorlaError> {
    let artifacts = build_handoff_artifacts_from_yaml(&model.source_yaml)?;
    let mut entries = Vec::new();
    entries.push(PackEntry {
        path: "assets/sorla/inspect.json".to_string(),
        bytes: artifacts.inspect_json.as_bytes().to_vec(),
        sha256: sha256_hex_public(artifacts.inspect_json.as_bytes()),
    });
    entries.push(PackEntry {
        path: "assets/sorla/agent-tools.json".to_string(),
        bytes: artifacts.agent_tools_json.as_bytes().to_vec(),
        sha256: sha256_hex_public(artifacts.agent_tools_json.as_bytes()),
    });
    entries.push(PackEntry {
        path: "assets/sorla/executable-contract.json".to_string(),
        bytes: artifacts.executable_contract_json.as_bytes().to_vec(),
        sha256: sha256_hex_public(artifacts.executable_contract_json.as_bytes()),
    });
    if let Some(metrics_json) = &artifacts.metrics_json {
        entries.push(PackEntry {
            path: "assets/sorla/metrics.json".to_string(),
            bytes: metrics_json.as_bytes().to_vec(),
            sha256: sha256_hex_public(metrics_json.as_bytes()),
        });
    }
    if let Some(role_assignments_json) = &artifacts.role_assignments_json {
        entries.push(PackEntry {
            path: ROLE_ASSIGNMENTS_PATH.to_string(),
            bytes: role_assignments_json.as_bytes().to_vec(),
            sha256: sha256_hex_public(role_assignments_json.as_bytes()),
        });
    }
    if let Some(policy_rules_json) = &artifacts.policy_rules_json {
        entries.push(PackEntry {
            path: POLICY_RULES_PATH.to_string(),
            bytes: policy_rules_json.as_bytes().to_vec(),
            sha256: sha256_hex_public(policy_rules_json.as_bytes()),
        });
    }
    if let Some(policy_rules_schema_json) = &artifacts.policy_rules_schema_json {
        entries.push(PackEntry {
            path: POLICY_RULES_SCHEMA_PATH.to_string(),
            bytes: policy_rules_schema_json.as_bytes().to_vec(),
            sha256: sha256_hex_public(policy_rules_schema_json.as_bytes()),
        });
    }
    if !artifacts.ir.agent_endpoints.is_empty() {
        entries.push(PackEntry {
            path: "assets/sorla/designer-node-types.json".to_string(),
            bytes: artifacts.designer_node_types_json.as_bytes().to_vec(),
            sha256: sha256_hex_public(artifacts.designer_node_types_json.as_bytes()),
        });
        entries.push(PackEntry {
            path: "assets/sorla/agent-endpoint-action-catalog.json".to_string(),
            bytes: artifacts
                .agent_endpoint_action_catalog_json
                .as_bytes()
                .to_vec(),
            sha256: sha256_hex_public(artifacts.agent_endpoint_action_catalog_json.as_bytes()),
        });
    }
    for (name, bytes) in artifacts.cbor_artifacts {
        entries.push(PackEntry {
            path: format!("assets/sorla/{name}"),
            sha256: sha256_hex_public(&bytes),
            bytes,
        });
    }
    entries.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(entries)
}

#[cfg(feature = "pack-zip")]
pub fn build_gtpack_file(
    model: &NormalizedSorlaModel,
    output_path: &Path,
    options: PackBuildOptions,
) -> Result<PackBuildResult, SorlaError> {
    let yaml_path = unique_temp_path("model.sorla.yaml");
    fs::write(&yaml_path, &model.source_yaml)
        .map_err(|err| format!("failed to write temporary SoRLa model: {err}"))?;
    let result = build_sorla_gtpack(&SorlaGtpackOptions {
        input_path: yaml_path.clone(),
        name: options.name.unwrap_or_else(|| model.package_name.clone()),
        version: options
            .version
            .unwrap_or_else(|| model.package_version.clone()),
        out_path: output_path.to_path_buf(),
    });
    let _ = fs::remove_file(&yaml_path);
    result
}

#[cfg(feature = "pack-zip")]
pub fn inspect_gtpack_bytes(bytes: &[u8]) -> Result<SorlaGtpackInspection, SorlaError> {
    let path = unique_temp_path("inspect.gtpack");
    fs::write(&path, bytes).map_err(|err| format!("failed to write temporary gtpack: {err}"))?;
    let result = inspect_sorla_gtpack(&path);
    let _ = fs::remove_file(&path);
    result
}

#[cfg(feature = "pack-zip")]
pub fn doctor_gtpack_bytes(bytes: &[u8]) -> SorlaValidationReport {
    let path = unique_temp_path("doctor.gtpack");
    if let Err(err) = fs::write(&path, bytes) {
        return SorlaValidationReport {
            diagnostics: vec![SorlaDiagnostic {
                severity: DiagnosticSeverity::Error,
                code: "sorla.gtpack.write".to_string(),
                message: format!("failed to write temporary gtpack: {err}"),
                path: None,
                suggestion: None,
            }],
        };
    }
    let result = doctor_sorla_gtpack(&path);
    let _ = fs::remove_file(&path);
    match result {
        Ok(report) if report.status == "ok" => SorlaValidationReport {
            diagnostics: Vec::new(),
        },
        Ok(report) => SorlaValidationReport {
            diagnostics: vec![SorlaDiagnostic {
                severity: DiagnosticSeverity::Error,
                code: "sorla.gtpack.doctor".to_string(),
                message: format!("gtpack doctor returned status `{}`", report.status),
                path: Some(report.path),
                suggestion: None,
            }],
        },
        Err(message) => SorlaValidationReport {
            diagnostics: vec![SorlaDiagnostic {
                severity: DiagnosticSeverity::Error,
                code: "sorla.gtpack.doctor".to_string(),
                message,
                path: None,
                suggestion: None,
            }],
        },
    }
}

fn unique_temp_path(filename: &str) -> PathBuf {
    // Sequence counter keeps concurrent callers (e.g. parallel tests in one
    // process) from clobbering each other's temporary files.
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let sequence = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let safe_name = filename.replace(['/', '\\'], "_");
    std::env::temp_dir().join(format!(
        "greentic-sorla-lib-{}-{sequence}-{safe_name}",
        std::process::id()
    ))
}

fn sha256_hex_public(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn run<I, T>(args: I) -> Result<(), String>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let args = args.into_iter().map(Into::into).collect::<Vec<OsString>>();
    if let Some(help) = localized_help_for_args(&args) {
        println!("{help}");
        return Ok(());
    }

    let cli = Cli::parse_from(args);

    match cli.command {
        Commands::Wizard(args) => run_wizard(args),
        Commands::Prompt(args) => run_prompt(args),
        Commands::Design(args) => run_design(args),
        Commands::Pack(args) => run_pack(args),
        Commands::InspectProductShape => {
            println!("wizard-first-plus-pack");
            Ok(())
        }
    }
}

fn localized_help_for_args(args: &[OsString]) -> Option<String> {
    if !args.iter().any(|arg| {
        let arg = arg.to_string_lossy();
        arg == "--help" || arg == "-h"
    }) {
        return None;
    }

    let locale = explicit_locale_arg(args).or_else(|| std::env::var("SORLA_LOCALE").ok())?;
    let locale = locale.trim();
    if locale.is_empty() {
        return None;
    }

    let localized = locale_catalog(locale)?;
    let fallback = locale_catalog("en").unwrap_or_default();

    match help_command(args) {
        HelpCommand::Wizard => Some(render_wizard_help(&localized, &fallback)),
        HelpCommand::Prompt => Some(render_prompt_help(&localized, &fallback)),
        HelpCommand::Pack => Some(render_pack_help(&localized, &fallback)),
        HelpCommand::Root => Some(render_root_help(&localized, &fallback)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HelpCommand {
    Root,
    Wizard,
    Prompt,
    Pack,
}

fn help_command(args: &[OsString]) -> HelpCommand {
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        let arg = arg.to_string_lossy();
        match arg.as_ref() {
            "wizard" => return HelpCommand::Wizard,
            "prompt" => return HelpCommand::Prompt,
            "pack" => return HelpCommand::Pack,
            "--help" | "-h" => return HelpCommand::Root,
            "--locale" => {
                let _ = iter.next();
            }
            value if value.starts_with("--locale=") => {}
            value if value.starts_with('-') => {}
            _ => return HelpCommand::Root,
        }
    }
    HelpCommand::Root
}

fn explicit_locale_arg(args: &[OsString]) -> Option<String> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let arg = arg.to_string_lossy();
        if arg == "--locale" {
            return iter.next().map(|value| value.to_string_lossy().to_string());
        }
        if let Some(value) = arg.strip_prefix("--locale=") {
            return Some(value.to_string());
        }
    }
    None
}

fn locale_catalog(locale: &str) -> Option<BTreeMap<String, String>> {
    serde_json::from_str(included_locale_json(locale)?).ok()
}

fn catalog_text<'a>(
    catalog: &'a BTreeMap<String, String>,
    fallback: &'a BTreeMap<String, String>,
    key: &str,
    default: &'a str,
) -> &'a str {
    catalog
        .get(key)
        .or_else(|| fallback.get(key))
        .map(String::as_str)
        .unwrap_or(default)
}

fn localized_options_placeholder<'a>(
    catalog: &'a BTreeMap<String, String>,
    fallback: &'a BTreeMap<String, String>,
    placeholder_key: &str,
    options_label: &'a str,
) -> &'a str {
    let placeholder = catalog_text(catalog, fallback, placeholder_key, "OPTIONS");
    let fallback_placeholder = fallback
        .get(placeholder_key)
        .map(String::as_str)
        .unwrap_or("OPTIONS");
    let fallback_options = fallback
        .get("cli.options")
        .map(String::as_str)
        .unwrap_or("Options");

    if placeholder == fallback_placeholder && options_label != fallback_options {
        options_label
    } else {
        placeholder
    }
}

fn catalog_string(
    catalog: &BTreeMap<String, String>,
    fallback: &BTreeMap<String, String>,
    key: &str,
    default: &str,
) -> String {
    catalog_text(catalog, fallback, key, default).to_string()
}

fn render_catalog_template(
    catalog: &BTreeMap<String, String>,
    fallback: &BTreeMap<String, String>,
    key: &str,
    default: &str,
    replacements: &[(&str, String)],
) -> String {
    let mut rendered = catalog_string(catalog, fallback, key, default);
    for (name, value) in replacements {
        rendered = rendered.replace(&format!("{{{name}}}"), value);
    }
    rendered
}

fn render_root_help(
    catalog: &BTreeMap<String, String>,
    fallback: &BTreeMap<String, String>,
) -> String {
    format!(
        "{title}\n\n{description}\n\n{usage}: greentic-sorla <COMMAND>\n\n{commands}:\n  wizard  {wizard_description}\n  prompt  {prompt_description}\n  pack    {pack_description}\n  help    {help_description}\n\n{options}:\n  -h, --help  {help_option}",
        title = catalog_text(catalog, fallback, "wizard.title", "SoRLa wizard"),
        description = catalog_text(
            catalog,
            fallback,
            "wizard.description",
            "Generate schema or apply answers documents."
        ),
        wizard_description = catalog_text(
            catalog,
            fallback,
            "wizard.description",
            "Generate schema or apply answers documents."
        ),
        pack_description = catalog_text(
            catalog,
            fallback,
            "cli.commands.pack.description",
            "Build, inspect, or doctor deterministic SoRLa gtpack handoff artifacts."
        ),
        prompt_description = catalog_text(
            catalog,
            fallback,
            "cli.commands.prompt.description",
            "Interactively turn a business prompt into wizard answers JSON."
        ),
        help_description = catalog_text(
            catalog,
            fallback,
            "cli.commands.help.description",
            "Print this message or the help of the given subcommand(s)."
        ),
        usage = catalog_text(catalog, fallback, "cli.usage", "Usage"),
        commands = catalog_text(catalog, fallback, "cli.commands", "Commands"),
        options = catalog_text(catalog, fallback, "cli.options", "Options"),
        help_option = catalog_text(
            catalog,
            fallback,
            "cli.options.help.description",
            "Print help"
        )
    )
}

fn render_prompt_help(
    catalog: &BTreeMap<String, String>,
    fallback: &BTreeMap<String, String>,
) -> String {
    let options = catalog_text(catalog, fallback, "cli.options", "Options");
    let options_placeholder =
        localized_options_placeholder(catalog, fallback, "cli.options.placeholder", options);

    format!(
        "{description}\n\n{usage}: greentic-sorla prompt [PROMPT] [{options_placeholder}]\n\n{arguments}:\n  PROMPT                         {prompt_description}\n\n{options}:\n      --prompt <FILE>            {prompt_file_description}\n      --answers-out <FILE>       {answers_out_description}\n      --sorla-yaml <FILE>        {sorla_yaml_description}\n      --resume <FILE>            {resume_description}\n      --session-out <FILE>       {session_out_description}\n      --locale <LOCALE>          {locale_description}\n      --llm-provider <PROVIDER>  {llm_provider_description}\n      --llm-model <MODEL>        {llm_model_description}\n      --llm-api-key <KEY>        {llm_api_key_description}\n      --llm-endpoint <URL>       {llm_endpoint_description}\n      --llm-capability-id <ID>   {llm_capability_id_description}\n      --only-errors              {only_errors_description}\n      --staged                   {staged_description}\n  -h, --help                     {help_option}",
        description = catalog_text(
            catalog,
            fallback,
            "cli.commands.prompt.description",
            "Interactively turn a business prompt into wizard answers JSON."
        ),
        usage = catalog_text(catalog, fallback, "cli.usage", "Usage"),
        options_placeholder = options_placeholder,
        arguments = catalog_text(catalog, fallback, "cli.arguments", "Arguments"),
        prompt_description = catalog_text(
            catalog,
            fallback,
            "cli.prompt.arguments.prompt.description",
            "Business prompt to use instead of asking interactively."
        ),
        prompt_file_description = catalog_text(
            catalog,
            fallback,
            "cli.prompt.options.prompt.description",
            "File to read the initial business prompt from."
        ),
        options = options,
        answers_out_description = catalog_text(
            catalog,
            fallback,
            "cli.prompt.options.answers_out.description",
            "File to write generated answers JSON to."
        ),
        sorla_yaml_description = catalog_text(
            catalog,
            fallback,
            "cli.prompt.options.sorla_yaml.description",
            "Existing sorla.yaml to update instead of creating a new package."
        ),
        resume_description = catalog_text(
            catalog,
            fallback,
            "cli.prompt.options.resume.description",
            "Resume a saved prompt session state."
        ),
        session_out_description = catalog_text(
            catalog,
            fallback,
            "cli.prompt.options.session_out.description",
            "File to write prompt session state to after each turn."
        ),
        locale_description = catalog_text(
            catalog,
            fallback,
            "cli.wizard.options.locale.description",
            "Locale used for wizard schema metadata and interactive prompts"
        ),
        llm_provider_description = catalog_text(
            catalog,
            fallback,
            "cli.prompt.options.llm_provider.description",
            "LLM provider identifier to resolve."
        ),
        llm_model_description = catalog_text(
            catalog,
            fallback,
            "cli.prompt.options.llm_model.description",
            "LLM model identifier."
        ),
        llm_api_key_description = catalog_text(
            catalog,
            fallback,
            "cli.prompt.options.llm_api_key.description",
            "Development-only inline LLM API key."
        ),
        llm_endpoint_description = catalog_text(
            catalog,
            fallback,
            "cli.prompt.options.llm_endpoint.description",
            "LLM endpoint URL."
        ),
        llm_capability_id_description = catalog_text(
            catalog,
            fallback,
            "cli.prompt.options.llm_capability_id.description",
            "Greentic LLM capability ID to resolve."
        ),
        only_errors_description = catalog_text(
            catalog,
            fallback,
            "cli.prompt.options.only_errors.description",
            "Suppress prompt progress messages and show only errors plus normal command output."
        ),
        staged_description = catalog_text(
            catalog,
            fallback,
            "cli.prompt.options.staged.description",
            "Generate answers from the draft in staged/sectional mode when possible."
        ),
        help_option = catalog_text(
            catalog,
            fallback,
            "cli.options.help.description",
            "Print help"
        )
    )
}

fn render_wizard_help(
    catalog: &BTreeMap<String, String>,
    fallback: &BTreeMap<String, String>,
) -> String {
    let options = catalog_text(catalog, fallback, "cli.options", "Options");
    let options_placeholder =
        localized_options_placeholder(catalog, fallback, "cli.options.placeholder", options);

    format!(
        "{description}\n\n{usage}: greentic-sorla wizard [{options_placeholder}]\n\n{options}:\n      --schema           {schema_description}\n      --locale <LOCALE>  {locale_description}\n      --answers <FILE>   {answers_description}\n      --pack-out <FILE>  {pack_out_description}\n  -h, --help             {help_option}\n\n{core_prompts}:\n  {flow_label}\n  {output_dir_label}\n  {package_name_label}\n  {package_version_label}\n  {storage_provider_label}\n  {default_source_label}\n  {events_enabled_label}\n  {projection_mode_label}\n  {compatibility_mode_label}\n  {include_agent_tools_label}",
        description = catalog_text(
            catalog,
            fallback,
            "wizard.description",
            "Generate schema or apply answers documents."
        ),
        usage = catalog_text(catalog, fallback, "cli.usage", "Usage"),
        options_placeholder = options_placeholder,
        options = options,
        schema_description = catalog_text(
            catalog,
            fallback,
            "cli.wizard.options.schema.description",
            "Emit the wizard schema as deterministic JSON"
        ),
        locale_description = catalog_text(
            catalog,
            fallback,
            "cli.wizard.options.locale.description",
            "Locale used for wizard schema metadata and interactive prompts"
        ),
        answers_description = catalog_text(
            catalog,
            fallback,
            "cli.wizard.options.answers.description",
            "Apply a saved answers document"
        ),
        pack_out_description = catalog_text(
            catalog,
            fallback,
            "cli.wizard.options.pack_out.description",
            "Override the deterministic .gtpack path generated next to sorla.yaml"
        ),
        help_option = catalog_text(
            catalog,
            fallback,
            "cli.options.help.description",
            "Print help"
        ),
        core_prompts = catalog_text(catalog, fallback, "cli.wizard.core_prompts", "Core prompts"),
        flow_label = catalog_text(catalog, fallback, "wizard.flow.label", "Wizard flow"),
        output_dir_label = catalog_text(
            catalog,
            fallback,
            "wizard.output_dir.label",
            "Output directory"
        ),
        package_name_label = catalog_text(
            catalog,
            fallback,
            "wizard.questions.package_name.label",
            "Package name"
        ),
        package_version_label = catalog_text(
            catalog,
            fallback,
            "wizard.questions.package_version.label",
            "Package version"
        ),
        storage_provider_label = catalog_text(
            catalog,
            fallback,
            "wizard.questions.storage_provider.label",
            "Storage provider category"
        ),
        default_source_label = catalog_text(
            catalog,
            fallback,
            "wizard.questions.default_source.label",
            "Default record source"
        ),
        events_enabled_label = catalog_text(
            catalog,
            fallback,
            "wizard.questions.events_enabled.label",
            "Enable event declarations"
        ),
        projection_mode_label = catalog_text(
            catalog,
            fallback,
            "wizard.questions.projection_mode.label",
            "Projection mode"
        ),
        compatibility_mode_label = catalog_text(
            catalog,
            fallback,
            "wizard.questions.compatibility_mode.label",
            "Compatibility mode"
        ),
        include_agent_tools_label = catalog_text(
            catalog,
            fallback,
            "wizard.questions.include_agent_tools.label",
            "Include agent tools output"
        )
    )
}

fn render_pack_help(
    catalog: &BTreeMap<String, String>,
    fallback: &BTreeMap<String, String>,
) -> String {
    let options = catalog_text(catalog, fallback, "cli.options", "Options");
    let options_placeholder =
        localized_options_placeholder(catalog, fallback, "cli.options.placeholder", options);

    format!(
        "{description}\n\n{usage}: greentic-sorla pack [{options_placeholder}] [FILE] [COMMAND]\n\n{commands}:\n  doctor               {doctor_description}\n  inspect              {inspect_description}\n  schema               {schema_command_description}\n  validation-inspect   {validation_inspect_description}\n  validation-doctor    {validation_doctor_description}\n  help                 {help_description}\n\n{options}:\n      --name <NAME>     {name_description}\n      --version <VER>   {version_description}\n      --out <FILE>      {out_description}\n  -h, --help            {help_option}",
        description = catalog_text(
            catalog,
            fallback,
            "cli.commands.pack.description",
            "Build, inspect, or doctor deterministic SoRLa gtpack handoff artifacts."
        ),
        usage = catalog_text(catalog, fallback, "cli.usage", "Usage"),
        options_placeholder = options_placeholder,
        commands = catalog_text(catalog, fallback, "cli.commands", "Commands"),
        options = options,
        doctor_description = catalog_text(
            catalog,
            fallback,
            "cli.pack.commands.doctor.description",
            "Validate a generated SoRLa gtpack."
        ),
        inspect_description = catalog_text(
            catalog,
            fallback,
            "cli.pack.commands.inspect.description",
            "Inspect a generated SoRLa gtpack as deterministic JSON."
        ),
        schema_command_description = catalog_text(
            catalog,
            fallback,
            "cli.pack.commands.schema.description",
            "Emit deterministic JSON schemas for SORX handoff metadata."
        ),
        validation_inspect_description = catalog_text(
            catalog,
            fallback,
            "cli.pack.commands.validation_inspect.description",
            "Inspect embedded SORX validation metadata as deterministic JSON."
        ),
        validation_doctor_description = catalog_text(
            catalog,
            fallback,
            "cli.pack.commands.validation_doctor.description",
            "Validate embedded SORX validation metadata using pack doctor checks."
        ),
        help_description = catalog_text(
            catalog,
            fallback,
            "cli.commands.help.description",
            "Print this message or the help of the given subcommand(s)."
        ),
        name_description = catalog_text(
            catalog,
            fallback,
            "cli.pack.options.name.description",
            "Pack name to write into the gtpack manifest."
        ),
        version_description = catalog_text(
            catalog,
            fallback,
            "cli.pack.options.version.description",
            "Pack semantic version."
        ),
        out_description = catalog_text(
            catalog,
            fallback,
            "cli.pack.options.out.description",
            "Output .gtpack path."
        ),
        help_option = catalog_text(
            catalog,
            fallback,
            "cli.options.help.description",
            "Print help"
        )
    )
}

fn run_pack(args: PackArgs) -> Result<(), String> {
    match args.command {
        Some(PackCommand::Doctor(path_args)) => {
            let report = doctor_sorla_gtpack(&path_args.path)?;
            let rendered = serde_json::to_string_pretty(&report).map_err(|err| err.to_string())?;
            println!("{rendered}");
            Ok(())
        }
        Some(PackCommand::Inspect(path_args)) => {
            let inspection = inspect_sorla_gtpack(&path_args.path)?;
            let rendered =
                serde_json::to_string_pretty(&inspection).map_err(|err| err.to_string())?;
            println!("{rendered}");
            Ok(())
        }
        Some(PackCommand::Schema(schema_args)) => {
            let schema = match schema_args.command {
                PackSchemaCommand::Validation => sorx_validation_schema_json(),
                PackSchemaCommand::ExposurePolicy => sorx_exposure_policy_schema_json(),
                PackSchemaCommand::Compatibility => sorx_compatibility_schema_json(),
                PackSchemaCommand::Ontology => ontology_schema_json(),
                PackSchemaCommand::RetrievalBindings => retrieval_bindings_schema_json(),
            };
            let rendered = serde_json::to_string_pretty(&schema).map_err(|err| err.to_string())?;
            println!("{rendered}");
            Ok(())
        }
        Some(PackCommand::ValidationInspect(path_args)) => {
            let inspection = inspect_sorla_gtpack(&path_args.path)?;
            let rendered = serde_json::to_string_pretty(&validation_inspection_json(&inspection))
                .map_err(|err| err.to_string())?;
            println!("{rendered}");
            Ok(())
        }
        Some(PackCommand::ValidationDoctor(path_args)) => {
            let report = doctor_sorla_gtpack(&path_args.path)?;
            let rendered = serde_json::to_string_pretty(&report).map_err(|err| err.to_string())?;
            println!("{rendered}");
            Ok(())
        }
        None => {
            let input = args
                .input
                .ok_or_else(|| "pack requires a SoRLa input file".to_string())?;
            let name = args
                .name
                .ok_or_else(|| "pack requires `--name <name>`".to_string())?;
            let version = args
                .version
                .ok_or_else(|| "pack requires `--version <semver>`".to_string())?;
            let out = args
                .out
                .ok_or_else(|| "pack requires `--out <file.gtpack>`".to_string())?;
            let summary = build_sorla_gtpack(&SorlaGtpackOptions {
                input_path: input,
                name,
                version,
                out_path: out,
            })?;
            let rendered = serde_json::to_string_pretty(&summary).map_err(|err| err.to_string())?;
            println!("{rendered}");
            Ok(())
        }
    }
}

fn validation_inspection_json(inspection: &SorlaGtpackInspection) -> serde_json::Value {
    serde_json::json!({
        "schema": inspection
            .validation
            .as_ref()
            .map(|validation| validation.schema.clone())
            .unwrap_or_else(|| SORX_VALIDATION_SCHEMA.to_string()),
        "package": {
            "name": inspection.sorla_package_name,
            "version": inspection.sorla_package_version,
            "ir_hash": inspection.ir_hash
        },
        "validation": inspection.validation,
        "exposure": inspection.exposure_policy,
        "compatibility": inspection.compatibility,
        "ontology": inspection.ontology,
        "retrieval_bindings": inspection.retrieval_bindings
    })
}

fn run_design(args: DesignArgs) -> Result<(), String> {
    match args.command {
        DesignCommand::View(args) => run_design_view(args),
        DesignCommand::Patch(args) => run_design_patch(args),
        DesignCommand::AddField(args) => run_design_add_field(args),
        DesignCommand::ProposePatch(args) => run_design_propose_patch(args),
        DesignCommand::Validate(args) => run_design_validate(args),
    }
}

fn run_design_view(args: DesignViewArgs) -> Result<(), String> {
    let source_yaml = read_utf8_file(&args.input)?;
    let parsed = parse_sorla_yaml(ParseSorlaInput {
        source_yaml,
        source_path: Some(args.input.clone()),
    })?;
    let output = generate_concept_view(ConceptViewInput {
        model: parsed.model,
        mode: if args.json {
            ConceptViewMode::Designer
        } else {
            ConceptViewMode::Cli
        },
        renderer_capabilities: None,
    })?;
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&output.view).map_err(|err| err.to_string())?
        );
    } else {
        print!("{}", render_concept_view_cli(&output.view));
    }
    Ok(())
}

fn run_design_patch(args: DesignPatchArgs) -> Result<(), String> {
    let source_yaml = read_utf8_file(&args.input)?;
    let patch_text = read_utf8_file(&args.patch)?;
    let mut patch: SorlaPatch = serde_json::from_str(&patch_text)
        .map_err(|err| format!("failed to parse patch JSON {}: {err}", args.patch.display()))?;
    if args.force {
        patch.source.base_hash = current_sorla_source_hash(&source_yaml)?;
    }
    let original_source_yaml = source_yaml.clone();
    let output = apply_sorla_patch(ApplyPatchInput { source_yaml, patch })?;
    if !args.dry_run {
        fs::write(&args.input, &output.updated_yaml)
            .map_err(|err| format!("failed to write {}: {err}", args.input.display()))?;
        let output_dir = args.input.parent().unwrap_or_else(|| Path::new("."));
        write_sorla_change_history(
            output_dir,
            &args.input,
            "design-patch",
            &original_source_yaml,
            &output.updated_yaml,
            Some(output.diff.clone()),
        )?;
    }
    print_concept_diff(&output.diff);
    print_design_diagnostics(&output.diagnostics);
    Ok(())
}

fn run_design_add_field(args: DesignAddFieldArgs) -> Result<(), String> {
    let source_yaml = read_utf8_file(&args.input)?;
    let base_hash = current_sorla_source_hash(&source_yaml)?;
    let patch = SorlaPatch {
        schema: SORLA_PATCH_SCHEMA.to_string(),
        source: SorlaPatchSource {
            kind: SorlaSourceKind::SorlaYaml,
            path: Some(args.input.display().to_string()),
            base_hash,
        },
        author: None,
        intent: Some(format!("add field {} to {}", args.name, args.record)),
        operations: vec![SorlaPatchOperation::AddField {
            record: args.record,
            field: SorlaPatchField {
                name: args.name,
                i18n_key: None,
                type_name: args.type_name,
                required: args.required,
                sensitive: args.sensitive,
                enum_values: Vec::new(),
                rules: SorlaFieldValidationRulesView::default(),
                references: None,
            },
        }],
    };
    let output = apply_sorla_patch(ApplyPatchInput { source_yaml, patch })?;
    if !args.dry_run {
        fs::write(&args.input, &output.updated_yaml)
            .map_err(|err| format!("failed to write {}: {err}", args.input.display()))?;
    }
    print_concept_diff(&output.diff);
    print_design_diagnostics(&output.diagnostics);
    Ok(())
}

fn run_design_propose_patch(args: DesignProposePatchArgs) -> Result<(), String> {
    if args.llm_provider.is_none() && args.llm_capability_id.is_none() {
        return Err("design propose-patch requires `--llm-provider <PROVIDER>` or `--llm-capability-id <ID>`".to_string());
    }
    let source_yaml = read_utf8_file(&args.input)?;
    let output = propose_patch_from_instruction(
        ProposePatchInput {
            source_yaml,
            instruction: args.instruction,
            llm: Some(prompt::LlmCapabilityConfig {
                provider: args
                    .llm_provider
                    .unwrap_or_else(|| "capability".to_string()),
                model: args.llm_model,
                api_key: None,
                endpoint: args.llm_endpoint,
                capability_id: args.llm_capability_id,
            }),
        },
        &CliPromptLlm {
            verbose: PromptVerbose::new(false),
        },
    )?;
    if let Some(path) = args.out {
        let rendered =
            serde_json::to_string_pretty(&output.patch).map_err(|err| err.to_string())?;
        fs::write(&path, rendered)
            .map_err(|err| format!("failed to write {}: {err}", path.display()))?;
    } else {
        println!(
            "{}",
            serde_json::to_string_pretty(&output).map_err(|err| err.to_string())?
        );
    }
    if let Some(diff) = &output.preview_diff {
        print_concept_diff(diff);
    }
    Ok(())
}

fn run_design_validate(args: DesignValidateArgs) -> Result<(), String> {
    let source_yaml = read_utf8_file(&args.input)?;
    let parsed = parse_sorla_yaml(ParseSorlaInput {
        source_yaml,
        source_path: Some(args.input),
    })?;
    if parsed.diagnostics.is_empty() {
        println!("Validation:\n  OK");
        return Ok(());
    }
    print_design_diagnostics(&parsed.diagnostics);
    if parsed
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == DiagnosticSeverity::Error)
    {
        return Err("sorla.yaml is invalid".to_string());
    }
    Ok(())
}

fn read_utf8_file(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|err| format!("failed to read {}: {err}", path.display()))
}

fn current_sorla_source_hash(source_yaml: &str) -> Result<String, String> {
    Ok(parse_sorla_yaml(ParseSorlaInput {
        source_yaml: source_yaml.to_string(),
        source_path: None,
    })?
    .model
    .source
    .hash)
}

fn print_concept_diff(diff: &ConceptDiff) {
    println!("Applied patch:");
    if diff.changes.is_empty() {
        println!("  No changes");
    } else {
        for change in &diff.changes {
            println!("  {} {}", concept_change_marker(&change.kind), change.label);
        }
    }
}

fn concept_change_marker(kind: &ConceptChangeKind) -> &'static str {
    match kind {
        ConceptChangeKind::Added => "+",
        ConceptChangeKind::Updated => "~",
        ConceptChangeKind::Removed => "-",
        ConceptChangeKind::Renamed => ">",
        ConceptChangeKind::Conflict => "!",
        ConceptChangeKind::Warning => "!",
    }
}

fn print_design_diagnostics(diagnostics: &[SorlaDiagnostic]) {
    println!();
    println!("Validation:");
    if diagnostics.is_empty() {
        println!("  OK");
        return;
    }
    for diagnostic in diagnostics {
        println!(
            "  {} {}: {}",
            serde_enum_string(&diagnostic.severity),
            diagnostic.code,
            diagnostic.message
        );
    }
}

#[derive(Debug, Clone, Copy)]
struct PromptVerbose {
    enabled: bool,
}

impl PromptVerbose {
    fn new(enabled: bool) -> Self {
        Self { enabled }
    }

    fn start(self, label: impl Into<String>) -> PromptVerboseSpan {
        let label = label.into();
        if self.enabled {
            eprintln!("[sorla] starting {label}");
        }
        PromptVerboseSpan {
            enabled: self.enabled,
            label,
            started_at: Instant::now(),
        }
    }

    fn message(self, message: impl AsRef<str>) {
        if self.enabled {
            eprintln!("[sorla] {}", message.as_ref());
        }
    }
}

#[derive(Debug)]
struct PromptVerboseSpan {
    enabled: bool,
    label: String,
    started_at: Instant,
}

impl PromptVerboseSpan {
    fn finish(self) {
        self.finish_with("");
    }

    fn finish_with(self, detail: impl AsRef<str>) {
        if self.enabled {
            let detail = detail.as_ref();
            if detail.is_empty() {
                eprintln!(
                    "[sorla] finished {} in {}",
                    self.label,
                    format_duration(self.started_at.elapsed())
                );
            } else {
                eprintln!(
                    "[sorla] finished {} in {} ({detail})",
                    self.label,
                    format_duration(self.started_at.elapsed())
                );
            }
        }
    }

    fn fail(self, error: impl AsRef<str>) {
        if self.enabled {
            eprintln!(
                "[sorla] failed {} after {} ({})",
                self.label,
                format_duration(self.started_at.elapsed()),
                error.as_ref()
            );
        }
    }
}

fn format_duration(duration: Duration) -> String {
    if duration.as_secs() >= 1 {
        format!("{:.2}s", duration.as_secs_f64())
    } else {
        format!("{}ms", duration.as_millis())
    }
}

fn run_prompt(args: PromptArgs) -> Result<(), String> {
    let verbose = PromptVerbose::new(!args.only_errors);
    let locale = selected_locale(args.locale.as_deref(), None);
    let catalog = locale_catalog(&locale).unwrap_or_default();
    let fallback = locale_catalog("en").unwrap_or_default();
    let update_target = if let Some(path) = &args.sorla_yaml {
        let span = verbose.start(format!("reading update target {}", path.display()));
        match prompt_update_target_from_sorla_yaml(path) {
            Ok(target) => {
                span.finish();
                Some(target)
            }
            Err(error) => {
                span.fail(&error);
                return Err(error);
            }
        }
    } else {
        None
    };

    if args.llm_provider.is_none() && args.llm_capability_id.is_none() {
        return Err(catalog_string(
            &catalog,
            &fallback,
            "cli.prompt.errors.llm_required",
            "`prompt` requires `--llm-provider <PROVIDER>` or `--llm-capability-id <ID>`",
        ));
    }

    let engine = prompt::DefaultPromptAuthoringEngine::new(CliPromptLlm { verbose });
    let config = prompt::PromptSessionConfig {
        locale: Some(locale),
        schema_version: Some(default_schema().schema_version.to_string()),
        package_name_hint: update_target
            .as_ref()
            .map(|target| target.previous.package_name.clone()),
        package_version_hint: update_target
            .as_ref()
            .map(|target| target.previous.package_version.clone()),
        llm: prompt::LlmCapabilityConfig {
            provider: args
                .llm_provider
                .unwrap_or_else(|| "capability".to_string()),
            model: args.llm_model,
            api_key: args.llm_api_key,
            endpoint: args.llm_endpoint,
            capability_id: args.llm_capability_id,
        },
    };
    let current_llm_config = config.llm.clone();

    let mut session = if let Some(path) = &args.resume {
        let span = verbose.start(format!("reading prompt session {}", path.display()));
        let contents = match fs::read_to_string(path).map_err(|err| {
            render_catalog_template(
                &catalog,
                &fallback,
                "cli.prompt.errors.session_read",
                "failed to read prompt session {path}: {error}",
                &[
                    ("path", path.display().to_string()),
                    ("error", err.to_string()),
                ],
            )
        }) {
            Ok(contents) => {
                span.finish_with(format!("{} bytes", contents.len()));
                contents
            }
            Err(error) => {
                span.fail(&error);
                return Err(error);
            }
        };
        let span = verbose.start(format!("parsing prompt session {}", path.display()));
        match serde_json::from_str::<prompt::PromptSessionState>(&contents).map_err(|err| {
            render_catalog_template(
                &catalog,
                &fallback,
                "cli.prompt.errors.session_parse",
                "failed to parse prompt session {path}: {error}",
                &[
                    ("path", path.display().to_string()),
                    ("error", err.to_string()),
                ],
            )
        }) {
            Ok(session) => {
                span.finish_with(format!(
                    "phase={:?}, draft={}",
                    session.phase,
                    session.draft_model.is_some()
                ));
                session
            }
            Err(error) => {
                span.fail(&error);
                return Err(error);
            }
        }
    } else {
        let span = verbose.start("starting new prompt session");
        match engine.start_session(config) {
            Ok(session) => {
                span.finish_with(format!("session_id={}", session.session_id));
                session
            }
            Err(error) => {
                span.fail(&error);
                return Err(error);
            }
        }
    };
    session.llm = Some(current_llm_config);
    if args.staged {
        session.staged_answers = true;
    }
    if session.staged_answers {
        verbose.message("staged answer generation enabled");
    }

    let mut initial_user_message = args.prompt_text;
    if initial_user_message.is_none()
        && session.phase == prompt::PromptPhase::AwaitingBusinessPrompt
        && let Some(path) = &args.prompt_file
    {
        let span = verbose.start(format!("reading prompt file {}", path.display()));
        initial_user_message = Some(
            match read_prompt_file(
                path,
                &catalog,
                &fallback,
                &catalog_string(
                    &catalog,
                    &fallback,
                    "cli.prompt.errors.empty_business_prompt",
                    "business prompt must not be empty",
                ),
            ) {
                Ok(prompt) => {
                    span.finish_with(format!("{} chars", prompt.len()));
                    prompt
                }
                Err(error) => {
                    span.fail(&error);
                    return Err(error);
                }
            },
        );
    }
    if initial_user_message.is_none()
        && session.phase == prompt::PromptPhase::AwaitingBusinessPrompt
        && !io::stdin().is_terminal()
    {
        let span = verbose.start("reading prompt from stdin");
        initial_user_message = Some(
            match read_stdin_to_prompt(&catalog_string(
                &catalog,
                &fallback,
                "cli.prompt.errors.input_ended",
                "prompt input ended before the session completed; rerun with --resume <FILE> if you wrote --session-out",
            )) {
                Ok(prompt) => {
                    span.finish_with(format!("{} chars", prompt.len()));
                    prompt
                }
                Err(error) => {
                    span.fail(&error);
                    return Err(error);
                }
            },
        );
    }

    if session.phase == prompt::PromptPhase::AwaitingBusinessPrompt
        && initial_user_message.is_none()
    {
        println!(
            "{}",
            catalog_text(
                &catalog,
                &fallback,
                "cli.prompt.responses.describe_system",
                "Describe the System of Record you want to create."
            )
        );
    }

    if args.resume.is_some() && initial_user_message.is_none() {
        initial_user_message = resumed_auto_user_message(&session);
    }

    if args.resume.is_some() && initial_user_message.is_none() {
        print_resumed_prompt_state(&session, &catalog, &fallback);
        if matches!(session.phase, prompt::PromptPhase::Completed) {
            return Ok(());
        }
    }

    loop {
        let mut read_from_prompt = false;
        let mut user_message = if session.phase.is_review_phase()
            || session.phase.is_generation_phase()
        {
            if let Some(message) = initial_user_message.take() {
                message
            } else {
                print!("> ");
                io::stdout().flush().map_err(|err| {
                    render_catalog_template(
                        &catalog,
                        &fallback,
                        "cli.prompt.errors.stdout_flush",
                        "failed to flush prompt output: {error}",
                        &[("error", err.to_string())],
                    )
                })?;
                read_from_prompt = true;
                read_stdin_line(&catalog_string(
                    &catalog,
                    &fallback,
                    "cli.prompt.errors.input_ended",
                    "prompt input ended before the session completed; rerun with --resume <FILE> if you wrote --session-out",
                ))?
            }
        } else if matches!(session.phase, prompt::PromptPhase::AwaitingBusinessPrompt)
            && let Some(message) = initial_user_message.take()
        {
            message
        } else {
            print!("> ");
            io::stdout().flush().map_err(|err| {
                render_catalog_template(
                    &catalog,
                    &fallback,
                    "cli.prompt.errors.stdout_flush",
                    "failed to flush prompt output: {error}",
                    &[("error", err.to_string())],
                )
            })?;
            read_from_prompt = true;
            read_stdin_line(&catalog_string(
                &catalog,
                &fallback,
                "cli.prompt.errors.input_ended",
                "prompt input ended before the session completed; rerun with --resume <FILE> if you wrote --session-out",
            ))?
        };
        if read_from_prompt && !args.only_errors {
            println!();
        }
        if matches!(session.phase, prompt::PromptPhase::AwaitingBusinessPrompt)
            && let Some(target) = &update_target
        {
            user_message = prompt_update_business_prompt(&user_message, target);
        }

        let turn_label = format!("prompt turn from phase {:?}", session.phase);
        let span = verbose.start(turn_label);
        let output = match engine
            .next_turn(prompt::PromptTurnInput {
                session,
                user_message,
            })
            .map_err(|err| localized_prompt_error(&catalog, &fallback, &err))
        {
            Ok(output) => {
                span.finish_with(format!(
                    "next_phase={:?}, answers={}",
                    output.session.phase,
                    output.answers_document.is_some()
                ));
                output
            }
            Err(error) => {
                span.fail(&error);
                return Err(error);
            }
        };
        session = output.session;

        if let Some(path) = &args.session_out {
            let span = verbose.start(format!("writing prompt session {}", path.display()));
            if let Err(error) = write_json_file(path, &session, &catalog, &fallback) {
                span.fail(&error);
                return Err(error);
            }
            span.finish();
        }

        if output.answers_document.is_none() {
            println!(
                "{}",
                localized_prompt_assistant_message(&catalog, &fallback, &output.assistant_message)
            );
        }
        for (index, question) in output.next_questions.iter().enumerate() {
            println!();
            println!(
                "{}",
                render_catalog_template(
                    &catalog,
                    &fallback,
                    "cli.prompt.responses.question_heading",
                    "Question {number}:",
                    &[("number", (index + 1).to_string())],
                )
            );
            println!(
                "{}",
                localized_prompt_question_text(&catalog, &fallback, &question.id, &question.text)
            );
        }

        if let Some(mut answers) = output.answers_document {
            if let Some(target) = &update_target {
                apply_prompt_update_target(&mut answers, target);
            } else {
                set_prompt_cli_output_dir(&mut answers, &args.answers_out);
            }
            let span = verbose.start(format!("writing answers {}", args.answers_out.display()));
            if let Err(error) = write_json_file(&args.answers_out, &answers, &catalog, &fallback) {
                span.fail(&error);
                return Err(error);
            }
            span.finish();
            println!();
            println!(
                "{}",
                render_catalog_template(
                    &catalog,
                    &fallback,
                    "cli.prompt.responses.generated",
                    "Generated {path}.",
                    &[("path", args.answers_out.display().to_string())],
                )
            );
            println!();
            println!(
                "{}",
                catalog_text(
                    &catalog,
                    &fallback,
                    "cli.prompt.responses.next_possible_step",
                    "Next possible step:"
                )
            );
            println!(
                "{}",
                prompt_next_step_command(&args.answers_out, update_target.as_ref())
            );
            return Ok(());
        }
    }
}

fn print_resumed_prompt_state(
    session: &prompt::PromptSessionState,
    catalog: &BTreeMap<String, String>,
    fallback: &BTreeMap<String, String>,
) {
    match session.phase {
        prompt::PromptPhase::AskingTargetedQuestions | prompt::PromptPhase::AskingQuestions => {
            println!(
                "{}",
                catalog_text(
                    catalog,
                    fallback,
                    "cli.prompt.responses.resumed_questions",
                    "Resumed prompt session. Continue with the next question."
                )
            );
            for (index, question) in resumed_next_questions(session).iter().enumerate() {
                println!();
                println!(
                    "{}",
                    render_catalog_template(
                        catalog,
                        fallback,
                        "cli.prompt.responses.question_heading",
                        "Question {number}:",
                        &[("number", (index + 1).to_string())],
                    )
                );
                println!(
                    "{}",
                    localized_prompt_question_text(catalog, fallback, &question.id, &question.text)
                );
            }
        }
        prompt::PromptPhase::ReviewingDomainModel
        | prompt::PromptPhase::ReviewingExpandedPlan
        | prompt::PromptPhase::ReviewingDesignPlan
        | prompt::PromptPhase::ReadyToGenerateAnswers
        | prompt::PromptPhase::GeneratingAnswers => {
            println!(
                "{}",
                catalog_text(
                    catalog,
                    fallback,
                    "cli.prompt.responses.resumed_review",
                    "Resumed prompt session at the draft review step. Generating answers."
                )
            );
        }
        prompt::PromptPhase::Completed => {
            println!(
                "{}",
                catalog_text(
                    catalog,
                    fallback,
                    "cli.prompt.responses.resumed_completed",
                    "Resumed prompt session is already complete."
                )
            );
        }
        prompt::PromptPhase::AwaitingBusinessPrompt
        | prompt::PromptPhase::ExtractingDomainModel
        | prompt::PromptPhase::CompilingExpandedPlan => {}
    }
}

fn resumed_next_questions(session: &prompt::PromptSessionState) -> Vec<&prompt::PromptQuestion> {
    for question in &session.questions {
        if session
            .answers_so_far
            .iter()
            .any(|answer| answer.question_id == question.id)
        {
            continue;
        }
        if question.depends_on.iter().all(|dependency| {
            session
                .answers_so_far
                .iter()
                .any(|answer| answer.question_id == *dependency)
        }) {
            return vec![question];
        }
    }
    Vec::new()
}

fn resumed_auto_user_message(session: &prompt::PromptSessionState) -> Option<String> {
    match session.phase {
        prompt::PromptPhase::ReviewingDomainModel
        | prompt::PromptPhase::ReviewingExpandedPlan
        | prompt::PromptPhase::ReviewingDesignPlan
        | prompt::PromptPhase::ReadyToGenerateAnswers
        | prompt::PromptPhase::GeneratingAnswers => Some("generate answers".to_string()),
        prompt::PromptPhase::AwaitingBusinessPrompt
        | prompt::PromptPhase::ExtractingDomainModel
        | prompt::PromptPhase::AskingTargetedQuestions
        | prompt::PromptPhase::CompilingExpandedPlan
        | prompt::PromptPhase::AskingQuestions
        | prompt::PromptPhase::Completed => None,
    }
}

#[derive(Debug, Clone)]
struct PromptUpdateTarget {
    sorla_yaml: PathBuf,
    output_dir: PathBuf,
    previous: ResolvedAnswers,
    yaml_context: String,
}

fn prompt_update_target_from_sorla_yaml(path: &Path) -> Result<PromptUpdateTarget, String> {
    let yaml_context = fs::read_to_string(path).map_err(|err| {
        format!(
            "failed to read existing sorla.yaml {}: {err}",
            path.display()
        )
    })?;
    let output_dir = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let lock_path = output_dir
        .join(".greentic-sorla")
        .join("generated")
        .join(LOCK_FILENAME);
    let previous = read_lock_file(&lock_path).map_err(|err| {
        format!(
            "`--sorla-yaml {}` requires existing wizard state next to the YAML: {err}",
            path.display()
        )
    })?;
    Ok(PromptUpdateTarget {
        sorla_yaml: path.to_path_buf(),
        output_dir,
        previous,
        yaml_context,
    })
}

/// Wraps an update request around the existing YAML so the prompt engine
/// treats the turn as "modify this package" instead of greenfield. Shared by
/// the CLI (`--sorla-yaml`) and the designer extension (`existing_sorla_yaml`).
pub fn prompt_update_business_prompt_text(
    user_message: &str,
    package_name: &str,
    package_version: &str,
    yaml_context: &str,
    location_display: &str,
) -> String {
    format!(
        "Update the existing Greentic SoRLa package at {location_display} instead of creating a new package.\nExisting package: {package_name} {package_version}.\nExisting sorla.yaml:\n{yaml_context}\n\nRequested change:\n{user_message}"
    )
}

fn prompt_update_business_prompt(user_message: &str, target: &PromptUpdateTarget) -> String {
    prompt_update_business_prompt_text(
        user_message,
        &target.previous.package_name,
        &target.previous.package_version,
        &target.yaml_context,
        &target.sorla_yaml.display().to_string(),
    )
}

fn apply_prompt_update_target(answers: &mut serde_json::Value, target: &PromptUpdateTarget) {
    answers["flow"] = serde_json::Value::String("update".to_string());
    answers["output_dir"] = serde_json::Value::String(target.output_dir.display().to_string());
    answers["package"] = serde_json::json!({
        "name": target.previous.package_name,
        "version": target.previous.package_version
    });
}

fn prompt_next_step_command(
    answers_out: &Path,
    update_target: Option<&PromptUpdateTarget>,
) -> String {
    if update_target.is_some() {
        format!("greentic-sorla wizard --answers {}", answers_out.display())
    } else {
        format!(
            "greentic-sorla wizard --answers {} --pack-out {}",
            answers_out.display(),
            default_prompt_pack_out_path(answers_out).display()
        )
    }
}

fn default_prompt_pack_out_path(answers_out: &Path) -> PathBuf {
    answers_out.with_extension("gtpack")
}

fn set_prompt_cli_output_dir(answers: &mut serde_json::Value, answers_out: &Path) {
    let default_output_dir = "target/greentic-sorla-prompt-generated";
    if answers
        .get("output_dir")
        .and_then(serde_json::Value::as_str)
        != Some(default_output_dir)
    {
        return;
    }

    let output_dir = answers_out
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(|parent| parent.join("sorla-output"))
        .unwrap_or_else(|| PathBuf::from("sorla-output"));
    answers["output_dir"] = serde_json::Value::String(output_dir.display().to_string());
}

fn localized_prompt_assistant_message(
    catalog: &BTreeMap<String, String>,
    fallback: &BTreeMap<String, String>,
    message: &str,
) -> String {
    let key = match message {
        "I found an initial system-of-record shape and need a few decisions." => {
            "prompt.assistant.initial_shape"
        }
        "Review the draft design plan." => "prompt.assistant.review_design_plan",
        "I have enough to propose a draft design plan." => "prompt.assistant.enough_for_plan",
        "Thanks. I adjusted the draft and have one more question." => {
            "prompt.assistant.adjusted_draft"
        }
        "Generated answers.json." => "prompt.assistant.generated_answers",
        "This prompt session is already complete." => "prompt.assistant.already_complete",
        _ => return message.to_string(),
    };
    catalog_string(catalog, fallback, key, message)
}

fn localized_prompt_question_text(
    catalog: &BTreeMap<String, String>,
    fallback: &BTreeMap<String, String>,
    question_id: &str,
    default_text: &str,
) -> String {
    let key = match question_id {
        "lease.multiple_tenants" => "prompt.questions.lease.multiple_tenants",
        "lease.liability" => "prompt.questions.lease.liability",
        "payments.immutable" => "prompt.questions.payments.immutable",
        "maintenance.uses_suppliers" => "prompt.questions.maintenance.uses_suppliers",
        "supplier.approval_required" => "prompt.questions.supplier.approval_required",
        _ => return default_text.to_string(),
    };
    catalog_string(catalog, fallback, key, default_text)
}

fn localized_prompt_error(
    catalog: &BTreeMap<String, String>,
    fallback: &BTreeMap<String, String>,
    error: &str,
) -> String {
    if error == "business prompt must not be empty" {
        return catalog_string(
            catalog,
            fallback,
            "cli.prompt.errors.empty_business_prompt",
            "business prompt must not be empty",
        );
    }
    if let Some(message) = error.strip_prefix("generated answers failed validation: ") {
        return render_catalog_template(
            catalog,
            fallback,
            "cli.prompt.errors.generated_answers_invalid",
            "generated answers failed validation: {message}",
            &[("message", message.to_string())],
        );
    }
    error.to_string()
}

struct CliPromptLlm {
    verbose: PromptVerbose,
}

impl prompt::LlmCapability for CliPromptLlm {
    fn complete(&self, request: prompt::LlmRequest) -> Result<prompt::LlmResponse, SorlaError> {
        let label = prompt_llm_request_label(&request);
        let span = self.verbose.start(format!(
            "LLM {label} ({})",
            prompt_llm_request_size_summary(&request)
        ));
        if request.provider == "fake" {
            let response = prompt::LlmResponse {
                content: "{}".to_string(),
                usage: None,
            };
            span.finish_with(prompt_token_usage_summary(response.usage.as_ref()));
            return Ok(response);
        }
        match complete_greentic_llm_prompt(request, self.verbose) {
            Ok(response) => {
                span.finish_with(prompt_token_usage_summary(response.usage.as_ref()));
                Ok(response)
            }
            Err(error) => {
                span.fail(&error);
                Err(error)
            }
        }
    }
}

fn prompt_llm_request_label(request: &prompt::LlmRequest) -> &'static str {
    if request.system_prompt.contains("discovery step") {
        "discovery draft"
    } else if request.system_prompt.contains("planning step") {
        "planning/draft refresh"
    } else if request
        .system_prompt
        .contains("repair prompt-authoring JSON")
    {
        "authoring repair"
    } else if request
        .system_prompt
        .contains("generate the final answers.json")
    {
        "answer generation"
    } else if request.system_prompt.contains("regenerate answers.json")
        || request.system_prompt.contains("repair answers.json")
    {
        "answer repair"
    } else {
        "completion"
    }
}

fn prompt_llm_request_size_summary(request: &prompt::LlmRequest) -> String {
    let system_chars = request.system_prompt.chars().count();
    let message_chars = request
        .messages
        .iter()
        .map(|message| message.content.chars().count())
        .sum::<usize>();
    let response_format_chars = request
        .response_format
        .as_ref()
        .and_then(|format| serde_json::to_string(format).ok())
        .map(|text| text.chars().count())
        .unwrap_or(0);
    format!(
        "chars system={system_chars}, messages={message_chars}, response_format={response_format_chars}"
    )
}

fn prompt_token_usage_summary(usage: Option<&prompt::LlmTokenUsage>) -> String {
    match usage {
        Some(usage) => format!(
            "tokens prompt={}, completion={}, total={}",
            prompt_optional_token_count(usage.prompt_tokens),
            prompt_optional_token_count(usage.completion_tokens),
            prompt_optional_token_count(usage.total_tokens)
        ),
        None => "tokens unknown".to_string(),
    }
}

fn prompt_optional_token_count(tokens: Option<u64>) -> String {
    tokens
        .map(|tokens| tokens.to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

#[cfg(feature = "cli")]
fn complete_greentic_llm_prompt(
    request: prompt::LlmRequest,
    verbose: PromptVerbose,
) -> Result<prompt::LlmResponse, SorlaError> {
    use greentic_llm::{ChatRequest, LlmProvider, RigBackend};
    use std::str::FromStr;

    let provider = greentic_llm::ProviderKind::from_str(&request.provider)
        .map_err(|error| prompt_llm_provider_error(&request.provider, &error))?;
    let model = request
        .model
        .clone()
        .unwrap_or_else(|| default_prompt_llm_model(provider));
    let credential = prompt_llm_credential(provider, &request)?;
    let messages = prompt_llm_chat_messages(
        request.system_prompt,
        request.messages,
        request.response_format,
    );
    let span = verbose.start(format!(
        "Greentic LLM {} request ({model})",
        provider.as_str()
    ));

    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("failed to create LLM runtime: {error}"))?
        .block_on(async move {
            let backend = RigBackend::new(provider, &model, &credential).map_err(|error| {
                format!(
                    "failed to create {} LLM backend: {error}",
                    provider.as_str()
                )
            })?;
            backend
                .chat(ChatRequest {
                    messages,
                    tools: vec![],
                    tool_choice: None,
                    max_tokens: None,
                    temperature: None,
                })
                .await
                .map_err(|error| format!("{} LLM request failed: {error}", provider.as_str()))
        });

    match result {
        Ok(response) => {
            span.finish_with("completed through greentic-llm");
            Ok(prompt::LlmResponse {
                content: response.content,
                usage: None,
            })
        }
        Err(error) => {
            span.fail(&error);
            Err(error)
        }
    }
}

#[cfg(not(feature = "cli"))]
fn complete_greentic_llm_prompt(
    _request: prompt::LlmRequest,
    _verbose: PromptVerbose,
) -> Result<prompt::LlmResponse, SorlaError> {
    Err("Prompt LLM provider requires the `cli` feature".to_string())
}

#[cfg(feature = "cli")]
fn prompt_llm_provider_error(provider: &str, parse_error: &str) -> String {
    let supported = greentic_llm::ProviderKind::all()
        .iter()
        .map(greentic_llm::ProviderKind::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "unsupported prompt LLM provider `{provider}` ({parse_error}); supported providers: {supported}, fake"
    )
}

#[cfg(feature = "cli")]
fn default_prompt_llm_model(provider: greentic_llm::ProviderKind) -> String {
    match provider {
        greentic_llm::ProviderKind::Openai => "gpt-4.1-mini",
        greentic_llm::ProviderKind::Anthropic => "claude-3-5-sonnet-latest",
        greentic_llm::ProviderKind::Deepseek => "deepseek-chat",
        greentic_llm::ProviderKind::Gemini => "gemini-1.5-pro",
        greentic_llm::ProviderKind::Cohere => "command-r-plus",
        greentic_llm::ProviderKind::Ollama => "llama3.1",
        greentic_llm::ProviderKind::Groq => "llama-3.1-70b-versatile",
        greentic_llm::ProviderKind::Perplexity => "sonar-pro",
        greentic_llm::ProviderKind::Xai => "grok-2-latest",
        _ => provider.as_str(),
    }
    .to_string()
}

#[cfg(feature = "cli")]
fn prompt_llm_credential(
    provider: greentic_llm::ProviderKind,
    request: &prompt::LlmRequest,
) -> Result<greentic_llm::Credential, SorlaError> {
    let api_key = request
        .api_key
        .clone()
        .or_else(|| std::env::var("GREENTIC_LLM_API_KEY").ok())
        .or_else(|| provider_api_key_env(provider).and_then(|name| std::env::var(name).ok()))
        .or_else(|| (provider == greentic_llm::ProviderKind::Ollama).then(String::new))
        .ok_or_else(|| {
            let provider = provider.as_str();
            let env_name = provider_api_key_env_name(provider);
            format!(
                "{provider} prompt provider requires --llm-api-key, GREENTIC_LLM_API_KEY, or {env_name}"
            )
        })?;
    let base_url = request
        .endpoint
        .clone()
        .or_else(|| std::env::var("GREENTIC_LLM_BASE_URL").ok())
        .map(normalize_prompt_llm_base_url);
    Ok(greentic_llm::Credential {
        api_key,
        base_url,
        expires_at: None,
        api_version: None,
        aws_profile: None,
    })
}

#[cfg(feature = "cli")]
fn provider_api_key_env(provider: greentic_llm::ProviderKind) -> Option<&'static str> {
    match provider {
        greentic_llm::ProviderKind::Openai => Some("OPENAI_API_KEY"),
        greentic_llm::ProviderKind::Anthropic => Some("ANTHROPIC_API_KEY"),
        greentic_llm::ProviderKind::Deepseek => Some("DEEPSEEK_API_KEY"),
        greentic_llm::ProviderKind::Gemini => Some("GEMINI_API_KEY"),
        greentic_llm::ProviderKind::Cohere => Some("COHERE_API_KEY"),
        greentic_llm::ProviderKind::Ollama => None,
        greentic_llm::ProviderKind::Groq => Some("GROQ_API_KEY"),
        greentic_llm::ProviderKind::Perplexity => Some("PERPLEXITY_API_KEY"),
        greentic_llm::ProviderKind::Xai => Some("XAI_API_KEY"),
        _ => None,
    }
}

#[cfg(feature = "cli")]
fn provider_api_key_env_name(provider: &str) -> String {
    format!("{}_API_KEY", provider.to_ascii_uppercase())
}

#[cfg(feature = "cli")]
fn normalize_prompt_llm_base_url(endpoint: String) -> String {
    endpoint
        .trim_end_matches('/')
        .trim_end_matches("/chat/completions")
        .trim_end_matches("/responses")
        .to_string()
}

#[cfg(feature = "cli")]
fn prompt_llm_chat_messages(
    system_prompt: String,
    messages: Vec<prompt::LlmMessage>,
    response_format: Option<prompt::LlmResponseFormat>,
) -> Vec<greentic_llm::ChatMessage> {
    let mut chat_messages = vec![greentic_llm::ChatMessage {
        role: greentic_llm::MessageRole::System,
        content: prompt_llm_system_prompt(system_prompt, response_format),
        images: vec![],
        tool_calls: vec![],
        tool_call_id: None,
    }];
    chat_messages.extend(
        messages
            .into_iter()
            .map(|message| greentic_llm::ChatMessage {
                role: match message.role {
                    prompt::LlmRole::System => greentic_llm::MessageRole::System,
                    prompt::LlmRole::User => greentic_llm::MessageRole::User,
                    prompt::LlmRole::Assistant => greentic_llm::MessageRole::Assistant,
                },
                content: message.content,
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            }),
    );
    chat_messages
}

#[cfg(feature = "cli")]
fn prompt_llm_system_prompt(
    system_prompt: String,
    response_format: Option<prompt::LlmResponseFormat>,
) -> String {
    match response_format {
        Some(prompt::LlmResponseFormat::Json) => {
            format!("{system_prompt}\n\nReturn valid JSON only. Do not wrap it in markdown.")
        }
        Some(prompt::LlmResponseFormat::JsonSchema {
            name,
            schema,
            strict,
        }) => format!(
            "{system_prompt}\n\nReturn valid JSON only. Do not wrap it in markdown. The JSON must satisfy schema `{name}` with strict={strict}:\n{}",
            serde_json::to_string_pretty(&schema).unwrap_or_else(|_| schema.to_string())
        ),
        Some(prompt::LlmResponseFormat::Text) | None => system_prompt,
    }
}

fn read_stdin_line(eof_message: &str) -> Result<String, String> {
    let mut line = String::new();
    let bytes_read = io::stdin()
        .read_line(&mut line)
        .map_err(|err| format!("failed to read prompt input: {err}"))?;
    if bytes_read == 0 {
        return Err(eof_message.to_string());
    }
    Ok(line.trim_end().to_string())
}

fn read_stdin_to_prompt(eof_message: &str) -> Result<String, String> {
    let mut prompt = String::new();
    io::stdin()
        .read_to_string(&mut prompt)
        .map_err(|err| format!("failed to read prompt input: {err}"))?;
    let prompt = prompt.trim().to_string();
    if prompt.is_empty() {
        return Err(eof_message.to_string());
    }
    Ok(prompt)
}

fn read_prompt_file(
    path: &Path,
    catalog: &BTreeMap<String, String>,
    fallback: &BTreeMap<String, String>,
    empty_message: &str,
) -> Result<String, String> {
    let prompt = fs::read_to_string(path).map_err(|err| {
        render_catalog_template(
            catalog,
            fallback,
            "cli.prompt.errors.prompt_read",
            "failed to read prompt file {path}: {error}",
            &[
                ("path", path.display().to_string()),
                ("error", err.to_string()),
            ],
        )
    })?;
    let prompt = prompt.trim().to_string();
    if prompt.is_empty() {
        return Err(empty_message.to_string());
    }
    Ok(prompt)
}

fn write_json_file<T>(
    path: &Path,
    value: &T,
    catalog: &BTreeMap<String, String>,
    fallback: &BTreeMap<String, String>,
) -> Result<(), String>
where
    T: Serialize,
{
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            render_catalog_template(
                catalog,
                fallback,
                "cli.prompt.errors.create_dir",
                "failed to create directory {path}: {error}",
                &[
                    ("path", parent.display().to_string()),
                    ("error", err.to_string()),
                ],
            )
        })?;
    }
    let bytes = serde_json::to_vec_pretty(value).map_err(|err| {
        render_catalog_template(
            catalog,
            fallback,
            "cli.prompt.errors.serialize_json",
            "failed to serialize JSON: {error}",
            &[("error", err.to_string())],
        )
    })?;
    fs::write(path, bytes).map_err(|err| {
        render_catalog_template(
            catalog,
            fallback,
            "cli.prompt.errors.write_json",
            "failed to write JSON file {path}: {error}",
            &[
                ("path", path.display().to_string()),
                ("error", err.to_string()),
            ],
        )
    })
}

fn sorx_exposure_policy_schema_json() -> serde_json::Value {
    serde_json::json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": SORX_EXPOSURE_POLICY_SCHEMA,
        "title": "SORX exposure policy",
        "type": "object",
        "additionalProperties": false,
        "required": [
            "schema",
            "default_visibility",
            "promotion_requires",
            "allowed_route_prefixes",
            "forbidden_route_prefixes",
            "endpoints"
        ],
        "properties": {
            "schema": { "const": SORX_EXPOSURE_POLICY_SCHEMA },
            "default_visibility": {
                "type": "string",
                "enum": ["private", "internal", "public_candidate"]
            },
            "promotion_requires": {
                "type": "array",
                "items": { "type": "string", "minLength": 1 }
            },
            "allowed_route_prefixes": {
                "type": "array",
                "items": { "type": "string" }
            },
            "forbidden_route_prefixes": {
                "type": "array",
                "items": { "type": "string" }
            },
            "endpoints": {
                "type": "array",
                "items": { "$ref": "#/$defs/endpoint" }
            }
        },
        "$defs": {
            "endpoint": {
                "type": "object",
                "additionalProperties": false,
                "required": [
                    "endpoint_id",
                    "visibility",
                    "requires_approval",
                    "export_surfaces",
                    "route_prefixes"
                ],
                "properties": {
                    "endpoint_id": { "type": "string", "minLength": 1 },
                    "visibility": {
                        "type": "string",
                        "enum": ["private", "internal", "public_candidate"]
                    },
                    "requires_approval": { "type": "boolean" },
                    "risk": { "type": "string" },
                    "export_surfaces": {
                        "type": "array",
                        "items": {
                            "type": "string",
                            "enum": ["openapi", "arazzo", "mcp", "llms_txt"]
                        }
                    },
                    "route_prefixes": {
                        "type": "array",
                        "items": { "type": "string" }
                    }
                }
            }
        }
    })
}

fn sorx_compatibility_schema_json() -> serde_json::Value {
    serde_json::json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": SORX_COMPATIBILITY_SCHEMA,
        "title": "SORX compatibility manifest",
        "type": "object",
        "additionalProperties": false,
        "required": [
            "schema",
            "package",
            "api_compatibility",
            "state_compatibility",
            "provider_compatibility",
            "migration_compatibility"
        ],
        "properties": {
            "schema": { "const": SORX_COMPATIBILITY_SCHEMA },
            "package": {
                "type": "object",
                "additionalProperties": false,
                "required": ["name", "version"],
                "properties": {
                    "name": { "type": "string", "minLength": 1 },
                    "version": { "type": "string", "minLength": 1 },
                    "ir_hash": { "type": "string", "minLength": 1 }
                }
            },
            "api_compatibility": {
                "type": "string",
                "enum": ["additive", "backward_compatible", "breaking", "unknown"]
            },
            "state_compatibility": {
                "type": "string",
                "enum": ["isolated_required", "shared_allowed", "shared_requires_migration", "unknown"]
            },
            "provider_compatibility": {
                "type": "array",
                "items": { "$ref": "#/$defs/provider" }
            },
            "migration_compatibility": {
                "type": "array",
                "items": { "$ref": "#/$defs/migration" }
            }
        },
        "$defs": {
            "provider": {
                "type": "object",
                "additionalProperties": false,
                "required": [
                    "category",
                    "required_capabilities",
                    "contract_version_range",
                    "required"
                ],
                "properties": {
                    "category": { "type": "string", "minLength": 1 },
                    "required_capabilities": {
                        "type": "array",
                        "items": { "type": "string", "minLength": 1 }
                    },
                    "contract_version_range": { "type": "string", "minLength": 1 },
                    "required": { "type": "boolean" }
                }
            },
            "migration": {
                "type": "object",
                "additionalProperties": false,
                "required": ["name", "mode", "projection_updates", "backfill_count"],
                "properties": {
                    "name": { "type": "string", "minLength": 1 },
                    "mode": {
                        "type": "string",
                        "enum": ["additive", "backward_compatible", "breaking", "unknown"]
                    },
                    "projection_updates": {
                        "type": "array",
                        "items": { "type": "string", "minLength": 1 }
                    },
                    "backfill_count": { "type": "integer", "minimum": 0 },
                    "idempotence_key": { "type": "string", "minLength": 1 }
                }
            }
        }
    })
}

fn run_wizard(args: WizardArgs) -> Result<(), String> {
    let pack_out = args.pack_out;
    match (args.schema, args.answers) {
        (true, None) => {
            if pack_out.is_some() {
                return Err("`--pack-out` can only be used when applying answers or running the interactive wizard".to_string());
            }
            if args.diagnostics_out.is_some() {
                return Err(
                    "`--diagnostics-out` can only be used when applying answers".to_string()
                );
            }
            let schema = default_schema_for_locale(&selected_locale(args.locale.as_deref(), None));
            let rendered = serde_json::to_string_pretty(&schema).map_err(|err| err.to_string())?;
            println!("{rendered}");
            Ok(())
        }
        (false, Some(path)) => {
            let contents = fs::read_to_string(&path)
                .map_err(|err| format!("failed to read answers file {}: {err}", path.display()))?;
            let answers_value: serde_json::Value = serde_json::from_str(&contents)
                .map_err(|err| format!("failed to parse answers file {}: {err}", path.display()))?;
            if let Some(diagnostics_out) = &args.diagnostics_out {
                let diagnostics = diagnostics_for_answers_input(&answers_value)?;
                write_json_file(
                    diagnostics_out,
                    &diagnostics,
                    &BTreeMap::new(),
                    &BTreeMap::new(),
                )?;
            }
            let mut answers = answers_document_from_input(answers_value)?;
            if args.locale.is_some() {
                answers.locale = args.locale;
            }
            let summary = apply_answers_document(answers, pack_out)?;
            let rendered = serde_json::to_string_pretty(&summary).map_err(|err| err.to_string())?;
            println!("{rendered}");
            Ok(())
        }
        (true, Some(_)) => {
            Err("choose one wizard mode: use either `--schema` or `--answers <file>`".to_string())
        }
        (false, None) => {
            if args.diagnostics_out.is_some() {
                return Err(
                    "`--diagnostics-out` can only be used when applying answers".to_string()
                );
            }
            run_interactive_wizard(args.locale.as_deref(), pack_out)
        }
    }
}

#[cfg(feature = "cli")]
fn run_interactive_wizard(
    requested_locale: Option<&str>,
    pack_out: Option<PathBuf>,
) -> Result<(), String> {
    let locale = selected_locale(requested_locale, None);
    let mut provider = |question_id: &str, question: &serde_json::Value| {
        prompt_interactive_answer(question_id, question)
    };
    let summary = run_interactive_wizard_with_provider(&locale, &mut provider, pack_out)?;
    let rendered = serde_json::to_string_pretty(&summary).map_err(|err| err.to_string())?;
    println!("{rendered}");
    Ok(())
}

#[cfg(not(feature = "cli"))]
fn run_interactive_wizard(
    _requested_locale: Option<&str>,
    _pack_out: Option<PathBuf>,
) -> Result<(), String> {
    Err("interactive wizard requires the `cli` feature".to_string())
}

#[cfg(feature = "cli")]
fn run_interactive_wizard_with_provider(
    locale: &str,
    answer_provider: &mut AnswerProvider,
    pack_out: Option<PathBuf>,
) -> Result<ExecutionSummary, String> {
    let spec_json = serde_json::to_string_pretty(&build_interactive_qa_spec(locale))
        .map_err(|err| err.to_string())?;
    let mut driver = WizardDriver::new(WizardRunConfig {
        spec_json,
        initial_answers_json: None,
        frontend: WizardFrontend::JsonUi,
        i18n: I18nConfig {
            locale: Some(locale.to_string()),
            resolved: load_interactive_i18n(locale),
            debug: false,
        },
        verbose: false,
        env_id: String::new(),
    })
    .map_err(format_qa_error)?;

    loop {
        let ui_raw = driver.next_payload_json().map_err(format_qa_error)?;
        let ui: serde_json::Value = serde_json::from_str(&ui_raw).map_err(|err| err.to_string())?;
        if driver.is_complete() {
            break;
        }

        let question_id = ui
            .get("next_question_id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "wizard QA flow failed: missing next_question_id".to_string())?;
        let question = ui
            .get("questions")
            .and_then(serde_json::Value::as_array)
            .and_then(|questions| {
                questions.iter().find(|question| {
                    question.get("id").and_then(serde_json::Value::as_str) == Some(question_id)
                })
            })
            .ok_or_else(|| format!("wizard QA flow failed: missing question `{question_id}`"))?;

        let answer = answer_provider(question_id, question).map_err(format_qa_error)?;
        let patch = serde_json::json!({ question_id: answer }).to_string();
        let submit = driver.submit_patch_json(&patch).map_err(format_qa_error)?;
        if submit.status == "error" {
            let submit_value: serde_json::Value =
                serde_json::from_str(&submit.response_json).map_err(|err| err.to_string())?;
            if submit_value.get("next_question_id").is_none() {
                return Err(format!("wizard QA flow failed: {}", submit.response_json));
            }
        }
    }

    let result = driver.finish().map_err(format_qa_error)?;

    let answers = answers_document_from_qa_answers(result.answer_set.answers)?;
    apply_answers_document(answers, pack_out)
}

fn apply_answers_document(
    answers: AnswersDocument,
    pack_out: Option<PathBuf>,
) -> Result<ExecutionSummary, String> {
    let schema = default_schema();
    validate_answers_document(&answers, &schema)?;

    let output_dir = PathBuf::from(&answers.output_dir);
    let generated_dir = output_dir.join(".greentic-sorla").join("generated");
    let lock_path = generated_dir.join(LOCK_FILENAME);

    let resolved = match answers.flow.as_str() {
        "create" => {
            if lock_path.exists() {
                return Err(
                    "output directory already contains wizard state; use `flow: update` instead of `create`".to_string(),
                );
            }
            resolve_create_answers(&answers)
        }
        "update" => {
            let previous = read_lock_file(&lock_path)?;
            resolve_update_answers(&answers, previous)
        }
        _ => unreachable!("validated earlier"),
    }?;

    fs::create_dir_all(&generated_dir).map_err(|err| {
        format!(
            "failed to create generated directory {}: {err}",
            generated_dir.display()
        )
    })?;

    let package_path = output_dir.join("sorla.yaml");
    let previous_package_yaml = if resolved.flow == "update" && package_path.exists() {
        Some(fs::read_to_string(&package_path).map_err(|err| {
            format!(
                "failed to read existing package file {}: {err}",
                package_path.display()
            )
        })?)
    } else {
        None
    };
    let previous_generated_yaml = previous_package_yaml
        .as_deref()
        .and_then(extract_generated_block_yaml);
    let generated_yaml = render_package_yaml(&resolved);
    let preserved_user_content = write_generated_block(&package_path, &generated_yaml)?;

    let mut written_files = vec![relative_to_output(&output_dir, &package_path)];
    let change_history_path = if resolved.flow == "update" {
        if let Some(previous_yaml) = previous_generated_yaml.as_deref() {
            write_sorla_change_history(
                &output_dir,
                &package_path,
                "wizard-update",
                previous_yaml,
                &generated_yaml,
                None,
            )?
            .map(|path| {
                let relative = relative_to_output(&output_dir, &path);
                written_files.push(relative.clone());
                relative
            })
        } else {
            None
        }
    } else {
        None
    };
    let generated_package_path = generated_dir.join(GENERATED_PACKAGE_FILENAME);
    fs::write(&generated_package_path, generated_yaml.as_bytes()).map_err(|err| {
        format!(
            "failed to write generated file {}: {err}",
            generated_package_path.display()
        )
    })?;
    written_files.push(relative_to_output(&output_dir, &generated_package_path));

    write_lock_file(&lock_path, &resolved)?;
    written_files.push(relative_to_output(&output_dir, &lock_path));

    let manifest_json = serde_json::to_vec_pretty(&build_launcher_handoff_manifest(&resolved))
        .map_err(|err| err.to_string())?;
    let manifest_paths = write_generated_json_aliases(
        &generated_dir,
        &[LAUNCHER_HANDOFF_FILENAME, LEGACY_PACKAGE_MANIFEST_FILENAME],
        &manifest_json,
    )?;
    written_files.extend(
        manifest_paths
            .iter()
            .map(|path| relative_to_output(&output_dir, path)),
    );

    let provider_requirements_path = generated_dir.join("provider-requirements.json");
    let provider_requirements_json =
        serde_json::to_vec_pretty(&build_provider_handoff_manifest(&resolved))
            .map_err(|err| err.to_string())?;
    fs::write(&provider_requirements_path, provider_requirements_json).map_err(|err| {
        format!(
            "failed to write generated file {}: {err}",
            provider_requirements_path.display()
        )
    })?;
    written_files.push(relative_to_output(&output_dir, &provider_requirements_path));

    let locale_manifest_path = generated_dir.join("locale-manifest.json");
    let locale_manifest_json = serde_json::to_vec_pretty(&build_locale_handoff_manifest(&resolved))
        .map_err(|err| err.to_string())?;
    fs::write(&locale_manifest_path, locale_manifest_json).map_err(|err| {
        format!(
            "failed to write generated file {}: {err}",
            locale_manifest_path.display()
        )
    })?;
    written_files.push(relative_to_output(&output_dir, &locale_manifest_path));

    let artifact_paths = sync_generated_artifacts(&generated_dir, &resolved)?;
    written_files.extend(
        artifact_paths
            .into_iter()
            .map(|path| relative_to_output(&output_dir, &path)),
    );

    let pack_out =
        pack_out.or_else(|| Some(PathBuf::from(format!("{}.gtpack", resolved.package_name))));
    let pack_path = if let Some(pack_out) = pack_out {
        let validation_manifest_path =
            write_generated_sorx_validation_manifest(&generated_dir, &generated_yaml)?;
        written_files.push(relative_to_output(&output_dir, &validation_manifest_path));

        let pack_path = if pack_out.is_relative() {
            output_dir.join(pack_out)
        } else {
            pack_out
        };
        let build_result = build_sorla_gtpack(&SorlaGtpackOptions {
            input_path: generated_package_path.clone(),
            name: resolved.package_name.clone(),
            version: resolved.package_version.clone(),
            out_path: pack_path.clone(),
        });
        build_result?;
        written_files.push(relative_to_output(&output_dir, &pack_path));
        Some(relative_to_output(&output_dir, &pack_path))
    } else {
        None
    };

    written_files.sort();
    written_files.dedup();

    Ok(ExecutionSummary {
        mode: if resolved.flow == "create" {
            "create"
        } else {
            "update"
        },
        output_dir: resolved.output_dir.clone(),
        package_name: resolved.package_name.clone(),
        locale: resolved.locale.clone(),
        written_files,
        pack_path,
        change_history_path,
        preserved_user_content,
    })
}

impl From<ExecutionSummary> for ApplyAnswersOutput {
    fn from(summary: ExecutionSummary) -> Self {
        Self {
            mode: summary.mode.to_string(),
            output_dir: summary.output_dir,
            package_name: summary.package_name,
            locale: summary.locale,
            written_files: summary.written_files,
            pack_path: summary.pack_path,
            change_history_path: summary.change_history_path,
            preserved_user_content: summary.preserved_user_content,
        }
    }
}

fn write_generated_sorx_validation_manifest(
    generated_dir: &Path,
    generated_yaml: &str,
) -> Result<PathBuf, String> {
    let artifacts = build_handoff_artifacts_from_yaml(generated_yaml)?;
    let manifest = generate_sorx_validation_manifest_from_ir(
        &artifacts.ir,
        Some(&artifacts.canonical_hash),
        vec![
            START_SCHEMA_FILENAME.to_string(),
            RUNTIME_TEMPLATE_FILENAME.to_string(),
            PROVIDER_BINDINGS_TEMPLATE_FILENAME.to_string(),
        ],
    );
    manifest.validate_static().map_err(|err| err.to_string())?;

    let path = generated_dir
        .join("assets")
        .join("sorx")
        .join("tests")
        .join("test-manifest.json");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create directory {}: {err}", parent.display()))?;
    }
    let bytes = serde_json::to_vec_pretty(&manifest).map_err(|err| err.to_string())?;
    fs::write(&path, bytes)
        .map_err(|err| format!("failed to write generated file {}: {err}", path.display()))?;
    Ok(path)
}

fn validate_answers_document(
    answers: &AnswersDocument,
    schema: &WizardSchema,
) -> Result<(), String> {
    if answers.schema_version != schema.schema_version && answers.schema_version != "0.4" {
        return Err(format!(
            "schema_version mismatch: expected {} or 0.4, got {}",
            schema.schema_version, answers.schema_version
        ));
    }

    if answers.output_dir.trim().is_empty() {
        return Err("answers field `output_dir` is required".to_string());
    }

    let flow = match answers.flow.as_str() {
        "create" => SchemaFlow::Create,
        "update" => SchemaFlow::Update,
        other => {
            return Err(format!(
                "answers field `flow` must be `create` or `update`, got `{other}`"
            ));
        }
    };

    if !schema.supported_modes.contains(&flow) {
        return Err(format!("schema does not support flow `{}`", answers.flow));
    }

    if answers.flow == "create" {
        let package = answers.package.as_ref().ok_or_else(|| {
            "create flow requires the `package` section with at least `package.name` and `package.version`".to_string()
        })?;
        if package.name.as_deref().unwrap_or("").trim().is_empty() {
            return Err("create flow requires `package.name`".to_string());
        }
        if package.version.as_deref().unwrap_or("").trim().is_empty() {
            return Err("create flow requires `package.version`".to_string());
        }
    }

    validate_choice(
        answers
            .records
            .as_ref()
            .and_then(|records| records.default_source.as_deref()),
        &["native", "external", "hybrid"],
        "records.default_source",
    )?;
    validate_choice(
        answers
            .projections
            .as_ref()
            .and_then(|projections| projections.mode.as_deref()),
        &["current-state", "audit-trail"],
        "projections.mode",
    )?;
    validate_choice(
        answers
            .migrations
            .as_ref()
            .and_then(|migrations| migrations.compatibility.as_deref()),
        &["additive", "backward-compatible", "breaking"],
        "migrations.compatibility",
    )?;
    validate_choice(
        answers
            .providers
            .as_ref()
            .and_then(|providers| providers.storage_category.as_deref()),
        &["storage"],
        "providers.storage_category",
    )?;
    validate_choice(
        answers
            .providers
            .as_ref()
            .and_then(|providers| providers.external_ref_category.as_deref()),
        &["external-ref"],
        "providers.external_ref_category",
    )?;
    validate_choice(
        answers
            .agent_endpoints
            .as_ref()
            .and_then(|agent_endpoints| agent_endpoints.default_risk.as_deref()),
        &["low", "medium", "high"],
        "agent_endpoints.default_risk",
    )?;
    validate_choice(
        answers
            .agent_endpoints
            .as_ref()
            .and_then(|agent_endpoints| agent_endpoints.default_approval.as_deref()),
        &["none", "optional", "required", "policy-driven"],
        "agent_endpoints.default_approval",
    )?;
    if let Some(agent_endpoints) = &answers.agent_endpoints {
        for (index, endpoint) in agent_endpoints.items.iter().enumerate() {
            validate_choice(
                endpoint.risk.as_deref(),
                &["low", "medium", "high"],
                &format!("agent_endpoints.items[{index}].risk"),
            )?;
            validate_choice(
                endpoint.approval.as_deref(),
                &["none", "optional", "required", "policy-driven"],
                &format!("agent_endpoints.items[{index}].approval"),
            )?;
        }

        let enabled = agent_endpoints
            .enabled
            .unwrap_or(!agent_endpoints.items.is_empty());
        if enabled {
            let ids = normalize_text_list(agent_endpoints.ids.clone().unwrap_or_default());
            if ids.is_empty() && agent_endpoints.items.is_empty() {
                return Err(
                    "field `agent_endpoints.ids` or `agent_endpoints.items` requires at least one endpoint when agent endpoints are enabled"
                        .to_string(),
                );
            }

            let risk = agent_endpoints.default_risk.as_deref().unwrap_or("medium");
            let approval = agent_endpoints
                .default_approval
                .as_deref()
                .unwrap_or("policy-driven");
            if risk == "high" && !matches!(approval, "required" | "policy-driven") {
                return Err(
                    "field `agent_endpoints.default_approval` must be `required` or `policy-driven` when `agent_endpoints.default_risk` is `high`"
                        .to_string(),
                );
            }

            if let Some(exports) = &agent_endpoints.exports {
                for export in exports {
                    if !["openapi", "arazzo", "mcp", "llms_txt"].contains(&export.as_str()) {
                        return Err(format!(
                            "agent_endpoints.exports contains unsupported export `{export}`"
                        ));
                    }
                }
            }
        }
    }

    validate_rich_answers(answers)?;

    if let Some(output) = &answers.output
        && let Some(artifacts) = &output.artifacts
    {
        let allowed: BTreeSet<&str> = schema.artifact_references.iter().copied().collect();
        for artifact in artifacts {
            if !allowed.contains(artifact.as_str()) {
                return Err(format!(
                    "output.artifacts contains unsupported artifact `{artifact}`"
                ));
            }
        }
    }

    Ok(())
}

fn validate_choice(value: Option<&str>, allowed: &[&str], field: &str) -> Result<(), String> {
    if let Some(value) = value
        && !allowed.contains(&value)
    {
        return Err(format!(
            "field `{field}` must be one of {}, got `{value}`",
            allowed.join(", ")
        ));
    }
    Ok(())
}

fn validate_rich_answers(answers: &AnswersDocument) -> Result<(), String> {
    let mut role_ids = BTreeSet::new();
    for (role_index, role) in answers.roles.iter().enumerate() {
        validate_url_safe_id(&role.id, &format!("roles[{role_index}].id"))?;
        if !role_ids.insert(role.id.clone()) {
            return Err(format!(
                "roles[{role_index}].id duplicates role `{}`",
                role.id
            ));
        }
    }

    let policy_names = validate_named_answers(&answers.policies, "policies")?;

    let mut record_fields = BTreeMap::<String, BTreeSet<String>>::new();
    if let Some(records) = &answers.records {
        let mut record_names = BTreeSet::new();
        for (record_index, record) in records.items.iter().enumerate() {
            require_non_empty(&record.name, &format!("records.items[{record_index}].name"))?;
            validate_choice(
                record.source.as_deref(),
                &["native", "external", "hybrid"],
                &format!("records.items[{record_index}].source"),
            )?;
            if !record_names.insert(record.name.clone()) {
                return Err(format!(
                    "records.items[{record_index}].name duplicates record `{}`",
                    record.name
                ));
            }
            validate_record_access_answer(
                &record.access,
                &role_ids,
                &policy_names,
                &format!("records.items[{record_index}].access"),
            )?;

            let mut field_names = BTreeSet::new();
            for (field_index, field) in record.fields.iter().enumerate() {
                require_non_empty(
                    &field.name,
                    &format!("records.items[{record_index}].fields[{field_index}].name"),
                )?;
                require_non_empty(
                    &field.type_name,
                    &format!("records.items[{record_index}].fields[{field_index}].type"),
                )?;
                validate_choice(
                    field.authority.as_deref(),
                    &["local", "external"],
                    &format!("records.items[{record_index}].fields[{field_index}].authority"),
                )?;
                validate_enum_values(
                    &field.enum_values,
                    &format!("records.items[{record_index}].fields[{field_index}].enum_values"),
                )?;
                validate_field_rules_answer(
                    &field.type_name,
                    &field.rules,
                    &format!("records.items[{record_index}].fields[{field_index}].rules"),
                )?;
                if !field_names.insert(field.name.clone()) {
                    return Err(format!(
                        "records.items[{record_index}].fields[{field_index}].name duplicates field `{}`",
                        field.name
                    ));
                }
            }
            record_fields.insert(record.name.clone(), field_names);
        }

        for (record_index, record) in records.items.iter().enumerate() {
            for (field_index, field) in record.fields.iter().enumerate() {
                if let Some(reference) = &field.references {
                    let Some(target_fields) = record_fields.get(&reference.record) else {
                        return Err(format!(
                            "records.items[{record_index}].fields[{field_index}].references.record points to unknown record `{}`",
                            reference.record
                        ));
                    };
                    if !target_fields.contains(&reference.field) {
                        return Err(format!(
                            "records.items[{record_index}].fields[{field_index}].references.field points to unknown field `{}` on record `{}`",
                            reference.field, reference.record
                        ));
                    }
                }
            }
        }
    }

    validate_ontology_answers(answers.ontology.as_ref(), &record_fields)?;
    validate_semantic_alias_answers(answers.semantic_aliases.as_ref(), answers.ontology.as_ref())?;
    validate_entity_linking_answers(
        answers.entity_linking.as_ref(),
        answers.ontology.as_ref(),
        &record_fields,
    )?;
    validate_retrieval_binding_answers(
        answers.retrieval_bindings.as_ref(),
        answers.ontology.as_ref(),
    )?;

    let action_names = validate_named_answers(&answers.actions, "actions")?;
    let approval_names = validate_named_answers(&answers.approvals, "approvals")?;

    let mut event_names = BTreeSet::new();
    if let Some(events) = &answers.events {
        for (event_index, event) in events.items.iter().enumerate() {
            require_non_empty(&event.name, &format!("events.items[{event_index}].name"))?;
            require_non_empty(
                &event.record,
                &format!("events.items[{event_index}].record"),
            )?;
            validate_choice(
                event.kind.as_deref(),
                &["domain", "integration"],
                &format!("events.items[{event_index}].kind"),
            )?;
            if !record_fields.is_empty() && !record_fields.contains_key(&event.record) {
                return Err(format!(
                    "events.items[{event_index}].record points to unknown record `{}`",
                    event.record
                ));
            }
            if !event_names.insert(event.name.clone()) {
                return Err(format!(
                    "events.items[{event_index}].name duplicates event `{}`",
                    event.name
                ));
            }
            for (field_index, field) in event.emits.iter().enumerate() {
                require_non_empty(
                    &field.name,
                    &format!("events.items[{event_index}].emits[{field_index}].name"),
                )?;
                require_non_empty(
                    &field.type_name,
                    &format!("events.items[{event_index}].emits[{field_index}].type"),
                )?;
            }
        }
    }

    let mut projection_names = BTreeSet::new();
    if let Some(projections) = &answers.projections {
        for (projection_index, projection) in projections.items.iter().enumerate() {
            require_non_empty(
                &projection.name,
                &format!("projections.items[{projection_index}].name"),
            )?;
            validate_choice(
                projection.mode.as_deref(),
                &["current-state", "audit-trail"],
                &format!("projections.items[{projection_index}].mode"),
            )?;
            if !record_fields.is_empty() && !record_fields.contains_key(&projection.record) {
                return Err(format!(
                    "projections.items[{projection_index}].record points to unknown record `{}`",
                    projection.record
                ));
            }
            if !projection.source_event.trim().is_empty()
                && !event_names.is_empty()
                && !event_names.contains(&projection.source_event)
            {
                return Err(format!(
                    "projections.items[{projection_index}].source_event points to unknown event `{}`",
                    projection.source_event
                ));
            }
            if !projection_names.insert(projection.name.clone()) {
                return Err(format!(
                    "projections.items[{projection_index}].name duplicates projection `{}`",
                    projection.name
                ));
            }
        }
    }

    validate_metric_answers(
        answers.metrics.as_ref(),
        &record_fields,
        &event_names,
        &projection_names,
    )?;

    for (requirement_index, requirement) in answers.provider_requirements.iter().enumerate() {
        validate_provider_requirement_answer(
            requirement,
            &format!("provider_requirements[{requirement_index}]"),
        )?;
    }

    if let Some(migrations) = &answers.migrations {
        let mut migration_names = BTreeSet::new();
        for (migration_index, migration) in migrations.items.iter().enumerate() {
            require_non_empty(
                &migration.name,
                &format!("migrations.items[{migration_index}].name"),
            )?;
            validate_choice(
                migration.compatibility.as_deref(),
                &["additive", "backward-compatible", "breaking"],
                &format!("migrations.items[{migration_index}].compatibility"),
            )?;
            if !migration_names.insert(migration.name.clone()) {
                return Err(format!(
                    "migrations.items[{migration_index}].name duplicates migration `{}`",
                    migration.name
                ));
            }
        }
    }

    if let Some(agent_endpoints) = &answers.agent_endpoints {
        let mut endpoint_ids = BTreeSet::new();
        for (endpoint_index, endpoint) in agent_endpoints.items.iter().enumerate() {
            require_non_empty(
                &endpoint.id,
                &format!("agent_endpoints.items[{endpoint_index}].id"),
            )?;
            require_non_empty(
                &endpoint.title,
                &format!("agent_endpoints.items[{endpoint_index}].title"),
            )?;
            require_non_empty(
                &endpoint.intent,
                &format!("agent_endpoints.items[{endpoint_index}].intent"),
            )?;
            if !endpoint_ids.insert(endpoint.id.clone()) {
                return Err(format!(
                    "agent_endpoints.items[{endpoint_index}].id duplicates endpoint `{}`",
                    endpoint.id
                ));
            }
            validate_endpoint_fields(
                &endpoint.inputs,
                &format!("agent_endpoints.items[{endpoint_index}].inputs"),
            )?;
            validate_endpoint_fields(
                &endpoint.outputs,
                &format!("agent_endpoints.items[{endpoint_index}].outputs"),
            )?;
            for (requirement_index, requirement) in
                endpoint.provider_requirements.iter().enumerate()
            {
                validate_provider_requirement_answer(
                    requirement,
                    &format!(
                        "agent_endpoints.items[{endpoint_index}].provider_requirements[{requirement_index}]"
                    ),
                )?;
            }
            if let Some(emits) = &endpoint.emits {
                require_non_empty(
                    &emits.event,
                    &format!("agent_endpoints.items[{endpoint_index}].emits.event"),
                )?;
                require_non_empty(
                    &emits.stream,
                    &format!("agent_endpoints.items[{endpoint_index}].emits.stream"),
                )?;
                if !event_names.is_empty() && !event_names.contains(&emits.event) {
                    return Err(format!(
                        "agent_endpoints.items[{endpoint_index}].emits.event points to unknown event `{}`",
                        emits.event
                    ));
                }
            }
            validate_declared_references(
                &endpoint.backing.actions,
                &action_names,
                &format!("agent_endpoints.items[{endpoint_index}].backing.actions"),
            )?;
            validate_declared_references(
                &endpoint.backing.events,
                &event_names,
                &format!("agent_endpoints.items[{endpoint_index}].backing.events"),
            )?;
            validate_declared_references(
                &endpoint.backing.policies,
                &policy_names,
                &format!("agent_endpoints.items[{endpoint_index}].backing.policies"),
            )?;
            validate_declared_references(
                &endpoint.backing.approvals,
                &approval_names,
                &format!("agent_endpoints.items[{endpoint_index}].backing.approvals"),
            )?;
            validate_endpoint_authorization_answer(
                &endpoint.authorization,
                &role_ids,
                &policy_names,
                &format!("agent_endpoints.items[{endpoint_index}].authorization"),
            )?;
        }
    }

    Ok(())
}

fn validate_record_access_answer(
    access: &RecordAccessAnswer,
    role_ids: &BTreeSet<String>,
    policy_names: &BTreeSet<String>,
    path: &str,
) -> Result<(), String> {
    validate_access_rule_answer(
        access.read.as_ref(),
        role_ids,
        policy_names,
        &format!("{path}.read"),
    )?;
    validate_access_rule_answer(
        access.create.as_ref(),
        role_ids,
        policy_names,
        &format!("{path}.create"),
    )?;
    validate_access_rule_answer(
        access.update.as_ref(),
        role_ids,
        policy_names,
        &format!("{path}.update"),
    )?;
    validate_access_rule_answer(
        access.delete.as_ref(),
        role_ids,
        policy_names,
        &format!("{path}.delete"),
    )?;
    Ok(())
}

fn validate_access_rule_answer(
    rule: Option<&AccessRuleAnswer>,
    role_ids: &BTreeSet<String>,
    policy_names: &BTreeSet<String>,
    path: &str,
) -> Result<(), String> {
    let Some(rule) = rule else {
        return Ok(());
    };
    validate_declared_references(&rule.roles, role_ids, &format!("{path}.roles"))?;
    validate_declared_references(&rule.policies, policy_names, &format!("{path}.policies"))?;
    Ok(())
}

fn validate_endpoint_authorization_answer(
    authorization: &EndpointAuthorizationAnswer,
    role_ids: &BTreeSet<String>,
    policy_names: &BTreeSet<String>,
    path: &str,
) -> Result<(), String> {
    if let Some(roles) = &authorization.roles {
        validate_declared_references(&roles.any_of, role_ids, &format!("{path}.roles.any_of"))?;
        validate_declared_references(&roles.all_of, role_ids, &format!("{path}.roles.all_of"))?;
    }
    validate_declared_references(
        &authorization.policies,
        policy_names,
        &format!("{path}.policies"),
    )?;
    Ok(())
}

fn validate_ontology_answers(
    ontology: Option<&OntologyAnswers>,
    record_fields: &BTreeMap<String, BTreeSet<String>>,
) -> Result<(), String> {
    let Some(ontology) = ontology else {
        return Ok(());
    };

    let schema = ontology
        .schema
        .as_deref()
        .unwrap_or("greentic.sorla.ontology.v1");
    if schema != "greentic.sorla.ontology.v1" {
        return Err(format!(
            "ontology.schema must be `greentic.sorla.ontology.v1`, got `{schema}`"
        ));
    }

    let mut concept_ids = BTreeSet::new();
    for (concept_index, concept) in ontology.concepts.iter().enumerate() {
        let path = format!("ontology.concepts[{concept_index}]");
        validate_url_safe_id(&concept.id, &format!("{path}.id"))?;
        validate_choice(
            Some(concept.kind.as_str()),
            &["abstract", "entity"],
            &format!("{path}.kind"),
        )?;
        if !concept_ids.insert(concept.id.clone()) {
            return Err(format!("{path}.id duplicates concept `{}`", concept.id));
        }
        for (extends_index, parent) in concept.extends.iter().enumerate() {
            validate_url_safe_id(parent, &format!("{path}.extends[{extends_index}]"))?;
        }
        if let Some(backing) = &concept.backed_by {
            validate_ontology_backing_answer(backing, record_fields, &format!("{path}.backed_by"))?;
        }
        for (hook_index, hook) in concept.policy_hooks.iter().enumerate() {
            require_non_empty(
                &hook.policy,
                &format!("{path}.policy_hooks[{hook_index}].policy"),
            )?;
        }
        for (requirement_index, requirement) in concept.provider_requirements.iter().enumerate() {
            validate_provider_requirement_answer(
                requirement,
                &format!("{path}.provider_requirements[{requirement_index}]"),
            )?;
        }
    }

    for (concept_index, concept) in ontology.concepts.iter().enumerate() {
        let path = format!("ontology.concepts[{concept_index}]");
        for (extends_index, parent) in concept.extends.iter().enumerate() {
            if !concept_ids.contains(parent) {
                return Err(format!(
                    "{path}.extends[{extends_index}] points to unknown concept `{parent}`"
                ));
            }
        }
    }
    validate_ontology_answer_cycles(ontology)?;

    let mut relationship_ids = BTreeSet::new();
    for (relationship_index, relationship) in ontology.relationships.iter().enumerate() {
        let path = format!("ontology.relationships[{relationship_index}]");
        validate_url_safe_id(&relationship.id, &format!("{path}.id"))?;
        if !relationship_ids.insert(relationship.id.clone()) {
            return Err(format!(
                "{path}.id duplicates relationship `{}`",
                relationship.id
            ));
        }
        if !concept_ids.contains(&relationship.from) {
            return Err(format!(
                "{path}.from points to unknown concept `{}`",
                relationship.from
            ));
        }
        if !concept_ids.contains(&relationship.to) {
            return Err(format!(
                "{path}.to points to unknown concept `{}`",
                relationship.to
            ));
        }
        if let Some(cardinality) = &relationship.cardinality {
            validate_choice(
                Some(cardinality.from.as_str()),
                &["one", "many"],
                &format!("{path}.cardinality.from"),
            )?;
            validate_choice(
                Some(cardinality.to.as_str()),
                &["one", "many"],
                &format!("{path}.cardinality.to"),
            )?;
        }
        if let Some(backing) = &relationship.backed_by {
            validate_ontology_backing_answer(backing, record_fields, &format!("{path}.backed_by"))?;
        }
        for (hook_index, hook) in relationship.policy_hooks.iter().enumerate() {
            require_non_empty(
                &hook.policy,
                &format!("{path}.policy_hooks[{hook_index}].policy"),
            )?;
        }
        for (requirement_index, requirement) in
            relationship.provider_requirements.iter().enumerate()
        {
            validate_provider_requirement_answer(
                requirement,
                &format!("{path}.provider_requirements[{requirement_index}]"),
            )?;
        }
    }

    let mut constraint_ids = BTreeSet::new();
    for (constraint_index, constraint) in ontology.constraints.iter().enumerate() {
        let path = format!("ontology.constraints[{constraint_index}]");
        validate_url_safe_id(&constraint.id, &format!("{path}.id"))?;
        if !constraint_ids.insert(constraint.id.clone()) {
            return Err(format!(
                "{path}.id duplicates constraint `{}`",
                constraint.id
            ));
        }
        if !concept_ids.contains(&constraint.applies_to.concept) {
            return Err(format!(
                "{path}.applies_to.concept points to unknown concept `{}`",
                constraint.applies_to.concept
            ));
        }
        if let Some(policy) = &constraint.requires_policy {
            require_non_empty(policy, &format!("{path}.requires_policy"))?;
        }
    }

    Ok(())
}

fn validate_ontology_backing_answer(
    backing: &OntologyBackingAnswer,
    record_fields: &BTreeMap<String, BTreeSet<String>>,
    path: &str,
) -> Result<(), String> {
    require_non_empty(&backing.record, &format!("{path}.record"))?;
    let Some(fields) = record_fields.get(&backing.record) else {
        return Err(format!(
            "{path}.record points to unknown record `{}`",
            backing.record
        ));
    };
    if let Some(from_field) = &backing.from_field {
        require_non_empty(from_field, &format!("{path}.from_field"))?;
        if !fields.contains(from_field) {
            return Err(format!(
                "{path}.from_field points to unknown field `{from_field}` on record `{}`",
                backing.record
            ));
        }
    }
    if let Some(to_field) = &backing.to_field {
        require_non_empty(to_field, &format!("{path}.to_field"))?;
        if !fields.contains(to_field) {
            return Err(format!(
                "{path}.to_field points to unknown field `{to_field}` on record `{}`",
                backing.record
            ));
        }
    }
    Ok(())
}

fn validate_metric_answers(
    metrics: Option<&MetricAnswers>,
    record_fields: &BTreeMap<String, BTreeSet<String>>,
    event_names: &BTreeSet<String>,
    projection_names: &BTreeSet<String>,
) -> Result<(), String> {
    let Some(metrics) = metrics else {
        return Ok(());
    };
    if !metrics.enabled.unwrap_or(!metrics.items.is_empty()) {
        return Ok(());
    }
    let mut metric_names = BTreeSet::new();
    let mut dependencies = BTreeMap::<String, Vec<String>>::new();
    for (index, metric) in metrics.items.iter().enumerate() {
        let path = format!("metrics.items[{index}]");
        validate_url_safe_id(&metric.name, &format!("{path}.name"))?;
        if !metric_names.insert(metric.name.clone()) {
            return Err(format!("{path}.name duplicates metric `{}`", metric.name));
        }
        let is_formula = metric
            .formula
            .as_ref()
            .is_some_and(|value| !value.trim().is_empty());
        if is_formula {
            if metric.depends_on.is_empty() {
                return Err(format!("{path}.depends_on is required for formula metrics"));
            }
            dependencies.insert(metric.name.clone(), metric.depends_on.clone());
        } else {
            let source = metric
                .source
                .as_ref()
                .ok_or_else(|| format!("{path}.source is required for aggregate metrics"))?;
            validate_choice(
                Some(source.kind.as_str()),
                &["record", "event", "projection"],
                &format!("{path}.source.kind"),
            )?;
            match source.kind.as_str() {
                "record"
                    if !record_fields.is_empty() && !record_fields.contains_key(&source.name) =>
                {
                    return Err(format!(
                        "{path}.source.name points to unknown record `{}`",
                        source.name
                    ));
                }
                "event" if !event_names.is_empty() && !event_names.contains(&source.name) => {
                    return Err(format!(
                        "{path}.source.name points to unknown event `{}`",
                        source.name
                    ));
                }
                "projection"
                    if !projection_names.is_empty() && !projection_names.contains(&source.name) =>
                {
                    return Err(format!(
                        "{path}.source.name points to unknown projection `{}`",
                        source.name
                    ));
                }
                _ => {}
            }
            let measure = metric
                .measure
                .as_ref()
                .ok_or_else(|| format!("{path}.measure is required for aggregate metrics"))?;
            validate_choice(
                Some(measure.aggregate.as_str()),
                &[
                    "count",
                    "sum",
                    "avg",
                    "average",
                    "min",
                    "max",
                    "distinct_count",
                    "count_distinct",
                ],
                &format!("{path}.measure.aggregate"),
            )?;
            if measure.aggregate != "count"
                && measure.field.as_deref().unwrap_or("").trim().is_empty()
            {
                return Err(format!(
                    "{path}.measure.field is required for `{}` metrics",
                    measure.aggregate
                ));
            }
            if source.kind == "record"
                && let Some(field) = &measure.field
                && let Some(fields) = record_fields.get(&source.name)
                && !fields.contains(field)
            {
                return Err(format!(
                    "{path}.measure.field points to unknown field `{field}` on record `{}`",
                    source.name
                ));
            }
            if source.kind == "record"
                && let Some(fields) = record_fields.get(&source.name)
            {
                for dimension in &metric.dimensions {
                    if !fields.contains(dimension) {
                        return Err(format!(
                            "{path}.dimensions contains unknown field `{dimension}` on record `{}`",
                            source.name
                        ));
                    }
                }
            }
        }
        for (filter_index, filter) in metric.filters.iter().enumerate() {
            let filter_path = format!("{path}.filters[{filter_index}]");
            require_non_empty(&filter.field, &format!("{filter_path}.field"))?;
            validate_choice(
                Some(filter.operator.as_str()),
                &[
                    "equals",
                    "not_equals",
                    "in",
                    "not_in",
                    "gt",
                    "gte",
                    "lt",
                    "lte",
                    "exists",
                    "not_exists",
                ],
                &format!("{filter_path}.operator"),
            )?;
        }
        if let Some(time) = &metric.time {
            require_non_empty(&time.field, &format!("{path}.time.field"))?;
            validate_choice(
                Some(time.grain.as_str()),
                &["hour", "day", "week", "month", "quarter", "year"],
                &format!("{path}.time.grain"),
            )?;
        }
        if let Some(window) = &metric.window {
            validate_choice(
                Some(window.mode.as_str()),
                &["rolling"],
                &format!("{path}.window.mode"),
            )?;
            if window.size == 0 {
                return Err(format!("{path}.window.size must be greater than 0"));
            }
            validate_choice(
                Some(window.unit.as_str()),
                &["hours", "days", "weeks", "months", "quarters", "years"],
                &format!("{path}.window.unit"),
            )?;
        }
        if let Some(target) = &metric.target {
            validate_choice(
                Some(target.operator.as_str()),
                &[">", ">=", "<", "<=", "==", "!="],
                &format!("{path}.target.operator"),
            )?;
        }
    }
    for (metric, depends_on) in &dependencies {
        for dependency in depends_on {
            if !metric_names.contains(dependency) {
                return Err(format!(
                    "metrics.items `{metric}` depends_on unknown metric `{dependency}`"
                ));
            }
        }
    }
    if let Some(cycle) = metric_dependency_cycles(&dependencies).into_iter().next() {
        return Err(cycle);
    }
    Ok(())
}

fn validate_semantic_alias_answers(
    aliases: Option<&SemanticAliasesAnswer>,
    ontology: Option<&OntologyAnswers>,
) -> Result<(), String> {
    let Some(aliases) = aliases else {
        return Ok(());
    };
    let ontology =
        ontology.ok_or_else(|| "semantic_aliases require `ontology` answers".to_string())?;
    let concept_ids = ontology
        .concepts
        .iter()
        .map(|concept| concept.id.clone())
        .collect::<BTreeSet<_>>();
    let relationship_ids = ontology
        .relationships
        .iter()
        .map(|relationship| relationship.id.clone())
        .collect::<BTreeSet<_>>();
    validate_alias_answer_map(
        &aliases.concepts,
        &concept_ids,
        "semantic_aliases.concepts",
        "concept",
    )?;
    validate_alias_answer_map(
        &aliases.relationships,
        &relationship_ids,
        "semantic_aliases.relationships",
        "relationship",
    )
}

fn validate_alias_answer_map(
    aliases: &BTreeMap<String, Vec<String>>,
    known_targets: &BTreeSet<String>,
    path: &str,
    target_kind: &str,
) -> Result<(), String> {
    let mut normalized_targets = BTreeMap::new();
    for (target, values) in aliases {
        if !known_targets.contains(target) {
            return Err(format!(
                "{path}.{target} points to unknown {target_kind} `{target}`"
            ));
        }
        for (alias_index, alias) in values.iter().enumerate() {
            require_non_empty(alias, &format!("{path}.{target}[{alias_index}]"))?;
            let normalized = normalize_semantic_alias(alias);
            if let Some(existing) = normalized_targets.insert(normalized, target.clone())
                && existing != *target
            {
                return Err(format!(
                    "{path}.{target}[{alias_index}] collides with alias target `{existing}`"
                ));
            }
        }
    }
    Ok(())
}

fn validate_entity_linking_answers(
    entity_linking: Option<&EntityLinkingAnswer>,
    ontology: Option<&OntologyAnswers>,
    record_fields: &BTreeMap<String, BTreeSet<String>>,
) -> Result<(), String> {
    let Some(entity_linking) = entity_linking else {
        return Ok(());
    };
    let ontology =
        ontology.ok_or_else(|| "entity_linking requires `ontology` answers".to_string())?;
    let concepts = ontology
        .concepts
        .iter()
        .map(|concept| (concept.id.as_str(), concept))
        .collect::<BTreeMap<_, _>>();
    let mut strategy_ids = BTreeSet::new();
    for (strategy_index, strategy) in entity_linking.strategies.iter().enumerate() {
        let path = format!("entity_linking.strategies[{strategy_index}]");
        validate_url_safe_id(&strategy.id, &format!("{path}.id"))?;
        if !strategy_ids.insert(strategy.id.clone()) {
            return Err(format!("{path}.id duplicates strategy `{}`", strategy.id));
        }
        let confidence = strategy
            .confidence
            .as_f64()
            .ok_or_else(|| format!("{path}.confidence must be a number"))?;
        if !(0.0..=1.0).contains(&confidence) {
            return Err(format!("{path}.confidence must be between 0.0 and 1.0"));
        }
        require_non_empty(
            &strategy.match_fields.source_field,
            &format!("{path}.match.source_field"),
        )?;
        require_non_empty(
            &strategy.match_fields.target_field,
            &format!("{path}.match.target_field"),
        )?;
        let concept = concepts.get(strategy.applies_to.as_str()).ok_or_else(|| {
            format!(
                "{path}.applies_to points to unknown concept `{}`",
                strategy.applies_to
            )
        })?;
        if let Some(backing) = &concept.backed_by {
            let fields = record_fields.get(&backing.record).ok_or_else(|| {
                format!(
                    "{path}.applies_to concept `{}` points to unknown backing record `{}`",
                    concept.id, backing.record
                )
            })?;
            if !fields.contains(&strategy.match_fields.target_field) {
                return Err(format!(
                    "{path}.match.target_field points to unknown field `{}` on record `{}`",
                    strategy.match_fields.target_field, backing.record
                ));
            }
        } else {
            let Some(source_type) = &strategy.source_type else {
                return Err(format!(
                    "{path}.source_type is required for unbacked concept `{}`",
                    concept.id
                ));
            };
            require_non_empty(source_type, &format!("{path}.source_type"))?;
            if source_type == "record" {
                return Err(format!(
                    "{path}.source_type must be non-record for unbacked concept `{}`",
                    concept.id
                ));
            }
        }
    }
    Ok(())
}

fn normalize_semantic_alias(alias: &str) -> String {
    alias
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn validate_retrieval_binding_answers(
    retrieval_bindings: Option<&RetrievalBindingsAnswer>,
    ontology: Option<&OntologyAnswers>,
) -> Result<(), String> {
    let Some(retrieval_bindings) = retrieval_bindings else {
        return Ok(());
    };
    let ontology =
        ontology.ok_or_else(|| "retrieval_bindings require `ontology` answers".to_string())?;
    let schema = retrieval_bindings
        .schema
        .as_deref()
        .unwrap_or("greentic.sorla.retrieval-bindings.v1");
    if schema != "greentic.sorla.retrieval-bindings.v1" {
        return Err(format!(
            "retrieval_bindings.schema must be `greentic.sorla.retrieval-bindings.v1`, got `{schema}`"
        ));
    }

    let concept_ids = ontology
        .concepts
        .iter()
        .map(|concept| concept.id.clone())
        .collect::<BTreeSet<_>>();
    let relationship_ids = ontology
        .relationships
        .iter()
        .map(|relationship| relationship.id.clone())
        .collect::<BTreeSet<_>>();

    let mut provider_ids = BTreeSet::new();
    for (provider_index, provider) in retrieval_bindings.providers.iter().enumerate() {
        let path = format!("retrieval_bindings.providers[{provider_index}]");
        validate_url_safe_id(&provider.id, &format!("{path}.id"))?;
        if !provider_ids.insert(provider.id.clone()) {
            return Err(format!("{path}.id duplicates provider `{}`", provider.id));
        }
        require_non_empty(&provider.category, &format!("{path}.category"))?;
        for (capability_index, capability) in provider.required_capabilities.iter().enumerate() {
            require_non_empty(
                capability,
                &format!("{path}.required_capabilities[{capability_index}]"),
            )?;
        }
    }

    let mut scope_ids = BTreeSet::new();
    for (scope_index, scope) in retrieval_bindings.scopes.iter().enumerate() {
        let path = format!("retrieval_bindings.scopes[{scope_index}]");
        validate_url_safe_id(&scope.id, &format!("{path}.id"))?;
        if !scope_ids.insert(scope.id.clone()) {
            return Err(format!("{path}.id duplicates scope `{}`", scope.id));
        }
        if !provider_ids.contains(&scope.provider) {
            return Err(format!(
                "{path}.provider points to unknown provider `{}`",
                scope.provider
            ));
        }
        match (&scope.applies_to.concept, &scope.applies_to.relationship) {
            (Some(concept), None) if concept_ids.contains(concept) => {}
            (None, Some(relationship)) if relationship_ids.contains(relationship) => {}
            (Some(concept), None) => {
                return Err(format!(
                    "{path}.applies_to.concept points to unknown concept `{concept}`"
                ));
            }
            (None, Some(relationship)) => {
                return Err(format!(
                    "{path}.applies_to.relationship points to unknown relationship `{relationship}`"
                ));
            }
            (Some(_), Some(_)) | (None, None) => {
                return Err(format!(
                    "{path}.applies_to must declare exactly one of concept or relationship"
                ));
            }
        }
        validate_choice(
            scope.permission.as_deref(),
            &["inherit", "public-metadata-only", "requires-policy"],
            &format!("{path}.permission"),
        )?;
        if let Some(filters) = &scope.filters
            && let Some(entity_scope) = &filters.entity_scope
        {
            for (rule_index, rule) in entity_scope.include_related.iter().enumerate() {
                let rule_path =
                    format!("{path}.filters.entity_scope.include_related[{rule_index}]");
                if !relationship_ids.contains(&rule.relationship) {
                    return Err(format!(
                        "{rule_path}.relationship points to unknown relationship `{}`",
                        rule.relationship
                    ));
                }
                validate_choice(
                    Some(rule.direction.as_str()),
                    &["incoming", "outgoing", "both"],
                    &format!("{rule_path}.direction"),
                )?;
                if rule.max_depth > 5 {
                    return Err(format!("{rule_path}.max_depth must be between 0 and 5"));
                }
            }
        }
    }

    Ok(())
}

fn validate_ontology_answer_cycles(ontology: &OntologyAnswers) -> Result<(), String> {
    let parents = ontology
        .concepts
        .iter()
        .map(|concept| (concept.id.as_str(), concept.extends.as_slice()))
        .collect::<BTreeMap<_, _>>();
    for concept in parents.keys() {
        visit_ontology_answer_parent(
            concept,
            &parents,
            &mut BTreeSet::new(),
            &mut BTreeSet::new(),
        )?;
    }
    Ok(())
}

fn visit_ontology_answer_parent<'a>(
    concept: &'a str,
    parents: &BTreeMap<&'a str, &'a [String]>,
    visiting: &mut BTreeSet<&'a str>,
    visited: &mut BTreeSet<&'a str>,
) -> Result<(), String> {
    if visited.contains(concept) {
        return Ok(());
    }
    if !visiting.insert(concept) {
        return Err(format!(
            "ontology.concepts contains inheritance cycle including `{concept}`"
        ));
    }
    if let Some(parent_ids) = parents.get(concept) {
        for parent in *parent_ids {
            visit_ontology_answer_parent(parent, parents, visiting, visited)?;
        }
    }
    visiting.remove(concept);
    visited.insert(concept);
    Ok(())
}

fn validate_url_safe_id(value: &str, path: &str) -> Result<(), String> {
    require_non_empty(value, path)?;
    if !value
        .chars()
        .all(|char| char.is_ascii_alphanumeric() || matches!(char, '_' | '-'))
    {
        return Err(format!("field `{path}` must be URL-safe"));
    }
    Ok(())
}

fn require_non_empty(value: &str, path: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!("field `{path}` is required"));
    }
    Ok(())
}

fn validate_named_answers(items: &[NamedAnswer], path: &str) -> Result<BTreeSet<String>, String> {
    let mut names = BTreeSet::new();
    for (index, item) in items.iter().enumerate() {
        require_non_empty(&item.name, &format!("{path}[{index}].name"))?;
        if !names.insert(item.name.clone()) {
            return Err(format!("{path}[{index}].name duplicates `{}`", item.name));
        }
    }
    Ok(names)
}

fn validate_endpoint_fields(fields: &[FieldAnswer], path: &str) -> Result<(), String> {
    let mut names = BTreeSet::new();
    for (index, field) in fields.iter().enumerate() {
        require_non_empty(&field.name, &format!("{path}[{index}].name"))?;
        require_non_empty(&field.type_name, &format!("{path}[{index}].type"))?;
        validate_enum_values(&field.enum_values, &format!("{path}[{index}].enum_values"))?;
        validate_field_rules_answer(
            &field.type_name,
            &field.rules,
            &format!("{path}[{index}].rules"),
        )?;
        if !names.insert(field.name.clone()) {
            return Err(format!(
                "{path}[{index}].name duplicates field `{}`",
                field.name
            ));
        }
    }
    Ok(())
}

fn validate_field_rules_answer(
    type_name: &str,
    rules: &SorlaFieldValidationRulesView,
    path: &str,
) -> Result<(), String> {
    if rules.is_empty() {
        return Ok(());
    }
    if let (Some(min), Some(max)) = (&rules.min, &rules.max)
        && let (Some(min), Some(max)) = (min.as_f64(), max.as_f64())
        && min > max
    {
        return Err(format!("{path}: min must be less than or equal to max"));
    }
    if let (Some(min_length), Some(max_length)) = (rules.min_length, rules.max_length)
        && min_length > max_length
    {
        return Err(format!(
            "{path}: min_length must be less than or equal to max_length"
        ));
    }
    if let (Some(precision), Some(scale)) = (rules.precision, rules.scale)
        && scale > precision
    {
        return Err(format!(
            "{path}: scale must be less than or equal to precision"
        ));
    }

    if (rules.min_length.is_some() || rules.max_length.is_some() || rules.pattern.is_some())
        && !matches!(type_name, "string" | "uuid" | "email" | "url" | "enum")
    {
        return Err(format!(
            "{path}: min_length, max_length, and pattern rules require a string-like field type"
        ));
    }
    if (rules.precision.is_some() || rules.scale.is_some()) && type_name != "decimal" {
        return Err(format!(
            "{path}: precision and scale rules require a decimal field type"
        ));
    }
    if (rules.before.is_some() || rules.after.is_some())
        && !matches!(type_name, "date" | "time" | "datetime" | "timestamp")
    {
        return Err(format!(
            "{path}: before and after rules require date, time, datetime, or timestamp field type"
        ));
    }
    Ok(())
}

fn validate_enum_values(values: &[String], path: &str) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for (index, value) in values.iter().enumerate() {
        require_non_empty(value, &format!("{path}[{index}]"))?;
        if !seen.insert(value.clone()) {
            return Err(format!("{path}[{index}] duplicates enum value `{value}`"));
        }
    }
    Ok(())
}

fn validate_provider_requirement_answer(
    requirement: &ProviderRequirementAnswer,
    path: &str,
) -> Result<(), String> {
    require_non_empty(&requirement.category, &format!("{path}.category"))?;
    let mut capabilities = BTreeSet::new();
    for (index, capability) in requirement.capabilities.iter().enumerate() {
        require_non_empty(capability, &format!("{path}.capabilities[{index}]"))?;
        if !capabilities.insert(capability.clone()) {
            return Err(format!(
                "{path}.capabilities[{index}] duplicates capability `{capability}`"
            ));
        }
    }
    Ok(())
}

fn validate_declared_references(
    references: &[String],
    declared: &BTreeSet<String>,
    path: &str,
) -> Result<(), String> {
    if declared.is_empty() {
        return Ok(());
    }
    for (index, reference) in references.iter().enumerate() {
        if !declared.contains(reference) {
            return Err(format!(
                "{path}[{index}] points to undeclared item `{reference}`"
            ));
        }
    }
    Ok(())
}

fn normalize_text_list(values: Vec<String>) -> Vec<String> {
    let mut normalized = values
        .into_iter()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    normalized.sort();
    normalized.dedup();
    normalized
}

fn normalize_external_ref_system(
    default_source: &str,
    value: Option<String>,
    fallback: Option<String>,
) -> Option<String> {
    value
        .or(fallback)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .or_else(|| {
            if matches!(default_source, "external" | "hybrid") {
                Some("external-system".to_string())
            } else {
                None
            }
        })
}

fn normalize_record_items_for_source(
    default_source: &str,
    records: Vec<RecordItemAnswer>,
) -> Vec<RecordItemAnswer> {
    records
        .into_iter()
        .map(|mut record| {
            let source = record.source.as_deref().unwrap_or(default_source);
            if source == "hybrid" {
                normalize_hybrid_record_fields(&mut record.fields);
            }
            apply_lifecycle_field_defaults(&mut record);
            record
        })
        .collect()
}

fn apply_lifecycle_field_defaults(record: &mut RecordItemAnswer) {
    let Some(default_status) = lifecycle_status_default(&record.name) else {
        return;
    };
    if let Some(status) = record
        .fields
        .iter_mut()
        .find(|field| field.name == "status")
        && status.default.is_null()
    {
        status.default = serde_json::Value::String(default_status.to_string());
    }
}

fn lifecycle_status_default(record_name: &str) -> Option<&'static str> {
    match normalize_identifier(record_name).as_str() {
        "tenancy" | "lease" => Some("active"),
        "maintenancerequest" | "maintenance_request" => Some("open"),
        "payment" | "rentpayment" | "rent_payment" => Some("settled"),
        _ => None,
    }
}

fn normalize_identifier(value: &str) -> String {
    value
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn normalize_hybrid_record_fields(fields: &mut Vec<FieldAnswer>) {
    for (index, field) in fields.iter_mut().enumerate() {
        if field.authority.is_none() {
            let authority = if field.name == "id"
                || field.name.ends_with("_id")
                || field.name.contains("external")
                || index == 0
            {
                "external"
            } else {
                "local"
            };
            field.authority = Some(authority.to_string());
        }
    }

    let has_external = fields
        .iter()
        .any(|field| field.authority.as_deref() == Some("external"));
    if !has_external {
        fields.push(synthetic_authority_field(
            fields,
            "external_record_id",
            "external",
        ));
    }

    let has_local = fields
        .iter()
        .any(|field| field.authority.as_deref() == Some("local"));
    if !has_local {
        fields.push(synthetic_authority_field(fields, "local_state", "local"));
    }
}

fn synthetic_authority_field(
    existing_fields: &[FieldAnswer],
    preferred_name: &str,
    authority: &str,
) -> FieldAnswer {
    let existing_names = existing_fields
        .iter()
        .map(|field| field.name.as_str())
        .collect::<BTreeSet<_>>();
    let mut name = preferred_name.to_string();
    let mut suffix = 2;
    while existing_names.contains(name.as_str()) {
        name = format!("{preferred_name}_{suffix}");
        suffix += 1;
    }
    FieldAnswer {
        name,
        i18n_key: None,
        type_name: "string".to_string(),
        required: Some(false),
        optional: Some(true),
        sensitive: Some(false),
        enum_values: Vec::new(),
        default: serde_json::Value::Null,
        rules: SorlaFieldValidationRulesView::default(),
        references: None,
        authority: Some(authority.to_string()),
        description: Some(format!(
            "Generated {authority} authority marker for hybrid record validation."
        )),
    }
}

fn normalize_events_and_projections(
    mut events: Vec<EventItemAnswer>,
    mut projections: Vec<ProjectionItemAnswer>,
) -> (Vec<EventItemAnswer>, Vec<ProjectionItemAnswer>) {
    for projection in &mut projections {
        if !projection.source_event.trim().is_empty() {
            projection.source_event = projection.source_event.trim().to_string();
            continue;
        }

        if let Some(event) = events
            .iter()
            .find(|event| event.record == projection.record)
        {
            projection.source_event = event.name.clone();
            continue;
        }
        if let Some(event) = events.first() {
            projection.source_event = event.name.clone();
            continue;
        }

        let event_name = unique_event_name(&events, &format!("{}_changed", projection.record));
        events.push(EventItemAnswer {
            name: event_name.clone(),
            i18n_key: None,
            record: projection.record.clone(),
            kind: Some("fact".to_string()),
            emits: Vec::new(),
        });
        projection.source_event = event_name;
    }

    (events, projections)
}

fn unique_event_name(existing_events: &[EventItemAnswer], preferred_name: &str) -> String {
    let existing_names = existing_events
        .iter()
        .map(|event| event.name.as_str())
        .collect::<BTreeSet<_>>();
    let mut name = preferred_name.to_string();
    let mut suffix = 2;
    while existing_names.contains(name.as_str()) {
        name = format!("{preferred_name}_{suffix}");
        suffix += 1;
    }
    name
}

fn resolve_create_answers(answers: &AnswersDocument) -> Result<ResolvedAnswers, String> {
    let package = answers.package.as_ref().ok_or_else(|| {
        "create flow requires the `package` section with at least `package.name` and `package.version`".to_string()
    })?;
    let default_source = answers
        .records
        .as_ref()
        .and_then(|records| records.default_source.clone())
        .unwrap_or_else(|| "native".to_string());
    let external_ref_system = normalize_external_ref_system(
        &default_source,
        answers
            .records
            .as_ref()
            .and_then(|records| records.external_ref_system.clone()),
        None,
    );

    let mut artifacts = normalize_artifacts(
        answers
            .output
            .as_ref()
            .and_then(|output| output.artifacts.clone())
            .unwrap_or_else(default_artifacts),
    )?;

    let include_agent_tools = answers
        .output
        .as_ref()
        .and_then(|output| output.include_agent_tools)
        .unwrap_or(true);
    if include_agent_tools {
        if !artifacts
            .iter()
            .any(|artifact| artifact == "agent-tools.json")
        {
            artifacts.push("agent-tools.json".to_string());
        }
    } else {
        artifacts.retain(|artifact| artifact != "agent-tools.json");
    }
    artifacts.sort();
    artifacts.dedup();
    let mut agent_endpoint_values =
        resolve_agent_endpoint_answers(answers.agent_endpoints.as_ref());
    if agent_endpoint_values.items.is_empty()
        && !answers.actions.is_empty()
        && answers
            .agent_endpoints
            .as_ref()
            .and_then(|a| a.infer_from_actions)
            != Some(false)
    {
        agent_endpoint_values.enabled = true;
        agent_endpoint_values.ids = Vec::new();
        let record_items = answers
            .records
            .as_ref()
            .map(|records| records.items.as_slice())
            .unwrap_or(&[]);
        agent_endpoint_values.items = action_endpoints_from_answers(&answers.actions, record_items);
        if agent_endpoint_values.exports.is_empty() {
            agent_endpoint_values.exports = default_agent_endpoint_exports();
        }
        if agent_endpoint_values.provider_category.is_none() {
            agent_endpoint_values.provider_category = Some(
                answers
                    .providers
                    .as_ref()
                    .and_then(|providers| providers.storage_category.clone())
                    .unwrap_or_else(|| "storage".to_string()),
            );
        }
    }
    for endpoint in &mut agent_endpoint_values.items {
        endpoint
            .inputs
            .sort_by_key(|input| !input.required.unwrap_or(false));
    }
    let resolved_record_items = normalize_record_items_for_source(
        &default_source,
        answers
            .records
            .as_ref()
            .map(|records| records.items.clone())
            .unwrap_or_default(),
    );
    let record_hierarchy = if answers.record_hierarchy.is_empty() {
        infer_record_hierarchy_answers(&resolved_record_items)
    } else {
        answers.record_hierarchy.clone()
    };
    apply_lifecycle_endpoint_defaults(&mut agent_endpoint_values.items, &resolved_record_items);
    let (resolved_event_items, resolved_projection_items) = normalize_events_and_projections(
        answers
            .events
            .as_ref()
            .map(|events| events.items.clone())
            .unwrap_or_default(),
        answers
            .projections
            .as_ref()
            .map(|projections| projections.items.clone())
            .unwrap_or_default(),
    );

    let resolved = ResolvedAnswers {
        schema_version: answers.schema_version.clone(),
        flow: "create".to_string(),
        output_dir: answers.output_dir.clone(),
        locale: selected_locale(answers.locale.as_deref(), None),
        package_name: package.name.clone().unwrap(),
        package_version: package.version.clone().unwrap(),
        package_i18n_key: package.i18n_key.clone(),
        storage_category: answers
            .providers
            .as_ref()
            .and_then(|providers| providers.storage_category.clone())
            .unwrap_or_else(|| "storage".to_string()),
        external_ref_category: if matches!(default_source.as_str(), "external" | "hybrid") {
            Some(
                answers
                    .providers
                    .as_ref()
                    .and_then(|providers| providers.external_ref_category.clone())
                    .unwrap_or_else(|| "external-ref".to_string()),
            )
        } else {
            None
        },
        provider_hints: answers
            .providers
            .as_ref()
            .and_then(|providers| providers.hints.clone())
            .unwrap_or_default(),
        default_source,
        external_ref_system,
        roles: answers.roles.clone(),
        record_items: resolved_record_items,
        record_hierarchy,
        ontology: answers.ontology.clone(),
        semantic_aliases: answers.semantic_aliases.clone(),
        entity_linking: answers.entity_linking.clone(),
        retrieval_bindings: answers.retrieval_bindings.clone(),
        actions: answers.actions.clone(),
        event_items: resolved_event_items,
        projection_items: resolved_projection_items,
        operational_indexes: answers.operational_indexes.clone(),
        metric_items: answers
            .metrics
            .as_ref()
            .filter(|metrics| metrics.enabled.unwrap_or(!metrics.items.is_empty()))
            .map(|metrics| metrics.items.clone())
            .unwrap_or_default(),
        provider_requirements: answers.provider_requirements.clone(),
        policies: answers.policies.clone(),
        approvals: answers.approvals.clone(),
        migration_items: answers
            .migrations
            .as_ref()
            .map(|migrations| migrations.items.clone())
            .unwrap_or_default(),
        events_enabled: answers
            .events
            .as_ref()
            .and_then(|events| events.enabled)
            .unwrap_or(true),
        projection_mode: answers
            .projections
            .as_ref()
            .and_then(|projections| projections.mode.clone())
            .unwrap_or_else(|| "current-state".to_string()),
        compatibility_mode: answers
            .migrations
            .as_ref()
            .and_then(|migrations| migrations.compatibility.clone())
            .unwrap_or_else(|| "additive".to_string()),
        agent_endpoints_enabled: agent_endpoint_values.enabled,
        agent_endpoint_ids: agent_endpoint_values.ids,
        agent_endpoint_default_risk: agent_endpoint_values.default_risk,
        agent_endpoint_default_approval: agent_endpoint_values.default_approval,
        agent_endpoint_exports: agent_endpoint_values.exports,
        agent_endpoint_provider_category: agent_endpoint_values.provider_category,
        agent_endpoint_items: agent_endpoint_values.items,
        include_agent_tools,
        artifacts,
    };

    Ok(resolved)
}

fn resolve_update_answers(
    answers: &AnswersDocument,
    previous: ResolvedAnswers,
) -> Result<ResolvedAnswers, String> {
    if let Some(package) = &answers.package
        && let Some(name) = &package.name
        && name != &previous.package_name
    {
        return Err(format!(
            "update flow cannot change `package.name` from `{}` to `{}`",
            previous.package_name, name
        ));
    }

    let default_source = answers
        .records
        .as_ref()
        .and_then(|records| records.default_source.clone())
        .unwrap_or_else(|| previous.default_source.clone());
    let external_ref_system = normalize_external_ref_system(
        &default_source,
        answers
            .records
            .as_ref()
            .and_then(|records| records.external_ref_system.clone()),
        previous.external_ref_system.clone(),
    );

    let include_agent_tools = answers
        .output
        .as_ref()
        .and_then(|output| output.include_agent_tools)
        .unwrap_or(previous.include_agent_tools);

    let mut artifacts = normalize_artifacts(
        answers
            .output
            .as_ref()
            .and_then(|output| output.artifacts.clone())
            .unwrap_or_else(|| previous.artifacts.clone()),
    )?;
    if include_agent_tools {
        if !artifacts
            .iter()
            .any(|artifact| artifact == "agent-tools.json")
        {
            artifacts.push("agent-tools.json".to_string());
        }
    } else {
        artifacts.retain(|artifact| artifact != "agent-tools.json");
    }
    artifacts.sort();
    artifacts.dedup();
    let resolved_actions = if answers.actions.is_empty() {
        previous.actions.clone()
    } else {
        answers.actions.clone()
    };
    let mut agent_endpoint_values =
        resolve_agent_endpoint_update_answers(answers.agent_endpoints.as_ref(), &previous);
    if agent_endpoint_values.items.is_empty()
        && !resolved_actions.is_empty()
        && answers
            .agent_endpoints
            .as_ref()
            .and_then(|a| a.infer_from_actions)
            != Some(false)
    {
        agent_endpoint_values.enabled = true;
        agent_endpoint_values.ids = Vec::new();
        let record_items = answers
            .records
            .as_ref()
            .filter(|records| !records.items.is_empty())
            .map(|records| records.items.as_slice())
            .unwrap_or(previous.record_items.as_slice());
        agent_endpoint_values.items =
            action_endpoints_from_answers(&resolved_actions, record_items);
        if agent_endpoint_values.exports.is_empty() {
            agent_endpoint_values.exports = default_agent_endpoint_exports();
        }
        if agent_endpoint_values.provider_category.is_none() {
            agent_endpoint_values.provider_category = Some(
                answers
                    .providers
                    .as_ref()
                    .and_then(|providers| providers.storage_category.clone())
                    .unwrap_or_else(|| previous.storage_category.clone()),
            );
        }
    }
    for endpoint in &mut agent_endpoint_values.items {
        endpoint
            .inputs
            .sort_by_key(|input| !input.required.unwrap_or(false));
    }
    let resolved_record_items = normalize_record_items_for_source(
        &default_source,
        answers
            .records
            .as_ref()
            .and_then(|records| {
                if records.items.is_empty() {
                    None
                } else {
                    Some(records.items.clone())
                }
            })
            .unwrap_or_else(|| previous.record_items.clone()),
    );
    let record_hierarchy = if answers.record_hierarchy.is_empty() {
        infer_record_hierarchy_answers(&resolved_record_items)
    } else {
        answers.record_hierarchy.clone()
    };
    apply_lifecycle_endpoint_defaults(&mut agent_endpoint_values.items, &resolved_record_items);
    let event_items = answers
        .events
        .as_ref()
        .and_then(|events| {
            if events.items.is_empty() {
                None
            } else {
                Some(events.items.clone())
            }
        })
        .unwrap_or_else(|| previous.event_items.clone());
    let projection_items = answers
        .projections
        .as_ref()
        .and_then(|projections| {
            if projections.items.is_empty() {
                None
            } else {
                Some(projections.items.clone())
            }
        })
        .unwrap_or_else(|| previous.projection_items.clone());
    let (resolved_event_items, resolved_projection_items) =
        normalize_events_and_projections(event_items, projection_items);

    Ok(ResolvedAnswers {
        schema_version: answers.schema_version.clone(),
        flow: "update".to_string(),
        output_dir: previous.output_dir,
        locale: selected_locale(answers.locale.as_deref(), Some(previous.locale.as_str())),
        package_name: previous.package_name,
        package_version: answers
            .package
            .as_ref()
            .and_then(|package| package.version.clone())
            .unwrap_or(previous.package_version),
        package_i18n_key: answers
            .package
            .as_ref()
            .and_then(|package| package.i18n_key.clone())
            .or(previous.package_i18n_key),
        storage_category: answers
            .providers
            .as_ref()
            .and_then(|providers| providers.storage_category.clone())
            .unwrap_or(previous.storage_category),
        external_ref_category: if matches!(default_source.as_str(), "external" | "hybrid") {
            Some(
                answers
                    .providers
                    .as_ref()
                    .and_then(|providers| providers.external_ref_category.clone())
                    .or(previous.external_ref_category)
                    .unwrap_or_else(|| "external-ref".to_string()),
            )
        } else {
            None
        },
        provider_hints: answers
            .providers
            .as_ref()
            .and_then(|providers| providers.hints.clone())
            .unwrap_or(previous.provider_hints),
        default_source,
        external_ref_system,
        roles: if answers.roles.is_empty() {
            previous.roles
        } else {
            answers.roles.clone()
        },
        record_items: resolved_record_items,
        record_hierarchy,
        ontology: answers.ontology.clone().or(previous.ontology),
        semantic_aliases: answers
            .semantic_aliases
            .clone()
            .or(previous.semantic_aliases),
        entity_linking: answers.entity_linking.clone().or(previous.entity_linking),
        retrieval_bindings: answers
            .retrieval_bindings
            .clone()
            .or(previous.retrieval_bindings),
        actions: resolved_actions,
        event_items: resolved_event_items,
        projection_items: resolved_projection_items,
        operational_indexes: answers
            .operational_indexes
            .clone()
            .or(previous.operational_indexes),
        metric_items: answers
            .metrics
            .as_ref()
            .and_then(|metrics| {
                if !metrics.enabled.unwrap_or(!metrics.items.is_empty()) {
                    Some(Vec::new())
                } else if metrics.items.is_empty() {
                    None
                } else {
                    Some(metrics.items.clone())
                }
            })
            .unwrap_or(previous.metric_items),
        provider_requirements: if answers.provider_requirements.is_empty() {
            previous.provider_requirements
        } else {
            answers.provider_requirements.clone()
        },
        policies: if answers.policies.is_empty() {
            previous.policies
        } else {
            answers.policies.clone()
        },
        approvals: if answers.approvals.is_empty() {
            previous.approvals
        } else {
            answers.approvals.clone()
        },
        migration_items: answers
            .migrations
            .as_ref()
            .and_then(|migrations| {
                if migrations.items.is_empty() {
                    None
                } else {
                    Some(migrations.items.clone())
                }
            })
            .unwrap_or(previous.migration_items),
        events_enabled: answers
            .events
            .as_ref()
            .and_then(|events| events.enabled)
            .unwrap_or(previous.events_enabled),
        projection_mode: answers
            .projections
            .as_ref()
            .and_then(|projections| projections.mode.clone())
            .unwrap_or(previous.projection_mode),
        compatibility_mode: answers
            .migrations
            .as_ref()
            .and_then(|migrations| migrations.compatibility.clone())
            .unwrap_or(previous.compatibility_mode),
        agent_endpoints_enabled: agent_endpoint_values.enabled,
        agent_endpoint_ids: agent_endpoint_values.ids,
        agent_endpoint_default_risk: agent_endpoint_values.default_risk,
        agent_endpoint_default_approval: agent_endpoint_values.default_approval,
        agent_endpoint_exports: agent_endpoint_values.exports,
        agent_endpoint_provider_category: agent_endpoint_values.provider_category,
        agent_endpoint_items: agent_endpoint_values.items,
        include_agent_tools,
        artifacts,
    })
}

fn apply_lifecycle_endpoint_defaults(
    endpoints: &mut [AgentEndpointItemAnswer],
    records: &[RecordItemAnswer],
) {
    for endpoint in endpoints {
        let Some(record_name) = endpoint_execution_record(endpoint) else {
            continue;
        };
        let Some(default_status) = record_status_default(records, record_name)
            .or_else(|| lifecycle_status_default(record_name))
        else {
            continue;
        };
        let Some(emits) = endpoint.emits.as_mut() else {
            continue;
        };
        let serde_json::Value::Object(payload) = &mut emits.payload else {
            continue;
        };
        payload
            .entry("status".to_string())
            .or_insert_with(|| serde_json::Value::String(default_status.to_string()));
    }
}

fn endpoint_execution_record(endpoint: &AgentEndpointItemAnswer) -> Option<&str> {
    endpoint
        .execution
        .as_ref()
        .filter(|execution| {
            execution.get("kind").and_then(serde_json::Value::as_str) == Some("record-create")
        })
        .and_then(|execution| execution.get("record"))
        .and_then(serde_json::Value::as_str)
}

fn record_status_default<'a>(
    records: &'a [RecordItemAnswer],
    record_name: &str,
) -> Option<&'a str> {
    records
        .iter()
        .find(|record| record.name == record_name)
        .and_then(|record| record.fields.iter().find(|field| field.name == "status"))
        .and_then(|field| field.default.as_str())
}

struct ResolvedAgentEndpointAnswers {
    enabled: bool,
    ids: Vec<String>,
    default_risk: String,
    default_approval: String,
    exports: Vec<String>,
    provider_category: Option<String>,
    items: Vec<AgentEndpointItemAnswer>,
}

fn resolve_agent_endpoint_answers(
    answers: Option<&AgentEndpointAnswers>,
) -> ResolvedAgentEndpointAnswers {
    let enabled = answers
        .and_then(|answers| answers.enabled)
        .unwrap_or_else(|| answers.is_some_and(|answers| !answers.items.is_empty()));
    let ids = if enabled {
        normalize_text_list(
            answers
                .and_then(|answers| answers.ids.clone())
                .unwrap_or_default(),
        )
    } else {
        Vec::new()
    };
    let exports = if enabled {
        normalize_text_list(
            answers
                .and_then(|answers| answers.exports.clone())
                .unwrap_or_else(default_agent_endpoint_exports),
        )
    } else {
        Vec::new()
    };

    ResolvedAgentEndpointAnswers {
        enabled,
        ids,
        default_risk: answers
            .and_then(|answers| answers.default_risk.clone())
            .unwrap_or_else(|| "medium".to_string()),
        default_approval: answers
            .and_then(|answers| answers.default_approval.clone())
            .unwrap_or_else(|| "policy-driven".to_string()),
        exports,
        provider_category: answers
            .and_then(|answers| answers.provider_category.clone())
            .map(|value| value.trim().to_string())
            .filter(|value| enabled && !value.is_empty()),
        items: if enabled {
            answers
                .map(|answers| answers.items.clone())
                .unwrap_or_default()
        } else {
            Vec::new()
        },
    }
}

fn action_endpoints_from_answers(
    actions: &[NamedAnswer],
    records: &[RecordItemAnswer],
) -> Vec<AgentEndpointItemAnswer> {
    actions
        .iter()
        .map(|action| {
            let title = title_from_identifier(&action.name);
            let inferred_inputs;
            let source_inputs = if action.input_fields.is_empty() {
                inferred_inputs = infer_action_endpoint_inputs(action, records);
                &inferred_inputs
            } else {
                &action.input_fields
            };
            let inputs = source_inputs
                .iter()
                .cloned()
                .map(normalize_endpoint_input_field)
                .collect();
            AgentEndpointItemAnswer {
                id: action.name.clone(),
                i18n_key: None,
                title: title.clone(),
                intent: action
                    .description
                    .clone()
                    .unwrap_or_else(|| format!("Run the {title} business action.")),
                description: action.description.clone(),
                inputs,
                outputs: action.output_fields.clone(),
                side_effects: vec![format!("action.{}", action.name)],
                emits: None,
                risk: action.risk.clone(),
                approval: None,
                provider_requirements: Vec::new(),
                backing: AgentEndpointBackingAnswer {
                    actions: vec![action.name.clone()],
                    events: Vec::new(),
                    flows: Vec::new(),
                    policies: Vec::new(),
                    approvals: Vec::new(),
                },
                authorization: EndpointAuthorizationAnswer::default(),
                agent_visibility: Some(AgentVisibilityAnswer {
                    openapi: Some(true),
                    arazzo: Some(true),
                    mcp: Some(true),
                    llms_txt: Some(true),
                }),
                examples: Vec::new(),
                execution: None,
            }
        })
        .collect()
}

fn normalize_endpoint_input_field(mut field: FieldAnswer) -> FieldAnswer {
    if field.required.is_none() {
        field.required = Some(!field.optional.unwrap_or(false));
    }
    field.references = None;
    field.authority = None;
    field.default = serde_json::Value::Null;
    field.rules = SorlaFieldValidationRulesView::default();
    field
}

fn infer_action_endpoint_inputs(
    action: &NamedAnswer,
    records: &[RecordItemAnswer],
) -> Vec<FieldAnswer> {
    if action.name.starts_with("bulk_") || action.name.starts_with("bulk_import_") {
        return vec![FieldAnswer {
            name: "items".to_string(),
            type_name: "array".to_string(),
            required: Some(true),
            ..FieldAnswer::default()
        }];
    }

    let Some(record) = infer_action_record(action, records) else {
        return Vec::new();
    };

    if action.name.starts_with("delete_")
        || action.name.starts_with("remove_")
        || action.name.starts_with("revoke_")
        || action.name.starts_with("close_")
    {
        return vec![required_string_field("id")];
    }

    if action.name.starts_with("update_") || action.name.contains("_update_") {
        let mut fields = vec![required_string_field("id")];
        fields.extend(record.fields.iter().cloned().map(|mut field| {
            field.required = Some(false);
            field.optional = Some(true);
            field
        }));
        return dedup_fields(fields);
    }

    if is_create_action(&action.name) {
        // The store mints the record id and its lifecycle timestamps, so a
        // caller cannot supply them; every other field keeps its own flag.
        return record
            .fields
            .iter()
            .cloned()
            .map(|mut field| {
                let required = !is_system_managed_field(&field) && field.required.unwrap_or(true);
                field.required = Some(required);
                field.optional = Some(!required);
                field
            })
            .collect();
    }

    if is_read_action(&action.name) {
        // A lookup filters on what it is given; requiring every record field
        // makes it uncallable. Only a `*_by_id` read needs the id.
        let by_id = action.name.contains("_by_id");
        return record
            .fields
            .iter()
            .cloned()
            .map(|mut field| {
                let required = by_id && field.name == "id";
                field.required = Some(required);
                field.optional = Some(!required);
                field
            })
            .collect();
    }

    record
        .fields
        .iter()
        .cloned()
        .map(|mut field| {
            field.required = Some(true);
            field.optional = Some(false);
            field
        })
        .collect()
}

fn is_create_action(name: &str) -> bool {
    name.starts_with("create_") || name.starts_with("add_")
}

fn is_read_action(name: &str) -> bool {
    ["get_", "list_", "find_", "search_", "show_"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
        || name.contains("_by_id")
}

/// A field the store fills in on create: the record id and its `*_at`
/// lifecycle timestamps.
fn is_system_managed_field(field: &FieldAnswer) -> bool {
    field.name == "id"
        || (field.name.ends_with("_at")
            && matches!(
                field.type_name.as_str(),
                "datetime" | "timestamp" | "date" | "time"
            ))
}

fn required_string_field(name: &str) -> FieldAnswer {
    FieldAnswer {
        name: name.to_string(),
        type_name: "string".to_string(),
        required: Some(true),
        ..FieldAnswer::default()
    }
}

fn dedup_fields(fields: Vec<FieldAnswer>) -> Vec<FieldAnswer> {
    let mut seen = std::collections::BTreeSet::new();
    fields
        .into_iter()
        .filter(|field| seen.insert(field.name.clone()))
        .collect()
}

fn infer_action_record<'a>(
    action: &NamedAnswer,
    records: &'a [RecordItemAnswer],
) -> Option<&'a RecordItemAnswer> {
    let action_tokens = identifier_tokens(&action.name);
    if let Some(record) = infer_link_action_record(&action.name, records) {
        return Some(record);
    }

    let preferred_suffixes = [
        "create_", "update_", "delete_", "remove_", "revoke_", "grant_", "show_",
    ];
    for prefix in preferred_suffixes {
        if let Some(record_name) = action.name.strip_prefix(prefix)
            && let Some(record) = records.iter().find(|record| record.name == record_name)
        {
            return Some(record);
        }
    }

    records
        .iter()
        .filter_map(|record| {
            let mut score = 0usize;
            let record_tokens = identifier_tokens(&record.name);
            if record.name == action.name {
                score += 20;
            }
            if action.name.contains(&record.name) {
                score += 12;
            }
            score += record_tokens
                .iter()
                .filter(|token| action_tokens.contains(*token))
                .count()
                * 3;
            for field in &record.fields {
                let field_tokens = identifier_tokens(&field.name);
                score += field_tokens
                    .iter()
                    .filter(|token| action_tokens.contains(*token))
                    .count();
                if let Some(reference) = &field.references {
                    score += identifier_tokens(&reference.record)
                        .iter()
                        .filter(|token| action_tokens.contains(*token))
                        .count()
                        * 2;
                }
            }
            (score > 0).then_some((score, record))
        })
        .max_by_key(|(score, record)| (*score, record.fields.len()))
        .map(|(_, record)| record)
}

fn infer_link_action_record<'a>(
    action_name: &str,
    records: &'a [RecordItemAnswer],
) -> Option<&'a RecordItemAnswer> {
    let link_tail = action_name.strip_prefix("link_")?;
    let (left, right) = link_tail.split_once("_to_")?;
    let targets = [left, right];
    records
        .iter()
        .filter_map(|record| {
            let matched_targets = targets
                .iter()
                .filter(|target| {
                    record.fields.iter().any(|field| {
                        field.name.contains(*target)
                            || field
                                .references
                                .as_ref()
                                .is_some_and(|reference| reference.record.contains(*target))
                    })
                })
                .count();
            (matched_targets == targets.len()).then_some((record.fields.len(), record))
        })
        .min_by_key(|(field_count, record)| (*field_count, record.name.len()))
        .map(|(_, record)| record)
}

fn identifier_tokens(value: &str) -> std::collections::BTreeSet<String> {
    value
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(|token| token.to_ascii_lowercase())
        .collect()
}

fn resolve_agent_endpoint_update_answers(
    answers: Option<&AgentEndpointAnswers>,
    previous: &ResolvedAnswers,
) -> ResolvedAgentEndpointAnswers {
    let Some(answers) = answers else {
        return ResolvedAgentEndpointAnswers {
            enabled: previous.agent_endpoints_enabled,
            ids: previous.agent_endpoint_ids.clone(),
            default_risk: previous.agent_endpoint_default_risk.clone(),
            default_approval: previous.agent_endpoint_default_approval.clone(),
            exports: previous.agent_endpoint_exports.clone(),
            provider_category: previous.agent_endpoint_provider_category.clone(),
            items: previous.agent_endpoint_items.clone(),
        };
    };

    let enabled = answers.enabled.unwrap_or(previous.agent_endpoints_enabled);
    ResolvedAgentEndpointAnswers {
        enabled,
        ids: if enabled {
            answers
                .ids
                .clone()
                .map(normalize_text_list)
                .unwrap_or_else(|| previous.agent_endpoint_ids.clone())
        } else {
            Vec::new()
        },
        default_risk: answers
            .default_risk
            .clone()
            .unwrap_or_else(|| previous.agent_endpoint_default_risk.clone()),
        default_approval: answers
            .default_approval
            .clone()
            .unwrap_or_else(|| previous.agent_endpoint_default_approval.clone()),
        exports: if enabled {
            answers
                .exports
                .clone()
                .map(normalize_text_list)
                .unwrap_or_else(|| previous.agent_endpoint_exports.clone())
        } else {
            Vec::new()
        },
        provider_category: answers
            .provider_category
            .clone()
            .map(|value| value.trim().to_string())
            .filter(|value| enabled && !value.is_empty())
            .or_else(|| {
                if enabled {
                    previous.agent_endpoint_provider_category.clone()
                } else {
                    None
                }
            }),
        items: if enabled {
            if answers.items.is_empty() {
                previous.agent_endpoint_items.clone()
            } else {
                answers.items.clone()
            }
        } else {
            Vec::new()
        },
    }
}

fn default_agent_endpoint_exports() -> Vec<String> {
    ["openapi", "arazzo", "mcp", "llms_txt"]
        .into_iter()
        .map(str::to_string)
        .collect()
}

fn default_agent_endpoint_risk() -> String {
    "medium".to_string()
}

fn default_agent_endpoint_approval() -> String {
    "policy-driven".to_string()
}

fn normalize_artifacts(artifacts: Vec<String>) -> Result<Vec<String>, String> {
    let allowed: BTreeSet<&str> = default_schema().artifact_references.into_iter().collect();
    let mut normalized = Vec::new();
    for artifact in artifacts {
        if !allowed.contains(artifact.as_str()) {
            return Err(format!(
                "output.artifacts contains unsupported artifact `{artifact}`"
            ));
        }
        normalized.push(artifact);
    }
    normalized.sort();
    normalized.dedup();
    Ok(normalized)
}

fn default_artifacts() -> Vec<String> {
    default_schema()
        .artifact_references
        .into_iter()
        .map(str::to_string)
        .collect()
}

fn read_lock_file(path: &Path) -> Result<ResolvedAnswers, String> {
    let contents = fs::read_to_string(path).map_err(|err| {
        format!(
            "update flow requires existing wizard state at {}: {err}",
            path.display()
        )
    })?;
    serde_json::from_str(&contents).map_err(|err| {
        format!(
            "failed to parse existing wizard state {}: {err}",
            path.display()
        )
    })
}

fn write_lock_file(path: &Path, resolved: &ResolvedAnswers) -> Result<(), String> {
    let contents = serde_json::to_vec_pretty(resolved).map_err(|err| err.to_string())?;
    fs::write(path, contents)
        .map_err(|err| format!("failed to write generated file {}: {err}", path.display()))
}

fn write_generated_json_aliases(
    generated_dir: &Path,
    file_names: &[&str],
    bytes: &[u8],
) -> Result<Vec<PathBuf>, String> {
    let mut written = Vec::new();
    for file_name in file_names {
        let path = generated_dir.join(file_name);
        fs::write(&path, bytes)
            .map_err(|err| format!("failed to write generated file {}: {err}", path.display()))?;
        written.push(path);
    }
    Ok(written)
}

fn write_generated_block(path: &Path, generated_yaml: &str) -> Result<bool, String> {
    let block = format!("{GENERATED_BEGIN}\n{generated_yaml}{GENERATED_END}\n");
    let existing = if path.exists() {
        Some(
            fs::read_to_string(path)
                .map_err(|err| format!("failed to read package file {}: {err}", path.display()))?,
        )
    } else {
        None
    };

    let (contents, preserved_user_content) = if let Some(existing) = existing {
        if let (Some(start), Some(end)) =
            (existing.find(GENERATED_BEGIN), existing.find(GENERATED_END))
        {
            let end_index = end + GENERATED_END.len();
            let suffix = existing[end_index..]
                .strip_prefix('\n')
                .unwrap_or(&existing[end_index..]);
            let mut updated = String::new();
            updated.push_str(&existing[..start]);
            updated.push_str(&block);
            updated.push_str(suffix);
            (updated, true)
        } else {
            let mut updated = existing;
            if !updated.ends_with('\n') {
                updated.push('\n');
            }
            updated.push_str(&block);
            (updated, true)
        }
    } else {
        (block, false)
    };

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create directory {}: {err}", parent.display()))?;
    }

    fs::write(path, contents)
        .map_err(|err| format!("failed to write package file {}: {err}", path.display()))?;
    Ok(preserved_user_content)
}

fn extract_generated_block_yaml(contents: &str) -> Option<String> {
    let start = contents.find(GENERATED_BEGIN)? + GENERATED_BEGIN.len();
    let end = contents.find(GENERATED_END)?;
    if end <= start {
        return None;
    }
    Some(
        contents[start..end]
            .strip_prefix('\n')
            .unwrap_or(&contents[start..end])
            .to_string(),
    )
}

fn write_sorla_change_history(
    output_dir: &Path,
    sorla_path: &Path,
    mode: &str,
    before_yaml: &str,
    after_yaml: &str,
    diff: Option<ConceptDiff>,
) -> Result<Option<PathBuf>, String> {
    if before_yaml == after_yaml {
        return Ok(None);
    }
    let old_hash = format!("sha256:{}", sha256_hex_public(before_yaml.as_bytes()));
    let new_hash = format!("sha256:{}", sha256_hex_public(after_yaml.as_bytes()));
    let diff = diff.unwrap_or_else(|| summarize_sorla_yaml_changes(before_yaml, after_yaml));
    let entry = SorlaChangeHistoryEntry {
        schema: SORLA_CHANGE_HISTORY_SCHEMA.to_string(),
        source_path: sorla_path.display().to_string(),
        mode: mode.to_string(),
        old_hash: old_hash.clone(),
        new_hash: new_hash.clone(),
        diff,
        rollback: SorlaRollbackSnapshot {
            strategy: "restore_before_yaml".to_string(),
            restore_hash: old_hash.clone(),
            restore_yaml: before_yaml.to_string(),
        },
        before_yaml: before_yaml.to_string(),
        after_yaml: after_yaml.to_string(),
    };
    let old_short = short_hash_suffix(&old_hash);
    let new_short = short_hash_suffix(&new_hash);
    let history_dir = output_dir.join(".greentic-sorla").join("history");
    fs::create_dir_all(&history_dir).map_err(|err| {
        format!(
            "failed to create change history directory {}: {err}",
            history_dir.display()
        )
    })?;
    let history_path = history_dir.join(format!("sorla-change-{old_short}-{new_short}.json"));
    let contents = serde_json::to_vec_pretty(&entry).map_err(|err| err.to_string())?;
    fs::write(&history_path, contents).map_err(|err| {
        format!(
            "failed to write change history file {}: {err}",
            history_path.display()
        )
    })?;
    Ok(Some(history_path))
}

fn short_hash_suffix(hash: &str) -> String {
    hash.rsplit_once(':')
        .map(|(_, value)| value)
        .unwrap_or(hash)
        .chars()
        .take(12)
        .collect()
}

fn summarize_sorla_yaml_changes(before_yaml: &str, after_yaml: &str) -> ConceptDiff {
    let before = parse_package(before_yaml);
    let after = parse_package(after_yaml);
    let changes = match (before, after) {
        (Ok(before), Ok(after)) => {
            concept_changes_between_packages(&before.package, &after.package)
        }
        _ => vec![ConceptChange {
            kind: ConceptChangeKind::Updated,
            target: "sorla.yaml".to_string(),
            label: "Updated SoRLa source".to_string(),
            before: Some(
                serde_json::json!({ "hash": format!("sha256:{}", sha256_hex_public(before_yaml.as_bytes())) }),
            ),
            after: Some(
                serde_json::json!({ "hash": format!("sha256:{}", sha256_hex_public(after_yaml.as_bytes())) }),
            ),
        }],
    };
    ConceptDiff {
        schema: CONCEPT_DIFF_SCHEMA.to_string(),
        changes,
    }
}

fn concept_changes_between_packages(
    before: &sorla_ast::Package,
    after: &sorla_ast::Package,
) -> Vec<ConceptChange> {
    let mut changes = Vec::new();
    if before.package != after.package {
        changes.push(ConceptChange {
            kind: ConceptChangeKind::Updated,
            target: "package".to_string(),
            label: "Updated package metadata".to_string(),
            before: Some(serde_json::to_value(&before.package).unwrap_or_default()),
            after: Some(serde_json::to_value(&after.package).unwrap_or_default()),
        });
    }
    collect_named_changes(
        "record",
        before
            .records
            .iter()
            .map(|record| {
                (
                    record.name.clone(),
                    serde_json::to_value(record).unwrap_or_default(),
                )
            })
            .collect(),
        after
            .records
            .iter()
            .map(|record| {
                (
                    record.name.clone(),
                    serde_json::to_value(record).unwrap_or_default(),
                )
            })
            .collect(),
        &mut changes,
    );
    for record in &before.records {
        if let Some(after_record) = after
            .records
            .iter()
            .find(|candidate| candidate.name == record.name)
        {
            collect_named_changes(
                &format!("record.{}.field", record.name),
                record
                    .fields
                    .iter()
                    .map(|field| {
                        (
                            field.name.clone(),
                            serde_json::to_value(field).unwrap_or_default(),
                        )
                    })
                    .collect(),
                after_record
                    .fields
                    .iter()
                    .map(|field| {
                        (
                            field.name.clone(),
                            serde_json::to_value(field).unwrap_or_default(),
                        )
                    })
                    .collect(),
                &mut changes,
            );
        }
    }
    collect_named_changes(
        "event",
        before
            .events
            .iter()
            .map(|event| {
                (
                    event.name.clone(),
                    serde_json::to_value(event).unwrap_or_default(),
                )
            })
            .collect(),
        after
            .events
            .iter()
            .map(|event| {
                (
                    event.name.clone(),
                    serde_json::to_value(event).unwrap_or_default(),
                )
            })
            .collect(),
        &mut changes,
    );
    collect_named_changes(
        "projection",
        before
            .projections
            .iter()
            .map(|projection| {
                (
                    projection.name.clone(),
                    serde_json::to_value(projection).unwrap_or_default(),
                )
            })
            .collect(),
        after
            .projections
            .iter()
            .map(|projection| {
                (
                    projection.name.clone(),
                    serde_json::to_value(projection).unwrap_or_default(),
                )
            })
            .collect(),
        &mut changes,
    );
    collect_named_changes(
        "metric",
        before
            .metrics
            .iter()
            .map(|metric| {
                (
                    metric.name.clone(),
                    serde_json::to_value(metric).unwrap_or_default(),
                )
            })
            .collect(),
        after
            .metrics
            .iter()
            .map(|metric| {
                (
                    metric.name.clone(),
                    serde_json::to_value(metric).unwrap_or_default(),
                )
            })
            .collect(),
        &mut changes,
    );
    collect_named_changes(
        "agent_endpoint",
        before
            .agent_endpoints
            .iter()
            .map(|endpoint| {
                (
                    endpoint.id.clone(),
                    serde_json::to_value(endpoint).unwrap_or_default(),
                )
            })
            .collect(),
        after
            .agent_endpoints
            .iter()
            .map(|endpoint| {
                (
                    endpoint.id.clone(),
                    serde_json::to_value(endpoint).unwrap_or_default(),
                )
            })
            .collect(),
        &mut changes,
    );
    changes
}

fn collect_named_changes(
    kind: &str,
    before: BTreeMap<String, serde_json::Value>,
    after: BTreeMap<String, serde_json::Value>,
    changes: &mut Vec<ConceptChange>,
) {
    for (name, before_value) in &before {
        match after.get(name) {
            Some(after_value) if after_value != before_value => changes.push(ConceptChange {
                kind: ConceptChangeKind::Updated,
                target: format!("{kind}.{name}"),
                label: format!("Updated {kind} {name}"),
                before: Some(before_value.clone()),
                after: Some(after_value.clone()),
            }),
            None => changes.push(ConceptChange {
                kind: ConceptChangeKind::Removed,
                target: format!("{kind}.{name}"),
                label: format!("Removed {kind} {name}"),
                before: Some(before_value.clone()),
                after: None,
            }),
            _ => {}
        }
    }
    for (name, after_value) in &after {
        if !before.contains_key(name) {
            changes.push(ConceptChange {
                kind: ConceptChangeKind::Added,
                target: format!("{kind}.{name}"),
                label: format!("Added {kind} {name}"),
                before: None,
                after: Some(after_value.clone()),
            });
        }
    }
}

fn render_package_yaml(resolved: &ResolvedAnswers) -> String {
    if has_rich_domain_answers(resolved) {
        return render_rich_package_yaml(resolved);
    }

    let record_name = format!("{}Record", to_pascal_case(&resolved.package_name));
    let mut lines = vec![
        format!("package:"),
        format!("  name: {}", resolved.package_name),
        format!("  version: {}", resolved.package_version),
        "records:".to_string(),
        format!("  - name: {record_name}"),
        format!("    source: {}", resolved.default_source),
    ];

    if matches!(resolved.default_source.as_str(), "external" | "hybrid") {
        lines.push("    external_ref:".to_string());
        lines.push(format!(
            "      system: {}",
            resolved
                .external_ref_system
                .as_deref()
                .unwrap_or("external-system")
        ));
        lines.push("      key: record_id".to_string());
        lines.push("      authoritative: true".to_string());
    }

    lines.push("    fields:".to_string());
    match resolved.default_source.as_str() {
        "native" => {
            lines.push("      - name: record_id".to_string());
            lines.push("        type: string".to_string());
            lines.push("      - name: workflow_state".to_string());
            lines.push("        type: string".to_string());
        }
        "external" => {
            lines.push("      - name: record_id".to_string());
            lines.push("        type: string".to_string());
            lines.push("      - name: external_snapshot".to_string());
            lines.push("        type: string".to_string());
        }
        "hybrid" => {
            lines.push("      - name: record_id".to_string());
            lines.push("        type: string".to_string());
            lines.push("        authority: external".to_string());
            lines.push("      - name: workflow_state".to_string());
            lines.push("        type: string".to_string());
            lines.push("        authority: local".to_string());
        }
        _ => {}
    }

    render_ontology(resolved, &mut lines);

    if resolved.events_enabled {
        let event_name = format!("{}Changed", record_name);
        lines.push("events:".to_string());
        lines.push(format!("  - name: {event_name}"));
        lines.push(format!("    record: {record_name}"));
        lines.push("    kind: domain".to_string());
        lines.push("    emits:".to_string());
        lines.push("      - name: record_id".to_string());
        lines.push("        type: string".to_string());

        lines.push("projections:".to_string());
        lines.push(format!("  - name: {}Projection", record_name));
        lines.push(format!("    record: {record_name}"));
        lines.push(format!("    source_event: {event_name}"));
        lines.push(format!("    mode: {}", resolved.projection_mode));
    } else {
        lines.push("events: []".to_string());
        lines.push("projections: []".to_string());
    }

    lines.push("provider_requirements:".to_string());
    lines.push(format!("  - category: {}", resolved.storage_category));
    lines.push("    capabilities:".to_string());
    lines.push("      - event-log".to_string());
    lines.push("      - projections".to_string());
    if let Some(category) = &resolved.external_ref_category {
        lines.push(format!("  - category: {category}"));
        lines.push("    capabilities:".to_string());
        lines.push("      - lookup".to_string());
    }
    if resolved.agent_endpoints_enabled
        && let Some(category) = &resolved.agent_endpoint_provider_category
    {
        lines.push(format!("  - category: {category}"));
        lines.push("    capabilities:".to_string());
        lines.push("      - agent-endpoint-handoff".to_string());
    }

    lines.push("migrations:".to_string());
    lines.push(format!("  - name: {}-compatibility", resolved.package_name));
    lines.push(format!(
        "    compatibility: {}",
        resolved.compatibility_mode
    ));
    if resolved.events_enabled {
        lines.push("    projection_updates:".to_string());
        lines.push(format!(
            "      - {}Projection",
            to_pascal_case(&resolved.package_name) + "Record"
        ));
    } else {
        lines.push("    projection_updates: []".to_string());
    }

    if resolved.agent_endpoints_enabled {
        lines.push("agent_endpoints:".to_string());
        for id in &resolved.agent_endpoint_ids {
            let title = title_from_identifier(id);
            lines.push(format!("  - id: {id}"));
            lines.push(format!("    title: {title}"));
            lines.push(format!(
                "    intent: Request the generated `{id}` business action through downstream agent handoff metadata."
            ));
            lines.push("    inputs:".to_string());
            lines.push("      - name: record_id".to_string());
            lines.push("        type: string".to_string());
            lines.push("        required: true".to_string());
            lines.push("    outputs:".to_string());
            lines.push("      - name: status".to_string());
            lines.push("        type: string".to_string());
            lines.push("    side_effects:".to_string());
            lines.push(format!("      - agent.{id}.request"));
            lines.push(format!(
                "    risk: {}",
                resolved.agent_endpoint_default_risk
            ));
            lines.push(format!(
                "    approval: {}",
                resolved.agent_endpoint_default_approval
            ));
            if let Some(category) = &resolved.agent_endpoint_provider_category {
                lines.push("    provider_requirements:".to_string());
                lines.push(format!("      - category: {category}"));
                lines.push("        capabilities:".to_string());
                lines.push("          - agent-endpoint-handoff".to_string());
            }
            lines.push("    agent_visibility:".to_string());
            lines.push(format!(
                "      openapi: {}",
                resolved
                    .agent_endpoint_exports
                    .iter()
                    .any(|item| item == "openapi")
            ));
            lines.push(format!(
                "      arazzo: {}",
                resolved
                    .agent_endpoint_exports
                    .iter()
                    .any(|item| item == "arazzo")
            ));
            lines.push(format!(
                "      mcp: {}",
                resolved
                    .agent_endpoint_exports
                    .iter()
                    .any(|item| item == "mcp")
            ));
            lines.push(format!(
                "      llms_txt: {}",
                resolved
                    .agent_endpoint_exports
                    .iter()
                    .any(|item| item == "llms_txt")
            ));
            lines.push("    examples:".to_string());
            lines.push(format!("      - name: {id}-example"));
            lines.push(format!("        summary: Example request for {title}."));
            lines.push("        input:".to_string());
            lines.push("          record_id: record-123".to_string());
            lines.push("        expected_output:".to_string());
            lines.push("          status: accepted".to_string());
        }
    } else {
        lines.push("agent_endpoints: []".to_string());
    }

    lines.join("\n") + "\n"
}

fn has_rich_domain_answers(resolved: &ResolvedAnswers) -> bool {
    !resolved.record_items.is_empty()
        || !resolved.actions.is_empty()
        || !resolved.event_items.is_empty()
        || !resolved.projection_items.is_empty()
        || resolved.operational_indexes.is_some()
        || !resolved.record_hierarchy.is_empty()
        || !resolved.metric_items.is_empty()
        || !resolved.provider_requirements.is_empty()
        || !resolved.policies.is_empty()
        || !resolved.approvals.is_empty()
        || !resolved.migration_items.is_empty()
        || !resolved.agent_endpoint_items.is_empty()
        || !resolved.roles.is_empty()
        || resolved.ontology.is_some()
        || resolved.retrieval_bindings.is_some()
}

fn render_rich_package_yaml(resolved: &ResolvedAnswers) -> String {
    let mut lines = vec![
        "package:".to_string(),
        format!("  name: {}", yaml_scalar_string(&resolved.package_name)),
        format!(
            "  version: {}",
            yaml_scalar_string(&resolved.package_version)
        ),
    ];
    lines.push(format!(
        "  i18n_key: {}",
        yaml_scalar_string(
            &resolved.package_i18n_key.clone().unwrap_or_else(|| {
                default_example_i18n_key(&resolved.package_name, &["package"])
            })
        )
    ));

    render_roles(resolved, &mut lines);
    render_records(resolved, &mut lines);
    render_ontology(resolved, &mut lines);
    render_semantic_aliases(resolved, &mut lines);
    render_entity_linking(resolved, &mut lines);
    render_retrieval_bindings(resolved, &mut lines);
    render_actions(&resolved.actions, &mut lines);
    render_events(resolved, &mut lines);
    render_projections(resolved, &mut lines);
    render_operational_indexes(resolved, &mut lines);
    render_record_hierarchy(resolved, &mut lines);
    render_metrics(resolved, &mut lines);
    render_provider_requirements(resolved, &mut lines);
    render_named_section("policies", &resolved.policies, &mut lines);
    render_named_section("approvals", &resolved.approvals, &mut lines);
    render_migrations(resolved, &mut lines);
    render_agent_endpoints(resolved, &mut lines);

    lines.join("\n") + "\n"
}

fn render_operational_indexes(resolved: &ResolvedAnswers, lines: &mut Vec<String>) {
    let Some(operational_indexes) = &resolved.operational_indexes else {
        return;
    };
    lines.push("operational_indexes:".to_string());
    render_json_value(operational_indexes, 2, lines);
}

fn render_record_hierarchy(resolved: &ResolvedAnswers, lines: &mut Vec<String>) {
    if resolved.record_hierarchy.is_empty() {
        return;
    }

    lines.push("record_hierarchy:".to_string());
    for (record, hierarchy) in &resolved.record_hierarchy {
        lines.push(format!("  {}:", yaml_scalar_string(record)));
        if hierarchy.main {
            lines.push("    main: true".to_string());
        }
        if let Some(parent) = hierarchy
            .parent
            .as_deref()
            .map(str::trim)
            .filter(|parent| !parent.is_empty())
        {
            lines.push(format!("    parent: {}", yaml_scalar_string(parent)));
        }
        if let Some(field) = hierarchy
            .field
            .as_deref()
            .map(str::trim)
            .filter(|field| !field.is_empty())
        {
            lines.push(format!("    field: {}", yaml_scalar_string(field)));
        }
    }
}

fn infer_record_hierarchy_answers(
    records: &[RecordItemAnswer],
) -> BTreeMap<String, RecordHierarchyAnswer> {
    let record_names = records
        .iter()
        .map(|record| record.name.as_str())
        .collect::<BTreeSet<_>>();
    records
        .iter()
        .map(|record| {
            let parent = record.fields.iter().find_map(|field| {
                let reference = field.references.as_ref()?;
                record_names
                    .contains(reference.record.as_str())
                    .then(|| RecordHierarchyAnswer {
                        main: false,
                        parent: Some(reference.record.clone()),
                        field: Some(field.name.clone()),
                    })
            });
            (
                record.name.clone(),
                parent.unwrap_or(RecordHierarchyAnswer {
                    main: true,
                    parent: None,
                    field: None,
                }),
            )
        })
        .collect()
}

fn render_roles(resolved: &ResolvedAnswers, lines: &mut Vec<String>) {
    if resolved.roles.is_empty() {
        return;
    }

    lines.push("roles:".to_string());
    for role in &resolved.roles {
        lines.push(format!("  - id: {}", yaml_scalar_string(&role.id)));
        lines.push(format!(
            "    i18n_key: {}",
            yaml_scalar_string(&role.i18n_key.clone().unwrap_or_else(|| {
                default_example_i18n_key(&resolved.package_name, &["roles", &role.id])
            }))
        ));
        if let Some(label) = &role.label {
            lines.push(format!("    label: {}", yaml_scalar_string(label)));
        }
        if let Some(description) = &role.description {
            lines.push(format!(
                "    description: {}",
                yaml_scalar_string(description)
            ));
        }
        render_string_list("    grants", &role.grants, lines);
    }
}

fn render_ontology(resolved: &ResolvedAnswers, lines: &mut Vec<String>) {
    let Some(ontology) = &resolved.ontology else {
        return;
    };

    lines.push("ontology:".to_string());
    lines.push(format!(
        "  schema: {}",
        yaml_scalar_string(
            ontology
                .schema
                .as_deref()
                .unwrap_or("greentic.sorla.ontology.v1")
        )
    ));
    if ontology.concepts.is_empty() {
        lines.push("  concepts: []".to_string());
    } else {
        lines.push("  concepts:".to_string());
        for concept in &ontology.concepts {
            lines.push(format!("    - id: {}", yaml_scalar_string(&concept.id)));
            lines.push(format!(
                "      i18n_key: {}",
                yaml_scalar_string(&concept.i18n_key.clone().unwrap_or_else(|| {
                    default_example_i18n_key(
                        &resolved.package_name,
                        &["ontology", "concepts", &concept.id],
                    )
                }))
            ));
            lines.push(format!("      kind: {}", yaml_scalar_string(&concept.kind)));
            if let Some(description) = &concept.description {
                lines.push(format!(
                    "      description: {}",
                    yaml_scalar_string(description)
                ));
            }
            if !concept.extends.is_empty() {
                render_string_list("      extends", &concept.extends, lines);
            }
            if let Some(backing) = &concept.backed_by {
                render_ontology_backing("      backed_by", backing, lines);
            }
            if let Some(sensitivity) = &concept.sensitivity {
                render_ontology_sensitivity("      sensitivity", sensitivity, lines);
            }
            render_ontology_policy_hooks("      policy_hooks", &concept.policy_hooks, lines);
            render_ontology_provider_requirements(
                "      provider_requirements",
                &concept.provider_requirements,
                lines,
            );
        }
    }

    if ontology.relationships.is_empty() {
        lines.push("  relationships: []".to_string());
    } else {
        lines.push("  relationships:".to_string());
        for relationship in &ontology.relationships {
            lines.push(format!(
                "    - id: {}",
                yaml_scalar_string(&relationship.id)
            ));
            lines.push(format!(
                "      i18n_key: {}",
                yaml_scalar_string(&relationship.i18n_key.clone().unwrap_or_else(|| {
                    default_example_i18n_key(
                        &resolved.package_name,
                        &["ontology", "relationships", &relationship.id],
                    )
                }))
            ));
            if let Some(label) = &relationship.label {
                lines.push(format!("      label: {}", yaml_scalar_string(label)));
            }
            lines.push(format!(
                "      from: {}",
                yaml_scalar_string(&relationship.from)
            ));
            lines.push(format!(
                "      to: {}",
                yaml_scalar_string(&relationship.to)
            ));
            if let Some(cardinality) = &relationship.cardinality {
                lines.push("      cardinality:".to_string());
                lines.push(format!(
                    "        from: {}",
                    yaml_scalar_string(&cardinality.from)
                ));
                lines.push(format!(
                    "        to: {}",
                    yaml_scalar_string(&cardinality.to)
                ));
            }
            if let Some(backing) = &relationship.backed_by {
                render_ontology_backing("      backed_by", backing, lines);
            }
            if let Some(sensitivity) = &relationship.sensitivity {
                render_ontology_sensitivity("      sensitivity", sensitivity, lines);
            }
            render_ontology_policy_hooks("      policy_hooks", &relationship.policy_hooks, lines);
            render_ontology_provider_requirements(
                "      provider_requirements",
                &relationship.provider_requirements,
                lines,
            );
        }
    }

    if ontology.constraints.is_empty() {
        lines.push("  constraints: []".to_string());
    } else {
        lines.push("  constraints:".to_string());
        for constraint in &ontology.constraints {
            lines.push(format!("    - id: {}", yaml_scalar_string(&constraint.id)));
            lines.push("      applies_to:".to_string());
            lines.push(format!(
                "        concept: {}",
                yaml_scalar_string(&constraint.applies_to.concept)
            ));
            if let Some(policy) = &constraint.requires_policy {
                lines.push(format!(
                    "      requires_policy: {}",
                    yaml_scalar_string(policy)
                ));
            }
        }
    }
}

fn render_ontology_backing(
    section: &str,
    backing: &OntologyBackingAnswer,
    lines: &mut Vec<String>,
) {
    lines.push(format!("{section}:"));
    let nested = " ".repeat(section.len() - section.trim_start().len() + 2);
    lines.push(format!(
        "{nested}record: {}",
        yaml_scalar_string(&backing.record)
    ));
    if let Some(from_field) = &backing.from_field {
        lines.push(format!(
            "{nested}from_field: {}",
            yaml_scalar_string(from_field)
        ));
    }
    if let Some(to_field) = &backing.to_field {
        lines.push(format!(
            "{nested}to_field: {}",
            yaml_scalar_string(to_field)
        ));
    }
}

fn render_ontology_sensitivity(
    section: &str,
    sensitivity: &OntologySensitivityAnswer,
    lines: &mut Vec<String>,
) {
    lines.push(format!("{section}:"));
    let nested = " ".repeat(section.len() - section.trim_start().len() + 2);
    if let Some(classification) = &sensitivity.classification {
        lines.push(format!(
            "{nested}classification: {}",
            yaml_scalar_string(classification)
        ));
    }
    if let Some(pii) = sensitivity.pii {
        lines.push(format!("{nested}pii: {pii}"));
    }
}

fn render_ontology_policy_hooks(
    section: &str,
    hooks: &[OntologyPolicyHookAnswer],
    lines: &mut Vec<String>,
) {
    if hooks.is_empty() {
        return;
    }
    lines.push(format!("{section}:"));
    for hook in hooks {
        lines.push(format!(
            "{}- policy: {}",
            " ".repeat(8),
            yaml_scalar_string(&hook.policy)
        ));
        if let Some(reason) = &hook.reason {
            lines.push(format!(
                "{}reason: {}",
                " ".repeat(10),
                yaml_scalar_string(reason)
            ));
        }
    }
}

fn render_ontology_provider_requirements(
    section: &str,
    requirements: &[ProviderRequirementAnswer],
    lines: &mut Vec<String>,
) {
    if requirements.is_empty() {
        return;
    }
    lines.push(format!("{section}:"));
    for requirement in requirements {
        render_provider_requirement("        -", requirement, lines);
    }
}

fn render_semantic_aliases(resolved: &ResolvedAnswers, lines: &mut Vec<String>) {
    let Some(aliases) = &resolved.semantic_aliases else {
        return;
    };
    lines.push("semantic_aliases:".to_string());
    render_alias_map("  concepts", &aliases.concepts, lines);
    render_alias_map("  relationships", &aliases.relationships, lines);
}

fn render_alias_map(
    section: &str,
    aliases: &BTreeMap<String, Vec<String>>,
    lines: &mut Vec<String>,
) {
    if aliases.is_empty() {
        lines.push(format!("{section}: {{}}"));
        return;
    }
    lines.push(format!("{section}:"));
    for (target, values) in aliases {
        let values = normalize_text_list(values.clone());
        if values.is_empty() {
            lines.push(format!("    {}: []", yaml_scalar_string(target)));
        } else {
            lines.push(format!("    {}:", yaml_scalar_string(target)));
            for value in values {
                lines.push(format!("      - {}", yaml_scalar_string(&value)));
            }
        }
    }
}

fn render_entity_linking(resolved: &ResolvedAnswers, lines: &mut Vec<String>) {
    let Some(entity_linking) = &resolved.entity_linking else {
        return;
    };
    lines.push("entity_linking:".to_string());
    if entity_linking.strategies.is_empty() {
        lines.push("  strategies: []".to_string());
        return;
    }
    lines.push("  strategies:".to_string());
    for strategy in &entity_linking.strategies {
        lines.push(format!("    - id: {}", yaml_scalar_string(&strategy.id)));
        lines.push(format!(
            "      applies_to: {}",
            yaml_scalar_string(&strategy.applies_to)
        ));
        if let Some(source_type) = &strategy.source_type {
            lines.push(format!(
                "      source_type: {}",
                yaml_scalar_string(source_type)
            ));
        }
        lines.push("      match:".to_string());
        lines.push(format!(
            "        source_field: {}",
            yaml_scalar_string(&strategy.match_fields.source_field)
        ));
        lines.push(format!(
            "        target_field: {}",
            yaml_scalar_string(&strategy.match_fields.target_field)
        ));
        lines.push(format!("      confidence: {}", strategy.confidence));
        if let Some(sensitivity) = &strategy.sensitivity {
            render_ontology_sensitivity("      sensitivity", sensitivity, lines);
        }
    }
}

fn render_retrieval_bindings(resolved: &ResolvedAnswers, lines: &mut Vec<String>) {
    let Some(retrieval_bindings) = &resolved.retrieval_bindings else {
        return;
    };
    lines.push("retrieval_bindings:".to_string());
    lines.push(format!(
        "  schema: {}",
        yaml_scalar_string(
            retrieval_bindings
                .schema
                .as_deref()
                .unwrap_or("greentic.sorla.retrieval-bindings.v1")
        )
    ));
    if retrieval_bindings.providers.is_empty() {
        lines.push("  providers: []".to_string());
    } else {
        lines.push("  providers:".to_string());
        for provider in &retrieval_bindings.providers {
            lines.push(format!("    - id: {}", yaml_scalar_string(&provider.id)));
            lines.push(format!(
                "      category: {}",
                yaml_scalar_string(&provider.category)
            ));
            render_string_list(
                "      required_capabilities",
                &provider.required_capabilities,
                lines,
            );
        }
    }

    if retrieval_bindings.scopes.is_empty() {
        lines.push("  scopes: []".to_string());
    } else {
        lines.push("  scopes:".to_string());
        for scope in &retrieval_bindings.scopes {
            lines.push(format!("    - id: {}", yaml_scalar_string(&scope.id)));
            lines.push("      applies_to:".to_string());
            if let Some(concept) = &scope.applies_to.concept {
                lines.push(format!("        concept: {}", yaml_scalar_string(concept)));
            }
            if let Some(relationship) = &scope.applies_to.relationship {
                lines.push(format!(
                    "        relationship: {}",
                    yaml_scalar_string(relationship)
                ));
            }
            lines.push(format!(
                "      provider: {}",
                yaml_scalar_string(&scope.provider)
            ));
            if let Some(filters) = &scope.filters
                && let Some(entity_scope) = &filters.entity_scope
            {
                lines.push("      filters:".to_string());
                lines.push("        entity_scope:".to_string());
                lines.push(format!(
                    "          include_self: {}",
                    entity_scope.include_self.unwrap_or(false)
                ));
                if entity_scope.include_related.is_empty() {
                    lines.push("          include_related: []".to_string());
                } else {
                    lines.push("          include_related:".to_string());
                    for rule in &entity_scope.include_related {
                        lines.push(format!(
                            "            - relationship: {}",
                            yaml_scalar_string(&rule.relationship)
                        ));
                        lines.push(format!(
                            "              direction: {}",
                            yaml_scalar_string(&rule.direction)
                        ));
                        lines.push(format!("              max_depth: {}", rule.max_depth));
                    }
                }
            }
            if let Some(permission) = &scope.permission {
                lines.push(format!(
                    "      permission: {}",
                    yaml_scalar_string(permission)
                ));
            }
        }
    }
}

fn render_records(resolved: &ResolvedAnswers, lines: &mut Vec<String>) {
    if resolved.record_items.is_empty() {
        lines.push("records: []".to_string());
        return;
    }

    lines.push("records:".to_string());
    for record in &resolved.record_items {
        lines.push(format!("  - name: {}", yaml_scalar_string(&record.name)));
        lines.push(format!(
            "    i18n_key: {}",
            yaml_scalar_string(&record.i18n_key.clone().unwrap_or_else(|| {
                default_example_i18n_key(&resolved.package_name, &["records", &record.name])
            }))
        ));
        let source = record
            .source
            .as_deref()
            .unwrap_or(resolved.default_source.as_str());
        lines.push(format!("    source: {}", yaml_scalar_string(source)));
        let external_ref = record.external_ref.as_ref();
        if let Some(external_ref) = external_ref {
            lines.push("    external_ref:".to_string());
            lines.push(format!(
                "      system: {}",
                yaml_scalar_string(&external_ref.system)
            ));
            lines.push(format!(
                "      key: {}",
                yaml_scalar_string(&external_ref.key)
            ));
            lines.push(format!(
                "      authoritative: {}",
                external_ref.authoritative
            ));
        } else if matches!(source, "external" | "hybrid") {
            lines.push("    external_ref:".to_string());
            lines.push(format!(
                "      system: {}",
                yaml_scalar_string(
                    resolved
                        .external_ref_system
                        .as_deref()
                        .unwrap_or("external-system")
                )
            ));
            lines.push("      key: record_id".to_string());
            lines.push("      authoritative: true".to_string());
        }
        render_record_access(&record.access, lines);
        render_schema_fields(
            "    fields",
            &record.fields,
            lines,
            false,
            Some(&resolved.package_name),
            "records",
            &record.name,
        );
    }
}

fn render_record_access(access: &RecordAccessAnswer, lines: &mut Vec<String>) {
    if record_access_answer_is_empty(access) {
        return;
    }

    lines.push("    access:".to_string());
    render_access_rule("      read", access.read.as_ref(), lines);
    render_access_rule("      create", access.create.as_ref(), lines);
    render_access_rule("      update", access.update.as_ref(), lines);
    render_access_rule("      delete", access.delete.as_ref(), lines);
}

fn record_access_answer_is_empty(access: &RecordAccessAnswer) -> bool {
    access.read.is_none()
        && access.create.is_none()
        && access.update.is_none()
        && access.delete.is_none()
}

fn render_access_rule(section: &str, rule: Option<&AccessRuleAnswer>, lines: &mut Vec<String>) {
    let Some(rule) = rule else {
        return;
    };
    lines.push(format!("{section}:"));
    let nested = " ".repeat(section.len() - section.trim_start().len() + 2);
    render_string_list(&format!("{nested}roles"), &rule.roles, lines);
    render_string_list(&format!("{nested}policies"), &rule.policies, lines);
}

fn render_actions(actions: &[NamedAnswer], lines: &mut Vec<String>) {
    render_named_section("actions", actions, lines);
}

fn render_named_section(section: &str, items: &[NamedAnswer], lines: &mut Vec<String>) {
    if items.is_empty() {
        lines.push(format!("{section}: []"));
        return;
    }

    lines.push(format!("{section}:"));
    for item in items {
        lines.push(format!("  - name: {}", yaml_scalar_string(&item.name)));
    }
}

fn render_events(resolved: &ResolvedAnswers, lines: &mut Vec<String>) {
    if !resolved.events_enabled || resolved.event_items.is_empty() {
        lines.push("events: []".to_string());
        return;
    }

    lines.push("events:".to_string());
    for event in &resolved.event_items {
        lines.push(format!("  - name: {}", yaml_scalar_string(&event.name)));
        lines.push(format!(
            "    i18n_key: {}",
            yaml_scalar_string(&event.i18n_key.clone().unwrap_or_else(|| {
                default_example_i18n_key(&resolved.package_name, &["events", &event.name])
            }))
        ));
        lines.push(format!("    record: {}", yaml_scalar_string(&event.record)));
        lines.push(format!(
            "    kind: {}",
            yaml_scalar_string(event.kind.as_deref().unwrap_or("domain"))
        ));
        if event.emits.is_empty() {
            lines.push("    emits: []".to_string());
        } else {
            lines.push("    emits:".to_string());
            for field in &event.emits {
                lines.push(format!("      - name: {}", yaml_scalar_string(&field.name)));
                lines.push(format!(
                    "        type: {}",
                    yaml_scalar_string(&field.type_name)
                ));
            }
        }
    }
}

fn render_projections(resolved: &ResolvedAnswers, lines: &mut Vec<String>) {
    if resolved.projection_items.is_empty() {
        lines.push("projections: []".to_string());
        return;
    }

    lines.push("projections:".to_string());
    for projection in &resolved.projection_items {
        lines.push(format!(
            "  - name: {}",
            yaml_scalar_string(&projection.name)
        ));
        lines.push(format!(
            "    i18n_key: {}",
            yaml_scalar_string(&projection.i18n_key.clone().unwrap_or_else(|| {
                default_example_i18n_key(&resolved.package_name, &["projections", &projection.name])
            }))
        ));
        lines.push(format!(
            "    record: {}",
            yaml_scalar_string(&projection.record)
        ));
        lines.push(format!(
            "    source_event: {}",
            yaml_scalar_string(&projection.source_event)
        ));
        lines.push(format!(
            "    mode: {}",
            yaml_scalar_string(
                projection
                    .mode
                    .as_deref()
                    .unwrap_or(resolved.projection_mode.as_str())
            )
        ));
    }
}

fn render_metrics(resolved: &ResolvedAnswers, lines: &mut Vec<String>) {
    if resolved.metric_items.is_empty() {
        return;
    }
    lines.push("metrics:".to_string());
    let mut metrics = resolved.metric_items.clone();
    metrics.sort_by(|left, right| left.name.cmp(&right.name));
    for metric in metrics {
        lines.push(format!("  - name: {}", yaml_scalar_string(&metric.name)));
        lines.push(format!(
            "    i18n_key: {}",
            yaml_scalar_string(&metric.i18n_key.clone().unwrap_or_else(|| {
                default_example_i18n_key(&resolved.package_name, &["metrics", &metric.name])
            }))
        ));
        if let Some(label) = &metric.label {
            lines.push(format!("    label: {}", yaml_scalar_string(label)));
        }
        if let Some(description) = &metric.description {
            lines.push(format!(
                "    description: {}",
                yaml_scalar_string(description)
            ));
        }
        if let Some(source) = &metric.source {
            lines.push("    source:".to_string());
            lines.push(format!("      kind: {}", yaml_scalar_string(&source.kind)));
            lines.push(format!("      name: {}", yaml_scalar_string(&source.name)));
        }
        if let Some(measure) = &metric.measure {
            lines.push("    measure:".to_string());
            lines.push(format!(
                "      aggregate: {}",
                yaml_scalar_string(&measure.aggregate)
            ));
            if let Some(field) = &measure.field {
                lines.push(format!("      field: {}", yaml_scalar_string(field)));
            }
        }
        if !metric.filters.is_empty() {
            lines.push("    filters:".to_string());
            for filter in &metric.filters {
                lines.push(format!(
                    "      - field: {}",
                    yaml_scalar_string(&filter.field)
                ));
                lines.push(format!(
                    "        operator: {}",
                    yaml_scalar_string(&filter.operator)
                ));
                if let Some(value) = &filter.value {
                    lines.push(format!("        value: {}", yaml_value_scalar(value)));
                }
            }
        }
        if let Some(time) = &metric.time {
            lines.push("    time:".to_string());
            lines.push(format!("      field: {}", yaml_scalar_string(&time.field)));
            lines.push(format!("      grain: {}", yaml_scalar_string(&time.grain)));
        }
        if let Some(window) = &metric.window {
            lines.push("    window:".to_string());
            lines.push(format!("      mode: {}", yaml_scalar_string(&window.mode)));
            lines.push(format!("      size: {}", window.size));
            lines.push(format!("      unit: {}", yaml_scalar_string(&window.unit)));
        }
        if let Some(unit) = &metric.unit {
            lines.push(format!("    unit: {}", yaml_scalar_string(unit)));
        }
        render_string_list("    dimensions", &metric.dimensions, lines);
        if let Some(formula) = &metric.formula {
            lines.push(format!("    formula: {}", yaml_scalar_string(formula)));
        }
        render_string_list("    depends_on", &metric.depends_on, lines);
        if let Some(target) = &metric.target {
            lines.push("    target:".to_string());
            lines.push(format!(
                "      operator: {}",
                yaml_scalar_string(&target.operator)
            ));
            lines.push(format!("      value: {}", yaml_value_scalar(&target.value)));
            if let Some(unit) = &target.unit {
                lines.push(format!("      unit: {}", yaml_scalar_string(unit)));
            }
        }
    }
}

fn yaml_value_scalar(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(value) => yaml_scalar_string(value),
        serde_json::Value::Bool(value) => value.to_string(),
        serde_json::Value::Number(value) => value.to_string(),
        _ => yaml_scalar_string(&value.to_string()),
    }
}

fn render_provider_requirements(resolved: &ResolvedAnswers, lines: &mut Vec<String>) {
    if resolved.provider_requirements.is_empty() {
        lines.push("provider_requirements:".to_string());
        lines.push(format!(
            "  - category: {}",
            yaml_scalar_string(&resolved.storage_category)
        ));
        lines.push("    capabilities:".to_string());
        lines.push("      - event-log".to_string());
        lines.push("      - projections".to_string());
        return;
    }

    lines.push("provider_requirements:".to_string());
    for requirement in &resolved.provider_requirements {
        render_provider_requirement("  -", requirement, lines);
    }
}

fn render_provider_requirement(
    list_prefix: &str,
    requirement: &ProviderRequirementAnswer,
    lines: &mut Vec<String>,
) {
    lines.push(format!(
        "{list_prefix} category: {}",
        yaml_scalar_string(&requirement.category)
    ));
    if requirement.capabilities.is_empty() {
        lines.push("    capabilities: []".to_string());
    } else {
        lines.push("    capabilities:".to_string());
        for capability in &requirement.capabilities {
            lines.push(format!("      - {}", yaml_scalar_string(capability)));
        }
    }
}

fn render_migrations(resolved: &ResolvedAnswers, lines: &mut Vec<String>) {
    if resolved.migration_items.is_empty() {
        lines.push("migrations:".to_string());
        lines.push(format!(
            "  - name: {}",
            yaml_scalar_string(&format!("{}-compatibility", resolved.package_name))
        ));
        lines.push(format!(
            "    compatibility: {}",
            yaml_scalar_string(&resolved.compatibility_mode)
        ));
        lines.push("    projection_updates: []".to_string());
        return;
    }

    lines.push("migrations:".to_string());
    for migration in &resolved.migration_items {
        lines.push(format!("  - name: {}", yaml_scalar_string(&migration.name)));
        lines.push(format!(
            "    compatibility: {}",
            yaml_scalar_string(
                migration
                    .compatibility
                    .as_deref()
                    .unwrap_or(resolved.compatibility_mode.as_str())
            )
        ));
        render_string_list(
            "    projection_updates",
            &migration.projection_updates,
            lines,
        );
        if migration.backfills.is_empty() {
            lines.push("    backfills: []".to_string());
        } else {
            lines.push("    backfills:".to_string());
            for backfill in &migration.backfills {
                lines.push(format!(
                    "      - record: {}",
                    yaml_scalar_string(&backfill.record)
                ));
                lines.push(format!(
                    "        field: {}",
                    yaml_scalar_string(&backfill.field)
                ));
                lines.push("        default:".to_string());
                render_json_value(&backfill.default, 10, lines);
            }
        }
        if let Some(idempotence_key) = &migration.idempotence_key {
            lines.push(format!(
                "    idempotence_key: {}",
                yaml_scalar_string(idempotence_key)
            ));
        }
        if let Some(notes) = &migration.notes {
            lines.push(format!("    notes: {}", yaml_scalar_string(notes)));
        }
    }
}

fn render_agent_endpoints(resolved: &ResolvedAnswers, lines: &mut Vec<String>) {
    if !resolved.agent_endpoints_enabled || resolved.agent_endpoint_items.is_empty() {
        lines.push("agent_endpoints: []".to_string());
        return;
    }

    lines.push("agent_endpoints:".to_string());
    for endpoint in &resolved.agent_endpoint_items {
        lines.push(format!("  - id: {}", yaml_scalar_string(&endpoint.id)));
        lines.push(format!(
            "    i18n_key: {}",
            yaml_scalar_string(&endpoint.i18n_key.clone().unwrap_or_else(|| {
                default_example_i18n_key(&resolved.package_name, &["agent_endpoints", &endpoint.id])
            }))
        ));
        lines.push(format!(
            "    title: {}",
            yaml_scalar_string(&endpoint.title)
        ));
        lines.push(format!(
            "    intent: {}",
            yaml_scalar_string(&endpoint.intent)
        ));
        if let Some(description) = &endpoint.description {
            lines.push(format!(
                "    description: {}",
                yaml_scalar_string(description)
            ));
        }
        render_schema_fields(
            "    inputs",
            &endpoint.inputs,
            lines,
            true,
            Some(&resolved.package_name),
            "agent_endpoints",
            &endpoint.id,
        );
        render_schema_fields(
            "    outputs",
            &endpoint.outputs,
            lines,
            false,
            Some(&resolved.package_name),
            "agent_endpoints",
            &endpoint.id,
        );
        render_string_list("    side_effects", &endpoint.side_effects, lines);
        if let Some(emits) = &endpoint.emits {
            lines.push("    emits:".to_string());
            lines.push(format!("      event: {}", yaml_scalar_string(&emits.event)));
            lines.push(format!(
                "      stream: {}",
                yaml_scalar_string(&emits.stream)
            ));
            lines.push("      payload:".to_string());
            render_json_value(&emits.payload, 8, lines);
        }
        lines.push(format!(
            "    risk: {}",
            yaml_scalar_string(
                endpoint
                    .risk
                    .as_deref()
                    .unwrap_or(resolved.agent_endpoint_default_risk.as_str())
            )
        ));
        lines.push(format!(
            "    approval: {}",
            yaml_scalar_string(
                endpoint
                    .approval
                    .as_deref()
                    .unwrap_or(resolved.agent_endpoint_default_approval.as_str())
            )
        ));
        if !endpoint.provider_requirements.is_empty() {
            lines.push("    provider_requirements:".to_string());
            for requirement in &endpoint.provider_requirements {
                lines.push(format!(
                    "      - category: {}",
                    yaml_scalar_string(&requirement.category)
                ));
                if requirement.capabilities.is_empty() {
                    lines.push("        capabilities: []".to_string());
                } else {
                    lines.push("        capabilities:".to_string());
                    for capability in &requirement.capabilities {
                        lines.push(format!("          - {}", yaml_scalar_string(capability)));
                    }
                }
            }
        }
        render_endpoint_backing(&endpoint.backing, lines);
        render_endpoint_authorization(&endpoint.authorization, lines);
        if let Some(visibility) = &endpoint.agent_visibility {
            lines.push("    agent_visibility:".to_string());
            lines.push(format!(
                "      openapi: {}",
                visibility.openapi.unwrap_or(true)
            ));
            lines.push(format!(
                "      arazzo: {}",
                visibility.arazzo.unwrap_or(true)
            ));
            lines.push(format!("      mcp: {}", visibility.mcp.unwrap_or(true)));
            lines.push(format!(
                "      llms_txt: {}",
                visibility.llms_txt.unwrap_or(true)
            ));
        }
        if !endpoint.examples.is_empty() {
            lines.push("    examples:".to_string());
            for example in &endpoint.examples {
                lines.push(format!(
                    "      - name: {}",
                    yaml_scalar_string(&example.name)
                ));
                lines.push(format!(
                    "        summary: {}",
                    yaml_scalar_string(&example.summary)
                ));
                lines.push("        input:".to_string());
                render_json_value(&example.input, 10, lines);
                lines.push("        expected_output:".to_string());
                render_json_value(&example.expected_output, 10, lines);
            }
        }
        if let Some(execution) = &endpoint.execution {
            lines.push("    execution:".to_string());
            render_json_value(execution, 6, lines);
        }
    }
}

fn render_endpoint_authorization(
    authorization: &EndpointAuthorizationAnswer,
    lines: &mut Vec<String>,
) {
    if endpoint_authorization_answer_is_empty(authorization) {
        return;
    }

    lines.push("    authorization:".to_string());
    if let Some(roles) = &authorization.roles {
        lines.push("      roles:".to_string());
        render_string_list("        any_of", &roles.any_of, lines);
        render_string_list("        all_of", &roles.all_of, lines);
    }
    render_string_list("      policies", &authorization.policies, lines);
    if !authorization.conditions.is_empty() {
        lines.push("      conditions:".to_string());
        for condition in &authorization.conditions {
            lines.push("        -".to_string());
            render_json_value(condition, 10, lines);
        }
    }
}

fn endpoint_authorization_answer_is_empty(authorization: &EndpointAuthorizationAnswer) -> bool {
    authorization.roles.is_none()
        && authorization.policies.is_empty()
        && authorization.conditions.is_empty()
}

fn render_schema_fields(
    section: &str,
    fields: &[FieldAnswer],
    lines: &mut Vec<String>,
    include_endpoint_properties: bool,
    i18n_package_name: Option<&str>,
    i18n_parent_kind: &str,
    i18n_parent_name: &str,
) {
    if fields.is_empty() {
        lines.push(format!("{section}: []"));
        return;
    }

    lines.push(format!("{section}:"));
    for field in fields {
        lines.push(format!("      - name: {}", yaml_scalar_string(&field.name)));
        let generated_i18n_key = || {
            i18n_package_name.map(|package_name| {
                default_example_i18n_key(
                    package_name,
                    &[
                        i18n_parent_kind,
                        i18n_parent_name,
                        section.trim(),
                        field.name.as_str(),
                    ],
                )
            })
        };
        if let Some(i18n_key) = field.i18n_key.clone().or_else(generated_i18n_key) {
            lines.push(format!(
                "        i18n_key: {}",
                yaml_scalar_string(&i18n_key)
            ));
        }
        lines.push(format!(
            "        type: {}",
            yaml_scalar_string(&field.type_name)
        ));
        if section.trim() == "outputs" {
            // Endpoint outputs are name/type/description declarations, not
            // record fields. Input flags and defaults are invalid in this AST.
            if let Some(description) = &field.description {
                lines.push(format!(
                    "        description: {}",
                    yaml_scalar_string(description)
                ));
            }
            continue;
        }
        if let Some(authority) = &field.authority {
            lines.push(format!(
                "        authority: {}",
                yaml_scalar_string(authority)
            ));
        }
        if let Some(required) = field.required {
            lines.push(format!("        required: {required}"));
        }
        if let Some(sensitive) = field.sensitive {
            lines.push(format!("        sensitive: {sensitive}"));
        }
        if !field.enum_values.is_empty() {
            render_string_list("        enum_values", &field.enum_values, lines);
        }
        if !field.default.is_null() {
            match &field.default {
                serde_json::Value::Object(_) | serde_json::Value::Array(_) => {
                    lines.push("        default:".to_string());
                    render_json_value(&field.default, 10, lines);
                }
                _ => lines.push(format!(
                    "        default: {}",
                    yaml_scalar_value(&field.default)
                )),
            }
        }
        if section.trim() == "fields" && !field.rules.is_empty() {
            render_field_rules(&field.rules, lines);
        }
        if let Some(reference) = &field.references {
            lines.push("        references:".to_string());
            lines.push(format!(
                "          record: {}",
                yaml_scalar_string(&reference.record)
            ));
            lines.push(format!(
                "          field: {}",
                yaml_scalar_string(&reference.field)
            ));
        }
        if include_endpoint_properties && let Some(description) = &field.description {
            lines.push(format!(
                "        description: {}",
                yaml_scalar_string(description)
            ));
        }
    }
}

fn render_field_rules(rules: &SorlaFieldValidationRulesView, lines: &mut Vec<String>) {
    lines.push("        rules:".to_string());
    if let Some(min) = &rules.min {
        lines.push(format!("          min: {}", yaml_scalar_value(min)));
    }
    if let Some(max) = &rules.max {
        lines.push(format!("          max: {}", yaml_scalar_value(max)));
    }
    if let Some(min_length) = rules.min_length {
        lines.push(format!("          min_length: {min_length}"));
    }
    if let Some(max_length) = rules.max_length {
        lines.push(format!("          max_length: {max_length}"));
    }
    if let Some(pattern) = &rules.pattern {
        lines.push(format!(
            "          pattern: {}",
            yaml_scalar_string(pattern)
        ));
    }
    if let Some(precision) = rules.precision {
        lines.push(format!("          precision: {precision}"));
    }
    if let Some(scale) = rules.scale {
        lines.push(format!("          scale: {scale}"));
    }
    if let Some(before) = &rules.before {
        lines.push(format!("          before: {}", yaml_scalar_string(before)));
    }
    if let Some(after) = &rules.after {
        lines.push(format!("          after: {}", yaml_scalar_string(after)));
    }
    if rules.unique {
        lines.push("          unique: true".to_string());
    }
}

fn render_endpoint_backing(backing: &AgentEndpointBackingAnswer, lines: &mut Vec<String>) {
    if backing.actions.is_empty()
        && backing.events.is_empty()
        && backing.flows.is_empty()
        && backing.policies.is_empty()
        && backing.approvals.is_empty()
    {
        return;
    }

    lines.push("    backing:".to_string());
    render_string_list("      actions", &backing.actions, lines);
    render_string_list("      events", &backing.events, lines);
    if !backing.flows.is_empty() {
        render_string_list("      flows", &backing.flows, lines);
    }
    render_string_list("      policies", &backing.policies, lines);
    render_string_list("      approvals", &backing.approvals, lines);
}

fn render_string_list(section: &str, values: &[String], lines: &mut Vec<String>) {
    if values.is_empty() {
        lines.push(format!("{section}: []"));
    } else {
        lines.push(format!("{section}:"));
        for value in values {
            lines.push(format!(
                "{}- {}",
                " ".repeat(section.len() - section.trim_start().len() + 2),
                yaml_scalar_string(value)
            ));
        }
    }
}

fn render_json_value(value: &serde_json::Value, indent: usize, lines: &mut Vec<String>) {
    let spaces = " ".repeat(indent);
    match value {
        serde_json::Value::Object(map) => {
            if map.is_empty() {
                lines.push(format!("{spaces}{{}}"));
            } else {
                for (key, value) in map {
                    match value {
                        serde_json::Value::Object(_) | serde_json::Value::Array(_) => {
                            lines.push(format!("{spaces}{}:", yaml_key(key)));
                            render_json_value(value, indent + 2, lines);
                        }
                        _ => lines.push(format!(
                            "{spaces}{}: {}",
                            yaml_key(key),
                            yaml_scalar_value(value)
                        )),
                    }
                }
            }
        }
        serde_json::Value::Array(values) => {
            if values.is_empty() {
                lines.push(format!("{spaces}[]"));
            } else {
                for value in values {
                    match value {
                        serde_json::Value::Object(_) | serde_json::Value::Array(_) => {
                            lines.push(format!("{spaces}-"));
                            render_json_value(value, indent + 2, lines);
                        }
                        _ => lines.push(format!("{spaces}- {}", yaml_scalar_value(value))),
                    }
                }
            }
        }
        _ => lines.push(format!("{spaces}{}", yaml_scalar_value(value))),
    }
}

fn yaml_scalar_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "null".to_string(),
        serde_json::Value::Bool(value) => value.to_string(),
        serde_json::Value::Number(value) => value.to_string(),
        serde_json::Value::String(value) => yaml_scalar_string(value),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => {
            serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
        }
    }
}

fn yaml_key(value: &str) -> String {
    if value
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
        && yaml_plain_string(value)
    {
        value.to_string()
    } else {
        serde_json::to_string(value).expect("string serializes")
    }
}

fn yaml_plain_string(value: &str) -> bool {
    if value.parse::<f64>().is_ok()
        || matches!(
            value.to_ascii_lowercase().as_str(),
            "true" | "false" | "null" | "yes" | "no" | "on" | "off"
        )
    {
        return false;
    }
    matches!(serde_yaml::from_str::<serde_yaml::Value>(value), Ok(serde_yaml::Value::String(parsed)) if parsed == value)
}

fn yaml_scalar_string(value: &str) -> String {
    if !value.is_empty()
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | '/' | '{' | '}'))
        && yaml_plain_string(value)
    {
        value.to_string()
    } else {
        serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
    }
}

fn default_example_i18n_key(package_name: &str, parts: &[&str]) -> String {
    let mut segments = vec!["examples".to_string(), i18n_key_segment(package_name)];
    segments.extend(parts.iter().map(|part| i18n_key_segment(part)));
    segments.join(".")
}

fn i18n_key_segment(value: &str) -> String {
    let mut segment = String::new();
    let mut last_was_separator = false;
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            segment.push(ch.to_ascii_lowercase());
            last_was_separator = false;
        } else if !last_was_separator {
            segment.push('_');
            last_was_separator = true;
        }
    }
    let trimmed = segment.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "item".to_string()
    } else {
        trimmed
    }
}

fn build_launcher_handoff_manifest(
    resolved: &ResolvedAnswers,
) -> BTreeMap<&'static str, serde_json::Value> {
    let mut map = BTreeMap::new();
    map.insert(
        "handoff_kind",
        serde_json::Value::String("launcher".to_string()),
    );
    map.insert(
        "handoff_owner",
        serde_json::Value::String("gtc".to_string()),
    );
    map.insert(
        "handoff_role",
        serde_json::Value::String("extension-metadata".to_string()),
    );
    map.insert(
        "package_name",
        serde_json::Value::String(resolved.package_name.clone()),
    );
    map.insert(
        "package_version",
        serde_json::Value::String(resolved.package_version.clone()),
    );
    map.insert(
        "package_kind",
        serde_json::Value::String("greentic-sorla-package".to_string()),
    );
    map.insert(
        "ir_version",
        serde_json::Value::String("sorla-ir/v1".to_string()),
    );
    map.insert("locale", serde_json::Value::String(resolved.locale.clone()));
    map.insert("flow", serde_json::Value::String(resolved.flow.clone()));
    map.insert(
        "provider_repo",
        serde_json::Value::String("greentic-sorla-providers".to_string()),
    );
    map.insert(
        "binding_mode",
        serde_json::Value::String("abstract-category-resolution".to_string()),
    );
    map.insert(
        "locale_metadata",
        serde_json::json!({
            "default_locale": resolved.locale,
            "fallback_locale": "en",
            "schema_localized": true
        }),
    );
    map.insert(
        "compatibility_metadata",
        serde_json::json!({
            "schema_version": resolved.schema_version,
            "wizard_version": env!("CARGO_PKG_VERSION"),
            "supports_partial_answers": true,
            "generated_content_strategy": "rewrite-generated-blocks-only",
            "user_content_strategy": "preserve-outside-generated-blocks",
        }),
    );
    map.insert(
        "provider_requirement_declarations",
        serde_json::to_value(build_provider_handoff_manifest(resolved))
            .expect("provider requirement manifest is serializable"),
    );
    map.insert(
        "gtc_handoff",
        serde_json::json!({
            "stage": "launcher",
            "owner": "gtc",
            "final_assembly_owner": "gtc",
        }),
    );
    map.insert(
        "artifacts",
        serde_json::Value::Array(
            resolved
                .artifacts
                .iter()
                .cloned()
                .map(serde_json::Value::String)
                .collect(),
        ),
    );
    map
}

fn build_provider_handoff_manifest(
    resolved: &ResolvedAnswers,
) -> BTreeMap<&'static str, serde_json::Value> {
    let mut map = BTreeMap::new();
    map.insert(
        "handoff_kind",
        serde_json::Value::String("provider-requirements".to_string()),
    );
    map.insert(
        "handoff_owner",
        serde_json::Value::String("gtc".to_string()),
    );
    map.insert(
        "handoff_stage",
        serde_json::Value::String("launcher".to_string()),
    );
    map.insert(
        "provider_repo",
        serde_json::Value::String("greentic-sorla-providers".to_string()),
    );
    map.insert(
        "binding_mode",
        serde_json::Value::String("abstract-category-resolution".to_string()),
    );
    map.insert(
        "required_capability_categories",
        serde_json::json!([resolved.storage_category]),
    );

    let mut optional_capabilities = Vec::new();
    if let Some(category) = &resolved.external_ref_category {
        optional_capabilities.push(category.clone());
    }
    if let Some(category) = &resolved.agent_endpoint_provider_category {
        optional_capabilities.push(category.clone());
    }
    optional_capabilities.push("evidence-store".to_string());
    map.insert(
        "optional_capability_categories",
        serde_json::json!(optional_capabilities),
    );
    map.insert(
        "provider_requirement_declarations",
        serde_json::json!([
            {
                "name": "storage",
                "category": resolved.storage_category,
                "required": true,
            },
            {
                "name": "external_ref",
                "category": resolved.external_ref_category,
                "required": matches!(resolved.default_source.as_str(), "external" | "hybrid"),
            },
            {
                "name": "evidence",
                "category": "evidence-store",
                "required": false,
            },
            {
                "name": "agent_endpoint_handoff",
                "category": resolved.agent_endpoint_provider_category,
                "required": resolved.agent_endpoints_enabled,
            }
        ]),
    );
    map
}

fn build_locale_handoff_manifest(
    resolved: &ResolvedAnswers,
) -> BTreeMap<&'static str, serde_json::Value> {
    let mut map = BTreeMap::new();
    map.insert(
        "handoff_kind",
        serde_json::Value::String("locale".to_string()),
    );
    map.insert(
        "handoff_owner",
        serde_json::Value::String("gtc".to_string()),
    );
    map.insert(
        "handoff_stage",
        serde_json::Value::String("launcher".to_string()),
    );
    map.insert(
        "default_locale",
        serde_json::Value::String(resolved.locale.clone()),
    );
    map.insert(
        "fallback_locale",
        serde_json::Value::String("en".to_string()),
    );
    map.insert(
        "schema_version",
        serde_json::Value::String(resolved.schema_version.clone()),
    );
    map.insert(
        "reserved_core_keys",
        serde_json::json!([
            "wizard.title",
            "wizard.description",
            "wizard.section.title",
            "wizard.question.label",
            "wizard.question.help",
            "wizard.validation.message",
            "wizard.action.create.label",
            "wizard.action.update.label",
        ]),
    );
    map
}

fn build_interactive_qa_spec(locale: &str) -> serde_json::Value {
    serde_json::json!({
        "id": "greentic-sorla-wizard",
        "title": "Greentic SoRLa Wizard",
        "version": default_schema().schema_version,
        "description": "Interactive wizard for creating or updating a SoRLa package.",
        "presentation": {
            "default_locale": locale,
            "intro": "Answer the questions below to create or update a SoRLa package. Press Enter to accept defaults."
        },
        "progress_policy": {
            "skip_answered": true,
            "autofill_defaults": false,
            "treat_default_as_answered": false
        },
        "questions": [
            {
                "id": "flow",
                "type": "enum",
                "title": "Wizard flow",
                "title_i18n": { "key": "wizard.flow.label" },
                "description": "Choose whether to create a new package or update an existing generated package.",
                "required": true,
                "default_value": "create",
                "choices": ["create", "update"]
            },
            {
                "id": "output_dir",
                "type": "string",
                "title": "Output directory",
                "title_i18n": { "key": "wizard.output_dir.label" },
                "description": "Directory where sorla.yaml and generated handoff metadata will be written.",
                "required": true,
                "default_value": "."
            },
            {
                "id": "locale",
                "type": "string",
                "title": "Locale",
                "title_i18n": { "key": "wizard.locale.label" },
                "description": "Locale used for generated metadata and interactive prompts.",
                "required": false,
                "default_value": locale
            },
            {
                "id": "package_name",
                "type": "string",
                "title": "Package name",
                "title_i18n": { "key": "wizard.questions.package_name.label" },
                "description": "Stable source layout identifier written into sorla.yaml.",
                "required": true,
                "visible_if": {
                    "op": "eq",
                    "left": { "op": "answer", "path": "flow" },
                    "right": { "op": "literal", "value": "create" }
                }
            },
            {
                "id": "package_version",
                "type": "string",
                "title": "Package version",
                "title_i18n": { "key": "wizard.questions.package_version.label" },
                "description": "Version for the new source layout.",
                "required": true,
                "default_value": "0.1.0",
                "visible_if": {
                    "op": "eq",
                    "left": { "op": "answer", "path": "flow" },
                    "right": { "op": "literal", "value": "create" }
                }
            },
            {
                "id": "storage_category",
                "type": "enum",
                "title": "Storage provider category",
                "title_i18n": { "key": "wizard.questions.storage_provider.label" },
                "description": "Provider category required for source storage and generated handoff metadata.",
                "required": true,
                "default_value": "storage",
                "choices": ["storage"]
            },
            {
                "id": "default_source",
                "type": "enum",
                "title": "Default record source",
                "title_i18n": { "key": "wizard.questions.default_source.label" },
                "description": "Choose whether records are native, external, or hybrid.",
                "required": true,
                "default_value": "native",
                "choices": ["native", "external", "hybrid"]
            },
            {
                "id": "external_ref_system",
                "type": "string",
                "title": "External reference system",
                "title_i18n": { "key": "wizard.questions.external_system.label" },
                "description": "External system identifier used when the source layout references authoritative external records.",
                "required": true,
                "visible_if": {
                    "op": "or",
                    "expressions": [
                        {
                            "op": "eq",
                            "left": { "op": "answer", "path": "default_source" },
                            "right": { "op": "literal", "value": "external" }
                        },
                        {
                            "op": "eq",
                            "left": { "op": "answer", "path": "default_source" },
                            "right": { "op": "literal", "value": "hybrid" }
                        }
                    ]
                }
            },
            {
                "id": "external_ref_category",
                "type": "enum",
                "title": "External reference provider category",
                "title_i18n": { "key": "wizard.questions.external_ref_provider.label" },
                "description": "Provider category used to resolve external references.",
                "required": false,
                "default_value": "external-ref",
                "choices": ["external-ref"],
                "visible_if": {
                    "op": "or",
                    "expressions": [
                        {
                            "op": "eq",
                            "left": { "op": "answer", "path": "default_source" },
                            "right": { "op": "literal", "value": "external" }
                        },
                        {
                            "op": "eq",
                            "left": { "op": "answer", "path": "default_source" },
                            "right": { "op": "literal", "value": "hybrid" }
                        }
                    ]
                }
            },
            {
                "id": "events_enabled",
                "type": "boolean",
                "title": "Enable events",
                "title_i18n": { "key": "wizard.questions.events_enabled.label" },
                "description": "Generate event and projection placeholders for this source layout.",
                "required": true,
                "default_value": "true"
            },
            {
                "id": "projection_mode",
                "type": "enum",
                "title": "Projection mode",
                "title_i18n": { "key": "wizard.questions.projection_mode.label" },
                "description": "Projection strategy for generated source and handoff output.",
                "required": true,
                "default_value": "current-state",
                "choices": ["current-state", "audit-trail"]
            },
            {
                "id": "compatibility_mode",
                "type": "enum",
                "title": "Compatibility mode",
                "title_i18n": { "key": "wizard.questions.compatibility_mode.label" },
                "description": "Compatibility mode used for migration metadata.",
                "required": true,
                "default_value": "additive",
                "choices": ["additive", "backward-compatible", "breaking"]
            },
            {
                "id": "agent_endpoints_enabled",
                "type": "boolean",
                "title": "Expose agentic endpoints",
                "title_i18n": { "key": "wizard.questions.agent_endpoints_enabled.label" },
                "description": "Generate agent endpoint declarations in sorla.yaml.",
                "required": true,
                "default_value": "false"
            },
            {
                "id": "agent_endpoint_ids",
                "type": "string",
                "title": "Endpoint identifiers",
                "title_i18n": { "key": "wizard.questions.agent_endpoint_ids.label" },
                "description": "Comma-separated endpoint IDs, such as create_customer_contact.",
                "required": true,
                "visible_if": {
                    "op": "eq",
                    "left": { "op": "answer", "path": "agent_endpoints_enabled" },
                    "right": { "op": "literal", "value": true }
                }
            },
            {
                "id": "agent_endpoint_default_risk",
                "type": "enum",
                "title": "Default endpoint risk",
                "title_i18n": { "key": "wizard.questions.agent_endpoint_default_risk.label" },
                "description": "Risk level for generated agent endpoints.",
                "required": true,
                "default_value": "medium",
                "choices": ["low", "medium", "high"],
                "visible_if": {
                    "op": "eq",
                    "left": { "op": "answer", "path": "agent_endpoints_enabled" },
                    "right": { "op": "literal", "value": true }
                }
            },
            {
                "id": "agent_endpoint_default_approval",
                "type": "enum",
                "title": "Default approval behavior",
                "title_i18n": { "key": "wizard.questions.agent_endpoint_default_approval.label" },
                "description": "Approval behavior for generated agent endpoints.",
                "required": true,
                "default_value": "policy-driven",
                "choices": ["none", "optional", "required", "policy-driven"],
                "visible_if": {
                    "op": "eq",
                    "left": { "op": "answer", "path": "agent_endpoints_enabled" },
                    "right": { "op": "literal", "value": true }
                }
            },
            {
                "id": "agent_endpoint_exports",
                "type": "string",
                "title": "Agent-facing export targets",
                "title_i18n": { "key": "wizard.questions.agent_endpoint_exports.label" },
                "description": "Comma-separated export targets: openapi, arazzo, mcp, llms_txt.",
                "required": true,
                "default_value": "openapi,arazzo,mcp,llms_txt",
                "visible_if": {
                    "op": "eq",
                    "left": { "op": "answer", "path": "agent_endpoints_enabled" },
                    "right": { "op": "literal", "value": true }
                }
            },
            {
                "id": "agent_endpoint_provider_category",
                "type": "string",
                "title": "Default provider category",
                "title_i18n": { "key": "wizard.questions.agent_endpoint_provider_category.label" },
                "description": "Abstract provider category for downstream agent endpoint handoff.",
                "required": false,
                "default_value": "api-gateway",
                "visible_if": {
                    "op": "eq",
                    "left": { "op": "answer", "path": "agent_endpoints_enabled" },
                    "right": { "op": "literal", "value": true }
                }
            },
            {
                "id": "include_agent_tools",
                "type": "boolean",
                "title": "Include agent tools",
                "title_i18n": { "key": "wizard.questions.include_agent_tools.label" },
                "description": "Generate agent-tools.json as part of the artifact set.",
                "required": true,
                "default_value": "true"
            }
        ]
    })
}

#[cfg(feature = "cli")]
fn load_interactive_i18n(locale: &str) -> Option<ResolvedI18nMap> {
    let raw = included_locale_json(locale).or_else(|| included_locale_json("en"))?;
    let map = serde_json::from_str::<BTreeMap<String, String>>(raw).ok()?;
    let mut resolved = ResolvedI18nMap::new();
    for (key, value) in map {
        resolved.insert(key, value);
    }
    Some(resolved)
}

fn included_locale_json(locale: &str) -> Option<&'static str> {
    embedded_i18n::locale_json(locale)
}

#[cfg(feature = "cli")]
fn prompt_interactive_answer(
    question_id: &str,
    question: &serde_json::Value,
) -> Result<serde_json::Value, QaLibError> {
    let title = question
        .get("title")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(question_id);
    let description = question
        .get("description")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let kind = question
        .get("type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("string");
    let default = question.get("default");

    println!();
    println!("{title}");
    if !description.trim().is_empty() {
        println!("{description}");
    }
    if let Some(choices) = question
        .get("choices")
        .and_then(serde_json::Value::as_array)
    {
        let rendered = choices
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        if !rendered.is_empty() {
            println!("Choices: {rendered}");
        }
    }

    loop {
        print!("> ");
        io::stdout()
            .flush()
            .map_err(|err| QaLibError::Component(err.to_string()))?;
        let mut line = String::new();
        let read = io::stdin()
            .read_line(&mut line)
            .map_err(|err| QaLibError::Component(err.to_string()))?;
        if read == 0 {
            return Err(QaLibError::Component("stdin closed".to_string()));
        }

        let input = line.trim();
        if input.is_empty() {
            if let Some(default) = default {
                return default_value_for_kind(kind, default).ok_or_else(|| {
                    QaLibError::Component(format!(
                        "invalid default value for interactive question `{question_id}`"
                    ))
                });
            }
            if question
                .get("required")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
            {
                println!("A value is required.");
                continue;
            }
            return Ok(serde_json::Value::Null);
        }

        match kind {
            "string" => return Ok(serde_json::Value::String(input.to_string())),
            "boolean" => match input.to_ascii_lowercase().as_str() {
                "y" | "yes" | "true" | "1" => return Ok(serde_json::Value::Bool(true)),
                "n" | "no" | "false" | "0" => return Ok(serde_json::Value::Bool(false)),
                _ => {
                    println!("Enter yes or no.");
                    continue;
                }
            },
            "enum" => {
                let choices = question
                    .get("choices")
                    .and_then(serde_json::Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if choices
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .any(|choice| choice == input)
                {
                    return Ok(serde_json::Value::String(input.to_string()));
                }
                println!("Enter one of the listed choices.");
            }
            other => {
                return Err(QaLibError::Component(format!(
                    "unsupported interactive question type `{other}` for `{question_id}`"
                )));
            }
        }
    }
}

fn default_value_for_kind(kind: &str, value: &serde_json::Value) -> Option<serde_json::Value> {
    match kind {
        "string" | "enum" => value
            .as_str()
            .map(|text| serde_json::Value::String(text.to_string())),
        "boolean" => value
            .as_str()
            .and_then(|text| match text.to_ascii_lowercase().as_str() {
                "true" | "yes" | "y" | "1" => Some(serde_json::Value::Bool(true)),
                "false" | "no" | "n" | "0" => Some(serde_json::Value::Bool(false)),
                _ => None,
            }),
        _ => None,
    }
}

fn answers_document_from_qa_answers(answers: serde_json::Value) -> Result<AnswersDocument, String> {
    let object = answers
        .as_object()
        .ok_or_else(|| "interactive wizard did not produce an answers object".to_string())?;
    let flow = get_required_string(object, "flow")?;
    let output_dir = get_required_string(object, "output_dir")?;
    let locale = object
        .get("locale")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .filter(|value| !value.trim().is_empty());

    let package = if flow == "create" {
        Some(PackageAnswers {
            name: Some(get_required_string(object, "package_name")?),
            version: Some(get_required_string(object, "package_version")?),
            i18n_key: None,
        })
    } else {
        None
    };

    let default_source = get_required_string(object, "default_source")?;
    let external_ref_system = object
        .get("external_ref_system")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .filter(|value| !value.trim().is_empty());
    let external_ref_category = object
        .get("external_ref_category")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .filter(|value| !value.trim().is_empty());

    Ok(AnswersDocument {
        schema_version: default_schema().schema_version.to_string(),
        flow,
        output_dir,
        locale,
        package,
        providers: Some(ProviderAnswers {
            storage_category: Some(get_required_string(object, "storage_category")?),
            external_ref_category,
            hints: None,
        }),
        actions: Vec::new(),
        records: Some(RecordAnswers {
            default_source: Some(default_source),
            external_ref_system,
            items: Vec::new(),
        }),
        roles: Vec::new(),
        ontology: None,
        semantic_aliases: None,
        entity_linking: None,
        retrieval_bindings: None,
        events: Some(EventAnswers {
            enabled: Some(get_required_bool(object, "events_enabled")?),
            items: Vec::new(),
        }),
        projections: Some(ProjectionAnswers {
            mode: Some(get_required_string(object, "projection_mode")?),
            items: Vec::new(),
        }),
        operational_indexes: None,
        record_hierarchy: BTreeMap::new(),
        metrics: Some(MetricAnswers {
            enabled: Some(false),
            items: Vec::new(),
        }),
        provider_requirements: Vec::new(),
        policies: Vec::new(),
        approvals: Vec::new(),
        migrations: Some(MigrationAnswers {
            compatibility: Some(get_required_string(object, "compatibility_mode")?),
            items: Vec::new(),
        }),
        agent_endpoints: Some(AgentEndpointAnswers {
            infer_from_actions: None,
            enabled: Some(get_required_bool(object, "agent_endpoints_enabled")?),
            ids: object
                .get("agent_endpoint_ids")
                .and_then(serde_json::Value::as_str)
                .map(split_csv_answer),
            default_risk: object
                .get("agent_endpoint_default_risk")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            default_approval: object
                .get("agent_endpoint_default_approval")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            exports: object
                .get("agent_endpoint_exports")
                .and_then(serde_json::Value::as_str)
                .map(split_csv_answer),
            provider_category: object
                .get("agent_endpoint_provider_category")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
                .filter(|value| !value.trim().is_empty()),
            items: Vec::new(),
        }),
        output: Some(OutputAnswers {
            include_agent_tools: Some(get_required_bool(object, "include_agent_tools")?),
            artifacts: None,
        }),
    })
}

fn split_csv_answer(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .collect()
}

fn get_required_string(
    answers: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<String, String> {
    answers
        .get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| format!("interactive wizard did not produce required answer `{key}`"))
}

fn get_required_bool(
    answers: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<bool, String> {
    answers
        .get(key)
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| format!("interactive wizard did not produce required answer `{key}`"))
}

#[cfg(feature = "cli")]
fn format_qa_error(err: QaLibError) -> String {
    match err {
        QaLibError::NeedsInteraction => "wizard QA flow requires interactive input".to_string(),
        other => format!("wizard QA flow failed: {other}"),
    }
}

fn selected_locale(answer_locale: Option<&str>, previous_locale: Option<&str>) -> String {
    answer_locale
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .or_else(|| {
            std::env::var("SORLA_LOCALE")
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        })
        .or_else(|| previous_locale.map(str::to_string))
        .unwrap_or_else(|| "en".to_string())
}

fn sync_generated_artifacts(
    generated_dir: &Path,
    resolved: &ResolvedAnswers,
) -> Result<Vec<PathBuf>, String> {
    let mut desired = BTreeSet::new();
    let mut written = Vec::new();

    for artifact in &resolved.artifacts {
        let path = generated_dir.join(artifact);
        desired.insert(path.clone());
        write_artifact_file(&path, artifact, resolved)?;
        written.push(path);
    }

    if resolved.include_agent_tools
        && !resolved
            .artifacts
            .iter()
            .any(|artifact| artifact == "agent-tools.json")
    {
        let path = generated_dir.join("agent-tools.json");
        desired.insert(path.clone());
        write_artifact_file(&path, "agent-tools.json", resolved)?;
        written.push(path);
    }

    let known = default_artifacts()
        .into_iter()
        .map(|artifact| generated_dir.join(artifact))
        .collect::<Vec<_>>();
    for path in known {
        if path.exists() && !desired.contains(&path) {
            fs::remove_file(&path).map_err(|err| {
                format!(
                    "failed to remove stale generated file {}: {err}",
                    path.display()
                )
            })?;
        }
    }

    Ok(written)
}

fn write_artifact_file(
    path: &Path,
    artifact: &str,
    resolved: &ResolvedAnswers,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create directory {}: {err}", parent.display()))?;
    }

    if artifact == "agent-tools.json" {
        let provider_categories = [
            Some(resolved.storage_category.clone()),
            resolved.external_ref_category.clone(),
            resolved.agent_endpoint_provider_category.clone(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        let payload = serde_json::json!({
            "package": resolved.package_name,
            "locale": resolved.locale,
            "provider_categories": provider_categories,
            "agent_endpoints": resolved.agent_endpoint_ids,
        });
        let bytes = serde_json::to_vec_pretty(&payload).map_err(|err| err.to_string())?;
        fs::write(path, bytes)
            .map_err(|err| format!("failed to write generated file {}: {err}", path.display()))?;
        return Ok(());
    }

    if artifact == "provider-requirements.json" {
        let bytes = serde_json::to_vec_pretty(&build_provider_handoff_manifest(resolved))
            .map_err(|err| err.to_string())?;
        fs::write(path, bytes)
            .map_err(|err| format!("failed to write generated file {}: {err}", path.display()))?;
        return Ok(());
    }

    if artifact == "locale-manifest.json" {
        let bytes = serde_json::to_vec_pretty(&build_locale_handoff_manifest(resolved))
            .map_err(|err| err.to_string())?;
        fs::write(path, bytes)
            .map_err(|err| format!("failed to write generated file {}: {err}", path.display()))?;
        return Ok(());
    }

    let payload = serde_json::json!({
        "artifact": artifact,
        "package_name": resolved.package_name,
        "package_version": resolved.package_version,
        "default_source": resolved.default_source,
        "projection_mode": resolved.projection_mode,
        "compatibility_mode": resolved.compatibility_mode,
    });
    let mut bytes = Vec::new();
    ciborium::ser::into_writer(&payload, &mut bytes).map_err(|err| err.to_string())?;
    fs::write(path, bytes)
        .map_err(|err| format!("failed to write generated file {}: {err}", path.display()))?;
    Ok(())
}

fn relative_to_output(output_dir: &Path, path: &Path) -> String {
    path.strip_prefix(output_dir)
        .unwrap_or(path)
        .display()
        .to_string()
}

fn to_pascal_case(input: &str) -> String {
    input
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|segment| !segment.is_empty())
        .map(|segment| {
            let mut chars = segment.chars();
            match chars.next() {
                Some(first) => {
                    let mut value = String::new();
                    value.push(first.to_ascii_uppercase());
                    value.push_str(chars.as_str());
                    value
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join("")
}

fn title_from_identifier(input: &str) -> String {
    input
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|segment| !segment.is_empty())
        .map(|segment| segment.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn default_schema() -> WizardSchema {
    default_schema_for_locale(&selected_locale(None, None))
}

fn default_schema_for_locale(locale: &str) -> WizardSchema {
    WizardSchema {
        schema_version: "0.5",
        wizard_version: "0.5",
        package_version: "0.1.0",
        locale: locale.to_string(),
        fallback_locale: "en",
        supported_modes: vec![SchemaFlow::Create, SchemaFlow::Update],
        provider_repo: "greentic-sorla-providers",
        generated_content_strategy: "rewrite-generated-blocks-only",
        user_content_strategy: "preserve-outside-generated-blocks",
        artifact_references: vec![
            "model.cbor",
            "actions.cbor",
            "events.cbor",
            "projections.cbor",
            "policies.cbor",
            "approvals.cbor",
            "views.cbor",
            "external-sources.cbor",
            "compatibility.cbor",
            "provider-contract.cbor",
            "package-manifest.cbor",
            "agent-tools.json",
            "metrics.json",
            "provider-requirements.json",
            "locale-manifest.json",
        ],
        sections: vec![
            WizardSection {
                id: "package-bootstrap",
                title_key: "wizard.sections.package.title",
                description_key: "wizard.sections.package.description",
                flows: vec![SchemaFlow::Create],
                questions: vec![
                    WizardQuestion {
                        id: "package.name",
                        label_key: "wizard.questions.package_name.label",
                        help_key: Some("wizard.questions.package_name.help"),
                        kind: WizardQuestionKind::Text,
                        required: true,
                        default_value: None,
                        choices: vec![],
                        visibility: None,
                    },
                    WizardQuestion {
                        id: "package.version",
                        label_key: "wizard.questions.package_version.label",
                        help_key: Some("wizard.questions.package_version.help"),
                        kind: WizardQuestionKind::Text,
                        required: true,
                        default_value: Some("0.1.0"),
                        choices: vec![],
                        visibility: None,
                    },
                ],
            },
            WizardSection {
                id: "package-update",
                title_key: "wizard.sections.update.title",
                description_key: "wizard.sections.update.description",
                flows: vec![SchemaFlow::Update],
                questions: vec![
                    WizardQuestion {
                        id: "update.mode",
                        label_key: "wizard.questions.update_mode.label",
                        help_key: Some("wizard.questions.update_mode.help"),
                        kind: WizardQuestionKind::SingleSelect,
                        required: true,
                        default_value: Some("safe-update"),
                        choices: vec![
                            WizardChoice {
                                value: "safe-update",
                                label_key: "wizard.choices.update_mode.safe",
                            },
                            WizardChoice {
                                value: "refresh-generated",
                                label_key: "wizard.choices.update_mode.refresh",
                            },
                        ],
                        visibility: None,
                    },
                    WizardQuestion {
                        id: "update.partial_answers",
                        label_key: "wizard.questions.partial_answers.label",
                        help_key: Some("wizard.questions.partial_answers.help"),
                        kind: WizardQuestionKind::Boolean,
                        required: true,
                        default_value: Some("true"),
                        choices: vec![],
                        visibility: None,
                    },
                ],
            },
            WizardSection {
                id: "provider-requirements",
                title_key: "wizard.sections.providers.title",
                description_key: "wizard.sections.providers.description",
                flows: vec![SchemaFlow::Create, SchemaFlow::Update],
                questions: vec![
                    WizardQuestion {
                        id: "providers.storage.category",
                        label_key: "wizard.questions.storage_provider.label",
                        help_key: Some("wizard.questions.storage_provider.help"),
                        kind: WizardQuestionKind::SingleSelect,
                        required: true,
                        default_value: Some("storage"),
                        choices: vec![WizardChoice {
                            value: "storage",
                            label_key: "wizard.choices.provider_category.storage",
                        }],
                        visibility: None,
                    },
                    WizardQuestion {
                        id: "providers.external_ref.category",
                        label_key: "wizard.questions.external_ref_provider.label",
                        help_key: Some("wizard.questions.external_ref_provider.help"),
                        kind: WizardQuestionKind::SingleSelect,
                        required: false,
                        default_value: Some("external-ref"),
                        choices: vec![WizardChoice {
                            value: "external-ref",
                            label_key: "wizard.choices.provider_category.external_ref",
                        }],
                        visibility: Some(SchemaVisibility {
                            depends_on: "records.has_external_or_hybrid",
                            equals: "true",
                        }),
                    },
                    WizardQuestion {
                        id: "providers.hints",
                        label_key: "wizard.questions.provider_hints.label",
                        help_key: Some("wizard.questions.provider_hints.help"),
                        kind: WizardQuestionKind::TextList,
                        required: false,
                        default_value: None,
                        choices: vec![],
                        visibility: None,
                    },
                ],
            },
            WizardSection {
                id: "external-sources",
                title_key: "wizard.sections.external_sources.title",
                description_key: "wizard.sections.external_sources.description",
                flows: vec![SchemaFlow::Create, SchemaFlow::Update],
                questions: vec![
                    WizardQuestion {
                        id: "records.default_source",
                        label_key: "wizard.questions.default_source.label",
                        help_key: Some("wizard.questions.default_source.help"),
                        kind: WizardQuestionKind::SingleSelect,
                        required: true,
                        default_value: Some("native"),
                        choices: vec![
                            WizardChoice {
                                value: "native",
                                label_key: "wizard.choices.record_source.native",
                            },
                            WizardChoice {
                                value: "external",
                                label_key: "wizard.choices.record_source.external",
                            },
                            WizardChoice {
                                value: "hybrid",
                                label_key: "wizard.choices.record_source.hybrid",
                            },
                        ],
                        visibility: None,
                    },
                    WizardQuestion {
                        id: "records.external_ref.system",
                        label_key: "wizard.questions.external_system.label",
                        help_key: Some("wizard.questions.external_system.help"),
                        kind: WizardQuestionKind::Text,
                        required: false,
                        default_value: None,
                        choices: vec![],
                        visibility: Some(SchemaVisibility {
                            depends_on: "records.default_source",
                            equals: "external-or-hybrid",
                        }),
                    },
                ],
            },
            WizardSection {
                id: "events-projections",
                title_key: "wizard.sections.events.title",
                description_key: "wizard.sections.events.description",
                flows: vec![SchemaFlow::Create, SchemaFlow::Update],
                questions: vec![
                    WizardQuestion {
                        id: "events.enabled",
                        label_key: "wizard.questions.events_enabled.label",
                        help_key: Some("wizard.questions.events_enabled.help"),
                        kind: WizardQuestionKind::Boolean,
                        required: true,
                        default_value: Some("true"),
                        choices: vec![],
                        visibility: None,
                    },
                    WizardQuestion {
                        id: "projections.mode",
                        label_key: "wizard.questions.projection_mode.label",
                        help_key: Some("wizard.questions.projection_mode.help"),
                        kind: WizardQuestionKind::SingleSelect,
                        required: true,
                        default_value: Some("current-state"),
                        choices: vec![
                            WizardChoice {
                                value: "current-state",
                                label_key: "wizard.choices.projection_mode.current_state",
                            },
                            WizardChoice {
                                value: "audit-trail",
                                label_key: "wizard.choices.projection_mode.audit_trail",
                            },
                        ],
                        visibility: None,
                    },
                ],
            },
            WizardSection {
                id: "metrics",
                title_key: "wizard.sections.metrics.title",
                description_key: "wizard.sections.metrics.description",
                flows: vec![SchemaFlow::Create, SchemaFlow::Update],
                questions: vec![
                    WizardQuestion {
                        id: "metrics.enabled",
                        label_key: "wizard.questions.metrics_enabled.label",
                        help_key: Some("wizard.questions.metrics_enabled.help"),
                        kind: WizardQuestionKind::Boolean,
                        required: false,
                        default_value: Some("false"),
                        choices: vec![],
                        visibility: None,
                    },
                    WizardQuestion {
                        id: "metrics.names",
                        label_key: "wizard.questions.metric_names.label",
                        help_key: Some("wizard.questions.metric_names.help"),
                        kind: WizardQuestionKind::TextList,
                        required: false,
                        default_value: None,
                        choices: vec![],
                        visibility: Some(SchemaVisibility {
                            depends_on: "metrics.enabled",
                            equals: "true",
                        }),
                    },
                    WizardQuestion {
                        id: "metrics.grains",
                        label_key: "wizard.questions.metric_grains.label",
                        help_key: Some("wizard.questions.metric_grains.help"),
                        kind: WizardQuestionKind::MultiSelect,
                        required: false,
                        default_value: Some("month"),
                        choices: vec![
                            WizardChoice {
                                value: "hour",
                                label_key: "wizard.choices.metric_grain.hour",
                            },
                            WizardChoice {
                                value: "day",
                                label_key: "wizard.choices.metric_grain.day",
                            },
                            WizardChoice {
                                value: "week",
                                label_key: "wizard.choices.metric_grain.week",
                            },
                            WizardChoice {
                                value: "month",
                                label_key: "wizard.choices.metric_grain.month",
                            },
                            WizardChoice {
                                value: "quarter",
                                label_key: "wizard.choices.metric_grain.quarter",
                            },
                            WizardChoice {
                                value: "year",
                                label_key: "wizard.choices.metric_grain.year",
                            },
                        ],
                        visibility: Some(SchemaVisibility {
                            depends_on: "metrics.enabled",
                            equals: "true",
                        }),
                    },
                ],
            },
            WizardSection {
                id: "ontology",
                title_key: "wizard.sections.ontology.title",
                description_key: "wizard.sections.ontology.description",
                flows: vec![SchemaFlow::Create, SchemaFlow::Update],
                questions: vec![
                    WizardQuestion {
                        id: "ontology.schema",
                        label_key: "wizard.questions.ontology_schema.label",
                        help_key: Some("wizard.questions.ontology_schema.help"),
                        kind: WizardQuestionKind::Text,
                        required: false,
                        default_value: Some("greentic.sorla.ontology.v1"),
                        choices: vec![],
                        visibility: None,
                    },
                    WizardQuestion {
                        id: "ontology.concepts",
                        label_key: "wizard.questions.ontology_concepts.label",
                        help_key: Some("wizard.questions.ontology_concepts.help"),
                        kind: WizardQuestionKind::TextList,
                        required: false,
                        default_value: None,
                        choices: vec![],
                        visibility: None,
                    },
                    WizardQuestion {
                        id: "ontology.relationships",
                        label_key: "wizard.questions.ontology_relationships.label",
                        help_key: Some("wizard.questions.ontology_relationships.help"),
                        kind: WizardQuestionKind::TextList,
                        required: false,
                        default_value: None,
                        choices: vec![],
                        visibility: None,
                    },
                    WizardQuestion {
                        id: "retrieval_bindings.scopes",
                        label_key: "wizard.questions.retrieval_bindings_scopes.label",
                        help_key: Some("wizard.questions.retrieval_bindings_scopes.help"),
                        kind: WizardQuestionKind::TextList,
                        required: false,
                        default_value: None,
                        choices: vec![],
                        visibility: None,
                    },
                ],
            },
            WizardSection {
                id: "compatibility",
                title_key: "wizard.sections.compatibility.title",
                description_key: "wizard.sections.compatibility.description",
                flows: vec![SchemaFlow::Create, SchemaFlow::Update],
                questions: vec![WizardQuestion {
                    id: "migrations.compatibility",
                    label_key: "wizard.questions.compatibility_mode.label",
                    help_key: Some("wizard.questions.compatibility_mode.help"),
                    kind: WizardQuestionKind::SingleSelect,
                    required: true,
                    default_value: Some("additive"),
                    choices: vec![
                        WizardChoice {
                            value: "additive",
                            label_key: "wizard.choices.compatibility.additive",
                        },
                        WizardChoice {
                            value: "backward-compatible",
                            label_key: "wizard.choices.compatibility.backward_compatible",
                        },
                        WizardChoice {
                            value: "breaking",
                            label_key: "wizard.choices.compatibility.breaking",
                        },
                    ],
                    visibility: None,
                }],
            },
            WizardSection {
                id: "agent-endpoints",
                title_key: "wizard.sections.agent_endpoints.title",
                description_key: "wizard.sections.agent_endpoints.description",
                flows: vec![SchemaFlow::Create, SchemaFlow::Update],
                questions: vec![
                    WizardQuestion {
                        id: "agent_endpoints.enabled",
                        label_key: "wizard.questions.agent_endpoints_enabled.label",
                        help_key: Some("wizard.questions.agent_endpoints_enabled.help"),
                        kind: WizardQuestionKind::Boolean,
                        required: true,
                        default_value: Some("false"),
                        choices: vec![],
                        visibility: None,
                    },
                    WizardQuestion {
                        id: "agent_endpoints.ids",
                        label_key: "wizard.questions.agent_endpoint_ids.label",
                        help_key: Some("wizard.questions.agent_endpoint_ids.help"),
                        kind: WizardQuestionKind::TextList,
                        required: false,
                        default_value: None,
                        choices: vec![],
                        visibility: Some(SchemaVisibility {
                            depends_on: "agent_endpoints.enabled",
                            equals: "true",
                        }),
                    },
                    WizardQuestion {
                        id: "agent_endpoints.default_risk",
                        label_key: "wizard.questions.agent_endpoint_default_risk.label",
                        help_key: Some("wizard.questions.agent_endpoint_default_risk.help"),
                        kind: WizardQuestionKind::SingleSelect,
                        required: true,
                        default_value: Some("medium"),
                        choices: vec![
                            WizardChoice {
                                value: "low",
                                label_key: "wizard.choices.agent_endpoint_risk.low",
                            },
                            WizardChoice {
                                value: "medium",
                                label_key: "wizard.choices.agent_endpoint_risk.medium",
                            },
                            WizardChoice {
                                value: "high",
                                label_key: "wizard.choices.agent_endpoint_risk.high",
                            },
                        ],
                        visibility: Some(SchemaVisibility {
                            depends_on: "agent_endpoints.enabled",
                            equals: "true",
                        }),
                    },
                    WizardQuestion {
                        id: "agent_endpoints.default_approval",
                        label_key: "wizard.questions.agent_endpoint_default_approval.label",
                        help_key: Some("wizard.questions.agent_endpoint_default_approval.help"),
                        kind: WizardQuestionKind::SingleSelect,
                        required: true,
                        default_value: Some("policy-driven"),
                        choices: vec![
                            WizardChoice {
                                value: "none",
                                label_key: "wizard.choices.agent_endpoint_approval.none",
                            },
                            WizardChoice {
                                value: "optional",
                                label_key: "wizard.choices.agent_endpoint_approval.optional",
                            },
                            WizardChoice {
                                value: "required",
                                label_key: "wizard.choices.agent_endpoint_approval.required",
                            },
                            WizardChoice {
                                value: "policy-driven",
                                label_key: "wizard.choices.agent_endpoint_approval.policy_driven",
                            },
                        ],
                        visibility: Some(SchemaVisibility {
                            depends_on: "agent_endpoints.enabled",
                            equals: "true",
                        }),
                    },
                    WizardQuestion {
                        id: "agent_endpoints.exports",
                        label_key: "wizard.questions.agent_endpoint_exports.label",
                        help_key: Some("wizard.questions.agent_endpoint_exports.help"),
                        kind: WizardQuestionKind::MultiSelect,
                        required: true,
                        default_value: Some("openapi,arazzo,mcp,llms_txt"),
                        choices: vec![
                            WizardChoice {
                                value: "openapi",
                                label_key: "wizard.choices.agent_endpoint_export.openapi",
                            },
                            WizardChoice {
                                value: "arazzo",
                                label_key: "wizard.choices.agent_endpoint_export.arazzo",
                            },
                            WizardChoice {
                                value: "mcp",
                                label_key: "wizard.choices.agent_endpoint_export.mcp",
                            },
                            WizardChoice {
                                value: "llms_txt",
                                label_key: "wizard.choices.agent_endpoint_export.llms_txt",
                            },
                        ],
                        visibility: Some(SchemaVisibility {
                            depends_on: "agent_endpoints.enabled",
                            equals: "true",
                        }),
                    },
                    WizardQuestion {
                        id: "agent_endpoints.provider_category",
                        label_key: "wizard.questions.agent_endpoint_provider_category.label",
                        help_key: Some("wizard.questions.agent_endpoint_provider_category.help"),
                        kind: WizardQuestionKind::Text,
                        required: false,
                        default_value: Some("api-gateway"),
                        choices: vec![],
                        visibility: Some(SchemaVisibility {
                            depends_on: "agent_endpoints.enabled",
                            equals: "true",
                        }),
                    },
                ],
            },
            WizardSection {
                id: "output-preferences",
                title_key: "wizard.sections.output.title",
                description_key: "wizard.sections.output.description",
                flows: vec![SchemaFlow::Create, SchemaFlow::Update],
                questions: vec![
                    WizardQuestion {
                        id: "output.include_agent_tools",
                        label_key: "wizard.questions.include_agent_tools.label",
                        help_key: Some("wizard.questions.include_agent_tools.help"),
                        kind: WizardQuestionKind::Boolean,
                        required: true,
                        default_value: Some("true"),
                        choices: vec![],
                        visibility: None,
                    },
                    WizardQuestion {
                        id: "output.artifacts",
                        label_key: "wizard.questions.output_artifacts.label",
                        help_key: Some("wizard.questions.output_artifacts.help"),
                        kind: WizardQuestionKind::MultiSelect,
                        required: true,
                        default_value: Some(
                            "model.cbor,actions.cbor,events.cbor,projections.cbor,policies.cbor,approvals.cbor,views.cbor,external-sources.cbor,compatibility.cbor,provider-contract.cbor,package-manifest.cbor,agent-tools.json,provider-requirements.json,locale-manifest.json",
                        ),
                        choices: vec![
                            WizardChoice {
                                value: "model.cbor",
                                label_key: "wizard.artifacts.model.cbor",
                            },
                            WizardChoice {
                                value: "actions.cbor",
                                label_key: "wizard.artifacts.actions.cbor",
                            },
                            WizardChoice {
                                value: "events.cbor",
                                label_key: "wizard.artifacts.events.cbor",
                            },
                            WizardChoice {
                                value: "projections.cbor",
                                label_key: "wizard.artifacts.projections.cbor",
                            },
                            WizardChoice {
                                value: "policies.cbor",
                                label_key: "wizard.artifacts.policies.cbor",
                            },
                            WizardChoice {
                                value: "approvals.cbor",
                                label_key: "wizard.artifacts.approvals.cbor",
                            },
                            WizardChoice {
                                value: "views.cbor",
                                label_key: "wizard.artifacts.views.cbor",
                            },
                            WizardChoice {
                                value: "external-sources.cbor",
                                label_key: "wizard.artifacts.external-sources.cbor",
                            },
                            WizardChoice {
                                value: "compatibility.cbor",
                                label_key: "wizard.artifacts.compatibility.cbor",
                            },
                            WizardChoice {
                                value: "provider-contract.cbor",
                                label_key: "wizard.artifacts.provider-contract.cbor",
                            },
                            WizardChoice {
                                value: "package-manifest.cbor",
                                label_key: "wizard.artifacts.package-manifest.cbor",
                            },
                            WizardChoice {
                                value: "agent-tools.json",
                                label_key: "wizard.artifacts.agent-tools.json",
                            },
                            WizardChoice {
                                value: "provider-requirements.json",
                                label_key: "wizard.artifacts.provider-requirements.json",
                            },
                            WizardChoice {
                                value: "locale-manifest.json",
                                label_key: "wizard.artifacts.locale-manifest.json",
                            },
                        ],
                        visibility: None,
                    },
                ],
            },
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[cfg(feature = "cli")]
    #[test]
    fn greentic_llm_prompt_supports_multiple_providers() {
        let supported = greentic_llm::ProviderKind::all()
            .iter()
            .map(greentic_llm::ProviderKind::as_str)
            .collect::<Vec<_>>();

        assert!(supported.contains(&"openai"));
        assert!(supported.contains(&"anthropic"));
        assert!(supported.contains(&"ollama"));
        assert!(supported.contains(&"groq"));
        assert!(prompt_llm_provider_error("bogus", "unknown provider").contains("anthropic"));
    }

    #[cfg(feature = "cli")]
    #[test]
    fn greentic_llm_prompt_converts_json_schema_to_system_instruction() {
        let messages = prompt_llm_chat_messages(
            "Return JSON.".to_string(),
            vec![prompt::LlmMessage {
                role: prompt::LlmRole::User,
                content: "Build a plan.".to_string(),
            }],
            Some(prompt::LlmResponseFormat::JsonSchema {
                name: "strict_test".to_string(),
                schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "answer": { "type": "string" }
                    },
                    "required": ["answer"],
                    "additionalProperties": false
                }),
                strict: true,
            }),
        );

        assert_eq!(messages[0].role, greentic_llm::MessageRole::System);
        assert!(messages[0].content.contains("schema `strict_test`"));
        assert!(messages[0].content.contains("\"required\": ["));
        assert_eq!(messages[1].role, greentic_llm::MessageRole::User);
    }

    #[cfg(feature = "cli")]
    #[test]
    fn greentic_llm_prompt_normalizes_provider_base_url() {
        assert_eq!(
            normalize_prompt_llm_base_url("https://api.openai.com/v1/chat/completions".to_string()),
            "https://api.openai.com/v1"
        );
        assert_eq!(
            normalize_prompt_llm_base_url("http://localhost:11434/".to_string()),
            "http://localhost:11434"
        );
    }

    #[test]
    fn create_and_update_generation_keep_required_endpoint_inputs_first() {
        let input: serde_json::Value = serde_json::from_str(include_str!(
            "../examples/answers/create_agent_endpoints.json"
        ))
        .unwrap();
        let mut answers: AnswersDocument = serde_json::from_value(input).unwrap();
        let fields = vec![
            FieldAnswer {
                name: "optional_a".into(),
                type_name: "string".into(),
                required: Some(false),
                ..FieldAnswer::default()
            },
            FieldAnswer {
                name: "required_a".into(),
                type_name: "uuid".into(),
                required: Some(true),
                ..FieldAnswer::default()
            },
            FieldAnswer {
                name: "optional_b".into(),
                type_name: "integer".into(),
                required: Some(false),
                ..FieldAnswer::default()
            },
            FieldAnswer {
                name: "required_b".into(),
                type_name: "boolean".into(),
                required: Some(true),
                ..FieldAnswer::default()
            },
        ];
        answers.agent_endpoints.as_mut().unwrap().items = vec![AgentEndpointItemAnswer {
            id: "create_contact".into(),
            title: "Create contact".into(),
            intent: "Create a contact".into(),
            inputs: fields.clone(),
            ..AgentEndpointItemAnswer::default()
        }];
        let created = resolve_create_answers(&answers).unwrap();
        let updated = resolve_update_answers(&answers, created.clone()).unwrap();
        for resolved in [&created, &updated] {
            let sorted = &resolved.agent_endpoint_items[0].inputs;
            assert_eq!(
                sorted
                    .iter()
                    .map(|field| field.name.as_str())
                    .collect::<Vec<_>>(),
                ["required_a", "required_b", "optional_a", "optional_b"]
            );
            for field in &fields {
                assert!(sorted.contains(field), "input contract changed");
            }
        }
    }

    #[test]
    fn endpoint_output_rendering_omits_record_and_input_only_properties() {
        let mut lines = Vec::new();
        render_schema_fields(
            "    outputs",
            &[FieldAnswer {
                name: "site_id".into(),
                type_name: "uuid".into(),
                required: Some(true),
                sensitive: Some(false),
                default: serde_json::json!("unused"),
                authority: Some("local".into()),
                description: Some("The created site identifier.".into()),
                ..FieldAnswer::default()
            }],
            &mut lines,
            false,
            None,
            "agent_endpoints",
            "create_site",
        );
        let output: serde_yaml::Value = serde_yaml::from_str(&lines.join("\n")).unwrap();
        assert_eq!(output["outputs"][0]["name"].as_str(), Some("site_id"));
        assert_eq!(
            output["outputs"][0]["description"].as_str(),
            Some("The created site identifier.")
        );
        for property in ["required", "sensitive", "default", "authority"] {
            assert!(
                output["outputs"][0].get(property).is_none(),
                "invalid output property {property}"
            );
        }
    }

    #[test]
    fn action_endpoint_inference_uses_join_record_for_link_actions() {
        let action = NamedAnswer {
            name: "link_b_to_c".to_string(),
            description: Some("Link b to c.".to_string()),
            ..NamedAnswer::default()
        };
        let records = vec![
            RecordItemAnswer {
                name: "entity_b".to_string(),
                fields: vec![FieldAnswer {
                    name: "entity_b_id".to_string(),
                    type_name: "string".to_string(),
                    ..FieldAnswer::default()
                }],
                ..RecordItemAnswer::default()
            },
            RecordItemAnswer {
                name: "join_bc".to_string(),
                fields: vec![
                    FieldAnswer {
                        name: "entity_b_id".to_string(),
                        type_name: "string".to_string(),
                        references: Some(FieldReferenceAnswer {
                            record: "entity_b".to_string(),
                            field: "entity_b_id".to_string(),
                        }),
                        ..FieldAnswer::default()
                    },
                    FieldAnswer {
                        name: "entity_c_id".to_string(),
                        type_name: "string".to_string(),
                        references: Some(FieldReferenceAnswer {
                            record: "entity_c".to_string(),
                            field: "entity_c_id".to_string(),
                        }),
                        ..FieldAnswer::default()
                    },
                ],
                ..RecordItemAnswer::default()
            },
        ];

        let endpoints = action_endpoints_from_answers(&[action], &records);

        assert_eq!(
            endpoints[0]
                .inputs
                .iter()
                .map(|field| field.name.as_str())
                .collect::<Vec<_>>(),
            ["entity_b_id", "entity_c_id"]
        );
        assert!(
            endpoints[0]
                .inputs
                .iter()
                .all(|field| field.required == Some(true))
        );
        assert!(
            endpoints[0]
                .inputs
                .iter()
                .all(|field| field.references.is_none())
        );
    }

    #[test]
    fn create_and_read_actions_do_not_require_fields_the_caller_cannot_supply() {
        let field = |name: &str, type_name: &str, required: bool| FieldAnswer {
            name: name.to_string(),
            type_name: type_name.to_string(),
            required: Some(required),
            ..FieldAnswer::default()
        };
        let records = vec![RecordItemAnswer {
            name: "ticket".to_string(),
            fields: vec![
                field("id", "uuid", true),
                field("title", "string", true),
                field("customer_email", "email", true),
                field("note", "string", false),
                field("created_at", "datetime", true),
                field("closed_at", "datetime", true),
            ],
            ..RecordItemAnswer::default()
        }];
        let action = |name: &str| NamedAnswer {
            name: name.to_string(),
            ..NamedAnswer::default()
        };
        let required = |endpoint: &AgentEndpointItemAnswer| {
            endpoint
                .inputs
                .iter()
                .filter(|field| field.required == Some(true))
                .map(|field| field.name.clone())
                .collect::<Vec<_>>()
        };

        let endpoints = action_endpoints_from_answers(
            &[
                action("create_ticket"),
                action("get_ticket_by_id"),
                action("list_open_tickets"),
                action("close_ticket"),
            ],
            &records,
        );

        assert_eq!(required(&endpoints[0]), ["title", "customer_email"]);
        assert_eq!(endpoints[0].inputs.len(), 6, "create keeps every field");
        assert_eq!(required(&endpoints[1]), ["id"]);
        assert!(required(&endpoints[2]).is_empty());
        assert_eq!(required(&endpoints[3]), ["id"]);
        assert_eq!(endpoints[3].inputs.len(), 1, "close takes only the id");
    }

    #[test]
    fn action_endpoint_inference_adds_bulk_items_input_without_record_target() {
        let action = NamedAnswer {
            name: "bulk_import_entities".to_string(),
            ..NamedAnswer::default()
        };

        let endpoints = action_endpoints_from_answers(&[action], &[]);

        assert_eq!(endpoints[0].inputs.len(), 1);
        assert_eq!(endpoints[0].inputs[0].name, "items");
        assert_eq!(endpoints[0].inputs[0].type_name, "array");
        assert_eq!(endpoints[0].inputs[0].required, Some(true));
    }

    #[test]
    fn public_help_includes_wizard_and_pack_surface() {
        let help = Cli::command().render_long_help().to_string();
        assert!(help.contains("wizard"));
        assert!(help.contains("prompt"));
        assert!(help.contains("--schema"));
        assert!(help.contains("--answers"));
        assert!(help.contains("--pack-out"));
        assert!(help.contains("--answers-out"));
        assert!(help.contains("--sorla-yaml"));
        assert!(help.contains("--llm-provider"));
        assert!(help.contains("pack"));
        assert!(help.contains("--out"));
        assert!(!help.contains("__inspect-product-shape"));
    }

    #[test]
    fn prompt_command_parses_provider_options_without_no_llm() {
        let cli = Cli::try_parse_from([
            "greentic-sorla",
            "prompt",
            "Build a landlord tenant system",
            "--answers-out",
            "answers.json",
            "--llm-provider",
            "fake",
            "--llm-model",
            "fixture",
            "--only-errors",
            "--staged",
        ])
        .expect("prompt command parses");
        let Commands::Prompt(args) = cli.command else {
            panic!("expected prompt command");
        };
        assert_eq!(
            args.prompt_text.as_deref(),
            Some("Build a landlord tenant system")
        );
        assert!(args.prompt_file.is_none());
        assert_eq!(args.answers_out, PathBuf::from("answers.json"));
        assert_eq!(args.llm_provider.as_deref(), Some("fake"));
        assert!(args.sorla_yaml.is_none());
        assert!(args.only_errors);
        assert!(args.staged);

        let cli = Cli::try_parse_from([
            "greentic-sorla",
            "prompt",
            "--prompt",
            "prompt.txt",
            "--llm-provider",
            "fake",
        ])
        .expect("prompt file command parses");
        let Commands::Prompt(args) = cli.command else {
            panic!("expected prompt command");
        };
        assert!(args.prompt_text.is_none());
        assert_eq!(args.prompt_file, Some(PathBuf::from("prompt.txt")));

        let err = Cli::try_parse_from([
            "greentic-sorla",
            "prompt",
            "inline prompt",
            "--prompt",
            "prompt.txt",
            "--llm-provider",
            "fake",
        ])
        .expect_err("prompt text and prompt file should conflict");
        assert!(err.to_string().contains("cannot be used with"));

        let err = Cli::try_parse_from(["greentic-sorla", "prompt", "--no-llm"])
            .expect_err("prompt command should not accept --no-llm");
        assert!(err.to_string().contains("unexpected argument"));
    }

    #[test]
    fn resumed_prompt_auto_generates_from_review_phases() {
        fn state_with_phase(phase: prompt::PromptPhase) -> prompt::PromptSessionState {
            prompt::PromptSessionState {
                session_id: "session-1".to_string(),
                phase,
                llm: None,
                business_prompt: Some("Build a system of record.".to_string()),
                answers_so_far: Vec::new(),
                questions: Vec::new(),
                assumptions: Vec::new(),
                draft_model: None,
                staged_answers: false,
                update_package: None,
            }
        }

        assert_eq!(
            resumed_auto_user_message(&state_with_phase(prompt::PromptPhase::ReviewingDesignPlan))
                .as_deref(),
            Some("generate answers")
        );
        assert_eq!(
            resumed_auto_user_message(&state_with_phase(
                prompt::PromptPhase::ReadyToGenerateAnswers
            ))
            .as_deref(),
            Some("generate answers")
        );
        assert_eq!(
            resumed_auto_user_message(&state_with_phase(prompt::PromptPhase::ReviewingDomainModel))
                .as_deref(),
            Some("generate answers")
        );
        assert_eq!(
            resumed_auto_user_message(&state_with_phase(prompt::PromptPhase::GeneratingAnswers))
                .as_deref(),
            Some("generate answers")
        );
        assert_eq!(
            resumed_auto_user_message(&state_with_phase(prompt::PromptPhase::AskingQuestions)),
            None
        );
        assert_eq!(
            resumed_auto_user_message(&state_with_phase(prompt::PromptPhase::Completed)),
            None
        );
    }

    #[test]
    fn prompt_cli_reads_prompt_file() {
        let dir = unique_temp_dir();
        fs::create_dir_all(&dir).unwrap();
        let prompt_path = dir.join("prompt.txt");
        fs::write(&prompt_path, "\nBuild a customer support SoR\n").unwrap();
        let catalog = locale_catalog("en").unwrap_or_default();
        let fallback = locale_catalog("en").unwrap_or_default();

        assert_eq!(
            read_prompt_file(
                &prompt_path,
                &catalog,
                &fallback,
                "business prompt must not be empty"
            )
            .unwrap(),
            "Build a customer support SoR"
        );

        fs::write(&prompt_path, "   \n").unwrap();
        assert_eq!(
            read_prompt_file(
                &prompt_path,
                &catalog,
                &fallback,
                "business prompt must not be empty"
            )
            .unwrap_err(),
            "business prompt must not be empty"
        );
    }

    #[test]
    fn prompt_cli_rewrites_default_output_dir_next_to_answers_file() {
        let mut answers = serde_json::json!({
            "output_dir": "target/greentic-sorla-prompt-generated"
        });
        set_prompt_cli_output_dir(&mut answers, Path::new("/tmp/example/answers.json"));
        assert_eq!(answers["output_dir"], "/tmp/example/sorla-output");
        assert_eq!(
            default_prompt_pack_out_path(Path::new("/tmp/example/answers.json")),
            PathBuf::from("/tmp/example/answers.gtpack")
        );
    }

    #[test]
    fn prompt_cli_sorla_yaml_turns_generated_answers_into_update() {
        let output_dir = unique_temp_dir().join("workspace");
        fs::create_dir_all(&output_dir).unwrap();
        let create_answers: AnswersDocument = serde_json::from_value(serde_json::json!({
            "schema_version": "0.5",
            "flow": "create",
            "output_dir": output_dir,
            "package": { "name": "existing-sor", "version": "0.1.0" },
            "providers": { "storage_category": "storage" },
            "records": { "default_source": "native" },
            "events": { "enabled": false },
            "projections": { "mode": "current-state" },
            "migrations": { "compatibility": "additive" },
            "output": { "include_agent_tools": true }
        }))
        .unwrap();
        apply_answers_document(create_answers, None).unwrap();

        let target = prompt_update_target_from_sorla_yaml(&output_dir.join("sorla.yaml")).unwrap();
        let mut generated = serde_json::json!({
            "flow": "create",
            "output_dir": "target/greentic-sorla-prompt-generated",
            "package": { "name": "new-sor", "version": "9.9.9" }
        });
        apply_prompt_update_target(&mut generated, &target);

        assert_eq!(generated["flow"], "update");
        assert_eq!(generated["output_dir"], output_dir.display().to_string());
        assert_eq!(generated["package"]["name"], "existing-sor");
        assert_eq!(generated["package"]["version"], "0.1.0");
        assert_eq!(
            prompt_next_step_command(Path::new("answers.json"), Some(&target)),
            "greentic-sorla wizard --answers answers.json"
        );
        assert!(
            prompt_update_business_prompt("add referrals", &target)
                .contains("Update the existing Greentic SoRLa package")
        );
    }

    #[test]
    fn update_business_prompt_wraps_yaml_and_change() {
        let out = prompt_update_business_prompt_text(
            "add a postcode field",
            "landlord-tenant",
            "0.2.0",
            "records: []",
            "session",
        );
        assert!(out.contains("Update the existing Greentic SoRLa package at session"));
        assert!(out.contains("Existing package: landlord-tenant 0.2.0."));
        assert!(out.contains("records: []"));
        assert!(out.contains("Requested change:\nadd a postcode field"));
    }

    #[test]
    fn update_flow_writes_change_history_with_rollback_snapshot() {
        let output_dir = unique_temp_dir().join("workspace");
        fs::create_dir_all(&output_dir).unwrap();
        let create_answers: AnswersDocument = serde_json::from_value(serde_json::json!({
            "schema_version": "0.5",
            "flow": "create",
            "output_dir": output_dir,
            "package": { "name": "history-demo", "version": "0.1.0" },
            "providers": { "storage_category": "storage" },
            "records": { "default_source": "native" },
            "events": { "enabled": false },
            "projections": { "mode": "current-state" },
            "migrations": { "compatibility": "additive" },
            "output": { "include_agent_tools": true }
        }))
        .unwrap();
        apply_answers_document(create_answers, None).unwrap();

        let update_answers: AnswersDocument = serde_json::from_value(serde_json::json!({
            "schema_version": "0.5",
            "flow": "update",
            "output_dir": output_dir,
            "package": { "version": "0.2.0" },
            "projections": { "mode": "audit-trail" }
        }))
        .unwrap();
        let summary = apply_answers_document(update_answers, None).unwrap();
        let history_path = summary
            .change_history_path
            .expect("update should write change history");
        let history: SorlaChangeHistoryEntry =
            serde_json::from_str(&fs::read_to_string(output_dir.join(&history_path)).unwrap())
                .unwrap();

        assert_eq!(history.schema, SORLA_CHANGE_HISTORY_SCHEMA);
        assert_eq!(history.mode, "wizard-update");
        assert_ne!(history.old_hash, history.new_hash);
        assert_eq!(history.rollback.strategy, "restore_before_yaml");
        assert_eq!(history.rollback.restore_yaml, history.before_yaml);
        assert!(
            history
                .diff
                .changes
                .iter()
                .any(|change| change.kind == ConceptChangeKind::Updated)
        );
    }

    #[test]
    fn prompt_generated_answers_apply_through_public_facade() {
        struct FakeLlm;

        impl prompt::LlmCapability for FakeLlm {
            fn complete(
                &self,
                _request: prompt::LlmRequest,
            ) -> Result<prompt::LlmResponse, SorlaError> {
                Ok(prompt::LlmResponse {
                    content: "{}".to_string(),
                    usage: None,
                })
            }
        }

        let engine = prompt::DefaultPromptAuthoringEngine::new(FakeLlm);
        let session = engine
            .start_session(prompt::PromptSessionConfig {
                locale: Some("en".to_string()),
                schema_version: Some("0.5".to_string()),
                package_name_hint: None,
                package_version_hint: None,
                llm: prompt::LlmCapabilityConfig {
                    provider: "fake".to_string(),
                    model: None,
                    api_key: None,
                    endpoint: None,
                    capability_id: None,
                },
            })
            .unwrap();
        let mut output = engine
            .next_turn(prompt::PromptTurnInput {
                session,
                user_message: "We handle customer onboarding cases.".to_string(),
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
                .next_turn(prompt::PromptTurnInput {
                    session: output.session,
                    user_message: answer.to_string(),
                })
                .unwrap();
        }

        let mut answers = engine.generate_answers(output.session).unwrap();
        let output_dir = unique_temp_dir().join("prompt-apply");
        answers["output_dir"] = serde_json::Value::String(output_dir.display().to_string());
        let summary = apply_answers(ApplyAnswersInput {
            answers,
            pack_out: None,
        })
        .expect("prompt-generated answers apply");

        assert!(
            summary
                .written_files
                .iter()
                .any(|path| path == "sorla.yaml")
        );
        let yaml = fs::read_to_string(output_dir.join("sorla.yaml")).unwrap();
        assert!(yaml.contains("case"));
        assert!(!yaml.contains("landlord"));
        assert_eq!(
            summary.pack_path.as_deref(),
            Some("prompt-generated-sor.gtpack")
        );
        assert!(output_dir.join("prompt-generated-sor.gtpack").exists());
        assert!(!output_dir.join("src").exists());
        assert!(!output_dir.join("assets").exists());
        assert!(!output_dir.join("build-answers.json").exists());
    }

    #[test]
    fn normalize_answers_fills_missing_projection_source_event() {
        let input = serde_json::json!({
            "schema_version": "0.5",
            "flow": "create",
            "output_dir": "projection-out",
            "package": {
                "name": "projection_demo",
                "version": "0.1.0"
            },
            "providers": {},
            "records": {
                "default_source": "native",
                "items": [{
                    "name": "bug_case",
                    "fields": [{
                        "name": "bug_case_id",
                        "type": "string",
                        "required": true
                    }]
                }]
            },
            "actions": [],
            "events": {
                "items": [{
                    "name": "bug_case_created",
                    "record": "bug_case"
                }]
            },
            "projections": {
                "items": [{
                    "name": "bug_case_list",
                    "record": "bug_case"
                }]
            },
            "policies": [],
            "approvals": [],
            "migrations": {},
            "agent_endpoints": {},
            "output": {}
        });

        let model = normalize_answers(input, NormalizeOptions).expect("answers normalize");

        assert!(model.source_yaml.contains("source_event: bug_case_created"));
    }

    #[test]
    fn normalize_answers_synthesizes_event_for_projection_without_events() {
        let input = serde_json::json!({
            "schema_version": "0.5",
            "flow": "create",
            "output_dir": "projection-out",
            "package": {
                "name": "projection_demo",
                "version": "0.1.0"
            },
            "providers": {},
            "records": {
                "default_source": "native",
                "items": [{
                    "name": "bug_case",
                    "fields": [{
                        "name": "bug_case_id",
                        "type": "string",
                        "required": true
                    }]
                }]
            },
            "actions": [],
            "events": {},
            "projections": {
                "items": [{
                    "name": "bug_case_list",
                    "record": "bug_case"
                }]
            },
            "policies": [],
            "approvals": [],
            "migrations": {},
            "agent_endpoints": {},
            "output": {}
        });

        let model = normalize_answers(input, NormalizeOptions).expect("answers normalize");

        assert!(model.source_yaml.contains("name: bug_case_changed"));
        assert!(model.source_yaml.contains("source_event: bug_case_changed"));
    }

    #[test]
    fn normalize_answers_accepts_v2_create_answers() {
        let input = serde_json::json!({
            "version": "sorla.answers.v2",
            "mode": "create",
            "intent": {
                "summary": "Maintenance requests"
            },
            "domain": {
                "records": [
                    {
                        "name": "request",
                        "description": "A maintenance request",
                        "fields": [
                            { "name": "status", "field_type": "string", "required": true }
                        ]
                    },
                    {
                        "name": "quote",
                        "description": "A contractor quote",
                        "fields": [
                            { "name": "amount", "field_type": "decimal", "required": true }
                        ],
                        "relationships": [
                            {
                                "name": "request_id",
                                "target": "request",
                                "cardinality": "many_to_one",
                                "required": true
                            }
                        ]
                    }
                ]
            }
        });

        let model = normalize_answers(input, NormalizeOptions).expect("v2 answers normalize");
        assert_eq!(model.package_name, "maintenance-requests-sor");
        assert!(model.source_yaml.contains("name: request"));
        assert!(model.source_yaml.contains("name: quote"));
        assert!(model.source_yaml.contains("record_hierarchy:"));
        assert!(model.source_yaml.contains("parent: request"));
    }

    #[test]
    fn answers_v2_diagnostics_report_unknown_relationship_targets() {
        let input = serde_json::json!({
            "version": "sorla.answers.v2",
            "mode": "create",
            "intent": {
                "summary": "Maintenance requests"
            },
            "domain": {
                "records": [
                    {
                        "name": "quote",
                        "description": "A contractor quote",
                        "fields": [
                            { "name": "amount", "field_type": "decimal", "required": true }
                        ],
                        "relationships": [
                            {
                                "name": "request_id",
                                "target": "request",
                                "cardinality": "many_to_one",
                                "required": true
                            }
                        ]
                    }
                ]
            }
        });

        let diagnostics =
            diagnostics_for_answers_input(&input).expect("v2 diagnostics should compile");

        assert!(diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "SORLA_UNKNOWN_RELATIONSHIP_TARGET"
                && diagnostic.message.contains("request")
        }));
    }

    #[test]
    fn answers_v2_compiler_output_is_deterministic() {
        let input = serde_json::json!({
            "version": "sorla.answers.v2",
            "mode": "create",
            "intent": {
                "summary": "Maintenance requests"
            },
            "domain": {
                "records": [
                    {
                        "name": "request",
                        "description": "A maintenance request",
                        "fields": [
                            { "name": "status", "field_type": "string", "required": true }
                        ]
                    }
                ],
                "lifecycle": [
                    {
                        "record": "request",
                        "states": ["draft", "approved"],
                        "transitions": [
                            {
                                "from": "draft",
                                "to": "approved",
                                "description": "Approve a request"
                            }
                        ]
                    }
                ]
            }
        });
        let answers: prompt::AnswersV2 = serde_json::from_value(input).expect("v2 parse");

        let first = compiler::compile_answers_v2(&answers).expect("first compile");
        let second = compiler::compile_answers_v2(&answers).expect("second compile");

        assert_eq!(
            serde_json::to_value(first).expect("first to json"),
            serde_json::to_value(second).expect("second to json")
        );
    }

    #[test]
    fn parse_sorla_yaml_exposes_design_model() {
        let answers_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples")
            .join("answers")
            .join("create_agent_endpoints.json");
        let input: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(answers_path).expect("example answers read"))
                .expect("example answers parse");
        let normalized = normalize_answers(input, NormalizeOptions).expect("answers normalize");

        let parsed = parse_sorla_yaml(ParseSorlaInput {
            source_yaml: normalized.source_yaml.clone(),
            source_path: Some(PathBuf::from("sorla.yaml")),
        })
        .expect("yaml parses");

        assert!(parsed.model.source.hash.starts_with("sha256:"));
        assert_eq!(parsed.model.source.path.as_deref(), Some("sorla.yaml"));
        assert_eq!(
            parsed
                .model
                .package
                .as_ref()
                .map(|package| package.name.as_str()),
            Some(normalized.package_name.as_str())
        );
        assert!(!parsed.model.records.is_empty());
        assert!(!parsed.model.events.is_empty());
        assert!(!parsed.model.agent_endpoints.is_empty());
        assert_eq!(parsed.model.metrics, Vec::<SorlaMetricView>::new());
        assert_eq!(parsed.model.diagnostics, parsed.diagnostics);

        let serialized = serde_json::to_string(&parsed.model).expect("model serializes");
        assert!(!serialized.contains("AdaptiveCard"));
    }

    #[test]
    fn parse_sorla_yaml_returns_diagnostics_for_invalid_yaml() {
        let parsed = parse_sorla_yaml(ParseSorlaInput {
            source_yaml: "package: [".to_string(),
            source_path: Some(PathBuf::from("bad-sorla.yaml")),
        })
        .expect("parse facade returns diagnostics");

        assert!(parsed.model.package.is_none());
        assert_eq!(parsed.diagnostics.len(), 1);
        assert_eq!(parsed.diagnostics[0].severity, DiagnosticSeverity::Error);
        assert_eq!(parsed.diagnostics[0].code, "sorla.parse");
        assert_eq!(
            parsed.diagnostics[0].path.as_deref(),
            Some("bad-sorla.yaml")
        );
    }

    #[test]
    fn validate_model_surfaces_agent_endpoint_contract_warnings() {
        let source_yaml = r#"
package:
  name: waitlist
  version: 0.1.0
records:
  - name: waiting_list_entry
    fields:
      - name: entry_id
        type: string
      - name: lab_id
        type: string
      - name: user_id
        type: string
agent_endpoints:
  - id: join_waiting_list
    title: Join waiting list
    intent: Add a user and return their current position.
    inputs:
      - name: lab_id
        type: string
        required: true
      - name: user_id
        type: string
        required: true
    outputs:
      - name: entry_id
        type: string
      - name: position
        type: integer
"#
        .trim_start()
        .to_string();
        let model = NormalizedSorlaModel {
            package_name: "waitlist".to_string(),
            package_version: "0.1.0".to_string(),
            locale: "en".to_string(),
            source_yaml,
            normalized_answers: serde_json::json!({}),
        };

        let report = validate_model(&model, ValidateOptions);

        assert!(!report.has_errors(), "{report:?}");
        assert!(report.diagnostics.iter().any(|diagnostic| {
            diagnostic.severity == DiagnosticSeverity::Warning
                && diagnostic.code == "sorla.agent_endpoint.output_contract"
                && diagnostic.path.as_deref() == Some("agent_endpoints.join_waiting_list")
        }));
    }

    #[test]
    fn generate_concept_view_from_design_model() {
        let answers_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples")
            .join("answers")
            .join("create_agent_endpoints.json");
        let input: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(answers_path).expect("example answers read"))
                .expect("example answers parse");
        let normalized = normalize_answers(input, NormalizeOptions).expect("answers normalize");
        let parsed = parse_sorla_yaml(ParseSorlaInput {
            source_yaml: normalized.source_yaml,
            source_path: Some(PathBuf::from("sorla.yaml")),
        })
        .expect("yaml parses");

        let output = generate_concept_view(ConceptViewInput {
            model: parsed.model,
            mode: ConceptViewMode::Designer,
            renderer_capabilities: Some(RendererCapabilities {
                graphs: true,
                ..RendererCapabilities::default()
            }),
        })
        .expect("concept view generates");

        assert_eq!(output.view.schema, CONCEPT_VIEW_SCHEMA);
        assert_eq!(output.view.status, ConceptViewStatus::Warning);
        assert!(
            output
                .view
                .diagnostics
                .iter()
                .any(|diagnostic| { diagnostic.code == "sorla.agent_endpoint.output_contract" })
        );
        assert!(
            output
                .view
                .sections
                .iter()
                .any(|section| section.kind == "entity-grid")
        );
        assert!(
            output
                .view
                .sections
                .iter()
                .any(|section| section.kind == "agent-endpoint-list")
        );
        assert!(
            output
                .view
                .actions
                .iter()
                .any(|action| action.patch_template.as_deref() == Some("add_record"))
        );

        let serialized = serde_json::to_string(&output.view).expect("view serializes");
        assert!(!serialized.contains("<"));
        assert!(!serialized.contains("AdaptiveCard"));
    }

    #[test]
    fn apply_sorla_patch_add_update_remove_field() {
        let source_yaml = r#"
package:
  name: patch-demo
  version: 0.1.0
records:
  - name: property
    source: native
    fields:
      - name: property_id
        type: string
        required: true
events:
  - name: property_changed
    record: property
projections:
  - name: property_list
    record: property
    source_event: property_changed
"#
        .trim_start()
        .to_string();
        let base_hash = format!("sha256:{}", sha256_hex_public(source_yaml.as_bytes()));

        let added = apply_sorla_patch(ApplyPatchInput {
            source_yaml,
            patch: SorlaPatch {
                schema: SORLA_PATCH_SCHEMA.to_string(),
                source: SorlaPatchSource {
                    kind: SorlaSourceKind::SorlaYaml,
                    path: Some("sorla.yaml".to_string()),
                    base_hash,
                },
                author: None,
                intent: Some("exercise field patch operations".to_string()),
                operations: vec![
                    SorlaPatchOperation::AddField {
                        record: "property".to_string(),
                        field: SorlaPatchField {
                            name: "postcode".to_string(),
                            i18n_key: None,
                            type_name: "string".to_string(),
                            required: false,
                            sensitive: false,
                            enum_values: Vec::new(),
                            rules: SorlaFieldValidationRulesView::default(),
                            references: None,
                        },
                    },
                    SorlaPatchOperation::UpdateField {
                        record: "property".to_string(),
                        name: "postcode".to_string(),
                        type_name: None,
                        required: Some(true),
                        sensitive: Some(true),
                        enum_values: None,
                        rules: None,
                        references: None,
                    },
                    SorlaPatchOperation::RemoveField {
                        record: "property".to_string(),
                        name: "postcode".to_string(),
                    },
                ],
            },
        })
        .expect("patch applies");

        assert_eq!(added.status, "applied");
        assert_ne!(added.old_hash, added.new_hash);
        assert_eq!(added.diff.schema, CONCEPT_DIFF_SCHEMA);
        assert_eq!(added.diff.changes.len(), 3);
        assert!(added.updated_yaml.contains("property_id"));
        assert!(!added.updated_yaml.contains("postcode"));
        assert_eq!(added.view.status, ConceptViewStatus::Valid);
    }

    #[test]
    fn apply_sorla_patch_rejects_stale_base_hash() {
        let source_yaml = r#"
package:
  name: stale-demo
  version: 0.1.0
records:
  - name: property
    source: native
    fields:
      - name: property_id
        type: string
        required: true
"#
        .trim_start()
        .to_string();
        let err = apply_sorla_patch(ApplyPatchInput {
            source_yaml,
            patch: SorlaPatch {
                schema: SORLA_PATCH_SCHEMA.to_string(),
                source: SorlaPatchSource {
                    kind: SorlaSourceKind::SorlaYaml,
                    path: None,
                    base_hash: "sha256:stale".to_string(),
                },
                author: None,
                intent: None,
                operations: vec![SorlaPatchOperation::AddRecord {
                    record: SorlaPatchRecord {
                        name: "tenant".to_string(),
                        i18n_key: None,
                        source: None,
                        fields: Vec::new(),
                    },
                }],
            },
        })
        .expect_err("stale hash is rejected");

        assert!(err.contains("base_hash_mismatch"));
        assert!(err.contains("refresh_required"));
    }

    #[test]
    fn apply_sorla_patch_rejects_invalid_patch() {
        let source_yaml = r#"
package:
  name: invalid-patch-demo
  version: 0.1.0
records:
  - name: property
    source: native
    fields:
      - name: property_id
        type: string
        required: true
"#
        .trim_start()
        .to_string();
        let base_hash = format!("sha256:{}", sha256_hex_public(source_yaml.as_bytes()));

        let empty_err = apply_sorla_patch(ApplyPatchInput {
            source_yaml: source_yaml.clone(),
            patch: SorlaPatch {
                schema: SORLA_PATCH_SCHEMA.to_string(),
                source: SorlaPatchSource {
                    kind: SorlaSourceKind::SorlaYaml,
                    path: None,
                    base_hash: base_hash.clone(),
                },
                author: None,
                intent: None,
                operations: Vec::new(),
            },
        })
        .expect_err("empty patch is rejected");
        assert!(empty_err.contains("at least one operation"));

        let invalid_name_err = apply_sorla_patch(ApplyPatchInput {
            source_yaml,
            patch: SorlaPatch {
                schema: SORLA_PATCH_SCHEMA.to_string(),
                source: SorlaPatchSource {
                    kind: SorlaSourceKind::SorlaYaml,
                    path: None,
                    base_hash,
                },
                author: None,
                intent: None,
                operations: vec![SorlaPatchOperation::AddField {
                    record: "property".to_string(),
                    field: SorlaPatchField {
                        name: "Postal Code".to_string(),
                        i18n_key: None,
                        type_name: "string".to_string(),
                        required: false,
                        sensitive: false,
                        enum_values: Vec::new(),
                        rules: SorlaFieldValidationRulesView::default(),
                        references: None,
                    },
                }],
            },
        })
        .expect_err("invalid semantic target is rejected");
        assert!(invalid_name_err.contains("field name"));
    }

    #[test]
    fn design_cli_renders_validates_and_adds_field() {
        let dir = unique_temp_dir();
        let yaml_path = dir.join("sorla.yaml");
        fs::write(
            &yaml_path,
            r#"
package:
  name: design-cli-demo
  version: 0.1.0
records:
  - name: property
    source: native
    fields:
      - name: property_id
        type: string
        required: true
"#
            .trim_start(),
        )
        .unwrap();

        run([
            "greentic-sorla",
            "design",
            "validate",
            yaml_path.to_str().unwrap(),
        ])
        .expect("design validate succeeds");
        run([
            "greentic-sorla",
            "design",
            "view",
            yaml_path.to_str().unwrap(),
            "--json",
        ])
        .expect("design view json succeeds");
        run([
            "greentic-sorla",
            "design",
            "add-field",
            yaml_path.to_str().unwrap(),
            "--record",
            "property",
            "--name",
            "postcode",
            "--type",
            "string",
            "--required",
        ])
        .expect("design add-field succeeds");

        let updated = fs::read_to_string(&yaml_path).unwrap();
        assert!(updated.contains("postcode"));
        assert!(updated.contains("required: true"));
    }

    #[test]
    fn propose_patch_from_instruction_uses_semantic_patch_json() {
        struct FakePatchLlm;
        impl prompt::LlmCapability for FakePatchLlm {
            fn complete(
                &self,
                request: prompt::LlmRequest,
            ) -> Result<prompt::LlmResponse, SorlaError> {
                assert!(request.system_prompt.contains("semantic patches"));
                Ok(prompt::LlmResponse {
                    content: serde_json::json!({
                        "patch": {
                            "schema": "greentic.sorla.patch.v1",
                            "source": {
                                "kind": "sorla-yaml",
                                "path": null,
                                "base_hash": ""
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
                        },
                        "explanation": "Adds postcode to property."
                    })
                    .to_string(),
                    usage: None,
                })
            }
        }

        let source_yaml = r#"
package:
  name: proposal-demo
  version: 0.1.0
records:
  - name: property
    source: native
    fields:
      - name: property_id
        type: string
        required: true
"#
        .trim_start()
        .to_string();
        let output = propose_patch_from_instruction(
            ProposePatchInput {
                source_yaml,
                instruction: "Add postcode to property".to_string(),
                llm: None,
            },
            &FakePatchLlm,
        )
        .expect("proposal succeeds");

        assert_eq!(output.patch.operations.len(), 1);
        assert_eq!(output.explanation, "Adds postcode to property.");
        assert!(
            output.preview_diff.unwrap().changes[0]
                .label
                .contains("postcode")
        );
        assert!(output.patch.source.base_hash.starts_with("sha256:"));
    }

    #[test]
    fn wizard_schema_and_answers_support_metrics() {
        let schema = default_schema();
        assert!(
            schema
                .sections
                .iter()
                .any(|section| section.id == "metrics")
        );

        let answers = serde_json::json!({
            "schema_version": "0.5",
            "flow": "create",
            "output_dir": ".",
            "locale": "en",
            "package": {
                "name": "metrics-commerce",
                "version": "0.1.0"
            },
            "providers": {
                "storage_category": "storage"
            },
            "records": {
                "default_source": "native",
                "items": [
                    {
                        "name": "click",
                        "fields": [
                            {"name": "click_id", "type": "string", "required": true},
                            {"name": "occurred_at", "type": "datetime", "required": true}
                        ]
                    },
                    {
                        "name": "payment",
                        "fields": [
                            {"name": "payment_id", "type": "string", "required": true},
                            {"name": "amount", "type": "decimal", "required": true},
                            {"name": "status", "type": "string", "required": true},
                            {"name": "paid_at", "type": "datetime", "required": true},
                            {"name": "product_id", "type": "string"}
                        ]
                    },
                    {
                        "name": "cost_entry",
                        "fields": [
                            {"name": "cost_id", "type": "string", "required": true},
                            {"name": "amount", "type": "decimal", "required": true},
                            {"name": "incurred_at", "type": "datetime", "required": true}
                        ]
                    }
                ]
            },
            "events": {
                "enabled": true,
                "items": [
                    {"name": "click_recorded", "record": "click"},
                    {"name": "payment_changed", "record": "payment"},
                    {"name": "cost_changed", "record": "cost_entry"}
                ]
            },
            "metrics": {
                "enabled": true,
                "items": [
                    {
                        "name": "daily_clicks",
                        "label": "Daily Clicks",
                        "source": {"kind": "event", "name": "click_recorded"},
                        "measure": {"aggregate": "count"},
                        "time": {"field": "occurred_at", "grain": "day"},
                        "unit": "count"
                    },
                    {
                        "name": "monthly_revenue",
                        "label": "Monthly Revenue",
                        "source": {"kind": "record", "name": "payment"},
                        "measure": {"aggregate": "sum", "field": "amount"},
                        "filters": [{"field": "status", "operator": "equals", "value": "paid"}],
                        "time": {"field": "paid_at", "grain": "month"},
                        "unit": "GBP",
                        "dimensions": ["product_id"]
                    },
                    {
                        "name": "monthly_cost",
                        "source": {"kind": "record", "name": "cost_entry"},
                        "measure": {"aggregate": "sum", "field": "amount"},
                        "time": {"field": "incurred_at", "grain": "month"},
                        "unit": "GBP"
                    },
                    {
                        "name": "gross_margin",
                        "formula": "(monthly_revenue - monthly_cost) / monthly_revenue",
                        "depends_on": ["monthly_revenue", "monthly_cost"],
                        "unit": "percentage"
                    }
                ]
            }
        });

        let model = normalize_answers(answers, NormalizeOptions).expect("metrics answers validate");
        assert!(model.source_yaml.contains("metrics:"));
        assert!(model.source_yaml.contains("gross_margin"));
    }

    #[test]
    fn metrics_yaml_lowers_to_ir_and_preview() {
        let source_yaml = r#"
package:
  name: metrics-yaml-demo
  version: 0.1.0
records:
  - name: payment
    source: native
    fields:
      - name: amount
        type: decimal
      - name: paid_at
        type: datetime
events:
  - name: payment_changed
    record: payment
projections:
  - name: payment_list
    record: payment
    source_event: payment_changed
metrics:
  - name: monthly_revenue
    label: Monthly Revenue
    source:
      kind: record
      name: payment
    measure:
      aggregate: sum
      field: amount
    time:
      field: paid_at
      grain: month
    unit: GBP
"#
        .trim_start()
        .to_string();
        let parsed = parse_sorla_yaml(ParseSorlaInput {
            source_yaml: source_yaml.clone(),
            source_path: None,
        })
        .expect("metrics YAML parses");
        assert!(parsed.diagnostics.is_empty());
        assert_eq!(parsed.model.metrics.len(), 1);
        assert_eq!(parsed.model.metrics[0].name, "monthly_revenue");

        let model = NormalizedSorlaModel {
            package_name: "metrics-yaml-demo".to_string(),
            package_version: "0.1.0".to_string(),
            locale: "en".to_string(),
            source_yaml,
            normalized_answers: serde_json::Value::Null,
        };
        let preview = generate_preview(&model, PreviewOptions).expect("preview renders");
        assert_eq!(preview.summary.metrics, 1);
        assert!(preview.cards.iter().any(|card| card.title == "Metrics"));
        let entries =
            build_gtpack_entries(&model, PackBuildOptions::default()).expect("entries build");
        let metrics_entry = entries
            .iter()
            .find(|entry| entry.path == "assets/sorla/metrics.json")
            .expect("metrics artifact emitted");
        let metrics_json: serde_json::Value =
            serde_json::from_slice(&metrics_entry.bytes).expect("metrics JSON decodes");
        assert_eq!(metrics_json["schema"], "greentic.sorla.metrics.v1");
        assert_eq!(metrics_json["metrics"][0]["name"], "monthly_revenue");
    }

    #[test]
    fn authorization_yaml_emits_role_and_policy_pack_entries() {
        let source_yaml = r#"
package:
  name: authorization-demo
  version: 0.2.0
roles:
  - id: property_manager
    grants:
      - tenancy.manage
role_assignments:
  - role: property_manager
    team: building-ops
records:
  - name: Tenancy
    source: native
    fields:
      - name: id
        type: string
      - name: building_id
        type: string
actions:
  - name: AssignTenantToUnit
events:
  - name: TenancyAssigned
    record: Tenancy
policies:
  - name: BuildingManagerTenancyPolicy
    allow:
      operations:
        - AssignTenantToUnit
      constraints:
        - field: building_id
          operator: equals
          value:
            context: team.building_ids
"#
        .trim_start()
        .to_string();
        let model = NormalizedSorlaModel {
            package_name: "authorization-demo".to_string(),
            package_version: "0.2.0".to_string(),
            locale: "en".to_string(),
            source_yaml,
            normalized_answers: serde_json::Value::Null,
        };

        let entries =
            build_gtpack_entries(&model, PackBuildOptions::default()).expect("entries build");
        let paths = entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect::<BTreeSet<_>>();
        assert!(paths.contains("assets/sorla/role-assignments.json"));
        assert!(paths.contains("assets/sorla/policy-rules.json"));
        assert!(paths.contains("assets/sorla/policy-rules.schema.json"));
    }

    #[test]
    fn metrics_validation_rejects_bad_sources_and_cycles() {
        let source_yaml = r#"
package:
  name: metrics-bad-demo
  version: 0.1.0
records:
  - name: payment
    source: native
    fields:
      - name: amount
        type: decimal
      - name: paid_at
        type: timestamp
metrics:
  - name: missing_source
    source:
      kind: record
      name: invoice
    measure:
      aggregate: sum
      field: total
  - name: missing_dimension
    source:
      kind: record
      name: payment
    measure:
      aggregate: sum
      field: amount
    dimensions:
      - campaign
  - name: bad_aggregate
    source:
      kind: record
      name: payment
    measure:
      aggregate: median
      field: amount
  - name: bad_grain
    source:
      kind: record
      name: payment
    measure:
      aggregate: count
    time:
      field: paid_at
      grain: decade
  - name: bad_window
    source:
      kind: record
      name: payment
    measure:
      aggregate: count
    window:
      mode: rolling
      size: 0
      unit: months
  - name: missing_dependency
    formula: missing_metric
    depends_on:
      - missing_metric
  - name: formula_a
    formula: formula_b
    depends_on:
      - formula_b
  - name: formula_b
    formula: formula_a
    depends_on:
      - formula_a
"#
        .trim_start()
        .to_string();
        let parsed = parse_sorla_yaml(ParseSorlaInput {
            source_yaml,
            source_path: None,
        })
        .expect("bad metrics YAML still parses");
        let messages = parsed
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.message.as_str())
            .collect::<Vec<_>>();
        assert!(
            messages
                .iter()
                .any(|message| message.contains("unknown record"))
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("unknown field `campaign`"))
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("unsupported value `median`"))
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("unsupported value `decade`"))
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("size must be greater than 0"))
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("depends_on unknown metric"))
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("dependency cycle"))
        );
    }

    #[cfg(feature = "pack-zip")]
    #[test]
    fn metrics_commerce_example_answers_are_deterministic() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let fixture_dir = root.join("examples/metrics-commerce");
        let answers: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(fixture_dir.join("answers.json")).expect("answers read"),
        )
        .expect("answers parse");
        let expected_yaml =
            fs::read_to_string(fixture_dir.join("sorla.yaml.expected")).expect("yaml read");
        let expected_metrics_json =
            fs::read_to_string(fixture_dir.join("metrics.json.expected")).expect("metrics read");

        let model = normalize_answers(answers, NormalizeOptions).expect("answers normalize");
        let expected_yaml = expected_yaml
            .lines()
            .filter(|line| !line.starts_with("# --- "))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(model.source_yaml.trim_end(), expected_yaml.trim_end());
        let report = validate_model(&model, ValidateOptions);
        assert!(!report.has_errors(), "{report:?}");

        let parsed = parse_sorla_yaml(ParseSorlaInput {
            source_yaml: model.source_yaml.clone(),
            source_path: None,
        })
        .expect("example YAML parses");
        assert!(
            !parsed
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.severity == DiagnosticSeverity::Error),
            "{:?}",
            parsed.diagnostics
        );
        assert_eq!(parsed.model.metrics.len(), 8);
        let concept = generate_concept_view(ConceptViewInput {
            model: parsed.model,
            mode: ConceptViewMode::Designer,
            renderer_capabilities: Some(RendererCapabilities::default()),
        })
        .expect("concept view renders");
        assert!(
            concept
                .view
                .sections
                .iter()
                .any(|section| section.id == "metrics" && section.items.len() == 8)
        );
        let preview = generate_preview(&model, PreviewOptions).expect("preview renders");
        assert_eq!(preview.summary.metrics, 8);

        let entries =
            build_gtpack_entries(&model, PackBuildOptions::default()).expect("entries build");
        let metrics_entry = entries
            .iter()
            .find(|entry| entry.path == "assets/sorla/metrics.json")
            .expect("metrics entry emitted");
        let metrics_json = String::from_utf8(metrics_entry.bytes.clone()).unwrap();
        assert_eq!(metrics_json.trim_end(), expected_metrics_json.trim_end());

        let pack = build_gtpack_bytes(&model, PackBuildOptions::default()).expect("pack builds");
        let inspection = inspect_gtpack_bytes(&pack.bytes).expect("pack inspects");
        assert_eq!(inspection.metrics.as_ref().unwrap().count, 8);
        assert!(
            inspection
                .metrics
                .as_ref()
                .unwrap()
                .names
                .contains(&"monthly_revenue".to_string())
        );
        let doctor = doctor_gtpack_bytes(&pack.bytes);
        assert!(!doctor.has_errors(), "{doctor:?}");
    }

    #[test]
    fn designer_property_management_fixture_e2e() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let fixture_dir = root.join("examples/designer-property-management");
        let source_yaml = fs::read_to_string(fixture_dir.join("sorla.yaml")).unwrap();
        let expected_view: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(fixture_dir.join("concept-view.expected.json")).unwrap(),
        )
        .unwrap();
        let patch: SorlaPatch = serde_json::from_str(
            &fs::read_to_string(fixture_dir.join("add-postcode.patch.json")).unwrap(),
        )
        .unwrap();
        let expected_result =
            fs::read_to_string(fixture_dir.join("add-postcode.result.yaml")).unwrap();
        let expected_diff: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(fixture_dir.join("add-postcode.diff.expected.json")).unwrap(),
        )
        .unwrap();

        let parsed = parse_sorla_yaml(ParseSorlaInput {
            source_yaml: source_yaml.clone(),
            source_path: Some(fixture_dir.join("sorla.yaml")),
        })
        .expect("fixture parses");
        let view = generate_concept_view(ConceptViewInput {
            model: parsed.model,
            mode: ConceptViewMode::Designer,
            renderer_capabilities: None,
        })
        .expect("concept view renders")
        .view;
        assert_eq!(view.schema, expected_view["schema"]);
        assert_eq!(view.title, expected_view["title"]);
        assert_eq!(serde_enum_string(&view.status), expected_view["status"]);
        for section in expected_view["required_sections"].as_array().unwrap() {
            assert!(
                view.sections
                    .iter()
                    .any(|candidate| candidate.id == section.as_str().unwrap()),
                "missing section {section}"
            );
        }
        for action in expected_view["required_actions"].as_array().unwrap() {
            assert!(
                view.actions
                    .iter()
                    .any(|candidate| candidate.id == action.as_str().unwrap()),
                "missing action {action}"
            );
        }
        let cli_text = render_concept_view_cli(&view);
        assert!(cli_text.contains("Designer Property Management"));
        assert!(cli_text.contains("property"));

        let patched = apply_sorla_patch(ApplyPatchInput { source_yaml, patch })
            .expect("fixture patch applies");
        assert_eq!(patched.updated_yaml, expected_result);
        assert_eq!(patched.diff.schema, expected_diff["schema"]);
        assert_eq!(
            patched.diff.changes[0].target,
            expected_diff["changes"][0]["target"]
        );
        assert_eq!(
            patched.diff.changes[0].label,
            expected_diff["changes"][0]["label"]
        );

        let reparsed = parse_sorla_yaml(ParseSorlaInput {
            source_yaml: patched.updated_yaml.clone(),
            source_path: None,
        })
        .expect("patched fixture parses");
        assert!(reparsed.diagnostics.is_empty());
        let model = NormalizedSorlaModel {
            package_name: "designer-property-management".to_string(),
            package_version: "0.1.0".to_string(),
            locale: "en".to_string(),
            source_yaml: patched.updated_yaml,
            normalized_answers: serde_json::Value::Null,
        };
        let entries = build_gtpack_entries(&model, PackBuildOptions::default())
            .expect("fixture pack entries generate");
        assert!(
            entries
                .iter()
                .any(|entry| entry.path == "assets/sorla/model.cbor")
        );
    }

    /// The designer extension returns `build_gtpack_entries` and the host zips
    /// them. Those entries used to be the ASSETS only — no `manifest.cbor`,
    /// `pack.cbor` or lock — and `greentic-pack-lib` (which every SORX runtime
    /// opens a pack with) refuses such an archive outright, so every SoR built
    /// in the designer studio failed to deploy. Zipped as-is, the entries must
    /// now pass the same doctor the CLI's own pack does.
    #[cfg(feature = "pack-zip")]
    #[test]
    fn build_gtpack_entries_zip_into_a_pack_the_runtime_opens() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let source_yaml =
            fs::read_to_string(root.join("examples/designer-property-management/sorla.yaml"))
                .expect("fixture reads");
        let model = NormalizedSorlaModel {
            package_name: "designer-property-management".to_string(),
            package_version: "0.1.0".to_string(),
            locale: "en".to_string(),
            source_yaml,
            normalized_answers: serde_json::Value::Null,
        };
        let entries =
            build_gtpack_entries(&model, PackBuildOptions::default()).expect("entries build");
        for required in [
            "manifest.cbor",
            "pack.cbor",
            "manifest.json",
            "pack.lock.cbor",
        ] {
            assert!(
                entries.iter().any(|entry| entry.path == required),
                "missing {required}"
            );
        }
        for entry in &entries {
            assert_eq!(
                entry.sha256,
                sha256_hex_public(&entry.bytes),
                "{}",
                entry.path
            );
        }

        let bytes = greentic_sorla_pack::zip_sorla_gtpack_entries(
            entries
                .into_iter()
                .map(|entry| (entry.path, entry.bytes))
                .collect(),
        )
        .expect("entries zip");
        let doctor = doctor_gtpack_bytes(&bytes);
        assert!(!doctor.has_errors(), "{doctor:?}");
        let inspection = inspect_gtpack_bytes(&bytes).expect("pack inspects");
        assert_eq!(inspection.name, "designer-property-management");
        assert_eq!(inspection.version, "0.1.0");
    }

    #[test]
    fn pack_metadata_schema_helpers_are_deterministic() {
        for (schema, expected_id) in [
            (sorx_validation_schema_json(), SORX_VALIDATION_SCHEMA),
            (
                sorx_exposure_policy_schema_json(),
                SORX_EXPOSURE_POLICY_SCHEMA,
            ),
            (sorx_compatibility_schema_json(), SORX_COMPATIBILITY_SCHEMA),
            (
                ontology_schema_json(),
                greentic_sorla_pack::ONTOLOGY_EXTENSION_ID,
            ),
            (
                retrieval_bindings_schema_json(),
                greentic_sorla_pack::RETRIEVAL_BINDINGS_SCHEMA,
            ),
        ] {
            let first = serde_json::to_string_pretty(&schema).expect("schema serializes");
            let second = serde_json::to_string_pretty(&schema).expect("schema serializes again");
            assert_eq!(first, second);
            assert_eq!(schema["$id"], expected_id);
        }
    }

    #[test]
    fn pack_validation_inspection_json_is_compact() {
        let dir = unique_temp_dir();
        let pack_path = dir.join("landlord.gtpack");
        build_sorla_gtpack(&SorlaGtpackOptions {
            input_path: PathBuf::from("../../tests/e2e/fixtures/landlord_sor_v1.yaml"),
            name: "landlord-tenant-sor".to_string(),
            version: "0.1.0".to_string(),
            out_path: pack_path.clone(),
        })
        .expect("pack builds");
        let inspection = inspect_sorla_gtpack(&pack_path).expect("pack inspects");
        let validation = validation_inspection_json(&inspection);

        assert_eq!(validation["schema"], SORX_VALIDATION_SCHEMA);
        assert_eq!(validation["package"]["name"], "landlord-tenant-sor");
        assert_eq!(validation["validation"]["suite_count"], 4);
        assert_eq!(
            validation["exposure"]["default_visibility"],
            serde_json::json!("private")
        );
        assert_eq!(
            validation["compatibility"]["state_mode"],
            serde_json::json!("isolated_required")
        );
        assert!(validation["ontology"].is_null());
    }

    #[test]
    fn pack_metadata_subcommands_parse() {
        Cli::try_parse_from(["greentic-sorla", "pack", "schema", "validation"])
            .expect("validation schema command parses");
        Cli::try_parse_from(["greentic-sorla", "pack", "schema", "exposure-policy"])
            .expect("exposure schema command parses");
        Cli::try_parse_from(["greentic-sorla", "pack", "schema", "compatibility"])
            .expect("compatibility schema command parses");
        Cli::try_parse_from(["greentic-sorla", "pack", "schema", "ontology"])
            .expect("ontology schema command parses");
        Cli::try_parse_from(["greentic-sorla", "pack", "schema", "retrieval-bindings"])
            .expect("retrieval bindings schema command parses");
        Cli::try_parse_from(["greentic-sorla", "pack", "validation-inspect", "x.gtpack"])
            .expect("validation-inspect command parses");
        Cli::try_parse_from(["greentic-sorla", "pack", "validation-doctor", "x.gtpack"])
            .expect("validation-doctor command parses");
    }

    #[cfg(feature = "pack-zip")]
    #[test]
    fn public_facade_builds_preview_and_gtpack_bytes() {
        let answers_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples")
            .join("answers")
            .join("create_minimal.json");
        let input: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(answers_path).expect("example answers read"))
                .expect("example answers parse");

        let schema = schema_for_answers().expect("schema emits");
        assert_eq!(schema["schema_version"], "0.5");

        let model = normalize_answers(input, NormalizeOptions).expect("answers normalize");
        assert_eq!(model.package_name, "tenancy");

        let report = validate_model(&model, ValidateOptions);
        assert!(!report.has_errors(), "{report:?}");

        let preview = generate_preview(&model, PreviewOptions).expect("preview generates");
        assert_eq!(preview.summary.package_name, "tenancy");
        assert!(preview.summary.records >= 1);

        let entries =
            build_gtpack_entries(&model, PackBuildOptions::default()).expect("pack entries build");
        let entries_again = build_gtpack_entries(&model, PackBuildOptions::default())
            .expect("pack entries build again");
        assert_eq!(entries, entries_again);
        assert!(
            entries
                .iter()
                .any(|entry| entry.path == "assets/sorla/model.cbor")
        );

        let pack = build_gtpack_bytes(&model, PackBuildOptions::default()).expect("pack builds");
        assert_eq!(pack.filename, "tenancy.gtpack");
        assert_eq!(pack.sha256, sha256_hex_public(&pack.bytes));
        assert_eq!(pack.metadata.pack_id, "tenancy");

        let inspection = inspect_gtpack_bytes(&pack.bytes).expect("bytes inspect");
        assert_eq!(inspection.name, "tenancy");

        let doctor = doctor_gtpack_bytes(&pack.bytes);
        assert!(!doctor.has_errors(), "{doctor:?}");
    }

    #[test]
    fn normalize_answers_defaults_external_ref_system_for_hybrid_records() {
        let input = serde_json::json!({
            "schema_version": "0.5",
            "flow": "create",
            "output_dir": "demo-out",
            "package": {
                "name": "feature_coverage_demo",
                "version": "0.1.0"
            },
            "providers": {},
            "records": {
                "default_source": "hybrid",
                "items": [{
                    "name": "entity_a",
                    "fields": [{
                        "name": "entity_a_id",
                        "type": "string",
                        "required": true
                    }]
                }]
            },
            "actions": [],
            "events": {},
            "projections": {},
            "policies": [],
            "approvals": [],
            "migrations": {},
            "agent_endpoints": {},
            "output": {}
        });

        let model = normalize_answers(input, NormalizeOptions).expect("answers normalize");

        assert!(model.source_yaml.contains("source: hybrid"));
        assert!(model.source_yaml.contains("system: external-system"));
        assert!(model.source_yaml.contains("authority: external"));
        assert!(model.source_yaml.contains("authority: local"));
    }

    #[test]
    fn public_facade_lists_designer_node_types() {
        let answers_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples")
            .join("answers")
            .join("create_agent_endpoints.json");
        let input: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(answers_path).expect("example answers read"))
                .expect("example answers parse");
        let model = normalize_answers(input, NormalizeOptions).expect("answers normalize");
        let node_types = list_designer_node_types(&model, DesignerNodeTypeOptions::default())
            .expect("node types generate");
        assert_eq!(
            node_types.schema,
            greentic_sorla_pack::DESIGNER_NODE_TYPES_SCHEMA
        );
        assert!(!node_types.node_types.is_empty());
        assert!(
            node_types.node_types[0]
                .metadata
                .endpoint
                .contract_hash
                .starts_with("sha256:")
        );
    }

    #[test]
    fn cli_schema_includes_create_and_update_modes() {
        let schema = default_schema();
        assert!(schema.supported_modes.contains(&SchemaFlow::Create));
        assert!(schema.supported_modes.contains(&SchemaFlow::Update));
        assert_eq!(schema.fallback_locale, "en");
        assert!(
            schema
                .artifact_references
                .contains(&"provider-requirements.json")
        );
        assert!(
            schema
                .sections
                .iter()
                .any(|section| section.id == "output-preferences")
        );
        let agent_section = schema
            .sections
            .iter()
            .find(|section| section.id == "agent-endpoints")
            .expect("schema should include agent endpoints section");
        assert!(agent_section.flows.contains(&SchemaFlow::Create));
        assert!(agent_section.flows.contains(&SchemaFlow::Update));
        assert!(agent_section.questions.iter().any(|question| {
            question.id == "agent_endpoints.ids"
                && question.visibility
                    == Some(SchemaVisibility {
                        depends_on: "agent_endpoints.enabled",
                        equals: "true",
                    })
        }));
    }

    #[test]
    fn schema_references_existing_english_i18n_keys() {
        let i18n_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join("i18n/en.json");
        let raw = fs::read_to_string(i18n_path).expect("English i18n file should be readable");
        let keys: BTreeMap<String, String> =
            serde_json::from_str(&raw).expect("English i18n should parse");
        let schema = default_schema();

        for section in &schema.sections {
            assert!(keys.contains_key(section.title_key));
            assert!(keys.contains_key(section.description_key));
            for question in &section.questions {
                assert!(keys.contains_key(question.label_key));
                if let Some(help_key) = question.help_key {
                    assert!(keys.contains_key(help_key));
                }
                for choice in &question.choices {
                    assert!(keys.contains_key(choice.label_key));
                }
            }
        }
    }

    #[test]
    fn schema_uses_locale_environment_with_fallback() {
        unsafe {
            std::env::set_var("SORLA_LOCALE", "fr");
        }
        let schema = default_schema();
        unsafe {
            std::env::remove_var("SORLA_LOCALE");
        }
        assert_eq!(schema.locale, "fr");
        assert_eq!(schema.fallback_locale, "en");
    }

    #[test]
    fn wizard_schema_accepts_explicit_locale() {
        let cli = Cli::try_parse_from(["greentic-sorla", "wizard", "--locale", "es", "--schema"])
            .expect("wizard schema should accept explicit locale");
        let Commands::Wizard(args) = cli.command else {
            panic!("expected wizard command");
        };

        let schema = default_schema_for_locale(&selected_locale(args.locale.as_deref(), None));
        assert_eq!(schema.locale, "es");
    }

    #[test]
    fn localized_help_accepts_locale_after_help_flag() {
        let root_help = localized_help_for_args(&[
            OsString::from("greentic-sorla"),
            OsString::from("--help"),
            OsString::from("--locale"),
            OsString::from("de"),
        ])
        .expect("root help should localize");
        assert!(root_help.contains("SoRLa-Wizard"));
        assert!(root_help.contains("Schema generieren oder Antwortdokumente anwenden."));

        let wizard_help = localized_help_for_args(&[
            OsString::from("greentic-sorla"),
            OsString::from("wizard"),
            OsString::from("--help"),
            OsString::from("--locale"),
            OsString::from("de"),
        ])
        .expect("wizard help should localize");
        assert!(wizard_help.contains("Schema generieren oder Antwortdokumente anwenden."));
        assert!(wizard_help.contains("Paketname"));
        assert!(wizard_help.contains("Kategorie des Speicher-Providers"));

        let prompt_help = localized_help_for_args(&[
            OsString::from("greentic-sorla"),
            OsString::from("prompt"),
            OsString::from("--help"),
            OsString::from("--locale"),
            OsString::from("nl"),
        ])
        .expect("prompt help should localize");
        assert!(prompt_help.contains("Zet interactief een zakelijke prompt"));
        assert!(prompt_help.contains("--prompt <FILE>"));
        assert!(prompt_help.contains("Bestand waar de gegenereerde JSON-antwoorden"));
        assert!(prompt_help.contains("LLM-provider-ID"));
    }

    #[test]
    fn prompt_runtime_errors_can_be_localized() {
        let catalog = locale_catalog("nl").expect("Dutch locale should load");
        let fallback = locale_catalog("en").expect("English locale should load");
        assert_eq!(
            catalog_text(
                &catalog,
                &fallback,
                "cli.prompt.errors.llm_required",
                "missing"
            ),
            "`prompt` vereist `--llm-provider <PROVIDER>` of `--llm-capability-id <ID>`"
        );
        assert_eq!(
            localized_prompt_error(&catalog, &fallback, "business prompt must not be empty"),
            "zakelijke prompt mag niet leeg zijn"
        );
        assert_eq!(
            localized_prompt_question_text(
                &catalog,
                &fallback,
                "lease.multiple_tenants",
                "Can a lease have more than one tenant?"
            ),
            "Kan een huurcontract meer dan één huurder hebben?"
        );
    }

    #[cfg(feature = "cli")]
    #[test]
    fn embedded_i18n_catalogs_are_available_without_filesystem_lookups() {
        let english = load_interactive_i18n("en").expect("embedded en locale should load");
        assert_eq!(
            english.get("wizard.title").map(String::as_str),
            Some("SoRLa wizard")
        );

        let spanish = load_interactive_i18n("es").expect("embedded es locale should load");
        assert_eq!(
            spanish.get("wizard.title").map(String::as_str),
            Some("Asistente de SoRLa")
        );
        assert_eq!(
            spanish.get("wizard.flow.label").map(String::as_str),
            Some("Flujo del asistente")
        );
    }

    #[test]
    fn bundled_i18n_catalogs_cover_supported_locales() {
        let raw_locales = included_locale_json("locales").expect("locales list is bundled");
        let locales: Vec<String> =
            serde_json::from_str(raw_locales).expect("locales list should parse");

        for locale in locales {
            let raw = included_locale_json(&locale)
                .unwrap_or_else(|| panic!("locale `{locale}` should be bundled"));
            serde_json::from_str::<BTreeMap<String, String>>(raw)
                .unwrap_or_else(|err| panic!("bundled locale `{locale}` should parse: {err}"));
        }
    }

    #[test]
    fn create_flow_generates_package_and_lock_file() {
        let dir = unique_temp_dir();
        let answers_path = dir.join("create.json");
        let output_dir = dir.join("workspace");
        fs::create_dir_all(&output_dir).unwrap();

        fs::write(
            &answers_path,
            format!(
                r#"{{
  "schema_version": "0.4",
  "flow": "create",
  "output_dir": "{}",
  "package": {{
    "name": "tenancy",
    "version": "0.2.0"
  }},
  "records": {{
    "default_source": "hybrid",
    "external_ref_system": "crm"
  }},
  "providers": {{
    "hints": ["crm"]
  }}
}}"#,
                output_dir.display()
            ),
        )
        .unwrap();

        run([
            "greentic-sorla",
            "wizard",
            "--answers",
            answers_path.to_str().unwrap(),
        ])
        .unwrap();

        let package_yaml = fs::read_to_string(output_dir.join("sorla.yaml")).unwrap();
        assert!(package_yaml.contains("package:"));
        assert!(package_yaml.contains("source: hybrid"));
        assert!(package_yaml.contains(GENERATED_BEGIN));

        let lock = fs::read_to_string(
            output_dir
                .join(".greentic-sorla")
                .join("generated")
                .join(LOCK_FILENAME),
        )
        .unwrap();
        assert!(lock.contains("\"package_name\": \"tenancy\""));
        assert!(lock.contains("\"locale\":"));
        assert!(
            output_dir
                .join(".greentic-sorla")
                .join("generated")
                .join("model.cbor")
                .exists()
        );
        let manifest = fs::read_to_string(
            output_dir
                .join(".greentic-sorla")
                .join("generated")
                .join("launcher-handoff.json"),
        )
        .unwrap();
        assert!(manifest.contains("\"package_kind\": \"greentic-sorla-package\""));
        assert!(manifest.contains("\"fallback_locale\": \"en\""));
        assert!(manifest.contains("\"handoff_owner\": \"gtc\""));
        assert!(manifest.contains("\"stage\": \"launcher\""));

        let legacy_manifest = fs::read_to_string(
            output_dir
                .join(".greentic-sorla")
                .join("generated")
                .join("package-manifest.json"),
        )
        .unwrap();
        assert_eq!(manifest, legacy_manifest);

        let locale_manifest = fs::read_to_string(
            output_dir
                .join(".greentic-sorla")
                .join("generated")
                .join("locale-manifest.json"),
        )
        .unwrap();
        assert!(locale_manifest.contains("\"default_locale\": \"en\""));
        assert!(locale_manifest.contains("\"handoff_kind\": \"locale\""));

        let provider_manifest = fs::read_to_string(
            output_dir
                .join(".greentic-sorla")
                .join("generated")
                .join("provider-requirements.json"),
        )
        .unwrap();
        assert!(provider_manifest.contains("\"name\": \"storage\""));
        assert!(provider_manifest.contains("\"handoff_kind\": \"provider-requirements\""));
    }

    #[test]
    fn public_apply_answers_facade_reuses_wizard_pipeline() {
        let dir = unique_temp_dir();
        let output_dir = dir.join("workspace");
        let answers = serde_json::json!({
            "schema_version": "0.5",
            "flow": "create",
            "output_dir": output_dir,
            "package": {
                "name": "facade-test",
                "version": "0.1.0"
            },
            "records": {
                "default_source": "native"
            },
            "events": {
                "enabled": true
            },
            "projections": {
                "mode": "current-state"
            },
            "migrations": {
                "compatibility": "additive"
            },
            "output": {
                "include_agent_tools": false
            }
        });

        let summary = apply_answers(ApplyAnswersInput {
            answers,
            pack_out: None,
        })
        .expect("public apply facade succeeds");

        assert_eq!(summary.mode, "create");
        assert_eq!(summary.package_name, "facade-test");
        assert!(
            summary
                .written_files
                .iter()
                .any(|path| path == "sorla.yaml")
        );
        assert!(Path::new(&summary.output_dir).join("sorla.yaml").exists());
        assert_eq!(summary.pack_path.as_deref(), Some("facade-test.gtpack"));
        assert!(
            Path::new(&summary.output_dir)
                .join("facade-test.gtpack")
                .exists()
        );
    }

    #[test]
    fn wizard_answers_can_generate_gtpack_without_repo_fixture() {
        let dir = unique_temp_dir();
        let answers_path = dir.join("create-pack.json");
        let output_dir = dir.join("workspace");
        fs::create_dir_all(&output_dir).unwrap();

        fs::write(
            &answers_path,
            format!(
                r#"{{
  "schema_version": "0.4",
  "flow": "create",
  "output_dir": "{}",
  "package": {{
    "name": "landlord-tenant-sor",
    "version": "0.1.0"
  }},
  "records": {{
    "default_source": "native"
  }},
  "events": {{
    "enabled": true
  }},
  "agent_endpoints": {{
    "enabled": true,
    "ids": ["create_tenant"],
    "default_risk": "medium",
    "default_approval": "policy-driven",
    "exports": ["openapi", "arazzo", "mcp", "llms_txt"],
    "provider_category": "storage"
  }}
}}"#,
                output_dir.display()
            ),
        )
        .unwrap();

        run([
            "greentic-sorla",
            "wizard",
            "--answers",
            answers_path.to_str().unwrap(),
            "--pack-out",
            "landlord-tenant-sor.gtpack",
        ])
        .unwrap();

        let pack_path = output_dir.join("landlord-tenant-sor.gtpack");
        assert!(pack_path.exists());
        doctor_sorla_gtpack(&pack_path).expect("wizard-generated pack should doctor");
        let inspection = inspect_sorla_gtpack(&pack_path).expect("wizard pack should inspect");
        assert_eq!(inspection.name, "landlord-tenant-sor");
        assert_eq!(inspection.extension, "greentic.sorx.runtime.v1");

        let validation_manifest_path = output_dir
            .join(".greentic-sorla")
            .join("generated")
            .join("assets")
            .join("sorx")
            .join("tests")
            .join("test-manifest.json");
        let validation_manifest = fs::read_to_string(validation_manifest_path)
            .expect("wizard should write generated validation manifest");
        let validation: serde_json::Value =
            serde_json::from_str(&validation_manifest).expect("validation manifest is JSON");
        assert_eq!(validation["schema"], "greentic.sorx.validation.v1");
        assert_eq!(validation["package"]["name"], "landlord-tenant-sor");
        assert!(
            validation["promotion_requires"]
                .as_array()
                .expect("promotion requirements")
                .iter()
                .any(|suite| suite == "contract")
        );
    }

    #[test]
    fn wizard_answers_accepts_v2_and_writes_diagnostics() {
        let dir = unique_temp_dir();
        let answers_path = dir.join("answers-v2.json");
        let diagnostics_path = dir.join("diagnostics.json");
        let summary = format!(
            "Diagnostics PR Seven {}",
            dir.file_name().unwrap().to_string_lossy().replace('_', " ")
        );
        let package_name = format!("{}-sor", slugify_identifier(&summary));
        fs::write(
            &answers_path,
            serde_json::to_string_pretty(&serde_json::json!({
                "version": "sorla.answers.v2",
                "mode": "create",
                "intent": {
                    "summary": summary
                },
                "domain": {
                    "records": [
                        {
                            "name": "case",
                            "description": "A support case",
                            "fields": [
                                { "name": "status", "field_type": "string", "required": true }
                            ]
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        run([
            "greentic-sorla",
            "wizard",
            "--answers",
            answers_path.to_str().unwrap(),
            "--diagnostics-out",
            diagnostics_path.to_str().unwrap(),
        ])
        .unwrap();

        let output_dir = Path::new("target").join(format!("{package_name}-generated"));
        assert!(output_dir.join("sorla.yaml").exists());
        let source_yaml = fs::read_to_string(output_dir.join("sorla.yaml")).unwrap();
        assert!(source_yaml.contains("name: case"));

        let diagnostics: Vec<compiler::CompileDiagnostic> =
            serde_json::from_str(&fs::read_to_string(diagnostics_path).unwrap()).unwrap();
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn landlord_tenant_pack_example_answers_generate_gtpack() {
        let dir = unique_temp_dir();
        let answers_path = dir.join("landlord-tenant-pack.json");
        let output_dir = dir.join("workspace");
        fs::create_dir_all(&output_dir).unwrap();
        let example_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join("examples")
            .join("landlord-tenant")
            .join("answers.json");
        let example = fs::read_to_string(example_path).expect("example answers should read");
        let patched = example.replace(
            r#""output_dir": "examples/landlord-tenant""#,
            &format!(r#""output_dir": "{}""#, output_dir.display()),
        );
        fs::write(&answers_path, patched).unwrap();

        run([
            "greentic-sorla",
            "wizard",
            "--answers",
            answers_path.to_str().unwrap(),
            "--pack-out",
            "landlord-tenant-sor.gtpack",
        ])
        .unwrap();

        let pack_path = output_dir.join("landlord-tenant-sor.gtpack");
        doctor_sorla_gtpack(&pack_path).expect("example pack should doctor");
        let inspection = inspect_sorla_gtpack(&pack_path).expect("example pack should inspect");
        assert_eq!(inspection.name, "landlord-tenant-sor");
        let package_yaml = fs::read_to_string(output_dir.join("sorla.yaml")).unwrap();
        assert!(package_yaml.contains("name: Landlord"));
        assert!(package_yaml.contains("name: MaintenanceRequest"));
        assert!(package_yaml.contains("ontology:"));
        assert!(package_yaml.contains("semantic_aliases:"));
        assert!(package_yaml.contains("entity_linking:"));
        assert!(package_yaml.contains("id: Tenant"));
        assert!(package_yaml.contains("id: occupies"));
        assert!(package_yaml.contains("id: tenant_email_match"));
        assert!(package_yaml.contains("id: create_tenant"));
        assert!(package_yaml.contains("event: TenantCreated"));
        assert!(package_yaml.contains("name: building_id"));
        assert!(package_yaml.contains("default: active"));
        assert!(package_yaml.contains("default: settled"));
        assert!(package_yaml.contains("default: open"));
        assert!(package_yaml.contains("paid_on: \"$input.paid_on\""));
        assert!(package_yaml.contains("status: settled"));
        assert!(package_yaml.contains("status: open"));
        assert!(!package_yaml.contains("LandlordTenantSorRecord"));
        let artifacts = build_handoff_artifacts_from_yaml(&package_yaml)
            .expect("generated YAML should build handoff artifacts");
        let record_field_default = |record_name: &str, field_name: &str| {
            artifacts
                .ir
                .records
                .iter()
                .find(|record| record.name == record_name)
                .and_then(|record| record.fields.iter().find(|field| field.name == field_name))
                .map(|field| field.default.clone())
                .unwrap_or_else(|| panic!("missing `{record_name}.{field_name}`"))
        };
        assert_eq!(record_field_default("Tenancy", "status"), "active");
        assert_eq!(record_field_default("Payment", "status"), "settled");
        assert_eq!(record_field_default("MaintenanceRequest", "status"), "open");
        assert_eq!(
            endpoint_emitted_status(&artifacts.ir, "assign_tenant_to_unit"),
            "active"
        );
        assert_eq!(
            endpoint_emitted_status(&artifacts.ir, "record_rent_payment"),
            "settled"
        );
        assert_eq!(
            endpoint_emitted_status(&artifacts.ir, "add_maintenance_request"),
            "open"
        );
        let metrics_json = artifacts
            .metrics_json
            .expect("metrics artifact should be generated");
        let metrics: serde_json::Value =
            serde_json::from_str(&metrics_json).expect("metrics JSON should parse");
        let metric_items = metrics["metrics"]
            .as_array()
            .expect("metrics document should contain metrics");
        let metric = |name: &str| {
            metric_items
                .iter()
                .find(|metric| metric["name"] == name)
                .unwrap_or_else(|| panic!("missing metric `{name}`"))
        };
        assert_eq!(metric("total_tenants")["source"]["collection"], "tenants");
        assert_eq!(metric("total_units")["source"]["collection"], "units");
        assert_eq!(
            metric("active_tenancies")["source"]["collection"],
            "tenancies"
        );
        assert_eq!(
            metric("monthly_tenancy_revenue")["source"]["collection"],
            "payments"
        );
        assert!(
            metric("active_tenancies")["dimensions"]
                .as_array()
                .expect("active_tenancies dimensions")
                .iter()
                .any(|dimension| dimension["field"] == "building_id")
        );
        assert!(
            metric("total_units")["dimensions"]
                .as_array()
                .expect("total_units dimensions")
                .iter()
                .any(|dimension| dimension["field"] == "building_id")
        );
        assert!(
            metric("open_maintenance_records_per_building")["dimensions"]
                .as_array()
                .expect("open maintenance dimensions")
                .iter()
                .any(|dimension| dimension["field"] == "building_id")
        );
        assert!(
            metric("monthly_tenancy_revenue")["dimensions"]
                .as_array()
                .expect("monthly revenue dimensions")
                .iter()
                .any(|dimension| dimension["field"] == "tenancy_id")
        );
        assert_eq!(
            metric("monthly_tenancy_revenue")["time"]["field"],
            "paid_on"
        );
        assert_eq!(
            metric("monthly_tenancy_revenue")["time"]["grains"][0],
            "month"
        );
        let seed_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join("tests")
            .join("e2e")
            .join("fixtures")
            .join("landlord_seed_data.json");
        let seed: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(seed_path).expect("seed data reads"))
                .expect("seed data parses");
        assert!(evaluate_count_metric(metric("active_tenancies"), &seed) > 0);
        assert!(evaluate_sum_metric(metric("monthly_tenancy_revenue"), &seed) > 0.0);
        assert!(evaluate_count_metric(metric("open_maintenance_records_per_building"), &seed) > 0);
        assert!(evaluate_count_metric(metric("total_tenants"), &seed) > 0);
        assert!(evaluate_count_metric(metric("total_units"), &seed) > 0);
        assert!(
            grouped_occupancy_rates(&seed)
                .values()
                .any(|rate| *rate > 0.0)
        );
        assert_eq!(
            inspection
                .ontology
                .as_ref()
                .expect("ontology should inspect")
                .concept_count,
            6
        );
        assert_eq!(
            inspection
                .optional_artifacts
                .get("assets/sorla/mcp-tools.json"),
            Some(&true)
        );
    }

    fn endpoint_emitted_status(ir: &greentic_sorla_ir::CanonicalIr, endpoint_id: &str) -> String {
        ir.agent_endpoints
            .iter()
            .find(|endpoint| endpoint.id == endpoint_id)
            .and_then(|endpoint| endpoint.emits.as_ref())
            .and_then(|emits| emits.payload.get("status"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_else(|| panic!("missing emitted status for `{endpoint_id}`"))
            .to_string()
    }

    fn evaluate_count_metric(metric: &serde_json::Value, seed: &serde_json::Value) -> usize {
        metric_records(metric, seed)
            .iter()
            .filter(|record| metric_filters_match(metric, record))
            .count()
    }

    fn evaluate_sum_metric(metric: &serde_json::Value, seed: &serde_json::Value) -> f64 {
        let Some(field) = metric["measure"]["field"].as_str() else {
            return 0.0;
        };
        metric_records(metric, seed)
            .iter()
            .filter(|record| metric_filters_match(metric, record))
            .filter_map(|record| record.get(field).and_then(serde_json::Value::as_f64))
            .sum()
    }

    fn metric_records<'a>(
        metric: &serde_json::Value,
        seed: &'a serde_json::Value,
    ) -> Vec<&'a serde_json::Value> {
        let collection = metric["source"]["collection"]
            .as_str()
            .expect("metric source collection");
        seed[collection]
            .as_array()
            .unwrap_or_else(|| panic!("missing seed collection `{collection}`"))
            .iter()
            .collect()
    }

    fn metric_filters_match(metric: &serde_json::Value, record: &serde_json::Value) -> bool {
        metric["filters"].as_array().is_none_or(|filters| {
            filters.iter().all(|filter| {
                filter["operator"] == "equals"
                    && filter["field"].as_str().and_then(|field| record.get(field))
                        == filter.get("value")
            })
        })
    }

    fn grouped_occupancy_rates(seed: &serde_json::Value) -> BTreeMap<String, f64> {
        let mut active_by_building: BTreeMap<String, usize> = BTreeMap::new();
        for tenancy in seed["tenancies"].as_array().expect("tenancies seed") {
            if tenancy["status"] == "active"
                && let Some(building_id) = tenancy["building_id"].as_str()
            {
                *active_by_building
                    .entry(building_id.to_string())
                    .or_default() += 1;
            }
        }

        let mut units_by_building: BTreeMap<String, usize> = BTreeMap::new();
        for unit in seed["units"].as_array().expect("units seed") {
            if let Some(building_id) = unit["building_id"].as_str() {
                *units_by_building
                    .entry(building_id.to_string())
                    .or_default() += 1;
            }
        }

        units_by_building
            .into_iter()
            .map(|(building_id, units)| {
                let active = active_by_building
                    .get(&building_id)
                    .copied()
                    .unwrap_or_default();
                (building_id, active as f64 / units as f64)
            })
            .collect()
    }

    #[test]
    fn ontology_business_answers_generate_deterministic_handoff_pack() {
        let dir = unique_temp_dir();
        let answers_a = dir.join("ontology-business-a.json");
        let answers_b = dir.join("ontology-business-b.json");
        let output_a = dir.join("workspace-a");
        let output_b = dir.join("workspace-b");
        fs::create_dir_all(&output_a).unwrap();
        fs::create_dir_all(&output_b).unwrap();

        let example_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join("examples")
            .join("ontology-business")
            .join("answers.json");
        let example = fs::read_to_string(example_path).expect("ontology example answers read");
        let mut first: serde_json::Value =
            serde_json::from_str(&example).expect("ontology example answers parse");
        first["output_dir"] = serde_json::Value::String(output_a.display().to_string());
        let mut second = first.clone();
        second["output_dir"] = serde_json::Value::String(output_b.display().to_string());
        fs::write(&answers_a, serde_json::to_vec_pretty(&first).unwrap()).unwrap();
        fs::write(&answers_b, serde_json::to_vec_pretty(&second).unwrap()).unwrap();

        run([
            "greentic-sorla",
            "wizard",
            "--answers",
            answers_a.to_str().unwrap(),
            "--pack-out",
            "ontology-business.gtpack",
        ])
        .unwrap();
        run([
            "greentic-sorla",
            "wizard",
            "--answers",
            answers_b.to_str().unwrap(),
            "--pack-out",
            "ontology-business.gtpack",
        ])
        .unwrap();

        let package_yaml = fs::read_to_string(output_a.join("sorla.yaml")).unwrap();
        assert!(package_yaml.contains("ontology:"));
        assert!(package_yaml.contains("semantic_aliases:"));
        assert!(package_yaml.contains("entity_linking:"));
        assert!(package_yaml.contains("retrieval_bindings:"));

        let pack_a = output_a.join("ontology-business.gtpack");
        let pack_b = output_b.join("ontology-business.gtpack");
        assert_eq!(fs::read(&pack_a).unwrap(), fs::read(&pack_b).unwrap());
        doctor_sorla_gtpack(&pack_a).expect("ontology business pack should doctor");
        let inspection = inspect_sorla_gtpack(&pack_a).expect("ontology business pack inspect");
        assert!(inspection.ontology.is_some());
        assert!(inspection.retrieval_bindings.is_some());
        let validation = inspection.validation.as_ref().expect("validation summary");
        assert!(
            validation
                .promotion_requires
                .contains(&"ontology".to_string())
        );
        assert!(
            validation
                .promotion_requires
                .contains(&"retrieval".to_string())
        );

        let validation_json = validation_inspection_json(&inspection);
        assert_eq!(
            validation_json["retrieval_bindings"]["schema"],
            "greentic.sorla.retrieval-bindings.v1"
        );

        let generated_dir = output_a.join(".greentic-sorla").join("generated");
        for file in [
            "launcher-handoff.json",
            "provider-requirements.json",
            "assets/sorx/tests/test-manifest.json",
        ] {
            let text = fs::read_to_string(generated_dir.join(file)).unwrap();
            assert!(!text.contains(output_a.to_str().unwrap()));
            assert!(!text.to_ascii_lowercase().contains("tenant_id"));
            assert!(!text.to_ascii_lowercase().contains("password"));
            assert!(!text.to_ascii_lowercase().contains("api_key"));
        }
    }

    #[test]
    fn wizard_answers_generate_ontology_section() {
        let dir = unique_temp_dir();
        let answers_path = dir.join("ontology.json");
        let output_dir = dir.join("workspace");
        fs::create_dir_all(&output_dir).unwrap();

        fs::write(
            &answers_path,
            format!(
                r#"{{
  "schema_version": "0.5",
  "flow": "create",
  "output_dir": "{}",
  "package": {{
    "name": "ontology-demo",
    "version": "0.1.0"
  }},
  "records": {{
    "default_source": "native",
    "items": [
      {{
        "name": "Customer",
        "fields": [
          {{ "name": "id", "type": "string" }}
        ]
      }},
      {{
        "name": "Contract",
        "fields": [
          {{ "name": "id", "type": "string" }}
        ]
      }},
      {{
        "name": "CustomerContract",
        "fields": [
          {{ "name": "customer_id", "type": "string" }},
          {{ "name": "contract_id", "type": "string" }}
        ]
      }}
    ]
  }},
  "ontology": {{
    "concepts": [
      {{ "id": "Party", "kind": "abstract" }},
      {{
        "id": "Customer",
        "kind": "entity",
        "extends": ["Party"],
        "backed_by": {{ "record": "Customer" }},
        "sensitivity": {{ "classification": "confidential", "pii": true }}
      }},
      {{
        "id": "Contract",
        "kind": "entity",
        "backed_by": {{ "record": "Contract" }}
      }}
    ],
    "relationships": [
      {{
        "id": "has_contract",
        "from": "Customer",
        "to": "Contract",
        "cardinality": {{ "from": "one", "to": "many" }},
        "backed_by": {{
          "record": "CustomerContract",
          "from_field": "customer_id",
          "to_field": "contract_id"
        }}
      }}
    ]
  }}
}}"#,
                output_dir.display()
            ),
        )
        .unwrap();

        run([
            "greentic-sorla",
            "wizard",
            "--answers",
            answers_path.to_str().unwrap(),
        ])
        .unwrap();

        let package_yaml = fs::read_to_string(output_dir.join("sorla.yaml")).unwrap();
        assert!(package_yaml.contains("ontology:"));
        assert!(package_yaml.contains("schema: greentic.sorla.ontology.v1"));
        assert!(package_yaml.contains("id: has_contract"));
        assert!(package_yaml.contains("from_field: customer_id"));
        serde_yaml::from_str::<serde_yaml::Value>(&package_yaml)
            .expect("generated ontology YAML should be valid YAML");
    }

    #[test]
    fn wizard_schema_includes_optional_ontology_section() {
        let schema = default_schema();
        let ontology = schema
            .sections
            .iter()
            .find(|section| section.id == "ontology")
            .expect("ontology section should be present");
        assert!(
            ontology
                .questions
                .iter()
                .any(|question| question.id == "ontology.schema" && !question.required)
        );
    }

    #[test]
    fn rich_answers_validate_cross_references_with_answer_paths() {
        let dir = unique_temp_dir();
        let answers_path = dir.join("invalid-rich.json");
        let output_dir = dir.join("workspace");
        fs::write(
            &answers_path,
            format!(
                r#"{{
  "schema_version": "0.5",
  "flow": "create",
  "output_dir": "{}",
  "package": {{
    "name": "invalid-rich",
    "version": "0.1.0"
  }},
  "records": {{
    "default_source": "native",
    "items": [
      {{
        "name": "Tenant",
        "fields": [
          {{
            "name": "landlord_id",
            "type": "string",
            "references": {{ "record": "Landlord", "field": "id" }}
          }}
        ]
      }}
    ]
  }}
}}"#,
                output_dir.display()
            ),
        )
        .unwrap();

        let error = run([
            "greentic-sorla",
            "wizard",
            "--answers",
            answers_path.to_str().unwrap(),
        ])
        .expect_err("unknown record reference should fail");

        assert!(error.contains("records.items[0].fields[0].references.record"));
        assert!(error.contains("Landlord"));
    }

    #[test]
    fn validation_pack_example_answers_generate_gtpacks() {
        for (file_name, output_dir_literal, pack_name, pack_version) in [
            (
                "minimal_validation_pack.json",
                "target/greentic-sorla-minimal-validation-pack-example",
                "minimal-validation-sor",
                "0.1.0",
            ),
            (
                "landlord_tenant_validation_pack.json",
                "target/greentic-sorla-landlord-tenant-validation-pack-example",
                "landlord-tenant-sor",
                "0.1.0",
            ),
            (
                "landlord_tenant_exported_candidate_pack.json",
                "target/greentic-sorla-landlord-tenant-exported-candidate-pack-example",
                "landlord-tenant-sor",
                "0.1.0",
            ),
        ] {
            let dir = unique_temp_dir();
            let answers_path = dir.join(file_name);
            let output_dir = dir.join("workspace");
            fs::create_dir_all(&output_dir).unwrap();
            let example_path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("examples")
                .join("answers")
                .join(file_name);
            let example = fs::read_to_string(example_path).expect("example answers should read");
            let patched = example.replace(
                &format!(r#""output_dir": "{output_dir_literal}""#),
                &format!(r#""output_dir": "{}""#, output_dir.display()),
            );
            fs::write(&answers_path, patched).unwrap();

            let pack_filename = format!("{pack_name}.gtpack");
            run([
                "greentic-sorla",
                "wizard",
                "--answers",
                answers_path.to_str().unwrap(),
                "--pack-out",
                &pack_filename,
            ])
            .unwrap();

            let pack_path = output_dir.join(pack_filename);
            doctor_sorla_gtpack(&pack_path).expect("validation example pack should doctor");
            let inspection =
                inspect_sorla_gtpack(&pack_path).expect("validation example should inspect");
            assert_eq!(inspection.name, pack_name);
            assert_eq!(inspection.version, pack_version);
            assert!(inspection.validation.is_some());
            assert!(inspection.exposure_policy.is_some());
            assert!(inspection.compatibility.is_some());
        }
    }

    #[test]
    fn wizard_schema_rejects_pack_out() {
        let err = run([
            "greentic-sorla",
            "wizard",
            "--schema",
            "--pack-out",
            "schema.gtpack",
        ])
        .expect_err("schema mode should reject pack-out");

        assert!(err.contains("`--pack-out` can only be used"));
    }

    #[test]
    fn create_flow_generates_agent_endpoints_from_answers() {
        let dir = unique_temp_dir();
        let answers_path = dir.join("create-agent.json");
        let output_dir = dir.join("workspace");
        fs::create_dir_all(&output_dir).unwrap();

        fs::write(
            &answers_path,
            format!(
                r#"{{
  "schema_version": "0.4",
  "flow": "create",
  "output_dir": "{}",
  "package": {{
    "name": "lead-capture",
    "version": "0.2.0"
  }},
  "agent_endpoints": {{
    "enabled": true,
    "ids": ["create_customer_contact", "request_partner_followup"],
    "default_risk": "medium",
    "default_approval": "policy-driven",
    "exports": ["openapi", "mcp"],
    "provider_category": "api-gateway"
  }}
}}"#,
                output_dir.display()
            ),
        )
        .unwrap();

        run([
            "greentic-sorla",
            "wizard",
            "--answers",
            answers_path.to_str().unwrap(),
        ])
        .unwrap();

        let package_yaml = fs::read_to_string(output_dir.join("sorla.yaml")).unwrap();
        assert!(package_yaml.contains("agent_endpoints:"));
        assert!(package_yaml.contains("id: create_customer_contact"));
        assert!(package_yaml.contains("id: request_partner_followup"));
        assert!(package_yaml.contains("category: api-gateway"));
        assert!(package_yaml.contains("openapi: true"));
        assert!(package_yaml.contains("arazzo: false"));
        assert!(package_yaml.contains("mcp: true"));
        assert!(package_yaml.contains("llms_txt: false"));
        serde_yaml::from_str::<serde_yaml::Value>(&package_yaml)
            .expect("generated agent endpoint YAML should be valid YAML");

        let lock = fs::read_to_string(
            output_dir
                .join(".greentic-sorla")
                .join("generated")
                .join(LOCK_FILENAME),
        )
        .unwrap();
        assert!(lock.contains("\"agent_endpoints_enabled\": true"));

        let provider_manifest = fs::read_to_string(
            output_dir
                .join(".greentic-sorla")
                .join("generated")
                .join("provider-requirements.json"),
        )
        .unwrap();
        assert!(provider_manifest.contains("\"agent_endpoint_handoff\""));
    }

    #[test]
    fn answers_agent_endpoint_execution_renders_to_source_yaml() {
        let answers = serde_json::json!({
            "schema_version": "0.4",
            "flow": "create",
            "output_dir": "/tmp/sorla-execution-answer",
            "package": {
                "name": "waiting-list",
                "version": "0.1.0"
            },
            "actions": [
                {
                    "name": "join_waiting_list",
                    "description": "Create or return the waiting-list entry for a lab and email."
                }
            ],
            "records": {
                "items": [
                    {
                        "name": "waiting_list_entry",
                        "fields": [
                            {
                                "name": "lab_id",
                                "type": "string"
                            },
                            {
                                "name": "email",
                                "type": "string"
                            },
                            {
                                "name": "invitation_code",
                                "type": "string"
                            },
                            {
                                "name": "referred_count",
                                "type": "integer"
                            }
                        ]
                    }
                ]
            },
            "operational_indexes": {
                "schema": "greentic.sorla.operational-indexes.v1",
                "indexes": [
                    {
                        "id": "waiting_list_entry_lab_email_unique",
                        "record": "waiting_list_entry",
                        "kind": "composite",
                        "unique": true,
                        "fields": ["lab_id", "email"]
                    }
                ],
                "query_requirements": [
                    {
                        "id": "join_waiting_list_idempotency",
                        "used_by": {
                            "agent_endpoint": "join_waiting_list"
                        },
                        "requires_index": "waiting_list_entry_lab_email_unique"
                    }
                ]
            },
            "agent_endpoints": {
                "enabled": true,
                "default_risk": "medium",
                "default_approval": "policy-driven",
                "exports": ["openapi", "mcp"],
                "provider_category": "storage",
                "items": [
                    {
                        "id": "join_waiting_list",
                        "title": "Join waiting list",
                        "intent": "Create or return the waiting-list entry for a lab and email.",
                        "inputs": [
                            {
                                "name": "lab_id",
                                "type": "string",
                                "required": true
                            },
                            {
                                "name": "email",
                                "type": "string",
                                "required": true
                            }
                        ],
                        "outputs": [
                            {
                                "name": "entry_id",
                                "type": "string"
                            }
                        ],
                        "backing": {
                            "actions": ["join_waiting_list"]
                        },
                        "execution": {
                            "kind": "record_mutation",
                            "action": "join_waiting_list",
                            "steps": [
                                {
                                    "op": "increment_where",
                                    "collection": "waiting_list_entries",
                                    "where": {
                                        "lab_id": "$input.lab_id",
                                        "invitation_code": "$input.invited_by_code"
                                    },
                                    "increments": {
                                        "referred_count": 1
                                    }
                                }
                            ],
                            "return": {
                                "entry_id": "$entry.entry_id"
                            }
                        }
                    }
                ]
            }
        });

        let model = normalize_answers(answers, NormalizeOptions).expect("answers normalize");

        assert!(model.source_yaml.contains("execution:"));
        assert!(model.source_yaml.contains("operational_indexes:"));
        assert!(model.source_yaml.contains("unique: true"));
        assert!(
            model
                .source_yaml
                .contains("requires_index: waiting_list_entry_lab_email_unique")
        );
        assert!(model.source_yaml.contains("op: increment_where"));
        assert!(
            model
                .source_yaml
                .contains("collection: waiting_list_entries")
        );
        assert!(model.source_yaml.contains("referred_count: 1"));

        let parsed = parse_package(&model.source_yaml).expect("generated source should parse");
        let endpoint = parsed
            .package
            .agent_endpoints
            .iter()
            .find(|endpoint| endpoint.id == "join_waiting_list")
            .expect("join endpoint should exist");
        assert_eq!(
            endpoint
                .execution
                .as_ref()
                .and_then(|execution| execution.get("kind"))
                .and_then(|kind| kind.as_str()),
            Some("record_mutation")
        );
    }

    #[test]
    fn create_flow_applies_lifecycle_defaults_to_record_create_endpoints() {
        let output_dir = unique_temp_dir();
        let answers = serde_json::json!({
            "schema_version": "0.5",
            "flow": "create",
            "output_dir": output_dir,
            "package": {
                "name": "lifecycle-defaults",
                "version": "0.1.0"
            },
            "records": {
                "items": [
                    {
                        "name": "Tenancy",
                        "fields": [
                            {"name": "id", "type": "uuid"},
                            {"name": "status", "type": "string"}
                        ]
                    },
                    {
                        "name": "MaintenanceRequest",
                        "fields": [
                            {"name": "id", "type": "uuid"},
                            {"name": "status", "type": "string"}
                        ]
                    },
                    {
                        "name": "Payment",
                        "fields": [
                            {"name": "id", "type": "uuid"},
                            {"name": "status", "type": "string"}
                        ]
                    }
                ]
            },
            "agent_endpoints": {
                "enabled": true,
                "items": [
                    {
                        "id": "assign_tenant_to_unit",
                        "title": "Assign tenant to unit",
                        "intent": "Create an active tenancy.",
                        "emits": {
                            "event": "TenancyCreated",
                            "stream": "tenancies",
                            "payload": {"id": "$generated.tenancy_id"}
                        },
                        "execution": {"kind": "record-create", "record": "Tenancy"}
                    },
                    {
                        "id": "add_maintenance_request",
                        "title": "Add maintenance request",
                        "intent": "Create an open maintenance request.",
                        "emits": {
                            "event": "MaintenanceRequestCreated",
                            "stream": "maintenance",
                            "payload": {"id": "$generated.maintenance_request_id"}
                        },
                        "execution": {"kind": "record-create", "record": "MaintenanceRequest"}
                    },
                    {
                        "id": "record_rent_payment",
                        "title": "Record rent payment",
                        "intent": "Create a settled payment.",
                        "emits": {
                            "event": "PaymentRecorded",
                            "stream": "payments",
                            "payload": {"id": "$generated.payment_id"}
                        },
                        "execution": {"kind": "record-create", "record": "Payment"}
                    }
                ]
            }
        });

        let model = normalize_answers(answers, NormalizeOptions).expect("answers normalize");
        assert!(model.source_yaml.contains("default: active"));
        assert!(model.source_yaml.contains("default: open"));
        assert!(model.source_yaml.contains("default: settled"));
        assert!(model.source_yaml.contains("status: active"));
        assert!(model.source_yaml.contains("status: open"));
        assert!(model.source_yaml.contains("status: settled"));
    }

    #[cfg(feature = "cli")]
    #[test]
    fn interactive_wizard_uses_qa_and_reuses_answers_pipeline() {
        let dir = unique_temp_dir();
        let output_dir = dir.join("interactive-workspace");
        fs::create_dir_all(&output_dir).unwrap();
        let provider_output_dir = output_dir.clone();

        let mut provider = move |question_id: &str, _question: &serde_json::Value| match question_id
        {
            "flow" => Ok(serde_json::json!("create")),
            "output_dir" => Ok(serde_json::json!(provider_output_dir.display().to_string())),
            "locale" => Ok(serde_json::json!("fr")),
            "package_name" => Ok(serde_json::json!("qa-demo")),
            "package_version" => Ok(serde_json::json!("0.3.0")),
            "storage_category" => Ok(serde_json::json!("storage")),
            "default_source" => Ok(serde_json::json!("external")),
            "external_ref_system" => Ok(serde_json::json!("crm")),
            "external_ref_category" => Ok(serde_json::json!("external-ref")),
            "events_enabled" => Ok(serde_json::json!(true)),
            "projection_mode" => Ok(serde_json::json!("current-state")),
            "compatibility_mode" => Ok(serde_json::json!("additive")),
            "agent_endpoints_enabled" => Ok(serde_json::json!(false)),
            "agent_endpoint_ids" => Ok(serde_json::json!("")),
            "agent_endpoint_default_risk" => Ok(serde_json::json!("medium")),
            "agent_endpoint_default_approval" => Ok(serde_json::json!("policy-driven")),
            "agent_endpoint_exports" => Ok(serde_json::json!("openapi,arazzo,mcp,llms_txt")),
            "agent_endpoint_provider_category" => Ok(serde_json::json!("api-gateway")),
            "include_agent_tools" => Ok(serde_json::json!(true)),
            other => panic!("unexpected interactive question: {other}"),
        };

        let summary = run_interactive_wizard_with_provider("fr", &mut provider, None).unwrap();
        assert_eq!(summary.mode, "create");
        assert_eq!(summary.package_name, "qa-demo");
        assert_eq!(summary.locale, "fr");

        let lock = fs::read_to_string(
            output_dir
                .join(".greentic-sorla")
                .join("generated")
                .join(LOCK_FILENAME),
        )
        .unwrap();
        assert!(lock.contains("\"default_source\": \"external\""));
        assert!(lock.contains("\"locale\": \"fr\""));
    }

    #[test]
    fn update_flow_preserves_user_content_and_is_idempotent() {
        let dir = unique_temp_dir();
        let create_path = dir.join("create.json");
        let update_path = dir.join("update.json");
        let output_dir = dir.join("workspace");
        fs::create_dir_all(&output_dir).unwrap();

        fs::write(
            &create_path,
            format!(
                r#"{{
  "schema_version": "0.4",
  "flow": "create",
  "output_dir": "{}",
  "package": {{
    "name": "tenancy",
    "version": "0.2.0"
  }}
}}"#,
                output_dir.display()
            ),
        )
        .unwrap();
        run([
            "greentic-sorla",
            "wizard",
            "--answers",
            create_path.to_str().unwrap(),
        ])
        .unwrap();

        let package_path = output_dir.join("sorla.yaml");
        let existing = fs::read_to_string(&package_path).unwrap();
        fs::write(&package_path, format!("user-notes: keep-me\n{existing}")).unwrap();

        fs::write(
            &update_path,
            format!(
                r#"{{
  "schema_version": "0.4",
  "flow": "update",
  "output_dir": "{}",
  "projections": {{
    "mode": "audit-trail"
  }},
  "output": {{
    "include_agent_tools": false,
    "artifacts": ["model.cbor", "events.cbor"]
  }}
}}"#,
                output_dir.display()
            ),
        )
        .unwrap();

        run([
            "greentic-sorla",
            "wizard",
            "--answers",
            update_path.to_str().unwrap(),
        ])
        .unwrap();
        let first_updated = fs::read_to_string(&package_path).unwrap();
        assert!(first_updated.contains("user-notes: keep-me"));
        assert!(first_updated.contains("mode: audit-trail"));
        assert!(
            !output_dir
                .join(".greentic-sorla")
                .join("generated")
                .join("agent-tools.json")
                .exists()
        );

        run([
            "greentic-sorla",
            "wizard",
            "--answers",
            update_path.to_str().unwrap(),
        ])
        .unwrap();
        let second_updated = fs::read_to_string(&package_path).unwrap();
        assert_eq!(first_updated, second_updated);
    }

    #[test]
    fn validation_error_is_actionable() {
        let dir = unique_temp_dir();
        let answers_path = dir.join("invalid.json");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            &answers_path,
            format!(
                r#"{{
  "schema_version": "0.4",
  "flow": "create",
  "output_dir": "{}",
  "package": {{
    "version": "0.2.0"
  }}
}}"#,
                dir.display()
            ),
        )
        .unwrap();

        let error = run([
            "greentic-sorla",
            "wizard",
            "--answers",
            answers_path.to_str().unwrap(),
        ])
        .expect_err("missing package.name should fail");

        assert!(error.contains("package.name"));
    }

    #[test]
    fn update_flow_uses_previous_locale_when_not_overridden() {
        let dir = unique_temp_dir();
        let create_path = dir.join("create.json");
        let update_path = dir.join("update.json");
        let output_dir = dir.join("workspace");
        fs::create_dir_all(&output_dir).unwrap();

        fs::write(
            &create_path,
            format!(
                r#"{{
  "schema_version": "0.4",
  "flow": "create",
  "output_dir": "{}",
  "locale": "nl",
  "package": {{
    "name": "tenancy",
    "version": "0.2.0"
  }}
}}"#,
                output_dir.display()
            ),
        )
        .unwrap();
        run([
            "greentic-sorla",
            "wizard",
            "--answers",
            create_path.to_str().unwrap(),
        ])
        .unwrap();

        fs::write(
            &update_path,
            format!(
                r#"{{
  "schema_version": "0.4",
  "flow": "update",
  "output_dir": "{}"
}}"#,
                output_dir.display()
            ),
        )
        .unwrap();

        run([
            "greentic-sorla",
            "wizard",
            "--answers",
            update_path.to_str().unwrap(),
        ])
        .unwrap();

        let lock = fs::read_to_string(
            output_dir
                .join(".greentic-sorla")
                .join("generated")
                .join(LOCK_FILENAME),
        )
        .unwrap();
        assert!(lock.contains("\"locale\": \"nl\""));
    }

    fn unique_temp_dir() -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "greentic-sorla-cli-tests-{}-{}",
            std::process::id(),
            nanos
        ));
        if path.exists() {
            fs::remove_dir_all(&path).unwrap();
        }
        fs::create_dir_all(&path).unwrap();
        path
    }
}

#[cfg(test)]
mod executable_scalar_roundtrip_tests {
    use super::*;
    #[test]
    fn yaml_execution_payloads_preserve_string_types_and_business_keys() {
        for text in [
            "1",
            "01",
            "1.0",
            "-1",
            "TRUE",
            "false",
            "null",
            "Null",
            "~",
            ".nan",
            "123e4",
            "{}",
            "[]",
            "plain_name",
            "2026-01-01",
        ] {
            let input = serde_json::json!({text:text,"version":text});
            let mut lines = Vec::new();
            render_json_value(&input, 0, &mut lines);
            let restored: serde_json::Value = serde_yaml::from_str(&lines.join("\n")).unwrap();
            assert_eq!(restored, input, "{text}");
        }
    }
}
