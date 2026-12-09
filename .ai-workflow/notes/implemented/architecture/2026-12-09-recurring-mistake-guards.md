# Agent Note: Recurring Agent Mistakes Are Removed or Guarded by a Check

Status: implemented

English | [中文](2026-12-09-recurring-mistake-guards.zh.md)

## Problem

Two agent mistakes kept recurring because only prose recorded the rule. The i18n key mirror `en_keys.txt` / `zh_keys.txt` was maintained by hand beside the locale bundles, and features appended to it unevenly: it ended up missing 2,505 bundle keys and holding 62 entries the bundles no longer had, including a key the suite already asserted must be removed. Test builds resolve the release profile because `is_dev_build()` is false under `cfg(test)`, so a test that forgot `TestHomeGuard` resolved the real `~/.config/onespace`; earlier changes had to isolate SSL tests from release data, and a unit test had already overwritten a production OpenCode configuration.

## Decision

The locale bundles are the only i18n key authority. `en_keys.txt` and `zh_keys.txt` are deleted, their manifest-reading tests and the mirrored copy assertions are gone, and `npm run check:agent-docs` gains a `key-manifest` rule whose message names the fix: delete the mirror, because `src/i18n/locales/{en,zh}` is the only authority. Reintroducing a hand-maintained key list now fails the check instead of drifting silently.

Test-build path resolution never falls back to the real home. `config::test_home::resolve_home` prefers an active `TestHomeGuard`, keeps a `HOME` that a test deliberately pointed into the OS temp directory as an explicit fixture, and otherwise returns a per-thread directory under that temp directory. `get_app_dir()` and the dev-profile seeding path therefore resolve inside a sandbox or the test's own fixture, never `~/.config/onespace`. The regression test `unguarded_test_never_resolves_the_real_release_profile` fails if an unguarded test resolves the release profile again.

Both guards follow the same escalation: remove the duplicate or unsafe path when architecture can, and add a check that names the fix when it cannot. The global-proxy test helper now holds the shared HOME lock, so its temporary home cannot leak into a parallel test. This extends the checker recorded in [Agent-Facing Rules Have One Authority Enforced by a Local Check](2026-12-07-agent-text-authority.md), whose rule list names the new rule.

## Alternatives considered

- Generate the key mirror from the bundle instead of deleting it: declined because no build, test or runtime step reads the file, so a generator would add a generated artifact with no consumer.
- Keep the mirror and assert equality in the suite: declined because the second list still has to be updated by every feature, which is the mistake being removed.
- Panic when an unguarded test resolves the release profile: declined because it makes every existing unguarded test fail and forces each one to opt in, rather than defaulting to a safe sandbox.
- Require a guard token in the path-resolution signature under `cfg(test)`: declined because production call sites compiled in the test build would have to carry the token too.

## Consequences

- One key set exists, so an added key cannot leave a second list stale; the check fails with the removal instruction if a mirror returns.
- An unguarded test can no longer read or write the developer's real profile, and the regression test keeps that boundary visible.
- Sandbox homes live under the OS temp directory and are not removed automatically, so repeated test runs leave small empty directories behind.
- The deleted mirror remains in Git history and in earlier notes; current standards no longer reference it.
