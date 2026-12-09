# Agent Note: Agent-Facing Rules Have One Authority Enforced by a Local Check

Status: implemented

English | [中文](2026-12-07-agent-text-authority.zh.md)

## Problem

Agent-facing rules were stated more than once. The root `AGENTS.md` paraphrased workflow rules that also lived in `.ai-workflow/AGENTS.md`, a redundant root instruction file duplicated the contract, and `MEMORY.md` narrated delivery history and transcribed long lists of identifiers. Every copy could drift from the others, and nothing caught the drift, because the remaining conventions — no delivery narration, working relative links, a bounded memory file, short identifier bullets, module roots matching the navigation index, no new raw `<select>`, no new oversized source file — were only prose that each author had to remember. Reviewers had to compare documents by reading them, and the installed copy of the release skill stayed a manual host copy that no installer refreshed.

## Decision

The root `AGENTS.md` records only the project-local increments the contract does not define: `package.json` as the authority for check commands, `cargo test` for the Rust backend, the bilingual i18n key convention, and the toolbox-registry convention. It points at `.ai-workflow/AGENTS.md` for every workflow rule, covering context loading, coding delegation, worktrees, phases, per-task commits and which review axes run. The redundant root instruction file is gone; `AGENTS.md` and `MEMORY.md` no longer reference it, and hosts already direct their agents to the project contract.

`MEMORY.md` records only current standards: no delivery narration, no commit references, no requirement identifiers and no transcribing of long symbol lists. Where a list of identifiers used to live, the bullet names the owning module path and the retrieval command. It states once that Rust sources under `src-tauri/src` are not symbol-indexed by the navigation locator and are located with `rg`. It is the single recorded module-root authority, and its four module-root lines must equal `.ai-workflow/index/navigation.json` in both directions, including `owner_role`.

`npm run check:agent-docs` runs a Node built-ins-only script, `tools/check-agent-docs.mjs`, with a behavior suite at `tools/check-agent-docs.test.mjs`. It applies eight rules and prints one line per rule: narration patterns in `AGENTS.md` and `MEMORY.md`; broken relative Markdown links in those two files; `MEMORY.md` at or below 80,000 bytes; no `MEMORY.md` bullet carrying ten or more backticked identifiers; `MEMORY.md` module roots equal to the navigation index in both directions; no reintroduced `en_keys.txt`/`zh_keys.txt` key mirror, because the locale bundles are the only key authority; no new file under `src` containing a raw `<select>` beyond the recorded 30-file baseline, excluding the shared `CustomSelect` component and test files; and no new source file above 1,200 lines beyond the recorded 9-file baseline, excluding tests. It exits non-zero and names the offending path and rule.

The two ratchets exist because the conventions were real but unfinished: 30 files still render a raw `<select>` and 9 source files exceed the 1,200-line limit. Recording the measured baseline makes each convention machine-checked instead of silently false, and lowering a recorded count is a deliberate act when a violation is fixed. Both baselines live in `tools/agent-docs-baseline.json`.

The documentation boundary stops at agent-facing text: `docs/` was left untouched because its design reports are historical delivery evidence and its remaining files are user-facing manuals. The installed copy of the `onespace-release` skill under `~/.agents/skills/` is a manual host copy of `skills/onespace-release/`, not installer-managed, so a future repository edit to that skill needs the same manual copy to stay accurate.

## Alternatives considered

- Delete `MEMORY.md` and rely on Agent Notes alone: declined because notes record why, and every role would have to reassemble the current standard from archived decisions.
- Generate the identifier lists from source instead of naming the owning module: declined because it keeps the per-read cost and adds a generator plus a generated-section boundary without reducing content.
- Fix all 30 raw-`<select>` sites and all 9 oversized files in the same change: declined because it turns a documentation-authority change into dozens of product refactors that cannot be reviewed as one unit.
- Extend the sweep to `docs/`: declined because those files are historical delivery evidence and user manuals outside the agent-text boundary.

## Consequences

- One rule set is reconciled instead of two: workflow rules live only in the project contract, and `MEMORY.md` carries only current standards that the contract does not paraphrase.
- Drift is caught in the change that introduces it, because `npm run check:agent-docs` fails and names the offending path and rule rather than leaving the comparison to a reader.
- Authoring a new tool or a new note no longer requires editing a second list: the toolbox registry and the note tree are the single sources their conventions point at.
- The ratchet makes the unfinished conventions visible and computable, so the 30 raw-`<select>` files and 9 oversized source files can only shrink deliberately.
- The release skill's installed copy under `~/.agents/skills/` can silently drift until the next manual copy restores it.
- This record preserves and cross-links the facade-over-modules convention owned by [Source Modules Use Facades over Responsibility Submodules](2026-10-27-source-module-split.md); that triplet stays active and unmodified.
