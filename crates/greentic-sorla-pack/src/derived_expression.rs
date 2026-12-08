//! Type inference for the bounded SorX calculation language.
use super::*;
impl Context<'_> {
    pub(super) fn expr(
        &mut self,
        value: &Value,
        item: Option<&Type>,
        parent: Option<&Type>,
        depth: usize,
    ) -> Result<Type, String> {
        self.work += 1;
        if self.work > 10_000 || depth > 64 {
            return Err("Derived expression exceeds validation limits".into());
        }
        match value {
            Value::Null => Ok(Type::Null),
            Value::Bool(_) => Ok(Type::Boolean),
            Value::Number(n) => Ok(if n.is_i64() || n.is_u64() {
                Type::Integer
            } else {
                Type::Number
            }),
            Value::String(s) if s == "$input" => Ok(self.inputs.clone()),
            Value::String(s) if s.starts_with("$input.") => field(&self.inputs, &s[7..]),
            Value::String(s) if s.starts_with("$steps.") => {
                let (alias, path) = s[7..].split_once('.').unwrap_or((&s[7..], ""));
                field(
                    self.steps
                        .get(alias)
                        .ok_or_else(|| format!("Unknown or forward step reference `{alias}`"))?,
                    path,
                )
            }
            Value::String(s) if s == "$item" => item
                .cloned()
                .ok_or_else(|| "$item is outside a collection scope".into()),
            Value::String(s) if s.starts_with("$item.") => {
                field(item.ok_or("$item is outside a collection scope")?, &s[6..])
            }
            Value::String(s) if s == "$parent" => parent
                .cloned()
                .ok_or_else(|| "$parent requires a nested collection scope".into()),
            Value::String(s) if s.starts_with("$parent.") => field(
                parent.ok_or("$parent requires a nested collection scope")?,
                &s[8..],
            ),
            Value::String(s) if s == "$index" => Ok(Type::Integer),
            Value::String(s) if s == "$now" || s == "$generated.uuid" => Ok(Type::String),
            Value::String(s) if s.starts_with('$') => {
                Err(format!("Unsupported derived reference `{s}`"))
            }
            Value::String(_) => Ok(Type::String),
            Value::Array(values) => {
                let mut ty = Type::Null;
                for v in values {
                    ty = unify(ty, self.expr(v, item, parent, depth + 1)?);
                }
                Ok(Type::Array(Box::new(if ty == Type::Null {
                    Type::Any
                } else {
                    ty
                })))
            }
            Value::Object(o) if o.len() == 1 && o.contains_key("$literal") => {
                literal_type(&o["$literal"])
            }
            Value::Object(o) if o.contains_key("$calc") => {
                if o.keys().any(|k| k != "$calc" && k != "args") {
                    return Err("Calculation expressions accept only $calc and args".into());
                }
                let op = o["$calc"].as_str().ok_or("$calc must be a function name")?;
                let args = o
                    .get("args")
                    .and_then(Value::as_array)
                    .ok_or("Calculation args must be an array")?;
                self.function(op, args, item, parent, depth + 1)
            }
            Value::Object(o) => {
                let mut fields = BTreeMap::new();
                for (k, v) in o {
                    fields.insert(k.clone(), self.expr(v, item, parent, depth + 1)?);
                }
                Ok(Type::Object(fields))
            }
        }
    }
    fn function(
        &mut self,
        op: &str,
        args: &[Value],
        item: Option<&Type>,
        parent: Option<&Type>,
        depth: usize,
    ) -> Result<Type, String> {
        if !FUNCTIONS.contains(&op) {
            return Err(format!("Unsupported calculation function `{op}`"));
        }
        let arity = match op {
            "if" => 3..=3,
            "map" | "filter" | "pluck" | "add" | "subtract" | "multiply" | "divide" | "eq"
            | "ne" | "gt" | "gte" | "lt" | "lte" | "contains" | "difference"
            | "date_diff_seconds" => 2..=2,
            "join" => 2..=2,
            "get" | "sort" => 2..=3,
            "coalesce" | "and" | "or" | "concat" => 1..=100_000,
            "to_json" | "count" | "sum" | "avg" | "min" | "max" | "distinct" | "flatten"
            | "not" | "any" | "all" | "abs" | "floor" | "ceil" | "round" => 1..=1,
            _ => return Err(format!("Unsupported calculation function `{op}`")),
        };
        if !arity.contains(&args.len()) {
            return Err(format!("Invalid argument count for `{op}`"));
        }
        if matches!(op, "map" | "filter") {
            let values = self.expr(&args[0], item, parent, depth)?;
            let element = array_item(&values)?;
            let mapped = self.expr(&args[1], Some(&element), item, depth)?;
            if op == "filter" {
                if !compatible(&Type::Boolean, &mapped) {
                    return Err("filter requires a boolean predicate".into());
                }
                return Ok(values);
            }
            return Ok(Type::Array(Box::new(mapped)));
        }
        let values = args
            .iter()
            .map(|v| self.expr(v, item, parent, depth))
            .collect::<Result<Vec<_>, _>>()?;
        let a = &values[0];
        match op {
            "to_json" => Ok(Type::String),
            "join" => {
                if !compatible(&Type::String, &array_item(a)?)
                    || !compatible(&Type::String, &values[1])
                {
                    return Err("join requires strings and a string separator".into());
                }
                Ok(Type::String)
            }
            "if" => {
                if !compatible(&Type::Boolean, a) {
                    return Err("if requires a boolean condition".into());
                }
                Ok(unify(values[1].clone(), values[2].clone()))
            }
            "coalesce" => Ok(values.into_iter().fold(Type::Null, unify)),
            "get" | "pluck" => {
                let path = args[1]
                    .as_str()
                    .ok_or("get/pluck requires a literal field path")?;
                let ty = if op == "pluck" {
                    field(&array_item(a)?, path)?
                } else {
                    field(a, path).unwrap_or(Type::Null)
                };
                if op == "pluck" {
                    Ok(Type::Array(Box::new(ty)))
                } else {
                    Ok(unify(ty, values.get(2).cloned().unwrap_or(Type::Null)))
                }
            }
            "sum" | "avg" | "min" | "max" => {
                let element = array_item(a)?;
                if !matches!(element, Type::Integer | Type::Number | Type::Any) {
                    return Err(format!("{op} requires numeric values"));
                }
                Ok(if op == "avg" || element == Type::Any {
                    Type::Number
                } else {
                    element
                })
            }
            "add" | "subtract" | "multiply" | "divide" => {
                if values
                    .iter()
                    .any(|v| !matches!(v, Type::Integer | Type::Number | Type::Any))
                {
                    return Err("Arithmetic requires numeric expressions".into());
                }
                Ok(
                    if op != "divide" && values.iter().all(|v| *v == Type::Integer) {
                        Type::Integer
                    } else {
                        Type::Number
                    },
                )
            }
            "abs" => {
                if !matches!(a, Type::Integer | Type::Number | Type::Any) {
                    return Err("abs requires a number".into());
                }
                Ok(a.clone())
            }
            "floor" | "ceil" | "round" => {
                if !matches!(a, Type::Integer | Type::Number | Type::Any) {
                    return Err("Rounding requires a number".into());
                }
                Ok(Type::Integer)
            }
            "count" => {
                array_item(a)?;
                Ok(Type::Integer)
            }
            "date_diff_seconds" => {
                if values.iter().any(|v| !compatible(&Type::String, v)) {
                    return Err("date_diff_seconds requires timestamps".into());
                }
                Ok(Type::Integer)
            }
            "not" | "and" | "or" => {
                if values.iter().any(|v| !compatible(&Type::Boolean, v)) {
                    return Err("Boolean functions require booleans".into());
                }
                Ok(Type::Boolean)
            }
            "any" | "all" => {
                if !compatible(&Type::Boolean, &array_item(a)?) {
                    return Err("any/all requires booleans".into());
                }
                Ok(Type::Boolean)
            }
            "eq" | "ne" | "gt" | "gte" | "lt" | "lte" => Ok(Type::Boolean),
            "contains" => {
                array_item(a)?;
                Ok(Type::Boolean)
            }
            "distinct" | "difference" | "sort" => {
                array_item(a)?;
                if op == "difference" {
                    array_item(&values[1])?;
                }
                if op == "sort" {
                    field(
                        &array_item(a)?,
                        args[1].as_str().ok_or("sort requires a field path")?,
                    )?;
                }
                Ok(a.clone())
            }
            "flatten" => Ok(Type::Array(Box::new(array_item(&array_item(a)?)?))),
            "concat" => {
                let mut item = Type::Null;
                for value in values {
                    item = unify(item, array_item(&value)?);
                }
                Ok(Type::Array(Box::new(item)))
            }
            _ => Err("Unsupported calculation function".into()),
        }
    }
}
