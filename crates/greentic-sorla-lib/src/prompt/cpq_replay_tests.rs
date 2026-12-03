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
        let mut fixture: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/cpq_catalogue_contract_response.json"
        )))
        .unwrap();
        if let Some(ids) = request.messages.iter().rev().find_map(|message| {
            serde_json::from_str::<Value>(&message.content)
                .ok()
                .and_then(|value| value.get("required_endpoint_ids").cloned())
        }) {
            fixture["agent_endpoints"]["items"]
                .as_array_mut()
                .unwrap()
                .retain(|endpoint| ids.as_array().unwrap().contains(&endpoint["id"]));
            fixture = serde_json::json!({"agent_endpoints":fixture["agent_endpoints"]});
        }
        Ok(super::super::LlmResponse {
            content: fixture.to_string(),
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
    // Exercise full answers normalization/repair independently of the bounded
    // planner: this fixture covers six contracts, not all 36 business actions.
    let answers = generate_answers_with_repair(
        &engine.llm,
        session.llm.as_ref().unwrap(),
        &draft.summary,
        &[],
        &draft,
    )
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

#[test]
fn reviewed_catalogue_contracts_use_real_bounded_engine_batches() {
    let fixture: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/cpq_catalogue_contract_response.json"
    )))
    .unwrap();
    let mut draft: SorDesignDraft = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/cpq_logical_design.json"
    )))
    .unwrap();
    let endpoints = fixture["agent_endpoints"]["items"].as_array().unwrap();
    draft.actions.retain(|action| {
        endpoints
            .iter()
            .any(|endpoint| endpoint["id"] == action.name)
    });
    // Explicit reviewed physical bindings are provided as model data, exactly
    // as the bounded planner provides them. No business entity is inferred.
    draft.events = serde_json::from_value(fixture["events"]["items"].clone()).unwrap();
    draft.projections = serde_json::from_value(fixture["projections"]["items"].clone()).unwrap();
    let engine = DefaultPromptAuthoringEngine::new(CatalogueContractLlm);
    let mut llm = default_llm_config();
    llm.provider = "openai".into();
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
        .expect("compile the six reviewed contracts in bounded batches");
    validate_generated_answers_preserving_design(&answers, &draft).unwrap();
    assert_eq!(answers["records"]["items"].as_array().unwrap().len(), 14);
    assert_eq!(answers["actions"].as_array().unwrap().len(), 6);
    assert_eq!(
        answers["agent_endpoints"]["items"]
            .as_array()
            .unwrap()
            .len(),
        6
    );
    assert!(
        answers["agent_endpoints"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|endpoint| endpoint.pointer("/execution/operation_contract").is_some())
    );
}
