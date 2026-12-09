# Project agent constraints

`.ai-workflow/AGENTS.md` is the project contract, and it binds every agent, including sub-agents. Read it before repository work; it is the single authority for workflow rules, roles, context loading, review gates and coding delegation. Installed role files carry only host metadata and identity and override neither the contract nor this file.

This file records only the project-local increments the contract does not define. Where a rule comes from the contract, follow the contract text rather than any paraphrase.

## Owned by the contract

- Context loading for each role, and when the navigation index is read: see "Shared context and maintenance".
- Coding delegation, worktrees, phases and per-task commits: see "Workflow roles" and "Coding execution model".
- Which review axes run and when: see "Review policy".

## Checks

| Command | Scope |
| --- | --- |
| `npm run lint` | ESLint over the TypeScript and React sources. |
| `npm test` | Vitest behavior suite. |
| `npm run check:cli-matrix` | `tools/check-cli-matrix.sh`, the CLI provider matrix check. |
| `npm run check:agent-docs` | Agent documentation consistency check. |
| `npm run check:agent-docs:test` | Node behavior suite for the checker's rules. |
| `cargo test`, run in `src-tauri/` | Rust backend tests. |

Run the commands that cover the changed surface, and report the exit status of each.

## Conventions

- i18n: every user-visible string carries an `en` and a `zh` key at the same key path.
  `src/i18n.test.ts` asserts en/zh key-path equality across both bundles, so a key
  added to one language alone fails the suite.
- Toolbox tools: one descriptor file per tool under `src/toolbox/plugins/`, registered
  in `src/toolbox/registry.ts`.
  Each descriptor supplies a `loadComponent` loader that dynamically imports the tool
  UI, keeping tool code out of the initial bundle.
  Hub cards, launcher visibility, navigation aliases and sidebar entries all derive
  from that registry, so a new tool needs no second list edited.
