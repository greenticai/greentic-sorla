//! Production typed compiler -> answers/YAML/IR -> gateway -> native SoRx.
#[path = "../../crates/greentic-sorla-lib/src/prompt/endpoint_contract.rs"]
mod endpoint_contract;
use greentic_sorla_lib::{NormalizeOptions, ValidateOptions, normalize_answers, validate_model};
use greentic_sorla_pack::{agent_gateway_handoff_manifest, build_handoff_artifacts_from_yaml};
use greentic_sorx_core::*;
use serde_json::{Value, json};
use std::sync::Arc;

fn compile(mut answers: Value) -> Value {
    endpoint_contract::normalize_endpoint_payloads(&mut answers);
    let errors = endpoint_contract::generated_endpoint_errors(&answers);
    assert!(errors.is_empty(), "{}", errors.join("; "));
    let normalized = normalize_answers(answers, NormalizeOptions).unwrap();
    let report = validate_model(&normalized, ValidateOptions);
    assert!(!report.has_errors(), "{:?}", report.diagnostics);
    let artifacts = build_handoff_artifacts_from_yaml(&normalized.source_yaml).unwrap();
    assert!(greentic_sorla_pack::agent_endpoint_contract_warnings(&artifacts.ir).is_empty());
    let gateway = serde_json::to_value(agent_gateway_handoff_manifest(&artifacts.ir)).unwrap();
    serde_json::from_str(&gateway.to_string()).unwrap()
}
fn runtime(gateway: &Value) -> (SorxRuntime, Arc<MemoryStoreProvider>) {
    let answers = json!({"tenant":{"tenant_id":"tenant-a"},"server":{"public_base_url":"http://127.0.0.1:8787"},"providers":{"store":{"kind":"memory","config_ref":"providers.memory.local"}},"policy":{"approvals":{}},"audit":{},"deployment":{"tenant_id":"tenant-a","sor_name":"typed-contracts","environment":"local"},"exposure":{},"ghcr":{}});
    let answers = normalize_start_answers(&default_start_schema(), &answers, true).unwrap();
    let config = runtime_config_from_answers("typed-contracts", &answers.answers).unwrap();
    let router = EndpointRouter::from_agent_gateway(gateway).unwrap();
    let store = Arc::new(MemoryStoreProvider::new());
    let mut providers = ProviderRegistry::new();
    providers.register_canonical_store("store", store.clone());
    (
        SorxRuntime::new(
            runtime_pack("typed-contracts", "0.0.0"),
            config,
            router,
            providers,
        ),
        store,
    )
}
fn invoke(runtime: &SorxRuntime, id: &str, input: Value) -> Value {
    runtime
        .invoke(invocation("tenant-a", id, id, input))
        .unwrap()
        .output["result"]
        .clone()
}
const SCOPE: &str = "11111111-1111-4111-8111-111111111111";
fn input(name: &str, kind: &str, required: bool) -> Value {
    json!({"name":name,"type":kind,"required":required})
}
fn example(kind: &str) -> Value {
    match kind {
        "uuid" => json!(SCOPE),
        "boolean" => json!(true),
        "integer" => json!(0),
        "array" => json!([]),
        "datetime" => json!("2026-01-01T00:00:00Z"),
        _ => json!("example"),
    }
}
fn endpoint(id: &str, op: Value) -> Value {
    json!({"id":id,"title":id,"intent":"Execute the declared record operation.","operation":op,"backing":{"actions":[id]},"approval":"none","risk":"low","examples":[{"name":"example","summary":"A typed record operation.","input":{},"expected_output":{}}]})
}
fn generic_answers(record: &str, label: &str) -> Value {
    let records = json!([{"name":record,"source":"native","fields":[
        {"name":"id","type":"uuid","required":true}, {"name":"scope_id","type":"uuid","required":true},
        {"name":"code","type":"string","required":true},{"name":label,"type":"string","required":true},
        {"name":"active","type":"boolean","required":true,"default":true},
        {"name":"parent_id","type":"uuid","required":false},
        {"name":"created_at","type":"datetime","required":true},
        {"name":"release_tag","type":"string","required":true,"default":"1"},
        {"name":"state","type":"string","required":true,"default":"draft"}
    ]}]);
    let lookup_inputs = vec![input("id", "uuid", true), input("scope_id", "uuid", true)];
    let predicate = json!({"id":"$input.id","scope_id":"$input.scope_id"});
    let mut update_inputs = lookup_inputs.clone();
    update_inputs.push(input(label, "string", true));
    let mut query_inputs = vec![
        input("scope_id", "uuid", true),
        input("limit", "integer", false),
        input("offset", "integer", false),
    ];
    let mut items = vec![
        endpoint(
            "insert",
            json!({"kind":"create","record":record,"collection":"entries","inputs":[input("scope_id","uuid",true),input("code","string",true),input(label,"string",true),input("active","boolean",false),input("release_tag","string",false)],"values":{"created_at":"$now"}}),
        ),
        endpoint(
            "fetch",
            json!({"kind":"get","record":record,"collection":"entries","inputs":lookup_inputs,"where":predicate}),
        ),
        endpoint(
            "amend",
            json!({"kind":"update","record":record,"collection":"entries","inputs":update_inputs,"where":predicate,"values":{label:format!("$input.{label}")}}),
        ),
        endpoint(
            "finalize",
            json!({"kind":"transition","record":record,"collection":"entries","inputs":lookup_inputs,"where":predicate,"values":{"state":"published"}}),
        ),
        endpoint(
            "browse",
            json!({"kind":"query","record":record,"collection":"entries","inputs":query_inputs,"select":["id","code",label],"where":{"scope_id":"$input.scope_id"}}),
        ),
    ];
    query_inputs.push(input("code", "string", true));
    items.push(endpoint("filter",json!({"kind":"query","record":record,"collection":"entries","inputs":query_inputs,"select":["id","code",label],"where":{"scope_id":"$input.scope_id","code":"$input.code"}})));
    items.push(endpoint("aliased_read",json!({"kind":"get","record":record,"collection":"entries","inputs":lookup_inputs,"where":predicate,"select":["id",label],"aliases":{"row_key":"id","display_text":label}})));
    items.push(endpoint("aliased_page",json!({"kind":"query","record":record,"collection":"entries","inputs":[input("scope_id","uuid",true),input("limit","integer",false),input("offset","integer",false)],"where":{"scope_id":"$input.scope_id"},"select":["id",label],"aliases":{"row_key":"id","display_text":label}})));
    items.push(endpoint("optional_filter",json!({"kind":"query","record":record,"collection":"entries","inputs":[input("scope_id","uuid",true),json!({"name":"code","type":"string","required":false,"nullable":true}),input("active","boolean",false),input("limit","integer",true),input("offset","integer",true)],"select":["id","code",label],"where":{"scope_id":"$input.scope_id","code":"$input.code","active":"$input.active"}})));
    for item in &mut items {
        *item = greentic_sorla_pack::operation_contract::compile_operation_endpoint(item, &records)
            .unwrap();
        let inputs = item["inputs"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["required"] == true)
            .map(|i| {
                (
                    i["name"].as_str().unwrap().to_string(),
                    example(i["type"].as_str().unwrap()),
                )
            })
            .collect::<serde_json::Map<_, _>>();
        let outputs = item["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                let name = i["name"].as_str().unwrap();
                (
                    name.to_string(),
                    if name == "parent_id" {
                        Value::Null
                    } else {
                        example(i["type"].as_str().unwrap())
                    },
                )
            })
            .collect::<serde_json::Map<_, _>>();
        item["examples"][0]["input"] = json!(inputs);
        item["examples"][0]["expected_output"] = json!(outputs);
    }
    json!({"schema_version":"0.5","flow":"create","output_dir":"target/typed-contracts","package":{"name":"typed-contracts","version":"0.1.0"},"providers":{"storage_category":"storage"},"records":{"default_source":"native","items":records},"actions":items.iter().map(|i|json!({"name":i["id"]})).collect::<Vec<_>>(),"events":{"enabled":false,"items":[]},"projections":{"mode":"current-state","items":[]},"policies":[],"approvals":[],"migrations":{"compatibility":"additive"},"agent_endpoints":{"enabled":true,"items":items},"output":{"include_agent_tools":true}})
}

#[test]
fn generic_operations_execute_without_action_or_record_name_heuristics() {
    for (record, label) in [
        ("ledger_item", "caption"),
        ("machine_revision", "serial_number"),
    ] {
        let gateway = compile(generic_answers(record, label));
        for e in gateway["endpoints"].as_array().unwrap() {
            assert_eq!(e["entity"], record);
            assert_eq!(e["operation"], "command");
        }
        let (runtime, store) = runtime(&gateway);
        let created = invoke(
            &runtime,
            "insert",
            json!({"scope_id":SCOPE,"code":"A",label:"Alpha"}),
        );
        assert_eq!(created["active"], true);
        assert!(created["parent_id"].is_null());
        assert_eq!(created["release_tag"], "1");
        assert!(created["created_at"].as_str().unwrap().contains('T'));
        let id = &created["id"];
        let fetched = invoke(&runtime, "fetch", json!({"id":id,"scope_id":SCOPE}));
        assert_eq!(fetched, created);
        let aliased = invoke(&runtime, "aliased_read", json!({"scope_id":SCOPE,"id":id}));
        assert_eq!(aliased["row_key"], *id);
        assert_eq!(aliased["display_text"], "Alpha");
        assert!(aliased.get("id").is_none());
        let amended = invoke(
            &runtime,
            "amend",
            json!({"id":id,"scope_id":SCOPE,label:"Beta"}),
        );
        assert_eq!(amended[label], "Beta");
        let published = invoke(&runtime, "finalize", json!({"id":id,"scope_id":SCOPE}));
        assert_eq!(published["state"], "published");
        assert_eq!(published["id"], *id);
        let overridden = invoke(
            &runtime,
            "insert",
            json!({"scope_id":SCOPE,"code":"B",label:"Gamma","active":false,"release_tag":""}),
        );
        assert_eq!(overridden["active"], false);
        assert_eq!(overridden["release_tag"], "");
        invoke(
            &runtime,
            "insert",
            json!({"scope_id":"22222222-2222-4222-8222-222222222222","code":"A",label:"Other scope"}),
        );
        let page = invoke(
            &runtime,
            "browse",
            json!({"scope_id":SCOPE,"limit":1,"offset":1}),
        );
        assert_eq!(page["total"], 2);
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert_eq!(page["items"][0].as_object().unwrap().len(), 3);
        let aliased_page = invoke(
            &runtime,
            "aliased_page",
            json!({"scope_id":SCOPE,"limit":1,"offset":0}),
        );
        assert_eq!(aliased_page["total"], 2);
        assert_eq!(aliased_page["items"][0].as_object().unwrap().len(), 2);
        assert!(aliased_page["items"][0].get("row_key").is_some());
        let search = invoke(
            &runtime,
            "filter",
            json!({"scope_id":SCOPE,"code":"A","limit":1,"offset":0}),
        );
        assert_eq!(search["total"], 1);
        assert_eq!(search["items"][0][label], "Beta");
        let empty = invoke(
            &runtime,
            "filter",
            json!({"scope_id":SCOPE,"code":"absent"}),
        );
        assert_eq!(empty["items"], json!([]));
        assert_eq!(empty["total"], 0);
        for (filter, total) in [
            (json!({}), 2),
            (json!({"code":null}), 2),
            (json!({"code":"A"}), 1),
            (json!({"active":false}), 1),
            (json!({"code":"A","active":false}), 0),
            (json!({"code":"missing"}), 0),
        ] {
            let mut input = json!({"scope_id":SCOPE,"limit":1,"offset":0});
            input
                .as_object_mut()
                .unwrap()
                .extend(filter.as_object().unwrap().clone());
            let result = invoke(&runtime, "optional_filter", input);
            assert_eq!(result["total"], total);
            assert_eq!(
                result["items"].as_array().unwrap().len(),
                (total as usize).min(1)
            );
        }
        for action in ["amend", "fetch"] {
            assert!(runtime.invoke(invocation("tenant-a",action,action,json!({"scope_id":SCOPE,"id":"33333333-3333-4333-8333-333333333333",label:"Missing"}))).is_err());
        }
        let stored = store
            .get(GetOp {
                namespace: ProviderNamespace {
                    tenant_id: "tenant-a".to_string(),
                    sor_name: "typed-contracts".to_string(),
                },
                entity: record.to_string(),
                collection: "entries".to_string(),
                id: id.as_str().unwrap().to_string(),
            })
            .unwrap()
            .unwrap();
        assert_eq!(
            stored.version, 3,
            "mutations execute once and reads do not mutate the record"
        );
    }
}

#[test]
fn supplied_catalogue_batch_executes_persisted_reads_writes_and_nested_variants() {
    let mut answers: Value = serde_json::from_str(include_str!(
        "../fixtures/cpq_catalogue_contract_response.json"
    ))
    .unwrap();
    let supplemental: Vec<Value> = serde_json::from_str(include_str!(
        "../fixtures/cpq_supplemental_operation_contracts.json"
    ))
    .unwrap();
    for endpoint in supplemental {
        answers["actions"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name":endpoint["id"]}));
        answers["agent_endpoints"]["ids"]
            .as_array_mut()
            .unwrap()
            .push(endpoint["id"].clone());
        answers["agent_endpoints"]["items"]
            .as_array_mut()
            .unwrap()
            .push(endpoint);
    }
    let gateway = compile(answers);
    let (runtime, store) = runtime(&gateway);
    let family = invoke(
        &runtime,
        "create_product_family",
        json!({"organisation_id":SCOPE,"code":"FAMILY-A","name":"Family A","parent_family_id":null}),
    );
    assert_eq!(family["active"], true);
    assert_eq!(family["display_order"], 0);
    assert!(family["parent_family_id"].is_null());
    assert_eq!(
        invoke(
            &runtime,
            "get_product_family",
            json!({"organisation_id":SCOPE,"id":family["id"]})
        ),
        family
    );
    invoke(
        &runtime,
        "create_product_family",
        json!({"organisation_id":SCOPE,"code":"FAMILY-B","name":"Family B"}),
    );
    let page = invoke(
        &runtime,
        "list_product_families",
        json!({"organisation_id":SCOPE,"limit":1,"offset":0}),
    );
    assert_eq!(page["total"], 2);
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items"][0].as_object().unwrap().len(), 5);
    let updated = invoke(
        &runtime,
        "update_product_family",
        json!({"id":family["id"],"organisation_id":SCOPE,"name":"Family A revised","parent_family_id":null}),
    );
    assert_eq!(updated["id"], family["id"]);
    assert_eq!(updated["name"], "Family A revised");
    assert_eq!(updated["active"], true);
    assert!(updated["parent_family_id"].is_null());
    let product = invoke(
        &runtime,
        "create_product_definition",
        json!({"organisation_id":SCOPE,"product_family_id":family["id"],"product_code":"PRODUCT-A","name":"Product A","product_type_value_id":SCOPE,"configuration_schema_id":SCOPE}),
    );
    assert_eq!(product["version"], "1");
    assert_eq!(product["active"], true);
    assert_eq!(product["lifecycle_status"], "active");
    let published = invoke(
        &runtime,
        "publish_product_version",
        json!({"id":product["id"],"organisation_id":SCOPE}),
    );
    assert_eq!(published["product_definition_id"], product["id"]);
    assert_eq!(published["lifecycle_status"], "published");
    assert_eq!(published["version"], "1");
    for (id, active) in [
        ("44444444-4444-4444-8444-444444444444", true),
        ("55555555-5555-4555-8555-555555555555", false),
    ] {
        store.create(CreateOp{namespace:ProviderNamespace{tenant_id:"tenant-a".to_string(),sor_name:"typed-contracts".to_string()},entity:"product_variant".to_string(),collection:"product_variants".to_string(),input:json!({"id":id,"organisation_id":SCOPE,"product_id":product["id"],"variant_code":"VARIANT","name":"Variant","active":active}),idempotency_key:None,unique_indexes:vec![],unique_behavior:UniqueConflictBehavior::Reject}).unwrap();
    }
    let fetched = invoke(
        &runtime,
        "get_product",
        json!({"organisation_id":SCOPE,"id":product["id"]}),
    );
    assert_eq!(fetched["id"], product["id"]);
    assert_eq!(fetched["variants"].as_array().unwrap().len(), 1);
    assert_eq!(fetched["variants"][0]["active"], true);
    assert_eq!(fetched["variants"][0].as_object().unwrap().len(), 4);
    let search = invoke(
        &runtime,
        "search_products",
        json!({"organisation_id":SCOPE,"product_family_id":family["id"],"limit":1,"offset":0}),
    );
    assert_eq!(search["total"], 1);
    assert_eq!(search["items"][0]["id"], product["id"]);
    let empty = invoke(
        &runtime,
        "search_products",
        json!({"organisation_id":SCOPE,"product_family_id":"66666666-6666-4666-8666-666666666666"}),
    );
    assert_eq!(empty["items"], json!([]));
    assert_eq!(empty["total"], 0);
    assert!(
        runtime
            .invoke(invocation(
                "tenant-a",
                "get_product",
                "get_product",
                json!({"organisation_id":SCOPE,"id":"77777777-7777-4777-8777-777777777777"})
            ))
            .is_err()
    );
    println!(
        "CPQ catalogue runtime evidence: {}",
        json!({"family":family,"updated":updated,"product":product,"published":published,"page":page,"fetched":fetched,"search":search,"empty":empty})
    );
}

#[test]
fn compiled_internal_validation_preserves_typed_values_and_returns_real_failures() {
    let mut answers = generic_answers("item", "label");
    answers["actions"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"check_value"}));
    answers["agent_endpoints"]["items"].as_array_mut().unwrap().push(json!({
        "id":"check_value", "title":"Check a typed value", "intent":"Evaluate supplied value constraints internally",
        "backing":{"actions":["check_value"]},"risk":"low","approval":"none",
        "inputs":[{"name":"value","type":"decimal","required":true}],
        "outputs":[{"name":"valid","type":"boolean"},{"name":"errors","type":"array"}],
        "execution":{"kind":"record_query", "steps":[{"op":"validate_value","as":"checked",
            "schema":{"type":"number","minimum":0,"maximum":10,"multipleOf":0.5},"value":"$input.value"}],
            "return":{"valid":"$steps.checked.valid","errors":"$steps.checked.errors"}},
        "examples":[{"name":"valid","summary":"A number satisfying the constraints","input":{"value":1.5},"expected_output":{"valid":true,"errors":[]}}]
    }));
    let gateway = compile(answers);
    let (runtime, _) = runtime(&gateway);
    assert_eq!(
        invoke(&runtime, "check_value", json!({"value":1.5}))["valid"],
        true
    );
    for value in [json!(-1), json!(11), json!(1.3)] {
        let result = invoke(&runtime, "check_value", json!({"value":value}));
        assert_eq!(result["valid"], false);
        assert!(!result["errors"].as_array().unwrap().is_empty());
    }
}
