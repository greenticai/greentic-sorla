> Historical pre-fix evidence. See [generic compiler verification](2026-12-03-generic-operation-compiler.md) for the subsequent implementation and tests.

# Endpoint return mapping investigation, 2026-12-03

Status: partial implementation, not completion of the CPQ reproduction request.

## Source-confirmed failure mechanism

The committed `prompt/engine.rs::answers_response_schema_json` did not expose an
endpoint execution plan in the structured LLM response. Endpoint output declarations
could be generated independently, but native executable `steps` and `return` could
not be represented in that response schema. Strict schema conversion closes object
properties. Descriptions of an action cannot supply executable result mappings.

Uncommitted changes already present when this investigation began added
`execution_json` transport, native payload decoding, examples, and parser checks.
These changes are preserved. The transport initially still permitted a null plan;
adding transport alone does not ensure a command or its mappings exist. Generation
now requests a non-null execution plan in the structured schema.

The downstream `greentic-sorla-pack::sorx_runtime_command_spec` first accepts an
explicit execution plan, then tries specialized handlers (waiting lists, referral
codes, etc.). It has no general create/get/update contract derivation. An ordinary
endpoint falling through those handlers has no command return map.
`agent_endpoint_contract_warnings` correctly reports this as an output contract
failure. This is not evidence that return maps were removed during serialization
or that the validator should be weakened.

The precise first failing stage of the user's deployed CPQ session is still
unverified: the request includes endpoint names and error messages, but no logical
design, session snapshot, intermediate answers, compiled pack, or LLM response.
No CPQ replay is claimed. The bundled Designer pack has not been rebuilt or deployed.

## Changes in this investigation

* `prompt/endpoint_contract.rs::repair_direct_returns`: repair absent direct-field
  returns only when exactly one unconditional native create, query or required lookup
  explicitly names its source record. Check exact field identities and assignable
  scalar types. Standard query items/limit/offset/total mappings use one typed native result. For create, require the field to be written by the input template
  (except native `id`). Use persisted result paths, never input echoes. Preserve
  explicit mappings. Do not guess update cardinality, lifecycle transitions,
  derived values, related records, or ambiguous source records.
* `validate_execution_returns` and `validate_direct_return_types`: reject missing
  or null output mappings, invalid direct record fields, scalar type mismatches,
  and unknown/duplicate top-level result aliases. This is bounded validation of
  supported direct paths, not a complete native expression type checker.
* Reject mutating or unknown steps, including nested foreach bodies, in an
  execution plan classified as `record_query`.
* `design_preservation_errors`, called before accepting initial and repair LLM
  results: reject removal of reviewed record/field identities and named actions,
  events, projections, metrics, policies and approvals. Candidates are not saved
  here. This guard compares the reviewed draft, not a complete incremental
  snapshot of constraints, indexes, relationships and existing execution plans.
* Pack warnings now identify backing action/classification, declared schema,
  present and missing mappings, validation stage and acceptance status. Explicit
  null mappings no longer satisfy key-presence validation.
* Native SoRx query steps now accept optional limit/offset expressions and return
  data `items`, `limit`, `offset` and a pre-pagination `total` from one provider
  query. Existing native `records` envelopes remain available. Negative or
  non-integer pagination values return `invalid_command_pagination`.
* SoRx `runtime.rs::generated_uuid`: native UUID generation used literal `4` and
  `8` followed by two full bytes, producing 38-character identifiers with middle
  groups of length 5. Encode version/variant bits inside the bytes instead.

No CPQ names or business rules are used in the implementation.

## Representative native artifact

Before repair, an explicitly bound source could have outputs but no `return`:

```json
{
  "outputs": [{"name":"id","type":"uuid"}, {"name":"name","type":"string"}],
  "execution": {"kind":"record_mutation","steps":[{
    "op":"create","as":"persisted","entity":"Record","collection":"records",
    "input":{"id":"$generated.uuid","name":"$input.name"}
  }]}
}
```

After repair, that same execution includes:

```json
{"return":{"id":"$steps.persisted.record.data.id","name":"$steps.persisted.record.data.name"}}
```

A required `find_one` source instead uses `$steps.persisted.data.name`. Explicit
updates use `$steps.updated.records.0.data.name`; standard paginated queries use
`$steps.listed.items`, `$steps.listed.limit`, `$steps.listed.offset`, and
`$steps.listed.total`. Native envelope collections and compatible counts remain
available as `$steps.listed.records` and `$steps.listed.count`. These paths were exercised through
SoRx, not invented as new syntax. Update mappings are not inferred automatically.

## Reproducible regression checks

From the SoRLa repository:

```sh
cargo test -p greentic-sorla-lib -p greentic-sorla-pack --lib
cargo test --offline --manifest-path tests/runtime-return-mappings/Cargo.toml -- --nocapture
```

Captured intermediate normalized artifacts and native operation responses are in
[`2026-12-03-endpoint-return-mappings-runtime.json`](2026-12-03-endpoint-return-mappings-runtime.json).
The harness includes boundary regressions plus the six-operation runtime scenario;
see the final verification counts below.

The second command is an isolated compatibility harness requiring sibling
`../greentic-sorx`. It imports the production boundary normalizer and executes the
resulting native plans through `EndpointRouter`, `SorxRuntime`, and the memory
provider. It does not invoke a live LLM or the complete answers compiler.

The generic record has UUID id/organisation fields, code/name, active default,
optional parent, generated creation time and lifecycle status. The six-operation
scenario exercises repaired create/get mappings and explicit update/list/search/
publish mappings. Assertions cover persisted identity and defaults, timestamp
retrieval, optional nulls, authoritative update/lifecycle results, filtered counts,
empty collections, missing-record errors and version 3 after create/update/publish.
The library tests cover JSON transport/round trips, idempotent normalization,
unchanged records, conservative repair refusals, invalid fields/types/bindings,
query side effects and reviewed-design deletion rejection.

## Remaining work and unsupported scope

The complete requested fix remains open. In particular:

* There is still no shared authoritative typed operation contract covering every
  schema, permission, error, expression, nullability and cardinality rule.
* Native pagination currently materializes the complete filtered provider result
  before slicing. Provider-side paging and separately demonstrated row-level
  authorization parity remain open. Both items and total use the same query.
* Nested related collections, aggregate/derived expression types and projection
  validity are not fully checked by the new direct-field validator.
* `$now` is the existing runtime's epoch-seconds string. RFC3339 datetime behavior
  is not implemented or claimed.
* Mutation composition, transactional read-after-write semantics, missing-update
  result errors and runtime output-schema enforcement require further work.
* No incremental endpoint batch implementation was identified in the inspected
  prompt engine. Complete snapshot-preserving batch reconciliation, including all
  relationships/indexes/policies/validated endpoints, is not demonstrated by the
  draft identity guard.
* Obtain the real CPQ design/session/intermediate artifacts and deployed pack
  provenance; replay all eight named endpoints through generation and runtime.

Impacted repositories: `greentic-sorla` (boundary repair, validation, tests/docs)
and `greentic-sorx` (UUID generation and native query pagination). `greentic-designer` was inspected and its
existing unrelated UI changes were preserved.

## Final verification for this change

* SoRLa library: 154 passed; pack: 82 passed, with default features enabled.
* Cross-repository native harness: 13 passed, including the six-operation scenario.
* SoRx core: 169 passed across unit, command, MCP, policy, provider and runtime suites.
* Native pagination scenario: two created records; second page contains one item
  with total 2; search for the matching name returns total 1; pages past the end
  return an empty array with total 2; invalid pagination values return errors.
* The target record remains version 3 after subsequent reads, lists and searches.

The earlier no-default-features library run failed ZIP-dependent tests because
that invocation disables their required pack capability. The complete default-
feature rerun above passed. The first default-feature run also exposed a repair
fixture that deleted reviewed events/projections; the fixture now repairs their
references while retaining their identities. The preservation guard remains enabled.
