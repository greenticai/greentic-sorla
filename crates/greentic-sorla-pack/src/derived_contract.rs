//! Static contract for SorX's pure derived commands. Kept identical in SoRLa pack.
use serde_json::Value;
use std::collections::BTreeMap;

#[path = "derived_functions.rs"]
mod functions;
pub use functions::FUNCTIONS;

#[derive(Clone, Debug, PartialEq)]
enum Type {
    Any,
    Null,
    Boolean,
    Integer,
    Number,
    String,
    Array(Box<Type>),
    Object(BTreeMap<String, Type>),
}
fn declared(value: &Value) -> Type {
    match value
        .get("type")
        .or_else(|| value.get("type_name"))
        .and_then(Value::as_str)
        .unwrap_or("")
    {
        "integer" => Type::Integer,
        "number" | "decimal" | "float" => Type::Number,
        "bool" | "boolean" => Type::Boolean,
        "array" => Type::Array(Box::new(Type::Any)),
        "json" | "object" => Type::Any,
        _ => Type::String,
    }
}
fn compatible(expected: &Type, actual: &Type) -> bool {
    expected == actual
        || matches!(
            (expected, actual),
            (Type::Any, _) | (_, Type::Any) | (Type::Number, Type::Integer)
        )
        || matches!((expected, actual), (Type::Array(_), Type::Array(_)))
}
fn unify(a: Type, b: Type) -> Type {
    if a == b {
        a
    } else if a == Type::Null {
        b
    } else if b == Type::Null {
        a
    } else if matches!(
        (&a, &b),
        (Type::Integer, Type::Number) | (Type::Number, Type::Integer)
    ) {
        Type::Number
    } else {
        Type::Any
    }
}
fn object(fields: impl IntoIterator<Item = (impl Into<String>, Type)>) -> Type {
    Type::Object(fields.into_iter().map(|(k, v)| (k.into(), v)).collect())
}
fn field(value: &Type, path: &str) -> Result<Type, String> {
    if path.is_empty() {
        return Ok(value.clone());
    }
    let mut current = value.clone();
    for part in path.split('.') {
        current = match current {
            Type::Any => Type::Any,
            Type::Object(fields) => fields
                .get(part)
                .cloned()
                .ok_or_else(|| format!("Unknown result field `{part}`"))?,
            Type::Array(item) if part.parse::<usize>().is_ok() => *item,
            _ => {
                return Err(format!(
                    "Result path `{path}` is not valid for its source type"
                ));
            }
        };
    }
    Ok(current)
}
fn array_item(value: &Type) -> Result<Type, String> {
    match value {
        Type::Array(item) => Ok(*item.clone()),
        Type::Any => Ok(Type::Any),
        _ => Err("Expected an array expression".into()),
    }
}
fn record(records: &Value, name: &str) -> Result<Type, String> {
    let record = records
        .as_array()
        .into_iter()
        .flatten()
        .find(|r| r["name"] == name)
        .ok_or_else(|| format!("Unknown execution record `{name}`"))?;
    Ok(object(
        record["fields"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|f| Some((f["name"].as_str()?.to_owned(), declared(f)))),
    ))
}
fn charge_shape(value: &Type, work: &mut usize, depth: usize) -> Result<(), String> {
    *work += 1;
    if *work > 10_000 || depth > 64 {
        return Err("Derived result schema exceeds validation limits".into());
    }
    match value {
        Type::Array(item) => charge_shape(item, work, depth + 1)?,
        Type::Object(fields) => {
            for value in fields.values() {
                charge_shape(value, work, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}
fn stored_record(data: Type) -> Type {
    object([
        ("id", Type::String),
        ("version", Type::Integer),
        ("data", data),
    ])
}
fn type_name(ty: &Type) -> &'static str {
    match ty {
        Type::Any => "unknown",
        Type::Null => "null",
        Type::Boolean => "boolean",
        Type::Integer => "integer",
        Type::Number => "number",
        Type::String => "string",
        Type::Array(_) => "array",
        Type::Object(_) => "object",
    }
}
struct Context<'a> {
    records: &'a Value,
    entity: Option<String>,
    inputs: Type,
    steps: BTreeMap<String, Type>,
    work: usize,
    graph: bool,
    mutation: bool,
}
#[path = "derived_expression.rs"]
mod expression;

impl Context<'_> {
    fn steps(&mut self, steps: &Value, item: Option<&Type>) -> Result<(), String> {
        let steps = steps.as_array().ok_or("Execution steps must be an array")?;
        if steps.is_empty() || steps.len() > 256 {
            return Err("Execution requires 1..256 steps".into());
        }
        for step in steps {
            let op = step["op"].as_str().ok_or("Execution step needs an op")?;
            if op == "require_operation_contract" {
                if step["version"] != 1 {
                    return Err("Unsupported native contract version".into());
                }
                continue;
            }
            if matches!(
                op,
                "create" | "update_where" | "increment_where" | "delete_where" | "emit_event"
            ) {
                self.mutation = true;
            }
            let ty = match op {
                "validate_value" => {
                    for key in ["schema", "value"] {
                        self.expr(
                            step.get(key)
                                .ok_or("validate_value requires schema and value")?,
                            item,
                            None,
                            0,
                        )?;
                    }
                    object([
                        ("valid", Type::Boolean),
                        ("errors", Type::Array(Box::new(Type::Any))),
                        ("truncated", Type::Boolean),
                    ])
                }
                "calculate" => {
                    let value = step
                        .get("value")
                        .ok_or("calculate requires a value expression")?;
                    object([("value", self.expr(value, item, None, 0)?)])
                }
                "traverse_graph" => self.traversal(step, item)?,
                "query" | "find_one" | "query_one" | "create" | "update_where"
                | "increment_where" | "delete_where" => {
                    let entity = step["entity"]
                        .as_str()
                        .or(self.entity.as_deref())
                        .ok_or("Native data steps require an entity or a command entity default")?
                        .to_owned();
                    let data = if entity.starts_with('$') {
                        let ty = self.expr(&Value::String(entity), item, None, 0)?;
                        if !matches!(ty, Type::String | Type::Any) {
                            return Err("Dynamic record selectors must resolve to strings".into());
                        }
                        // The runtime authorizes and validates each selected record.
                        Type::Any
                    } else {
                        record(self.records, &entity)?
                    };
                    if step["collection"]
                        .as_str()
                        .is_some_and(|s| s.starts_with('$'))
                    {
                        let ty = self.expr(&step["collection"], item, None, 0)?;
                        if !matches!(ty, Type::String | Type::Any) {
                            return Err(
                                "Dynamic collection selectors must resolve to strings".into()
                            );
                        }
                    }
                    for key in ["where", "input", "set", "increments"] {
                        if let Some(value) = step.get(key) {
                            self.expr(value, item, None, 0)?;
                        }
                    }
                    if op == "query" {
                        let mut projected = BTreeMap::new();
                        if let Some(project) = step["project"].as_object() {
                            for (name, path) in project {
                                projected.insert(
                                    name.clone(),
                                    field(
                                        &data,
                                        path.as_str().ok_or("Projection paths must be strings")?,
                                    )?,
                                );
                            }
                        } else if let Some(select) =
                            step["select"].as_array().filter(|v| !v.is_empty())
                        {
                            for name in select {
                                let name = name.as_str().ok_or("Selection needs field names")?;
                                projected.insert(name.to_owned(), field(&data, name)?);
                            }
                        }
                        let projected = if projected.is_empty() {
                            data.clone()
                        } else {
                            Type::Object(projected)
                        };
                        let mut result = BTreeMap::new();
                        for key in ["count", "total", "limit", "offset"] {
                            result.insert(key.into(), Type::Integer);
                        }
                        result.insert("items".into(), Type::Array(Box::new(projected)));
                        result.insert("records".into(), Type::Array(Box::new(stored_record(data))));
                        Type::Object(result)
                    } else if matches!(op, "find_one" | "query_one") {
                        stored_record(data)
                    } else if op == "create" {
                        object([("record", stored_record(data)), ("id", Type::String)])
                    } else {
                        object([
                            ("records", Type::Array(Box::new(stored_record(data)))),
                            ("updated_count", Type::Integer),
                            ("updated", Type::Integer),
                            ("deleted_count", Type::Integer),
                            ("deleted", Type::Integer),
                            ("affected_ids", Type::Array(Box::new(Type::String))),
                        ])
                    }
                }
                "foreach" => {
                    let element = array_item(&self.expr(&step["items"], item, None, 0)?)?;
                    if !step["do"].is_array() {
                        return Err("foreach requires nested native steps in its `do` array".into());
                    }
                    let saved = self.steps.clone();
                    self.steps(&step["do"], Some(&element))?;
                    self.steps = saved;
                    object([
                        ("count", Type::Integer),
                        ("created_count", Type::Integer),
                        ("updated_count", Type::Integer),
                        ("deleted_count", Type::Integer),
                        ("records", Type::Array(Box::new(Type::Any))),
                        ("items", Type::Array(Box::new(Type::Any))),
                    ])
                }
                "emit_event" => {
                    if !step["event"].is_string() {
                        return Err("emit_event requires an event name".into());
                    }
                    self.expr(&step["payload"], item, None, 0)?;
                    Type::Any
                }
                _ => return Err(format!("Unsupported native step `{op}`")),
            };
            charge_shape(&ty, &mut self.work, 0)?;
            if let Some(condition) = step.get("when") {
                self.expr(condition, item, None, 0)?;
            }
            if !step["as"].is_null() {
                let alias = step["as"]
                    .as_str()
                    .filter(|a| !a.is_empty() && !a.contains('.'))
                    .ok_or("Step aliases must be nonempty names without dots")?;
                if self.steps.insert(alias.to_owned(), ty).is_some() {
                    return Err(format!("Duplicate step alias `{alias}`"));
                }
            }
        }
        Ok(())
    }
    fn traversal(&mut self, step: &Value, item: Option<&Type>) -> Result<Type, String> {
        self.graph = true;
        let edges = array_item(&self.expr(&step["edges"], item, None, 0)?)?;
        let from = field(
            &edges,
            step["from_field"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or("Graph source field is required")?,
        )?;
        let to = field(
            &edges,
            step["to_field"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or("Graph target field is required")?,
        )?;
        if !matches!(from, Type::String | Type::Integer | Type::Any)
            || !matches!(to, Type::String | Type::Integer | Type::Any)
        {
            return Err("Graph identities must be strings or integers".into());
        }
        let start = self.expr(&step["start"], item, None, 0)?;
        if !compatible(&from, &to) || !compatible(&from, &start) {
            return Err("Graph edge and start identities have incompatible types".into());
        }
        if let Some(target) = step.get("target").filter(|v| !v.is_null()) {
            let target = self.expr(target, item, None, 0)?;
            if !compatible(&from, &target) {
                return Err("Graph target identity has an incompatible type".into());
            }
        }
        if let Some(direction) = step.get("direction")
            && !matches!(direction.as_str(), Some("outgoing" | "incoming" | "both"))
        {
            return Err("Unsupported graph direction".into());
        }
        for (key, max) in [
            ("max_depth", 64),
            ("max_nodes", 10_000),
            ("max_edges", 100_000),
            ("max_paths", 1000),
        ] {
            if let Some(value) = step.get(key)
                && !value.as_u64().is_some_and(|v| v > 0 && v <= max)
            {
                return Err(format!("Graph {key} must be within 1..{max}"));
            }
        }
        if let Some(id) = step["id_field"].as_str() {
            field(&edges, id)?;
        }
        if let Some(weight) = step["weight_field"].as_str()
            && !matches!(
                field(&edges, weight)?,
                Type::Integer | Type::Number | Type::Any
            )
        {
            return Err("Graph weights must be numeric".into());
        }
        let nodes = Type::Array(Box::new(from));
        let edge_list = Type::Array(Box::new(edges));
        let path = object([
            ("nodes", nodes.clone()),
            ("edges", edge_list.clone()),
            ("edge_ids", Type::Array(Box::new(Type::Any))),
            ("hops", Type::Integer),
            ("cost", Type::Number),
        ]);
        Ok(object([
            ("nodes", nodes),
            ("edges", edge_list),
            ("paths", Type::Array(Box::new(path))),
            ("node_count", Type::Integer),
            ("edge_count", Type::Integer),
            ("path_count", Type::Integer),
            ("truncated", Type::Boolean),
        ]))
    }
}
fn literal_type(value: &Value) -> Result<Type, String> {
    Ok(match value {
        Value::Null => Type::Null,
        Value::Bool(_) => Type::Boolean,
        Value::Number(n) => {
            if n.is_i64() || n.is_u64() {
                Type::Integer
            } else {
                Type::Number
            }
        }
        Value::String(_) => Type::String,
        Value::Array(_) => Type::Array(Box::new(Type::Any)),
        Value::Object(_) => Type::Any,
    })
}

pub fn uses_derived(steps: &Value) -> bool {
    steps.as_array().into_iter().flatten().any(|s| {
        matches!(s["op"].as_str(), Some("calculate" | "traverse_graph")) || uses_derived(&s["do"])
    })
}
fn execution_context<'a>(endpoint: &Value, records: &'a Value) -> Result<Context<'a>, String> {
    let inputs = object(
        endpoint["inputs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|i| Some((i["name"].as_str()?.to_owned(), declared(i)))),
    );
    let mut context = Context {
        records,
        entity: endpoint["execution"]["entity"].as_str().map(str::to_owned),
        inputs,
        steps: BTreeMap::new(),
        work: 0,
        graph: false,
        mutation: false,
    };
    context.steps(&endpoint["execution"]["steps"], None)?;
    Ok(context)
}

/// Infer wire result shapes from native steps and record schemas, independently
/// of the output descriptors proposed by the authoring model. Unknown, nullable
/// only, dynamic and literal/input-echo results are not type-repair evidence.
pub fn inferred_output_types(
    endpoint: &Value,
    records: &Value,
) -> Result<BTreeMap<String, String>, String> {
    if endpoint["execution"]
        .get("record_selector")
        .is_some_and(|value| !value.is_null())
    {
        return Err("Output type inference requires statically bound records".into());
    }
    let mut context = execution_context(endpoint, records)?;
    let returns = endpoint["execution"]["return"]
        .as_object()
        .ok_or("Execution requires explicit return mappings")?;
    let mut result = BTreeMap::new();
    for (name, expression) in returns {
        if !expression
            .as_str()
            .is_some_and(|s| s.starts_with("$steps."))
        {
            continue;
        }
        let actual = context.expr(expression, None, None, 0)?;
        if !matches!(actual, Type::Any | Type::Null) {
            result.insert(name.clone(), type_name(&actual).to_owned());
        }
    }
    Ok(result)
}

pub fn validate(endpoint: &Value, records: &Value) -> Result<(), String> {
    if uses_derived(&endpoint["execution"]["steps"])
        && endpoint["execution"]
            .get("record_selector")
            .is_some_and(|value| !value.is_null())
    {
        return Err("Derived plans require statically bound records".into());
    }
    if endpoint["execution"]["kind"].as_str().is_none() {
        return Err("Execution plans require a side-effect classification kind".into());
    }
    let mut context = execution_context(endpoint, records)?;
    let mut problems = Vec::new();
    if endpoint["execution"]["kind"] == "record_query" && context.mutation {
        problems.push("Read-only execution plans cannot contain mutation steps".to_owned());
    }
    let returns = endpoint["execution"]["return"]
        .as_object()
        .ok_or("Execution requires explicit return mappings")?;
    for output in endpoint["outputs"].as_array().into_iter().flatten() {
        let name = output["name"].as_str().ok_or("Output name is required")?;
        let Some(expression) = returns
            .get(name)
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("$steps.") || s.starts_with("$input."))
        else {
            problems.push(format!("Output `{name}` must reference a real step result"));
            continue;
        };
        let actual = match context.expr(&Value::String(expression.to_owned()), None, None, 0) {
            Ok(actual) => actual,
            Err(error) => {
                problems.push(format!("Output `{name}`: {error}"));
                continue;
            }
        };
        let expected = declared(output);
        if !compatible(&expected, &actual) {
            problems.push(format!(
                "Output `{name}` declares {} but its executable result is {}",
                type_name(&expected),
                type_name(&actual)
            ));
        }
    }
    if context.graph
        && (!returns.contains_key("truncated")
            || !endpoint["outputs"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|o| o["name"] == "truncated" && declared(o) == Type::Boolean))
    {
        problems.push("Graph contracts must expose a boolean truncated output so bounded results cannot be mistaken for exhaustive results".into());
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("; "))
    }
}

#[cfg(test)]
#[path = "derived_contract_tests.rs"]
mod tests;
