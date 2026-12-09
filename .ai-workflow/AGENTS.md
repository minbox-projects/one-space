# Project Workflow Contract

## Constitution
1. Stay in authorized scope; never add gates, roles, or status values.
2. Decide reversible choices directly; stop only before deployment, destructive data deletion, force-push, or external messaging.
3. Prefer executable commands, types, lints, and tests over prose; claims must be reproducible.
4. Keep one authoritative `implementation.yaml` per planned run.

## Routing
- **Direct**: bounded fix with reproducible check.
- **Planned**: new capability, cross-module, interface/format, or migration; default single-file `.ai-workflow/plans/<YYYYMMDD-slug>/plan.md` (opt-in strict bilingual six-file for `.gitmodules` workspaces, interface/format changes, or migrations).
- **Mechanical**: typo, copy, formatting, or test-only cleanup.

## Playbooks & checks
Load one `/worker` playbook on demand (`plan`, `split`, `feature`, `workspace`, `review`, `finish`). Enforce rules with `ai-workflow` CLI checks.

## Report
Return four fields: `Status`, `Summary`, `Evidence`, `Open items`.
