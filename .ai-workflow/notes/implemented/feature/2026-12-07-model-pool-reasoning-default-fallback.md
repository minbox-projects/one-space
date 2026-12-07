# Agent Note: Model Pools Fall Back to the Highest Bound Effort When a Concrete Default Is Undeclared

Status: implemented

English | [中文](2026-12-07-model-pool-reasoning-default-fallback.zh.md)

## Problem

A model pool stores one concrete default reasoning preference, and the request-time classifier treated a candidate that declared no mapping for that preference as ineligible. A pool default of `high` therefore excluded every selected model that declared only `low` or `medium`, and an ordinary request that omitted a reasoning control could fail with `unsupported_reasoning_effort` even though the pool held healthy sources. The save guard enforced the same assumption: a concrete default had to be declared by a configured candidate, so a valid pool could neither be served by models without that mapping nor be saved with that default. Operators needed the pool default to behave as a preference over each candidate's declared capability rather than as a requirement every candidate must satisfy, while an explicit client effort and a broken declaration both had to stay exact and visible.

## Decision

- Request-time resolution lives in `reasoning.rs`: `POSITIVE_EFFORTS_DESCENDING` fixes the canonical positive order `max`, `xhigh`, `high`, `medium`, `low`; `highest_bound_positive_effort` returns the highest of those a candidate stores; `classify_pool_default_reasoning` decides one candidate's control. The chain applies only when the client omitted a reasoning effort and the pool default is a concrete preference, while `auto` keeps every candidate and injects nothing.
- A candidate that declares no mapping for the concrete default serves its highest bound positive effort. When it binds no positive effort, or that bound is unmapped, invalid or cap-incompatible for this request, it serves its provider default with no reasoning control, and the bound never degrades to a lower effort.
- A `none` default is a disable preference and never becomes a positive effort: a candidate without a declared disable mapping resolves to its provider default instead of being sent `high`, `max` or any other positive control.
- A candidate that does declare the pool default keeps the strict classification, so a declared-but-invalid or declared-cap-incompatible mapping stays excluded and is never replaced by a fallback, and a declaration that no longer resolves still produces the existing `502`.
- An explicit client effort keeps the fully strict path, including the ordered `400 unsupported_reasoning_effort`, `502 all_providers_unavailable` and `400 reasoning_output_limit_incompatible` classifications, so an explicit request is never silently answered at another effort.
- The fallback covers regular candidates, auto-expanded ordered fallback sources and eligible half-open probes. Each attempt records the effort it actually resolved through `resolved_reasoning_effort` and the native snapshot, so a `medium` fallback logs `medium` and a provider default logs `auto` with mode `provider_default`.
- Save validation splits the two boundaries in `validate_default_reasoning`: a concrete default that no configured reference declares is accepted, while a concrete default that is declared but has no currently valid mapping is still rejected for a new or changed default. An unchanged retained declaration may survive an unavailable source, and removing the last declaration is accepted because the submission then declares nothing; unknown default or profile, protocol mismatch, budget range, duplicate mappings and mapping action rules keep rejecting.
- The editor mirrors the same rule. `ModelPoolDialog` derives `defaultDeclared` from the selected drafts plus the currently expandable ordered fallback candidates, where an empty or unresolvable fallback list contributes nothing, and passes a boolean to `FallbackModelsSection`, which renders a non-blocking `role="status"` notice with `data-testid="model-pool-reasoning-default-fallback-notice"` and the bilingual key `aiGatewayModelPoolReasoningDefaultFallbackNotice`. The editor blocks with `model-pool-error` only when the submission still declares the default and none of those declarations currently resolves, and it accepts with the notice when the submission declares nothing for it, which includes removing the last mapping.
- The static reasoning catalog and its coverage still count direct mappings only. A candidate served through the fallback is not counted as mapping the default, and the stored configuration schema, pool fields and ordinary provider routes are unchanged.

## Alternatives considered

- Add a per-pool `max`/`default` policy field the operator selects: declined because it introduces a persisted field, editor surface and compatibility burden for behavior that can be decided automatically from each candidate's declared bindings.
- Always serve the provider default when no mapping exists for the concrete default: declined because it discards the strongest reasoning each model actually supports and makes a `high` pool default almost inert.
- Always serve the maximum bound effort, including when the default is `none`: declined because it turns an explicit disable into maximum reasoning and contradicts the meaning of `none`.
- Auto-derive unbound source efforts from source `reasoning_efforts` metadata: declined because pool mappings stay operator-owned and an inferred control would misstate a capability the operator never declared.
- Relax the guard for a declared-but-invalid default as well: declined because it would hide a broken declaration that currently produces a runtime `502`, and the operator could save a policy that cannot serve.
- Keep the save guard for a default no candidate declares: declined because the pool then cannot be saved with a usable default even though the runtime chain can serve every candidate.

## Consequences

- A pool default no longer excludes models that declare nothing for it. Each such model serves its highest bound positive effort or its provider default, a declared-but-broken mapping stays visible, and an explicit request keeps exact semantics.
- Operators see a non-blocking bilingual notice when no candidate declares the selected default, so saving remains possible while the actual runtime fallback is stated up front rather than discovered in logs.
- Attempt logs are truthful per attempt: the resolved effort and native snapshot describe the control actually sent, so a fallback is distinguishable from the configured default and from a provider default.
- Compatibility is unchanged: no persisted field, schema version, migration or ordinary-route behavior is added, and stored pools keep their bytes. An older binary reads the same pool but keeps its strict behavior, so a pool saved with a zero-declaration default may not serve there until the default is changed; rolling back the code restores the previous strict classification with the stored configuration intact.
- Known coverage limits remain: captured mock requests prove deterministic resolution, not that a live provider obeys the requested effort, and no live-provider compliance or interactive screenshot is claimed.
