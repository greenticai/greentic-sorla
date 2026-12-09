# Generic Configure, Price, Quote (CPQ) System of Record v3

## Objective

Create a generic, extensible commercial System of Record supporting product discovery, dynamic product configuration, pricing, customer management, quotes, commercial approvals and orders.

The system will support a Greentic agentic sales worker and deterministic quote flows.

Product families, products, attributes, configurations, pricing rules and approval policies must be data-driven. Adding new products or product families must not require schema changes.

## 1. Native implementation only

Use supported native SoRLa records, relationships, projections, queries and commands.

- Do not generate external capability requirements or ask for external component bindings.
- Exclude unsupported operations from executable scope.
- Preserve the complete data model throughout generation.
- Do not remove unrelated records or fields to resolve endpoint errors.
- Complex calculations and business rule evaluation will be performed by separate deterministic Greentic flows.

Explicitly exclude capacity management, resource allocation, reservations, inventory management, transactional capacity management and automated provisioning.

Product availability is an administrator-maintained commercial status with estimated delivery lead times and an optional manual confirmation requirement.

## 2. Product catalogue

Support generic records for:

- Organisations and commercial settings.
- Hierarchical product families.
- Product definitions and versions.
- Optional product variants.
- Dynamic product attributes.
- Product relationships, dependencies, alternatives and add-ons.
- Product knowledge references.
- Commercial availability status and estimated delivery lead times.

No industry-specific product families or attributes may be hard-coded.

## 3. Dynamic configuration

Support:

- Reusable configuration schemas.
- Configuration sections.
- Attribute definitions.
- Schema-to-attribute associations.
- Reference value sets and allowed values.
- Configuration rules.
- Measurement units.

Attribute definitions must include data type, customer-facing question, help text, default value, allowed value set reference, minimum, maximum, increment, pattern and multiple-value support.

Schema attribute associations must include required, visible, read-only and active flags, display order, section reference and configurable overrides.

Generate configuration questions through native projections over these records.

Retrieve allowed values through reference_value_set and reference_value records. Do not introduce external projection providers.

For this version, visibility and required flags are explicitly configured. Complex conditional rules are stored for evaluation by external deterministic flows.

Do not generate unsupported dynamic attribute validation or rule evaluation endpoints.

## 4. Working solutions

Support:

- Draft solution configurations.
- Multiple product configuration lines.
- Selected product variants.
- Customer-selected attribute values.
- Quantities and contract duration.
- Configuration versions.
- Persisted validation results.

Customer-facing AI workers may create and modify draft solutions without human approval.

## 5. Pricing

Support generic records for:

- Currencies and billing units.
- Pricing models.
- Versioned price books and entries.
- Pricing tiers.
- Pricing rules and discounts.
- Customer-specific commercial agreements.
- Tax rules.
- Pricing calculations and calculation lines.

Support fixed, recurring, unit-based, usage-based, committed usage, tiered and hybrid pricing models.

Distinguish one-time charges, recurring charges, committed usage and estimated uncommitted usage.

Committed usage may be included in contractual order value. Uncommitted usage remains an estimate. Do not double-count charges or treat order acceptance as accounting revenue recognition.

SoRLa stores authoritative pricing data. Deterministic Greentic flows calculate and persist prices where native calculation is unsupported.

Never use an LLM to calculate authoritative commercial prices.

## 6. Customers

Support customer records, contacts, addresses, customer segments, commercial agreements, customer authorisations, sales channels and sales opportunities.

Allow prospective customers to create draft solutions before registering, subject to session ownership.

## 7. Quotes and revisions

Support:

- Draft quotes.
- Quote lines.
- Configuration attribute snapshots.
- Applied pricing rules and versions.
- Quote revisions.
- Quote documents and delivery metadata.
- Quote status history.

Issued quotes must have immutable commercial snapshots, including configurations, quantities, prices, discounts, applied pricing rule versions, commercial terms and approval evidence.

Material changes require a new quote revision and renewed validation and approval.

Lifecycle status may change through authorised transitions without modifying commercial snapshots.

Support draft, pending approval, approved, issued, accepted, declined, rejected, expired, superseded and cancelled statuses.

## 8. Commercial approvals

Support configurable approval policies, approval requirements, approval requests and approval decisions.

Use the following synthetic demonstration thresholds as editable seed records:

Sales manager approval:
- Discretionary discount above 10%.
- Contractual value above QAR 250,000.
- Payment terms above 30 days.
- Contract duration above 36 months.
- Non-standard billing arrangements or setup charge waivers.

Senior commercial approval:
- Discretionary discount above 20%.
- Contractual value above QAR 1,000,000.
- Payment terms above 60 days.
- Contract duration above 60 months.
- Non-standard contractual commitments or exceptional credit terms.

Senior approval supersedes sales manager approval for the same condition.

Manual delivery confirmation is required for products marked as available on request or requiring manual confirmation.

Standard published discounts are not discretionary exceptions.

Automatic approval is permitted only when all applicable deterministic commercial checks pass.

The AI worker must never approve its own exceptions.

Store approval policies natively. Evaluate them through the deterministic quote flow where native evaluation is unsupported.

These thresholds are synthetic and do not represent actual MEEZA policies.

## 9. Orders

Support commercial orders and order lines created from the exact accepted quote revision.

Preserve accepted configuration and pricing snapshots.

Distinguish committed contractual value from estimated future usage.

Prevent duplicate orders for the same accepted quote revision using supported uniqueness and idempotency mechanisms.

Do not implement invoicing, resource reservations or provisioning.

## 10. Agentic worker permissions

Customer-facing AI workers may:

- Discover products and variants.
- Retrieve configuration questions and allowed values.
- Retrieve authorised pricing and commercial availability information.
- Create and modify draft solutions.
- Retrieve their authorised quotes.
- Invoke deterministic pricing and quote flows.

Only trusted deterministic flows and appropriately authorised humans may create draft quotes, persist authoritative pricing, record approvals, issue quotes, accept quotes and create orders.

Enforce permissions at the backend operation level wherever supported.

## 11. Endpoint conventions

Generate supported native CRUD, catalogue discovery, configuration retrieval, pricing retrieval, solution management, quote management, approval and order operations.

Mandatory conventions:

- Every declared input and output must have an explicit supported mapping.
- Read endpoints must use native projection-backed queries and have no commercial side effects.
- Write endpoints must return actual supported command results.
- Never declare unmapped output fields.
- Use consistent canonical record identifiers.
- Distinguish not-found, empty results, validation errors and execution failures.
- All list and search endpoints return items, limit, offset and total.
- Total must use the same filters and authorisation predicates as items before pagination.
- Apply deterministic ordering.

search_products must support optional product_family_id, lifecycle_status and text matching against product code or name. Combine filters using AND semantics.

get_product should include inline active variant summaries where native nested projections are supported. Otherwise, provide a separate list_product_variants endpoint.

get_applicable_configuration_questions should retrieve active, visible attributes explicitly associated with the selected configuration schema, ordered by section and attribute display order.

list_allowed_attribute_values should retrieve values from the applicable reference value set. If combined retrieval is unsupported, expose separate attribute metadata and reference value list operations.

Never introduce external providers for these projections.

## 12. Security, audit and metrics

Support organisation and customer isolation, role-based permissions and append-only audit records.

Protect customer-specific prices, commercial thresholds and confidential customer information.

Provide supported metrics for products, opportunities, solutions, quotes, approvals, accepted orders, contractual value and estimated usage value.

Do not aggregate different currencies without conversion.

Do not claim security, transactional or immutability guarantees that are not actually implemented.

## 13. Generation and acceptance criteria

Generate the complete record model before generating endpoints.

Generate endpoints incrementally and preserve all previously generated records, fields, relationships and validated operations.

Validate every endpoint against its actual backing command or projection.

Use minimal synthetic test data to demonstrate:

- Two different product families with different configurable attributes.
- Product discovery and search.
- Configuration question retrieval.
- Allowed value retrieval.
- Draft solution creation.
- Pricing data retrieval and calculation result persistence.
- Draft quote creation by an authorised flow.
- Commercial approval.
- Quote issuance and revision.
- Order creation from an accepted quote.

Do not populate a complete industry-specific catalogue yet.

Do not interrupt generation to request unavailable capability bindings.

If advanced functionality cannot be implemented natively, omit the unsupported executable endpoint and document the limitation as a future enhancement.

The final result must be a valid, generic, executable commercial System of Record that can subsequently be populated with MEEZA demonstration data.