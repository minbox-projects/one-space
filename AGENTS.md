# Project agent constraints

`.ai-workflow/AGENTS.md` is the project contract and binds every agent, including sub-agents. Read it before repository work; it is the single authority for workflow rules, roles, context loading, review gates and coding delegation. This file records only the project-local increments the contract does not define; where a rule comes from the contract, follow the contract text rather than any paraphrase.

## Checks

`package.json` scripts are the authority for JavaScript checks; Rust backend tests run with `cargo test` in `src-tauri/`. Run the commands that cover the changed surface and report the exit status of each.

## Conventions

- i18n: user-visible strings go through `src/i18n`; every string carries an `en` and a `zh` key at the same key path.
- Toolbox tools: one descriptor file per tool under `src/toolbox/plugins/`, registered in `src/toolbox/registry.ts`. Hub cards, launcher visibility, navigation aliases and sidebar entries all derive from that registry, so a new tool needs no second list edited.
