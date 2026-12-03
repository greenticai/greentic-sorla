> Historical pre-fix evidence. See [generic compiler verification](../2026-12-03-generic-operation-compiler.md) for the subsequent implementation and tests.

# Supplied CPQ draft replay — 2026-12-03

**Result: FAIL. The previous partial fix does not make this design generate valid executable endpoint contracts.**

The exact supplied input is retained in [the fixture](../../../tests/fixtures/cpq_logical_design.json).
It is a logical draft containing 14 records, 128 fields, 36 actions and 13 projection
names/descriptions. It has no explicit endpoint schemas or execution plans. No
handwritten CPQ plans were substituted during testing.

## Actual pipeline result

The test exercises `answers_from_draft`, boundary normalization, `normalize_answers`,
package YAML compilation, gateway generation, strict generated-answer validation,
and `DefaultPromptAuthoringEngine::generate_answers` with the supplied draft. A
recording LLM capability verifies fallback behavior without manufacturing an LLM
response or using an external provider.

* All 14 records and 128 fields survive normalization and compilation.
* 36 endpoint descriptors are generated, with zero output fields and zero explicit
  backing commands across the entire gateway.
* All 13 projections bind to `organisation` and `product_published`, regardless of
  their intended catalogue, pricing, configuration, quote or order source.
* Strict generated-answer validation rejects all 36 endpoints for missing outputs
  and examples.
* `generate_staged_answers_from_draft` nevertheless accepts the result.
* The actual authoring engine also returns success, with **zero LLM calls**. Thus
  adding instructions or schemas to the LLM path cannot repair this particular
  execution path.

| Endpoint | Generated binding | Output fields | Explicit command |
|---|---|---|---|
| create_product_family | product_family | 0 | absent |
| create_product_definition | product_definition | 0 | absent |
| get_product_family | product_family | 0 | absent |
| list_product_families | configuration_schema | 0 | absent |
| get_product | configuration_schema | 0 | absent |
| search_products | product_definition | 0 | absent |

`update_product_family` and `publish_product_version` are not actions in this
supplied draft, so those two earlier write reproductions cannot be replayed from it.

## Confirmed remaining implementation gap

`prompt/engine.rs::answers_from_draft` builds generic actions from names alone,
creates no executable endpoint plans, and binds every projection to the first
inferred event/source. Business mapping descriptions are not compiled into native
execution. `generate_staged_answers_from_draft` calls the weaker
`validate_answers_document`; that validation does not promote missing-output and
missing-example parser warnings to failures. `generate_answers` returns this
accepted deterministic result before consulting the LLM.

The earlier mapping repair only repairs supported sources in an execution plan
that already exists. Here there is no execution plan to repair. Replacing empty
outputs with a hand-authored CPQ schema would hide this generator defect and was
not done.

## Runtime and regression status

No CPQ runtime success is claimed. Runtime acceptance is blocked by missing and
incorrect generated contracts. This is distinct from the earlier passing generic
native-runtime fixture, which supplies explicit execution steps.

The manually invoked acceptance test is deliberately ignored by the default suite
while this known compiler gap remains. Its explicit acceptance run fails:

```sh
CPQ_REPLAY_OUTPUT_DIR=/tmp/sorla-cpq-replay cargo test --offline \
  -p greentic-sorla-lib --lib \
  supplied_cpq_draft_generates_executable_endpoint_contracts \
  -- --ignored --nocapture
```

## Captured evidence

* [Machine-readable result](result.json), including target bindings, validation
  failure, actual-engine acceptance and LLM call count.
* [Generated gateway](agent-gateway.json).
* [Generated package](sorla.yaml).
* [Answers before normalization](answers-before-normalization.json).
* [Answers after normalization](answers-after-normalization.json).

This testing turn changes only the replay test, its module registration, fixture
and investigation artifacts. It does not alter production generator behavior.

Default library verification after adding the replay: **154 passed, 0 failed,
1 ignored**. The ignored test is this explicitly invoked, currently failing CPQ
acceptance scenario; it is not counted as a passing acceptance test.
