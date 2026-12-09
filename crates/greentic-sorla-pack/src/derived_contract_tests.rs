use super::*;
use serde_json::json;
fn records() -> Value {
    json!([{"name":"edge","fields":[{"name":"id","type":"uuid"},{"name":"source","type":"uuid"},{"name":"destination","type":"uuid"},{"name":"capacity","type":"integer"}]}])
}
fn endpoint() -> Value {
    json!({"id":"find_paths","inputs":[{"name":"start","type":"uuid","required":true},{"name":"end","type":"uuid","required":true}],
"outputs":[{"name":"paths","type":"string"},{"name":"path_count","type":"integer"},{"name":"capacity","type":"integer"},{"name":"truncated","type":"boolean"}],
"execution":{"kind":"record_query","entity":"edge","collection":"edges","steps":[
{"op":"query","as":"links","entity":"edge","collection":"edges","where":{}},
{"op":"traverse_graph","as":"walk","edges":"$steps.links.items","start":"$input.start","target":"$input.end","from_field":"source","to_field":"destination","id_field":"id"},
{"op":"calculate","as":"summary","value":{"serialized":{"$calc":"to_json","args":["$steps.walk.paths"]},"capacity":{"$calc":"sum","args":[{"$calc":"pluck","args":["$steps.links.items","capacity"]}]}}}],
"return":{"paths":"$steps.summary.value.serialized","capacity":"$steps.summary.value.capacity","path_count":"$steps.walk.path_count","truncated":"$steps.walk.truncated"}}})
}
#[test]
fn graph_and_calculation_returns_are_checked_against_actual_record_fields() {
    validate(&endpoint(), &records()).unwrap();
}
#[test]
fn unknown_fields_steps_and_calculation_functions_are_rejected() {
    for (path, value) in [
        ("/execution/steps/1/from_field", json!("made_up")),
        ("/execution/steps/1/edges", json!("$steps.unknown.items")),
        (
            "/execution/steps/2/value/capacity/$calc",
            json!("run_script"),
        ),
        (
            "/execution/return/paths",
            json!("$steps.summary.value.missing"),
        ),
    ] {
        let mut e = endpoint();
        *e.pointer_mut(path).unwrap() = value;
        assert!(validate(&e, &records()).is_err(), "{path}");
    }
}
#[test]
fn result_types_limits_and_read_only_classification_are_enforced() {
    let mut e = endpoint();
    e["outputs"][1]["type"] = json!("array");
    assert!(validate(&e, &records()).is_err());
    let mut e = endpoint();
    e["execution"]["steps"][1]["max_depth"] = json!(1000);
    assert!(validate(&e, &records()).is_err());
    let mut e = endpoint();
    e["execution"]["steps"]
        .as_array_mut()
        .unwrap()
        .push(json!({"op":"create","as":"write","entity":"edge","collection":"edges","input":{}}));
    assert!(validate(&e, &records()).is_err());
}
#[test]
fn bounded_graph_results_must_expose_truncation() {
    let mut e = endpoint();
    e["execution"]["return"]
        .as_object_mut()
        .unwrap()
        .remove("truncated");
    assert!(validate(&e, &records()).is_err());
}

#[test]
fn result_shapes_cannot_expand_exponentially_across_step_references() {
    let mut e = endpoint();
    let steps = e["execution"]["steps"].as_array_mut().unwrap();
    for index in 0..20 {
        let value = if index == 0 {
            json!({"a":1,"b":2})
        } else {
            json!({"a":format!("$steps.expand_{}.value",index-1),"b":format!("$steps.expand_{}.value",index-1)})
        };
        steps.push(json!({"op":"calculate","as":format!("expand_{index}"),"value":value}));
    }
    assert!(validate(&e, &records()).is_err());
}

#[test]
fn native_dynamic_bulk_steps_can_be_followed_by_derived_counts() {
    let endpoint = json!({"inputs":[{"name":"items","type":"array","required":true}],
        "outputs":[{"name":"created","type":"integer"}],"execution":{"kind":"bulk_mutation",
        "steps":[{"op":"foreach","as":"imported","items":"$input.items","do":[
            {"op":"create","entity":"$item.entity","collection":"$item.collection","input":"$item.data"}]},
            {"op":"calculate","as":"totals","value":"$steps.imported.created_count"}],
        "return":{"created":"$steps.totals.value"}}});
    validate(&endpoint, &records()).unwrap();
    let mut invalid = endpoint.clone();
    invalid["execution"]["steps"][0]["do"][0]["entity"] = json!("$steps.missing.entity");
    assert!(validate(&invalid, &records()).is_err());
    let mut invalid = endpoint.clone();
    invalid["execution"]["steps"][0]["do"][0]["entity"] = json!("nonexistent_record");
    assert!(validate(&invalid, &records()).is_err());
    let mut read_only = endpoint;
    read_only["execution"]["kind"] = json!("record_query");
    assert!(validate(&read_only, &records()).is_err());
}

#[test]
fn command_entity_defaults_and_unnamed_native_steps_keep_their_runtime_meaning() {
    let endpoint = json!({"inputs":[],"outputs":[{"name":"now","type":"datetime"}],
        "execution":{"kind":"record_query","entity":"edge","collection":"edges",
        "steps":[{"op":"query","where":{}},{"op":"calculate","as":"clock","value":"$now"}],
        "return":{"now":"$steps.clock.value"}}});
    validate(&endpoint, &records()).unwrap();
    let mut invalid = endpoint.clone();
    invalid["execution"]["steps"][0]["as"] = json!("bad.alias");
    assert!(validate(&invalid, &records()).is_err());
    let mut invalid = endpoint;
    invalid["execution"]
        .as_object_mut()
        .unwrap()
        .remove("entity");
    assert!(validate(&invalid, &records()).is_err());
}

#[test]
fn every_independent_output_type_error_is_reported_in_one_validation_round() {
    let endpoint = json!({"inputs":[],"outputs":[
        {"name":"identifiers","type":"string"},{"name":"status","type":"boolean"},
        {"name":"missing","type":"integer"}],
        "execution":{"kind":"record_query","steps":[{"op":"calculate","as":"result","value":{"identifiers":["one","two"],"status":{"value":true}}}],
        "return":{"identifiers":"$steps.result.value.identifiers","status":"$steps.result.value.status"}}});
    let error = validate(&endpoint, &records()).unwrap_err();
    assert!(
        error.contains("`identifiers` declares string but its executable result is array"),
        "{error}"
    );
    assert!(
        error.contains("`status` declares boolean but its executable result is object"),
        "{error}"
    );
    assert!(
        error.contains("`missing` must reference a real step result"),
        "{error}"
    );
}

#[test]
fn native_value_validation_can_feed_derived_calculations() {
    let mut endpoint = json!({"inputs":[{"name":"value","type":"number"}],
        "outputs":[{"name":"valid","type":"boolean"},{"name":"error_count","type":"integer"}],
        "execution":{"kind":"record_query","steps":[
            {"op":"validate_value","as":"checked","schema":{"type":"number","minimum":0},"value":"$input.value"},
            {"op":"calculate","as":"counted","value":{"$calc":"count","args":["$steps.checked.errors"]}}
        ],"return":{"valid":"$steps.checked.valid","error_count":"$steps.counted.value"}}});
    validate(&endpoint, &json!([])).unwrap();
    endpoint["execution"]["return"]["valid"] = json!("$steps.counted.value");
    assert!(
        validate(&endpoint, &json!([]))
            .unwrap_err()
            .contains("declares boolean")
    );
}

#[test]
fn native_output_inference_is_independent_of_rejected_output_descriptors() {
    let original = endpoint();
    let expected = inferred_output_types(&original, &records()).unwrap();
    let mut rejected = original.clone();
    for output in rejected["outputs"].as_array_mut().unwrap() {
        output["type"] = json!("array");
    }
    assert_eq!(
        inferred_output_types(&rejected, &records()).unwrap(),
        expected
    );
    assert_eq!(expected["path_count"], "integer");
    assert_eq!(expected["truncated"], "boolean");
    assert_eq!(expected["paths"], "string");
}

#[test]
fn unknown_results_and_input_echoes_are_not_output_type_repair_evidence() {
    let mut proposal = endpoint();
    proposal["execution"]["return"]["paths"] = json!("$input.start");
    assert!(
        !inferred_output_types(&proposal, &records())
            .unwrap()
            .contains_key("paths")
    );
    proposal["execution"]["return"]["paths"] = json!("$steps.missing.paths");
    assert!(inferred_output_types(&proposal, &records()).is_err());
}

#[test]
fn null_optional_record_selector_keeps_static_type_inference() {
    let original = endpoint();
    let mut nullable = original.clone();
    nullable["execution"]["record_selector"] = json!(null);
    validate(&nullable, &records()).unwrap();
    assert_eq!(
        inferred_output_types(&nullable, &records()).unwrap(),
        inferred_output_types(&original, &records()).unwrap()
    );
}
