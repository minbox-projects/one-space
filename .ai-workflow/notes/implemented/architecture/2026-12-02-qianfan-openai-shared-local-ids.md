# Agent Note: Qianfan OpenAI Models Share Upstream Ids Through a Version-Gated Migration

Status: implemented

English | [中文](2026-12-02-qianfan-openai-shared-local-ids.zh.md)

## Problem

- The built-in `qianfan-token-plan-openai` template seeded eleven chat models under `qianfan-tp-*` local aliases, so one upstream model reached the gateway under a local id no other provider exposed. A model pool could therefore not treat the Qianfan offer and another provider offering the same upstream model as one routable identity, and a terminal profile had to name a Qianfan-only id.
- Changing only the built-in seed would leave every already persisted configuration on the old aliases, because a stored template snapshot, the bound providers' mappings, pool candidates and pool fallbacks retain whatever they were written with.
- The alias rewrite therefore had to touch encrypted persisted data, where an over-broad rewrite could collide with a user-chosen local id, retire a working mapping, strand a pool candidate, or reorder and duplicate fallbacks.
- A one-way identity change also needs a recoverable downgrade source, because the previous build cannot read rows whose ids moved.

## Decision

- The built-in `qianfan-token-plan-openai` template now seeds its eleven chat models with no `local_model`, so the upstream model id becomes the local id. A provider created from the template, or updated by its sync, exposes those upstream ids and can share a gateway model id with another provider offering the same id. `qianfan-token-plan-anthropic` keeps its eleven `qianfan-tp-*` aliases, because the same upstream model on both protocols would otherwise produce duplicate local ids without any routing need.
- `GATEWAY_CONFIG_SCHEMA_VERSION` is 11, and a version-gated read migration keyed by the built-in OpenAI template id and the exact eleven old `(upstream_model, alias)` pairs rewrites only values still equal to the old default alias. It covers persisted template snapshots whose embedded template id is that template, the bound providers' mappings, pool candidates only when that exact provider mapping rename was applied, and pool fallbacks only when an applied rename produced their target id.
- The rewrite skips a mapping rename when the target local id is already used by another mapping in that provider, keeps skipped mappings' candidates and fallbacks on the old alias, deduplicates a modified fallback list with the first occurrence kept, and preserves display name, protocol, context window, reasoning efforts, enabled and auto-disabled state, health, binding, weights and order. Custom ids and unlisted aliases are never rewritten, and the Anthropic template and its providers are untouched.
- A successful read of a configuration older than schema 11 first writes a one-time raw `ai_gateway.json.bak-pre-schema11` copy beside the original: owner-only, never overwritten, best-effort, and created even when no Qianfan row needs rewriting. Schema 11 and newer files are never migrated or rewritten, and the ladder stays idempotent per stored version.

## Alternatives considered

- Keep the aliases and add a routing alias layer that maps one id onto another: declined because it duplicates identity in selection, model listing and usage grouping, and every future consumer would have to resolve the alias.
- Change both built-in templates to shared upstream ids: declined because the same model would then exist under identical local ids on both protocols without any routing need, creating an avoidable cross-protocol collision.
- Change only the seed and skip the migration: declined because existing installs would never reach the shared-id outcome, leaving the old aliases as permanent duplicates for exactly the users already using the template.

## Consequences

- One gateway model id now routes to the Qianfan OpenAI offer and to any other provider exposing the same upstream id, so a pool or terminal profile can treat them as one identity.
- An existing OpenAI-template configuration converges on its first read: template snapshots, mappings and the candidates and fallbacks tied to an applied rename move together, while a colliding or custom row keeps working under its current id.
- Migrated rows no longer answer to the old `qianfan-tp-*` ids, so a terminal tool configured with them needs a resync; usage history, prices, ignored models and the upstream `default_model` are unchanged.
- Rollback restores the pre-schema-11 backup with the previous build, and Anthropic-template providers are unaffected by either the seed change or the migration.
- `MEMORY.md` records the seed split, the schema-11 gate and the backup in the same change; supersession is partial, because [Qianfan Token Plan Templates Sync Authenticated Plan Models and Classify Upstream Errors by Code](../feature/2026-12-01-qianfan-token-plan-integration.md) keeps its Anthropic aliases, authenticated sync-key rule, plan-and-metadata join and Qianfan error strategy, while its OpenAI seed-alias statement and its unchanged-schema compatibility claim no longer hold.
