# Generic endpoint operation compiler

The endpoint authoring path now compiles typed operation contracts into native execution steps, input/output schemas and persisted-result mappings together. Production compilation uses explicit record, collection and field identifiers; it contains no CPQ endpoint handlers or action-name inference.

## Behavior

Supported contracts are create, get, query, update and transition, with explicit field aliases and related collection projections. Compilation checks field types, required values, defaults, nullability, unique lookups and declared output compatibility. Results come from native persisted records or queries. Optional defaults preserve explicit false and empty strings. Queries compute scoped totals before pagination and project selected fields from that same query.

The authoring gate rejects incomplete or unsupported execution rather than accepting empty endpoints. Repair retains validated endpoints and the reviewed logical design; errors preserve the session and design instead of requesting unrelated business clarification. The structured response schema can express record rules, permissions and metric filters.

Runtime changes enforce cardinality before updates, record CRUD authorization for commands, schema validation on returned values, canonical UUIDs, RFC3339 timestamps and paginated/projected query results. YAML serialization preserves numeric-looking strings such as product version "1". Typed plans include a version guard so older runtimes reject them before execution. Literal/default expression semantics are enabled only by that guard, preserving legacy programs.

## Verification and evidence

The supplied draft remains unchanged: 14 records, 128 fields and 36 actions. A recorded structured model response supplies declarative contracts for its six catalogue endpoints. The full answers generation/repair path, validator, YAML serializer, IR compiler, gateway generator and native SoRx runtime execute those contracts. A separate real authoring-engine regression runs the six catalogue contracts through bounded batches using explicit reviewed event/projection bindings and a six-action scope, retaining all 14 records. It does not claim the other 30 business actions were implemented. Two supplementary contracts test update_product_family and publish_product_version, which are absent from the supplied draft.

Runtime assertions cover all eight catalogue operations: create_product_family, get_product_family, list_product_families, update_product_family, create_product_definition, get_product, search_products and publish_product_version. They verify returned identities, actual persisted updates, null parent fields, string versions, active related variants, selected fields, scoped pagination, empty results and missing-record errors. Separate renamed record/field catalogs exercise the same compiler, including output aliases, without endpoint-name conventions. Runtime policy tests also verify denied CRUD access and ambiguous updates leave records unchanged.

The captured answers, YAML and gateway in the adjacent evidence directory contain the original six compiled endpoints. runtime-results.json captures the eight-operation runtime scenario. Source fixtures live in tests/fixtures/cpq_logical_design.json, cpq_catalogue_contract_response.json and cpq_supplemental_operation_contracts.json. The cross-repository runtime harness is tests/runtime-return-mappings.

Verification passed: 25 Designer extension tests, 176 authoring library tests, 87 pack tests, 252 core runtime tests, and both cross-repository harness targets (16 and 17 tests, including shared boundary regressions). Strict all-target/all-feature workspace Clippy, formatting and patch whitespace checks passed. The release WASM built for wasm32-wasip2 and passed wasm-tools validation. Cross-repository runtime tests are also enforced by a pinned CI job.

## Scope and deployment

These are source-level integration tests using a scripted structured model response and the real compiler/runtime. No live model replay was performed because this environment has no configured model provider/key. This verifies compilation and execution, not live model reliability.

This implements generic record operations, not arbitrary pricing algorithms or atomic capacity reservations. Unsupported native operations are rejected with diagnostics. Physical record fields remain limited to types supported by the existing SoRLa parser; related arrays are output projections.

The Designer's existing bundled package has not been replaced or deployed. Package the updated authoring extension and runtime together before expecting these behaviors in the running Designer. Earlier investigation reports document the pre-fix failures and are retained as historical evidence.
