#[path = "../../crates/greentic-sorla-lib/src/prompt/endpoint_contract.rs"]
mod endpoint_contract;
use greentic_sorx_core::*;
use serde_json::{Value, json};
use std::sync::Arc;
fn main() {
    let mut answers = json!({"records":{"items":[{"name":"Record","fields":[
        {"name":"id","type":"uuid"},{"name":"name","type":"string"},{"name":"active","type":"boolean"},{"name":"created_at","type":"timestamp"}
    ]}]},"agent_endpoints":{"items":[
        {"id":"create_record","outputs":[{"name":"id","type":"uuid"},{"name":"name","type":"string"},{"name":"active","type":"boolean"},{"name":"created_at","type":"timestamp"}],"execution":{"kind":"record_mutation","steps":[{"op":"create","as":"persisted","entity":"Record","collection":"records","input":{"id":"$generated.uuid","name":"$input.name","active":true,"created_at":"$now"}}]}},
        {"id":"get_record","outputs":[{"name":"id","type":"uuid"},{"name":"name","type":"string"}],"execution":{"kind":"record_query","steps":[{"op":"find_one","as":"persisted","entity":"Record","collection":"records","where":{"id":"$input.id"},"required":true}]}}
    ]}});
    for (name, type_name) in [
        ("organisation_id", "uuid"),
        ("code", "string"),
        ("parent_id", "uuid"),
        ("lifecycle_status", "string"),
    ] {
        answers["records"]["items"][0]["fields"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name":name,"type":type_name}));
        answers["agent_endpoints"]["items"][0]["outputs"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name":name,"type":type_name}));
    }
    answers["agent_endpoints"]["items"][0]["execution"]["steps"][0]["input"]
        .as_object_mut()
        .unwrap()
        .extend([
            (
                "organisation_id".to_string(),
                json!("$input.organisation_id"),
            ),
            ("code".to_string(), json!("$input.code")),
            (
                "parent_id".to_string(),
                json!({"coalesce":["$input.parent_id",null]}),
            ),
            ("lifecycle_status".to_string(), json!("draft")),
        ]);
    answers["agent_endpoints"]["items"][1]["outputs"] =
        answers["agent_endpoints"]["items"][0]["outputs"].clone();
    let endpoints = answers["agent_endpoints"]["items"].as_array_mut().unwrap();
    for (id, step, returns) in [
        (
            "update_record",
            json!({"op":"update_where","as":"updated","entity":"Record","collection":"records","where":{"id":"$input.id"},"set":{"name":"$input.name"}}),
            json!({"name":"$steps.updated.records.0.data.name","updated_count":"$steps.updated.updated_count"}),
        ),
        (
            "publish_record",
            json!({"op":"update_where","as":"updated","entity":"Record","collection":"records","where":{"id":"$input.id"},"set":{"lifecycle_status":"published"}}),
            json!({"id":"$steps.updated.records.0.id","lifecycle_status":"$steps.updated.records.0.data.lifecycle_status","updated_count":"$steps.updated.updated_count"}),
        ),
        (
            "list_records",
            json!({"op":"query","as":"listed","entity":"Record","collection":"records","where":{},"order_by":[{"field":"name","direction":"asc"}],"limit":"$input.limit","offset":"$input.offset"}),
            json!({"items":"$steps.listed.items","total":"$steps.listed.total","limit":"$steps.listed.limit","offset":"$steps.listed.offset"}),
        ),
        (
            "search_records",
            json!({"op":"query","as":"listed","entity":"Record","collection":"records","where":{"name":"$input.name"},"limit":"$input.limit","offset":"$input.offset"}),
            json!({"items":"$steps.listed.items","total":"$steps.listed.total","limit":"$steps.listed.limit","offset":"$steps.listed.offset"}),
        ),
    ] {
        let outputs = returns.as_object().unwrap().keys().map(|name| json!({"name":name,"type":match name.as_str(){"id"=>"uuid","updated_count"|"total"|"limit"|"offset"=>"integer","items"=>"array",_=>"string"}})).collect::<Vec<_>>();
        endpoints.push(json!({"id":id,"outputs":outputs,"execution":{"kind":if id.starts_with("list") || id.starts_with("search") {"record_query"}else{"record_mutation"},"steps":[step],"return":returns}}));
    }
    answers["agent_endpoints"]["items"][1]["outputs"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"stored_version","type":"integer"}));
    answers["agent_endpoints"]["items"][1]["execution"]["return"] =
        json!({"stored_version":"$steps.persisted.version"});
    endpoint_contract::normalize_endpoint_payloads(&mut answers);
    assert!(endpoint_contract::generated_endpoint_errors(&answers).is_empty());
    assert!(endpoint_contract::design_preservation_errors(&answers, &json!({})).is_empty());
    let endpoints: Vec<Value> = answers["agent_endpoints"]["items"].as_array().unwrap().iter().map(|endpoint| json!({
        "endpoint_id":endpoint["id"],"operation_id":endpoint["id"],"operation":"command","method":"POST","path":format!("/{}", endpoint["id"].as_str().unwrap()),"entity":"Record","collection":"records","provider_binding":"store","risk":"low","command":endpoint["execution"]
    })).collect();
    let config_answers = json!({"tenant":{"tenant_id":"tenant-a"},"server":{"public_base_url":"http://127.0.0.1:8787"},"providers":{"store":{"kind":"memory","config_ref":"providers.memory.local"}},"policy":{"approvals":{}},"audit":{},"deployment":{"tenant_id":"tenant-a","sor_name":"mapping-evidence","environment":"local"},"exposure":{},"ghcr":{}});
    let normalized =
        normalize_start_answers(&default_start_schema(), &config_answers, true).unwrap();
    let config = runtime_config_from_answers("mapping-evidence", &normalized.answers).unwrap();
    let router = EndpointRouter::from_agent_gateway(
        &json!({"schema":"greentic.sorla.agent-gateway.v1","endpoints":endpoints}),
    )
    .unwrap();
    let mut providers = ProviderRegistry::new();
    providers.register_canonical_store("store", Arc::new(MemoryStoreProvider::new()));
    let runtime = SorxRuntime::new(
        runtime_pack("mapping-evidence", "0.0.0"),
        config,
        router,
        providers,
    );
    let created=runtime.invoke(invocation("tenant-a","create_record","create_record",json!({"name":"Alpha","organisation_id":"11111111-1111-4111-8111-111111111111","code":"alpha"}))).unwrap();
    let result = &created.output["result"];
    assert!(result["id"].as_str().is_some_and(|id| id.len() == 36));
    assert_eq!(result["active"], true);
    assert!(result["parent_id"].is_null());
    assert_eq!(result["lifecycle_status"], "draft");
    assert!(result["created_at"].as_str().is_some_and(|s| !s.is_empty()));
    let fetched = runtime
        .invoke(invocation(
            "tenant-a",
            "get_record",
            "get_record",
            json!({"id":result["id"]}),
        ))
        .unwrap();
    assert_eq!(fetched.output["result"]["id"], result["id"]);
    assert_eq!(fetched.output["result"]["name"], "Alpha");
    assert_eq!(fetched.output["result"]["created_at"], result["created_at"]);
    assert_eq!(fetched.output["result"]["active"], true);
    assert!(fetched.output["result"]["parent_id"].is_null());
    assert!(
        runtime
            .invoke(invocation(
                "tenant-a",
                "get_record",
                "get_record",
                json!({"id":"missing"})
            ))
            .is_err()
    );
    let updated = runtime
        .invoke(invocation(
            "tenant-a",
            "update_record",
            "update_record",
            json!({"id":result["id"],"name":"Beta"}),
        ))
        .unwrap();
    assert_eq!(updated.output["result"]["name"], "Beta");
    assert_eq!(updated.output["result"]["updated_count"], 1);
    let published = runtime
        .invoke(invocation(
            "tenant-a",
            "publish_record",
            "publish_record",
            json!({"id":result["id"]}),
        ))
        .unwrap();
    assert_eq!(published.output["result"]["id"], result["id"]);
    assert_eq!(published.output["result"]["lifecycle_status"], "published");
    assert_eq!(published.output["result"]["updated_count"], 1);
    let listed = runtime
        .invoke(invocation(
            "tenant-a",
            "list_records",
            "list_records",
            json!({}),
        ))
        .unwrap();
    assert_eq!(listed.output["result"]["total"], 1);
    assert_eq!(
        listed.output["result"]["items"].as_array().unwrap().len(),
        1
    );
    assert_eq!(listed.output["result"]["items"][0]["name"], "Beta");
    assert_eq!(
        listed.output["result"]["items"][0]["lifecycle_status"],
        "published"
    );
    let version_after_writes = runtime
        .invoke(invocation(
            "tenant-a",
            "get_record",
            "get_record",
            json!({"id":result["id"]}),
        ))
        .unwrap();
    assert_eq!(version_after_writes.output["result"]["stored_version"], 3);
    runtime.invoke(invocation("tenant-a","create_record","create_record",json!({"name":"Gamma","organisation_id":"11111111-1111-4111-8111-111111111111","code":"gamma"}))).unwrap();
    let page = runtime
        .invoke(invocation(
            "tenant-a",
            "list_records",
            "list_records",
            json!({"limit":1,"offset":1}),
        ))
        .unwrap();
    assert_eq!(page.output["result"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(page.output["result"]["items"][0]["name"], "Gamma");
    assert_eq!(page.output["result"]["total"], 2);
    assert_eq!(page.output["result"]["limit"], 1);
    assert_eq!(page.output["result"]["offset"], 1);
    let past_end = runtime
        .invoke(invocation(
            "tenant-a",
            "list_records",
            "list_records",
            json!({"limit":1,"offset":2}),
        ))
        .unwrap();
    assert_eq!(past_end.output["result"]["total"], 2);
    assert_eq!(past_end.output["result"]["items"], json!([]));
    for invalid in [
        json!({"limit":-1}),
        json!({"offset":1.5}),
        json!({"limit":"one"}),
    ] {
        assert!(
            runtime
                .invoke(invocation(
                    "tenant-a",
                    "list_records",
                    "list_records",
                    invalid
                ))
                .is_err()
        );
    }
    let searched = runtime
        .invoke(invocation(
            "tenant-a",
            "search_records",
            "search_records",
            json!({"name":"Beta"}),
        ))
        .unwrap();
    assert_eq!(searched.output["result"]["total"], 1);
    let empty = runtime
        .invoke(invocation(
            "tenant-a",
            "search_records",
            "search_records",
            json!({"name":"absent"}),
        ))
        .unwrap();
    assert_eq!(empty.output["result"]["total"], 0);
    assert_eq!(empty.output["result"]["items"], json!([]));
    let version_after_reads = runtime
        .invoke(invocation(
            "tenant-a",
            "get_record",
            "get_record",
            json!({"id":result["id"]}),
        ))
        .unwrap();
    assert_eq!(version_after_reads.output["result"]["stored_version"], 3);
    println!(
        "{}",
        json!({"created":created.output,"fetched":fetched.output,"updated":updated.output,"published":published.output,"listed":listed.output,"page":page.output,"past_end":past_end.output,"searched":searched.output,"empty":empty.output,"missing_record":"error","normalized_answers":answers})
    );
}

#[test]
fn generated_returns_execute_against_native_runtime() {
    main();
}
