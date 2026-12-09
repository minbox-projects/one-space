# Agent Note: One Tool Identity Owns CLI Names and Capabilities

Status: implemented

English | [中文](2026-12-09-tool-identity-authority.zh.md)

## Problem

The four supported CLI identities were repeated as string literals throughout the repository: dozens of branches compared the persisted `tool` value with a name, fourteen lists enumerated all four identities, and the AI session usage cache-hit calculation carried its own `tool == "codex"` branch. Adding or retiring a CLI therefore meant remembering every scattered site, and the cache accounting had a second semantic owner beside the capability facts. Nothing failed when a new site was added, so duplication only grew.

## Decision

`src-tauri/src/tool.rs` is the single identity authority. `Tool` has `Codex`, `Claude`, `OpenCode`, `Antigravity` and `Unknown(String)`; `Tool::parse` is the boundary parse for a persisted tool string, `Tool::id` renders the canonical value, and `Unknown` preserves any other value byte-for-byte so a retired or future value such as `gemini` still loads and round-trips. The four known IDs are enumerated there; the checker keeps a guard copy of them for its own scan, not as an identity authority.

Capabilities carry the wire semantics behavior needs. `ToolCapabilities.input_tokens_include_cache` is true only for Codex, whose cached input is already part of the reported input; Claude, OpenCode, Antigravity and every unknown value report false. An unhandled new variant becomes a compile error at exhaustive matches, and an unknown value deliberately falls back to the cache-exclusive default that is correct for every current non-codex source.

`aggregate_tool_usage` in `src-tauri/src/ai_sessions/usage/aggregation.rs` parses the string once at entry, reads the capability for the denominator of the daily and model cache-hit rates, and renders the canonical ID back into the response. Arithmetic, field shapes and reported totals are unchanged.

`npm run check:agent-docs` gains the `tool-literal` rule. It scans TypeScript under `src/` and Rust under `src-tauri/src/` without Git, skips `*.test.*`, `tests.rs`, files inside a `tests/` directory and `src-tauri/src/tool.rs`, and counts two duplication shapes: a comparison against a known ID and an array literal listing all four IDs. `tools/agent-docs-baseline.json` records a measured per-file site count, so an existing file passes at its recorded count, fails when it gains a site, and a clean file leaves its entry unused. Each violation names the path, the rule and `Tool::parse` as the fix.

Migrating the remaining recorded sites to capabilities is a separate follow-up; the baseline only ratchets them so new literals fail immediately.

## Alternatives considered

- Generate the TypeScript tool types from Rust: declined because the shared type names include intentional view-model differences, so generation would change the frontend contract.
- Change every persisted DTO field from `String` to the enum: declined because it touches many persisted shapes and legacy values such as `gemini`; the boundary parse gives the same exhaustiveness without a format migration.
- Normalize codex input to cache-exclusive at parse time: declined because it changes the displayed input column; a capability flag removes the name branch while the numbers stay identical.
- Migrate every per-tool branch and list in one change: declined because a cross-module change of that size cannot be reviewed or verified as one outcome; the check ratchets what remains.

## Consequences

- Adding a CLI is one `Tool` variant plus the capability sites the compiler reports; retiring one keeps loading as `Unknown` instead of remapping to a known tool.
- A new CLI that is not yet a variant silently inherits cache-exclusive input semantics; that default is correct for current sources and the exhaustive matches are the intended forcing function.
- Usage totals, input tokens and cache-hit rates are identical before and after the capability read, and a characterization test asserts the codex and claude rates through both the daily and model paths.
- The `tool-literal` baseline must be raised only with a visible reason; the checker test fails when a baselined file gains a site.
- `MEMORY.md` records the identity authority, the capability read and the ratchet rule, and the cache-hit accounting record stays active without supersession because its provider normalization behavior is unchanged.
