//! Acceptance replay of the exact user-supplied logical design.
use super::*;

struct RecordingLlm(std::cell::Cell<usize>);
impl LlmCapability for RecordingLlm {
    fn complete(&self, _: LlmRequest) -> Result<super::super::LlmResponse, SorlaError> {
        self.0.set(self.0.get() + 1);
        Err("CPQ replay requires a live LLM fallback; no response was fabricated".to_string())
    }
}

#[test]
fn supplied_cpq_draft_cannot_bypass_operation_compilation() {
    let draft: SorDesignDraft = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/cpq_logical_design.json"
    )))
    .unwrap();
    let original = draft.clone();
    assert!(generate_staged_answers_from_draft(&draft).is_err());
    let engine = DefaultPromptAuthoringEngine::new(RecordingLlm(std::cell::Cell::new(0)));
    let mut llm = default_llm_config();
    llm.provider = "openai".to_string();
    let mut session = engine
        .start_session(PromptSessionConfig {
            locale: None,
            schema_version: None,
            package_name_hint: None,
            package_version_hint: None,
            llm,
        })
        .unwrap();
    session.business_prompt = Some(draft.summary.clone());
    session.draft_model = Some(draft.clone());
    assert!(engine.generate_answers(session).is_err());
    assert_eq!(engine.llm.0.get(), 1);
    assert_eq!(draft, original);
}

struct CatalogueContractLlm;
impl LlmCapability for CatalogueContractLlm {
    fn complete(&self, request: LlmRequest) -> Result<super::super::LlmResponse, SorlaError> {
        let schema = match request.response_format {
            Some(LlmResponseFormat::JsonSchema { schema, .. }) => schema,
            _ => panic!("structured generation is required"),
        };
        assert!(
            schema
                .pointer(
                    "/properties/agent_endpoints/properties/items/items/properties/operation_json"
                )
                .is_some()
        );
        Ok(super::super::LlmResponse {
            content: include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/cpq_catalogue_contract_response.json"
            ))
            .to_string(),
            usage: None,
        })
    }
}

#[test]
fn cpq_catalogue_batch_compiles_typed_contracts_without_replacing_the_design() {
    let draft: SorDesignDraft = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/cpq_logical_design.json"
    )))
    .unwrap();
    let engine = DefaultPromptAuthoringEngine::new(CatalogueContractLlm);
    let mut llm = default_llm_config();
    llm.provider = "openai".to_string();
    let mut session = engine
        .start_session(PromptSessionConfig {
            locale: None,
            schema_version: None,
            package_name_hint: None,
            package_version_hint: None,
            llm,
        })
        .unwrap();
    session.business_prompt = Some(draft.summary.clone());
    session.draft_model = Some(draft.clone());
    let answers = engine
        .generate_answers(session)
        .expect("a structured typed catalogue batch must compile");
    validate_generated_answers_preserving_design(&answers, &draft).unwrap();
    let normalized = crate::normalize_answers(answers.clone(), NormalizeOptions).unwrap();
    let artifacts =
        greentic_sorla_pack::build_handoff_artifacts_from_yaml(&normalized.source_yaml).unwrap();
    let gateway = greentic_sorla_pack::agent_gateway_handoff_manifest(&artifacts.ir);
    assert_eq!(artifacts.ir.records.len(), 14);
    assert_eq!(
        artifacts
            .ir
            .records
            .iter()
            .map(|r| r.fields.len())
            .sum::<usize>(),
        128
    );
    assert_eq!(artifacts.ir.actions.len(), 36);
    assert_eq!(gateway.endpoints.len(), 6);
    for (id, entity) in [
        ("create_product_family", "product_family"),
        ("get_product_family", "product_family"),
        ("list_product_families", "product_family"),
        ("create_product_definition", "product_definition"),
        ("get_product", "product_definition"),
        ("search_products", "product_definition"),
    ] {
        let endpoint = gateway.endpoints.iter().find(|e| e.id == id).unwrap();
        assert_eq!(endpoint.entity, entity);
        assert!(endpoint.command.is_some());
        assert!(!endpoint.outputs.is_empty());
        let command = endpoint.command.as_ref().unwrap();
        for name in &endpoint.outputs {
            assert!(command["return"].get(name).is_some(), "{id}.{name}");
        }
    }
    let out = std::env::var_os("CPQ_COMPILED_OUTPUT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("sorla-cpq-compiled"));
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(
        out.join("answers.json"),
        serde_json::to_vec_pretty(&answers).unwrap(),
    )
    .unwrap();
    std::fs::write(
        out.join("agent-gateway.json"),
        serde_json::to_vec_pretty(&gateway).unwrap(),
    )
    .unwrap();
    std::fs::write(out.join("sorla.yaml"), normalized.source_yaml).unwrap();
}
