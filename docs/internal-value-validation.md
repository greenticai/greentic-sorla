# Internal constraint validation

Endpoint generation supports the native SoRx `validate_value` operation. Fixed
record constraints should remain record field rules. Validation of a separately
supplied typed value can instead use a literal or record-driven JSON Schema in
an explicit endpoint execution plan, without an external component binding.

```json
{
  "kind": "record_query",
  "steps": [{
    "op": "validate_value", "as": "checked",
    "schema": {"type": "number", "minimum": 0, "multipleOf": 0.5},
    "value": "$input.value"
  }],
  "return": {"valid": "$steps.checked.valid", "errors": "$steps.checked.errors"}
}
```

Transport this plan through `execution_json`; normalization restores the native
`execution` object. Declare `valid` as boolean and `errors` as array, with examples
matching the actual typed interface. Standard record operations continue to use
`operation_json`, which compiles outputs and persisted return mappings together.
Incomplete exported endpoint contracts remain rejected.

For definition-driven validation, read the definition and allowed values through
authorized native steps and explicitly map their real field identities to JSON
Schema. A schema stored as JSON text may be referenced directly. Use `type`,
`enum`, `minimum`, `maximum`, `multipleOf`, `pattern`, and array constraints as
appropriate. Never omit constraints, replace evaluation with a lookup, or return
constant success. Unknown definition fields still require a design decision.

The runtime must include `validate_value` before this extension is deployed.
External evaluators remain necessary for behavior beyond JSON Schema, such as
arbitrary pricing algorithms. The user's unavailable CPQ Sorla has not been
replayed; regression coverage uses generic record names and explicit schemas.
