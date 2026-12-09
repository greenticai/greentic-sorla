//! Authoritative, domain-independent record operation contracts.
//!
//! A contract selects actual record fields and native operations. The endpoint
//! schemas and executable result mappings are compiled together from that source.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperationContract {
    pub kind: OperationKind,
    pub record: String,
    pub collection: String,
    #[serde(default)]
    pub inputs: Vec<OperationInput>,
    #[serde(default)]
    pub select: Vec<String>,
    #[serde(default)]
    pub aliases: BTreeMap<String, String>,
    #[serde(default, rename = "where")]
    pub filter: Map<String, Value>,
    #[serde(default)]
    pub values: Map<String, Value>,
    #[serde(default)]
    pub related: Vec<RelatedCollection>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationKind {
    Create,
    Get,
    Query,
    Update,
    Transition,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperationInput {
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub sensitive: bool,
    #[serde(default)]
    pub nullable: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelatedCollection {
    pub name: String,
    pub record: String,
    pub collection: String,
    #[serde(default)]
    pub select: Vec<String>,
    #[serde(default)]
    pub aliases: BTreeMap<String, String>,
    #[serde(default, rename = "where")]
    pub filter: Map<String, Value>,
}

fn field_type(field: &Value) -> &str {
    field
        .get("type")
        .or_else(|| field.get("type_name"))
        .and_then(Value::as_str)
        .unwrap_or("")
}
fn identifier(value: &str) -> bool {
    !value.is_empty() && value.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}
fn fields<'a>(records: &'a Value, name: &str) -> Result<&'a Vec<Value>, String> {
    let matches = records
        .as_array()
        .into_iter()
        .flatten()
        .filter(|record| record["name"] == name)
        .collect::<Vec<_>>();
    if matches.len() != 1 {
        return Err(format!(
            "operation.record: `{name}` must resolve to exactly one record"
        ));
    }
    matches[0]
        .get("fields")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("operation.record: `{name}` has no typed fields"))
}
fn field<'a>(fields: &'a [Value], name: &str) -> Result<&'a Value, String> {
    fields
        .iter()
        .find(|f| f["name"] == name)
        .ok_or_else(|| format!("operation: unknown record field `{name}`"))
}
fn selected(fields: &[Value], selection: &[String]) -> Result<Vec<String>, String> {
    let names = if selection.is_empty() {
        fields
            .iter()
            .filter_map(|f| f["name"].as_str().map(str::to_owned))
            .collect()
    } else {
        selection.to_vec()
    };
    let mut seen = BTreeSet::new();
    for name in &names {
        if !identifier(name) || !seen.insert(name) {
            return Err(format!(
                "operation.select: invalid or duplicate field `{name}`"
            ));
        }
        field(fields, name)?;
    }
    Ok(names)
}
fn schema_type(type_name: &str) -> Result<Value, String> {
    Ok(match type_name {
        "uuid" => json!({"type":"string","format":"uuid"}),
        "datetime" | "timestamp" => json!({"type":"string","format":"date-time"}),
        "date" => json!({"type":"string","format":"date"}),
        "time" => json!({"type":"string","format":"time"}),
        "string" => json!({"type":"string"}),
        "email" => json!({"type":"string","format":"email"}),
        "url" => json!({"type":"string","format":"uri"}),
        "boolean" | "bool" => json!({"type":"boolean"}),
        "integer" => json!({"type":"integer"}),
        "number" | "decimal" | "float" => json!({"type":"number"}),
        "object" | "json" => json!({"type":"object"}),
        "array" => json!({"type":"array"}),
        _ => return Err(format!("operation: unsupported native type `{type_name}`")),
    })
}
fn record_schema(fields: &[Value], selection: &[String]) -> Result<Value, String> {
    let mut properties = Map::new();
    for name in selection {
        let f = field(fields, name)?;
        let mut schema = schema_type(field_type(f))?;
        if f.get("required").and_then(Value::as_bool) != Some(true) {
            let t = schema["type"].clone();
            schema["type"] = json!([t, "null"]);
        }
        if let Some(enumeration) = f
            .get("enum_values")
            .and_then(Value::as_array)
            .filter(|v| !v.is_empty())
        {
            let mut values = enumeration.clone();
            if f.get("required").and_then(Value::as_bool) != Some(true) {
                values.push(Value::Null);
            }
            schema["enum"] = json!(values);
        }
        properties.insert(name.clone(), schema);
    }
    Ok(
        json!({"type":"object","properties":properties,"required":selection,"additionalProperties":false}),
    )
}
fn projection_fields(
    selection: &[String],
    aliases: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, String> {
    for (name, source) in aliases {
        if !identifier(name) || !selection.contains(source) {
            return Err(format!(
                "operation.aliases: `{name}` must name a selected source field"
            ));
        }
    }
    let mut projection = BTreeMap::new();
    for source in selection {
        let names = aliases
            .iter()
            .filter(|(_, field)| *field == source)
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>();
        for name in if names.is_empty() {
            vec![source.clone()]
        } else {
            names
        } {
            if projection.insert(name.clone(), source.clone()).is_some() {
                return Err(format!("operation.aliases: duplicate output `{name}`"));
            }
        }
    }
    Ok(projection)
}
fn projected_schema(
    fields: &[Value],
    projection: &BTreeMap<String, String>,
) -> Result<Value, String> {
    let physical = record_schema(fields, &projection.values().cloned().collect::<Vec<_>>())?;
    let properties = projection
        .iter()
        .map(|(name, source)| (name.clone(), physical["properties"][source].clone()))
        .collect::<Map<_, _>>();
    Ok(
        json!({"type":"object","properties":properties,"required":projection.keys().collect::<Vec<_>>(),"additionalProperties":false}),
    )
}

// Predicate operands do not populate a record. Optional query inputs are
// allowed to filter required fields; mutation value validation stays strict.
fn validate_query_filter(
    values: &Map<String, Value>,
    fields: &[Value],
    inputs: &[OperationInput],
) -> Result<(), String> {
    let predicate_fields = fields
        .iter()
        .map(|f| {
            let mut f = f.clone();
            f["required"] = json!(false);
            f
        })
        .collect::<Vec<_>>();
    validate_values(values, &predicate_fields, inputs, None)
}

fn optional_query_predicates(contract: &OperationContract) -> Map<String, Value> {
    contract
        .filter
        .iter()
        .filter(|(_, value)| {
            value
                .as_str()
                .and_then(|v| v.strip_prefix("$input."))
                .is_some_and(|name| {
                    contract
                        .inputs
                        .iter()
                        .any(|i| i.name == name && (!i.required || i.nullable == Some(true)))
                })
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn optional_query_steps(
    contract: &OperationContract,
    projection: &BTreeMap<String, String>,
    optional: &Map<String, Value>,
) -> Vec<Value> {
    let fixed = contract
        .filter
        .iter()
        .filter(|(key, _)| !optional.contains_key(*key))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect::<Map<_, _>>();
    let clauses = optional
        .iter()
        .map(|(field, input)| {
            let path = input.as_str().unwrap().strip_prefix("$input.").unwrap();
            let input = json!({"$calc":"get","args":["$input",path,null]});
            json!({"$calc":"or","args":[
                {"$calc":"eq","args":[input.clone(),null]},
                {"$calc":"eq","args":[{"$calc":"get","args":["$item",field,null]},input]}
            ]})
        })
        .collect::<Vec<_>>();
    let limit = json!({"$calc":"coalesce","args":[{"$calc":"get","args":["$input","limit",null]},{"$calc":"count","args":["$steps.filtered.value"]}]});
    let offset = json!({"$calc":"get","args":["$input","offset",0]});
    let page = json!({"$calc":"filter","args":["$steps.filtered.value",{"$calc":"and","args":[
        {"$calc":"gte","args":["$index",offset.clone()]},
        {"$calc":"lt","args":["$index",{"$calc":"add","args":[offset.clone(),limit.clone()]}]}
    ]}]});
    let projected = projection
        .iter()
        .map(|(name, field)| {
            (
                name.clone(),
                json!({"$calc":"get","args":["$item",field,null]}),
            )
        })
        .collect::<Map<_, _>>();
    vec![
        json!({"op":"query","as":"source","entity":contract.record,"collection":contract.collection,"where":fixed}),
        json!({"op":"calculate","as":"filtered","value":{"$calc":"filter","args":["$steps.source.items",{"$calc":"and","args":clauses}]}}),
        json!({"op":"calculate","as":"page","value":{"items":{"$calc":"map","args":[page,projected]},
            "limit":limit,"offset":offset,"total":{"$calc":"count","args":["$steps.filtered.value"]}}}),
    ]
}

fn expression_type(
    value: &Value,
    inputs: &[OperationInput],
    parent: Option<&[Value]>,
) -> Result<Option<String>, String> {
    if let Some(s) = value.as_str() {
        if let Some(name) = s.strip_prefix("$input.") {
            return inputs
                .iter()
                .find(|input| input.name == name)
                .map(|input| Some(input.type_name.clone()))
                .ok_or_else(|| format!("operation: undeclared input `{name}`"));
        }
        if let Some(name) = s.strip_prefix("$record.") {
            return parent
                .ok_or_else(|| {
                    "operation: $record is only supported in related collections".to_string()
                })
                .and_then(|fields| field(fields, name))
                .map(|f| Some(field_type(f).to_string()));
        }
        if s == "$generated.uuid" {
            return Ok(Some("uuid".to_string()));
        }
        if s == "$now" {
            return Ok(Some("datetime".to_string()));
        }
        if s.starts_with('$') {
            return Err(format!("operation: unsupported result expression `{s}`"));
        }
    }
    Ok(None)
}
fn compatible(source: &str, target: &str) -> bool {
    source == target
        || matches!(
            (source, target),
            ("datetime", "timestamp")
                | ("timestamp", "datetime")
                | (
                    "uuid" | "datetime" | "timestamp" | "date" | "email" | "url",
                    "string"
                )
        )
}
fn validate_values(
    values: &Map<String, Value>,
    fields: &[Value],
    inputs: &[OperationInput],
    parent: Option<&[Value]>,
) -> Result<(), String> {
    for (name, value) in values {
        let f = field(fields, name)?;
        let target = field_type(f);
        if let Some(alternatives) = value
            .as_object()
            .filter(|object| object.len() == 1)
            .and_then(|object| object.get("default"))
            .and_then(Value::as_array)
        {
            if alternatives.is_empty() {
                return Err(format!("operation.{name}: default requires alternatives"));
            }
            let mut optional = f.clone();
            optional["required"] = json!(false);
            for alternative in alternatives {
                validate_values(
                    &Map::from_iter([(name.clone(), alternative.clone())]),
                    std::slice::from_ref(&optional),
                    inputs,
                    parent,
                )?;
            }
            let guaranteed = alternatives.iter().any(|value| {
                if let Some(literal) = value
                    .as_object()
                    .filter(|o| o.len() == 1)
                    .and_then(|o| o.get("literal"))
                {
                    return !literal.is_null();
                }
                match value.as_str() {
                    Some(text) if text.starts_with("$input.") => inputs.iter().any(|input| {
                        Some(input.name.as_str()) == text.strip_prefix("$input.")
                            && input.required
                            && input.nullable != Some(true)
                    }),
                    _ => !value.is_null(),
                }
            });
            if f["required"] == true && !guaranteed {
                return Err(format!(
                    "operation.{name}: a required field needs a non-null default"
                ));
            }
            continue;
        }
        let literal = value
            .as_object()
            .filter(|object| object.len() == 1)
            .and_then(|object| object.get("literal"));
        let value = literal.unwrap_or(value);
        if let Some(name) = value
            .as_str()
            .filter(|_| literal.is_none())
            .and_then(|s| s.strip_prefix("$input."))
        {
            if f.get("sensitive").and_then(Value::as_bool) == Some(true)
                && inputs
                    .iter()
                    .any(|input| input.name == name && !input.sensitive)
            {
                return Err(format!(
                    "operation.{name}: a sensitive record field requires a sensitive input"
                ));
            }
            if f.get("required").and_then(Value::as_bool) == Some(true)
                && inputs
                    .iter()
                    .any(|input| input.name == name && !input.required)
            {
                return Err(format!(
                    "operation.{name}: a required record field cannot depend on an optional input"
                ));
            }
        }
        if let Some(name) = value
            .as_str()
            .filter(|_| literal.is_none())
            .and_then(|s| s.strip_prefix("$input."))
            && f.get("required").and_then(Value::as_bool) == Some(true)
            && inputs
                .iter()
                .any(|input| input.name == name && input.nullable == Some(true))
        {
            return Err(format!(
                "operation.{name}: a non-null record field cannot depend on a nullable input"
            ));
        }
        if let Some(source) = if literal.is_none() {
            expression_type(value, inputs, parent)?
        } else {
            None
        } {
            if !compatible(&source, target) {
                return Err(format!(
                    "operation.{name}: type mismatch: source `{source}`, record `{target}`"
                ));
            }
        } else {
            let valid = match target {
                "uuid" | "string" | "email" | "url" | "datetime" | "timestamp" | "date"
                | "time" => value.is_string(),
                "bool" | "boolean" => value.is_boolean(),
                "integer" => value.is_i64() || value.is_u64(),
                "number" | "decimal" | "float" => value.is_number(),
                "json" | "object" => value.is_object(),
                "array" => value.is_array(),
                _ => false,
            };
            if let Some(text) = value.as_str() {
                let formatted = match target {
                    "uuid" => {
                        text.len() == 36
                            && text.split('-').map(str::len).eq([8, 4, 4, 4, 12])
                            && text.chars().all(|c| c == '-' || c.is_ascii_hexdigit())
                    }
                    "datetime" | "timestamp" => chrono::DateTime::parse_from_rfc3339(text).is_ok(),
                    "date" => chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok(),
                    "time" => {
                        chrono::NaiveTime::parse_from_str(text, "%H:%M:%S%.f").is_ok()
                            || chrono::NaiveTime::parse_from_str(text, "%H:%M").is_ok()
                            || chrono::DateTime::parse_from_rfc3339(&format!("1970-01-01T{text}"))
                                .is_ok()
                    }
                    "email" => email_address::EmailAddress::is_valid(text),
                    "url" => {
                        url::Url::parse(text).is_ok()
                            && !text.chars().any(|c| c.is_whitespace() || c.is_control())
                    }
                    _ => true,
                };
                if !formatted {
                    return Err(format!(
                        "operation.{name}: literal does not match `{target}` format"
                    ));
                }
            }
            if let Some(enumeration) = f
                .get("enum_values")
                .and_then(Value::as_array)
                .filter(|v| !v.is_empty())
                && !value.is_null()
                && !enumeration.contains(value)
            {
                return Err(format!(
                    "operation.{name}: literal is not a declared enum value"
                ));
            }
            if !(valid
                || value.is_null() && f.get("required").and_then(Value::as_bool) != Some(true))
            {
                return Err(format!(
                    "operation.{name}: literal does not match record type `{target}`"
                ));
            }
        }
    }
    Ok(())
}
fn require_unique_filter(filter: &Map<String, Value>, fields: &[Value]) -> Result<(), String> {
    let unique = filter.keys().any(|name| {
        fields.iter().any(|f| {
            f["name"] == *name
                && (name == "id"
                    || f.pointer("/rules/unique").and_then(Value::as_bool) == Some(true))
        })
    });
    if !unique {
        return Err(
            "operation.where: single-record reads and mutations require a declared unique key"
                .to_string(),
        );
    }
    if filter.values().any(Value::is_null) {
        return Err("operation.where: a unique record lookup cannot use null".to_string());
    }
    Ok(())
}
fn native_values(values: &Map<String, Value>) -> Map<String, Value> {
    values
        .iter()
        .map(|(name, value)| {
            let directive = value.as_object().is_some_and(|object| {
                object.len() == 1
                    && (object.contains_key("literal") || object.contains_key("default"))
            });
            let value = if !directive && (value.is_object() || value.is_array()) {
                json!({"literal":value})
            } else {
                value.clone()
            };
            (name.clone(), value)
        })
        .collect()
}

fn compile_related_filter(filter: &Map<String, Value>) -> Map<String, Value> {
    filter
        .iter()
        .map(|(key, value)| {
            (
                key.clone(),
                if let Some(name) = value.as_str().and_then(|s| s.strip_prefix("$record.")) {
                    json!(format!("$steps.persisted.data.{name}"))
                } else {
                    value.clone()
                },
            )
        })
        .collect()
}

/// Compile schemas and native result mappings from one authoritative contract.
/// An existing declared schema is checked, never silently reduced to fit a plan.
pub fn compile_operation_endpoint(endpoint: &Value, records: &Value) -> Result<Value, String> {
    let raw = endpoint
        .get("operation")
        .or_else(|| endpoint.pointer("/execution/operation_contract"))
        .ok_or_else(|| "operation: missing typed operation contract".to_string())?;
    let contract: OperationContract =
        serde_json::from_value(raw.clone()).map_err(|e| format!("operation: {e}"))?;
    if !identifier(&contract.record) || !identifier(&contract.collection) {
        return Err("operation: record and collection must be explicit identifiers".to_string());
    }
    let id = endpoint
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "operation: endpoint id is required".to_string())?;
    let fs = fields(records, &contract.record)?;
    let selection = selected(fs, &contract.select)?;
    let projection = projection_fields(&selection, &contract.aliases)?;
    let mut input_names = BTreeSet::new();
    for input in &contract.inputs {
        if !identifier(&input.name) || !input_names.insert(&input.name) {
            return Err(format!(
                "operation.inputs: invalid or duplicate input `{}`",
                input.name
            ));
        }
        schema_type(&input.type_name)?;
    }
    if contract.kind == OperationKind::Query {
        validate_query_filter(&contract.filter, fs, &contract.inputs)?;
    } else {
        validate_values(&contract.filter, fs, &contract.inputs, None)?;
    }
    if contract.kind != OperationKind::Query && contract.kind != OperationKind::Create {
        require_unique_filter(&contract.filter, fs)?;
    }
    // A missing optional input must not turn a unique predicate into null.
    if contract.kind != OperationKind::Query {
        for value in contract.filter.values() {
            if let Some(name) = value.as_str().and_then(|s| s.strip_prefix("$input."))
                && !contract.inputs.iter().any(|i| i.name == name && i.required)
            {
                return Err(format!(
                    "operation.where: lookup input `{name}` must be required"
                ));
            }
        }
    }
    let read_only = matches!(contract.kind, OperationKind::Get | OperationKind::Query);
    if read_only && !contract.values.is_empty() {
        return Err("operation: read-only operations cannot carry mutation values".to_string());
    }
    if contract.kind != OperationKind::Get && !contract.related.is_empty() {
        return Err(
            "operation.related: related collections require a required single-record get"
                .to_string(),
        );
    }
    let mut steps = vec![json!({"op":"require_operation_contract","version":1})];
    let mut returns = Map::new();
    let mut outputs = Vec::new();
    let mut output_schema = projected_schema(fs, &projection)?;
    if contract.kind == OperationKind::Query {
        if !contract
            .inputs
            .iter()
            .any(|i| i.name == "limit" && i.type_name == "integer")
            || !contract
                .inputs
                .iter()
                .any(|i| i.name == "offset" && i.type_name == "integer")
        {
            return Err(
                "operation.inputs: paginated queries require integer limit and offset inputs"
                    .to_string(),
            );
        }
        let optional = optional_query_predicates(&contract);
        if optional.is_empty() {
            steps.push(json!({"op":"query","as":"page","entity":contract.record,"collection":contract.collection,"where":contract.filter,"select":selection,"project":projection,"limit":"$input.limit","offset":"$input.offset"}));
        } else {
            steps.extend(optional_query_steps(&contract, &projection, &optional));
        }
        for (name, kind) in [
            ("items", "array"),
            ("limit", "integer"),
            ("offset", "integer"),
            ("total", "integer"),
        ] {
            let source = if optional.is_empty() {
                "$steps.page"
            } else {
                "$steps.page.value"
            };
            returns.insert(name.to_string(), json!(format!("{source}.{name}")));
            outputs.push(json!({"name":name,"type":kind}));
        }
        output_schema = json!({"type":"object","required":["items","limit","offset","total"],"additionalProperties":false,"properties":{
            "items":{"type":"array","items":output_schema},"limit":{"type":"integer"},"offset":{"type":"integer"},"total":{"type":"integer"}
        }});
    } else {
        let source = match contract.kind {
            OperationKind::Create => {
                let mut values = contract.values.clone();
                for f in fs {
                    let name = f["name"].as_str().unwrap_or("");
                    if !values.contains_key(name) {
                        if let Some(input) = contract.inputs.iter().find(|i| i.name == name) {
                            let value = json!(format!("$input.{}", input.name));
                            let value = if !input.required {
                                if let Some(default) = f.get("default").filter(|v| !v.is_null()) {
                                    json!({"default":[value,{"literal":default}]})
                                } else if name == "id" && field_type(f) == "uuid" {
                                    json!({"default":[value,"$generated.uuid"]})
                                } else {
                                    value
                                }
                            } else {
                                value
                            };
                            values.insert(name.to_string(), value);
                        } else if let Some(default) = f.get("default").filter(|v| !v.is_null()) {
                            values.insert(name.to_string(), json!({"literal":default}));
                        } else if name == "id" && field_type(f) == "uuid" {
                            values.insert(name.to_string(), json!("$generated.uuid"));
                        } else if f.get("required").and_then(Value::as_bool) == Some(true) {
                            return Err(format!(
                                "operation.values: required persisted field `{name}` has no input, default or explicit generator"
                            ));
                        }
                    }
                }
                validate_values(&values, fs, &contract.inputs, None)?;
                steps.push(json!({"op":"create","as":"persisted","entity":contract.record,"collection":contract.collection,"input":native_values(&values)}));
                "$steps.persisted.record.data"
            }
            OperationKind::Get => {
                steps.push(json!({"op":"find_one","unique":true,"as":"persisted","entity":contract.record,"collection":contract.collection,"where":contract.filter,"required":true}));
                "$steps.persisted.data"
            }
            OperationKind::Update | OperationKind::Transition => {
                if contract.values.is_empty() {
                    return Err(
                        "operation.values: mutation requires an explicit change".to_string()
                    );
                }
                if contract.values.keys().any(|name| name == "id") {
                    return Err(
                        "operation.values: changing the selected record identity is unsupported"
                            .to_string(),
                    );
                }
                validate_values(&contract.values, fs, &contract.inputs, None)?;
                steps.push(json!({"op":"update_where","as":"persisted","entity":contract.record,"collection":contract.collection,"where":contract.filter,"set":native_values(&contract.values),"required":true}));
                "$steps.persisted.records.0.data"
            }
            OperationKind::Query => unreachable!(),
        };
        for (name, field_name) in &projection {
            let expression = if field_name == "id"
                && matches!(field_type(field(fs, field_name)?), "uuid" | "string")
            {
                match contract.kind {
                    OperationKind::Create => "$steps.persisted.record.id".to_string(),
                    OperationKind::Get => "$steps.persisted.id".to_string(),
                    OperationKind::Update | OperationKind::Transition => {
                        "$steps.persisted.records.0.id".to_string()
                    }
                    OperationKind::Query => unreachable!(),
                }
            } else {
                format!("{source}.{field_name}")
            };
            returns.insert(name.clone(), json!(expression));
            outputs.push(json!({"name":name,"type":field_type(field(fs,field_name)?)}));
        }
        let mut related_names = BTreeSet::new();
        for (index, related) in contract.related.iter().enumerate() {
            if !identifier(&related.name)
                || projection.contains_key(&related.name)
                || !related_names.insert(&related.name)
                || !identifier(&related.collection)
            {
                return Err("operation.related: invalid or duplicate related output".to_string());
            }
            let related_fields = fields(records, &related.record)?;
            let related_select = selected(related_fields, &related.select)?;
            let related_projection = projection_fields(&related_select, &related.aliases)?;
            if related.filter.is_empty()
                || !related
                    .filter
                    .values()
                    .any(|v| v.as_str().is_some_and(|s| s.starts_with("$record.")))
            {
                return Err(
                    "operation.related: a collection requires an explicit parent record predicate"
                        .to_string(),
                );
            }
            validate_values(&related.filter, related_fields, &contract.inputs, Some(fs))?;
            let alias = format!("related_{index}");
            steps.push(json!({"op":"query","as":alias,"entity":related.record,"collection":related.collection,"where":compile_related_filter(&related.filter),"select":related_select,"project":related_projection}));
            returns.insert(related.name.clone(), json!(format!("$steps.{alias}.items")));
            outputs.push(json!({"name":related.name,"type":"array"}));
            output_schema["properties"][&related.name] = json!({"type":"array","items":projected_schema(related_fields,&related_projection)?});
            output_schema["required"]
                .as_array_mut()
                .unwrap()
                .push(json!(related.name));
        }
    }
    let mut inputs=contract.inputs.iter().map(|i| json!({"name":i.name,"type":i.type_name,"required":i.required,"sensitive":i.sensitive})).collect::<Vec<_>>();
    inputs.sort_by_key(|input| !input["required"].as_bool().unwrap_or(false));
    for (key, expected) in [("inputs", &inputs), ("outputs", &outputs)] {
        if let Some(declared) = endpoint
            .get(key)
            .and_then(Value::as_array)
            .filter(|v| !v.is_empty())
            && (declared.len() != expected.len()
                || declared.iter().any(|d| {
                    !expected.iter().any(|e| {
                        e["name"] == d["name"]
                            && field_type(e) == field_type(d)
                            && (key != "inputs"
                                || e["required"].as_bool().unwrap_or(false)
                                    == d["required"].as_bool().unwrap_or(false))
                    })
                }))
        {
            return Err(format!(
                "operation.{key}: declared schema disagrees with the authoritative record operation"
            ));
        }
    }
    let mut input_properties = Map::new();
    for input in &contract.inputs {
        let mut schema = schema_type(&input.type_name)?;
        if contract.kind == OperationKind::Query
            && matches!(input.name.as_str(), "limit" | "offset")
        {
            schema["minimum"] = json!(0);
        }
        let implicit = contract.kind == OperationKind::Create
            && fs.iter().any(|f| {
                f["name"] == input.name && f.get("required").and_then(Value::as_bool) != Some(true)
            });
        let optional_target = contract.values.iter().any(|(name, value)| {
            value.as_str() == Some(&format!("$input.{}", input.name))
                && field(fs, name)
                    .is_ok_and(|f| f.get("required").and_then(Value::as_bool) != Some(true))
        });
        if input.nullable.unwrap_or(implicit || optional_target) {
            let kind = schema["type"].clone();
            schema["type"] = json!([kind, "null"]);
        }
        input_properties.insert(input.name.clone(), schema);
    }
    let input_schema = json!({"type":"object","properties":input_properties,"required":contract.inputs.iter().filter(|i|i.required).map(|i|i.name.clone()).collect::<Vec<_>>()});
    let mut compiled = endpoint.clone();
    let object = compiled
        .as_object_mut()
        .ok_or_else(|| "operation: endpoint must be an object".to_string())?;
    object.remove("operation_compile_error");
    object.remove("operation");
    object.remove("operation_json");
    object.insert("inputs".to_string(), json!(inputs));
    object.insert("outputs".to_string(), json!(outputs));
    if read_only
        && endpoint
            .get("side_effects")
            .and_then(Value::as_array)
            .is_some_and(|v| !v.is_empty())
    {
        return Err(
            "operation.side_effects: a read operation cannot declare mutation effects".to_string(),
        );
    }
    object.insert(
        "side_effects".to_string(),
        if read_only {
            json!([])
        } else {
            endpoint
                .get("side_effects")
                .filter(|v| v.as_array().is_some_and(|v| !v.is_empty()))
                .cloned()
                .unwrap_or_else(|| json!([format!("record.{}.mutate", contract.record)]))
        },
    );
    object.insert(
        "execution".to_string(),
        json!({
            "kind":if read_only {"record_query"}else{"record_mutation"},"action":id,
            "entity":contract.record,"collection":contract.collection,"operation_contract":contract,
            "steps":steps,"return":returns,"input_schema":input_schema,"result_schema":output_schema
        }),
    );
    Ok(compiled)
}
#[cfg(test)]
mod tests {
    use super::*;

    fn records(name: &str, label: &str) -> Value {
        json!([{"name":name,"fields":[
            {"name":"id","type":"uuid","required":true},
            {"name":label,"type":"string","required":true},
            {"name":"enabled","type":"boolean","required":true,"default":true},
            {"name":"parent_id","type":"uuid","required":false},
            {"name":"created_at","type":"datetime","required":true}
        ]}])
    }
    fn create(name: &str, label: &str) -> Value {
        json!({"id":"add_entry","operation":{
            "kind":"create","record":name,"collection":"entries",
            "inputs":[{"name":label,"type":"string","required":true}],
            "values":{"created_at":"$now"}
        }})
    }

    #[test]
    fn record_contracts_compile_independently_of_domain_names() {
        for (name, label) in [
            ("LedgerItem", "caption"),
            ("DeviceRevision", "serial_number"),
        ] {
            let records = records(name, label);
            let endpoint = compile_operation_endpoint(&create(name, label), &records).unwrap();
            assert_eq!(endpoint["execution"]["entity"], name);
            assert_eq!(
                endpoint["execution"]["return"][label],
                format!("$steps.persisted.record.data.{label}")
            );
            assert_eq!(
                endpoint["execution"]["steps"][1]["input"]["enabled"],
                json!({"literal":true})
            );
            assert_eq!(
                endpoint["execution"]["steps"][1]["input"]["id"],
                "$generated.uuid"
            );
            assert_eq!(
                endpoint["execution"]["result_schema"]["properties"]["parent_id"]["type"],
                json!(["string", "null"])
            );
            let restored: Value = serde_json::from_str(&endpoint.to_string()).unwrap();
            assert_eq!(
                compile_operation_endpoint(&restored, &records).unwrap(),
                endpoint
            );
        }
    }

    #[test]
    fn existing_output_contracts_cannot_be_silently_reduced_or_retyped() {
        let records = records("Entry", "caption");
        for declared in [
            json!([{"name":"invented","type":"string"}]),
            json!([{"name":"id","type":"integer"}]),
        ] {
            let mut endpoint = create("Entry", "caption");
            endpoint["outputs"] = declared;
            assert!(
                compile_operation_endpoint(&endpoint, &records)
                    .unwrap_err()
                    .contains("declared schema disagrees")
            );
        }
    }

    #[test]
    fn rejects_unknown_sources_inputs_and_types_instead_of_guessing() {
        let records = records("Entry", "caption");
        for (key, value) in [
            ("record", json!("Missing")),
            ("select", json!(["missing"])),
            (
                "values",
                json!({"caption":"$input.unknown","created_at":"$now"}),
            ),
            ("values", json!({"enabled":"true","created_at":"$now"})),
        ] {
            let mut endpoint = create("Entry", "caption");
            endpoint["operation"][key] = value;
            assert!(compile_operation_endpoint(&endpoint, &records).is_err());
        }
    }

    #[test]
    fn queries_derive_one_typed_page_and_reads_cannot_mutate() {
        let records = records("Entry", "caption");
        let mut endpoint = json!({"id":"browse","operation":{"kind":"query","record":"Entry","collection":"entries","select":["id","caption"],"inputs":[{"name":"limit","type":"integer"},{"name":"offset","type":"integer"}]}});
        let compiled = compile_operation_endpoint(&endpoint, &records).unwrap();
        assert_eq!(
            compiled["execution"]["return"]["total"],
            "$steps.page.total"
        );
        assert_eq!(
            compiled["execution"]["steps"][1]["select"],
            json!(["id", "caption"])
        );
        assert_eq!(
            compiled["execution"]["result_schema"]["properties"]["items"]["items"]["properties"]["caption"]
                ["type"],
            "string"
        );
        assert_eq!(compiled["side_effects"], json!([]));
        endpoint["operation"]["values"] = json!({"enabled":false});
        assert!(
            compile_operation_endpoint(&endpoint, &records)
                .unwrap_err()
                .contains("read-only")
        );
    }

    #[test]
    fn updates_require_unique_required_keys_and_return_actual_updated_fields() {
        let records = records("Entry", "caption");
        let mut endpoint = json!({"id":"amend","operation":{"kind":"update","record":"Entry","collection":"entries","inputs":[{"name":"id","type":"uuid","required":true},{"name":"caption","type":"string","required":true}],"where":{"id":"$input.id"},"values":{"caption":"$input.caption"}}});
        let compiled = compile_operation_endpoint(&endpoint, &records).unwrap();
        assert_eq!(compiled["execution"]["steps"][1]["required"], true);
        assert_eq!(
            compiled["execution"]["return"]["caption"],
            "$steps.persisted.records.0.data.caption"
        );
        endpoint["operation"]["inputs"][0]["required"] = json!(false);
        assert!(compile_operation_endpoint(&endpoint, &records).is_err());
    }
}

#[cfg(test)]
mod optional_filter_tests {
    use super::*;
    #[test]
    fn optional_query_predicates_do_not_inherit_mutation_requiredness() {
        let records = json!([{"name":"product","fields":[{"name":"id","type":"uuid","required":true,"rules":{"unique":true}},{"name":"code","type":"string","required":true}]}]);
        let proposal = json!({"id":"search_products","operation":{"kind":"query","record":"product","collection":"products",
            "inputs":[{"name":"code","type":"string","required":false},{"name":"limit","type":"integer","required":true},{"name":"offset","type":"integer","required":true}],"where":{"code":"$input.code"}}});
        let result = compile_operation_endpoint(&proposal, &records).unwrap();
        assert_eq!(
            result["inputs"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["name"] == "code")
                .unwrap()["required"],
            false
        );
        assert_eq!(
            result["execution"]["return"]["total"],
            "$steps.page.value.total"
        );
        assert_eq!(result["execution"]["steps"][1]["where"], json!({}));
        assert_eq!(
            result["execution"]["input_schema"]["properties"]["limit"]["minimum"],
            0
        );
        assert_eq!(records[0]["fields"][1]["required"], true);
        let mut write = proposal.clone();
        write["operation"]["kind"] = json!("create");
        write["operation"]["where"] = json!({});
        write["operation"]["values"] = json!({"id":"$generated.uuid","code":"$input.code"});
        assert!(
            compile_operation_endpoint(&write, &records)
                .unwrap_err()
                .contains("required record field cannot depend on an optional input")
        );
    }
}
