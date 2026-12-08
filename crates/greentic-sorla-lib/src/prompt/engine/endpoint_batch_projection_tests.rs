use super::*;
use serde_json::json;

fn records() -> Value {
    json!([{"name":"item","fields":[{"name":"id","type":"uuid"},{"name":"label","type":"string"}]}])
}
fn operation(select: Value) -> Value {
    json!({"operation":{"kind":"update","record":"item","collection":"items",
        "inputs":[{"name":"label","type":"string","required":false}],
        "select":select,"where":{"id":"$input.id"},"values":{"label":"$input.label"}},
        "inputs":[],"outputs":[]})
}
#[test]
fn a_failed_mutation_cannot_drop_compiler_derived_outputs_during_repair() {
    let before = operation(json!(["id", "label"]));
    let after = operation(json!(["id"]));
    assert!(
        preserve_operation_projection(&before, &after, &records())
            .unwrap_err()
            .contains("label")
    );
}
#[test]
fn a_default_projection_can_be_made_explicit_without_losing_fields() {
    let before = operation(json!([]));
    let after = operation(json!(["id", "label"]));
    preserve_operation_projection(&before, &after, &records()).unwrap();
    assert!(preserve_operation_projection(&before, &operation(json!(["id"])), &records()).is_err());
}
#[test]
fn a_grounded_alias_cannot_be_rebound_to_another_field() {
    let mut before = operation(json!(["id", "label"]));
    before["operation"]["aliases"] = json!({"display":"label"});
    let mut after = before.clone();
    after["operation"]["aliases"] = json!({"display":"id"});
    assert!(preserve_operation_projection(&before, &after, &records()).is_err());
}
#[test]
fn an_invalid_field_name_can_be_corrected_while_real_fields_are_preserved() {
    let before = operation(json!(["id", "invalid_field"]));
    let after = operation(json!(["id", "label"]));
    preserve_operation_projection(&before, &after, &records()).unwrap();
}

#[test]
fn a_repair_cannot_drop_or_replace_an_existing_record_selector_binding() {
    let mut before = operation(json!(["id", "label"]));
    before["operation"]["inputs"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"id","type":"uuid","required":true}));
    let mut after = before.clone();
    after["operation"]["where"] = json!({});
    assert!(preserve_operation_projection(&before, &after, &records()).is_err());
    after["operation"]["where"] = json!({"id":"00000000-0000-4000-8000-000000000001"});
    assert!(preserve_operation_projection(&before, &after, &records()).is_err());
    preserve_operation_projection(&before, &before, &records()).unwrap();
}
