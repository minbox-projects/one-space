---
description: Turn a repeated agent mistake into a check that cannot be bypassed
---

The operator corrected the agent. Do not answer with an apology or a new prose
rule. Turn the correction into enforcement, in this order, and stop at the
strongest rung that actually holds.

Correction: $ARGUMENTS

## 1. Find the repeat

- Read `.ai-workflow/AGENTS.md`, `MEMORY.md`, and the failing code or text.
- Prove the mistake is a repeat, not a one-off: cite the earlier commits, notes,
  or current files that made the same mistake. Use `git log -S`, `git log --grep`,
  or the notes tree. If there is no earlier instance, say so and treat it as a
  new defect instead of claiming a pattern.

## 2. Climb the ladder

Choose the first rung that removes the mistake rather than detecting it:

1. **Architecture** — delete the duplicate authority, path, or default that lets
   the mistake exist. Prefer removing a second list, a mirrored file, or an
   unsafe fallback over guarding it.
2. **Types** — make the illegal state fail to compile. Only when the type can be
   changed without forcing unrelated production call sites to carry the burden.
3. **Lint** — add a check whose message names the fix, not just the violation.
   Put repository checks in `tools/check-agent-docs.mjs` with a behavior test in
   `tools/check-agent-docs.test.mjs`; the message must say what to do.
4. **Test** — add the smallest behavior test that fails on the old behavior and
   passes on the new one.
5. **Docs** — last, and only for what the check cannot express: the current
   standard in `MEMORY.md`, the rationale in an Agent Notes triplet.

Do not add a second source of truth, a feature flag, or a compatibility layer to
avoid the real fix. If a ratchet baseline is unavoidable, record the measured
count and make lowering it a deliberate act.

## 3. Prove it

- Reproduce the failure before the fix and capture the exact failing output.
- For a test, run it first against the old behavior and show RED, then GREEN.
- For a lint, run it against the real pre-fix tree or a fixture built from the
  past mistake and show the violation and its fix-naming message.
- A check that has never failed on the real mistake is not evidence.

## 4. Land it

- Run the checks that cover the change: `npm run check:agent-docs`,
  `node --test tools/check-agent-docs.test.mjs`, `npm test`, `npm run lint`, and
  `cargo test --lib` in `src-tauri/` when Rust changed.
- Update `.ai-workflow/AGENTS.md` only if the mistake is a project-local rule the
  contract does not already own; never paraphrase the contract.
- Keep the change scoped to the correction. Report the proof (RED/GREEN or the
  failing-then-passing check), not just the diff.

Repeat this for every later correction; each correction ends as a check, not as
another paragraph of guidance.
