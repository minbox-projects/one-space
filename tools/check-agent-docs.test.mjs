// Behavior tests for tools/check-agent-docs.mjs.
//
// The script is a built-ins-only Node CLI that checks repository agent docs and
// selected source baselines. These tests define its public contract:
// - `node tools/check-agent-docs.mjs` checks the repo containing the script.
// - `--root <dir>` checks <dir> and reads <dir>/tools/agent-docs-baseline.json.
// - `--root <dir> --baseline <file>` reads the baseline from the given file.
// Each printed rule line names the rule and every violation names the offending
// path and the rule. A violated rule's line count is not part of the contract.

import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { test } from "node:test";
import { findToolLiteralFiles } from "./check-agent-docs.mjs";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const SCRIPT = path.join(HERE, "check-agent-docs.mjs");

const RULES = [
  "narration",
  "broken-link",
  "memory-size",
  "bullet-identifiers",
  "module-roots",
  "key-manifest",
  "raw-select",
  "tool-literal",
  "line-count",
];

function run(args = [], opts = {}) {
  return spawnSync(process.execPath, [SCRIPT, ...args], {
    encoding: "utf8",
    timeout: 15000,
    ...opts,
  });
}

function output(r) {
  return `${r.stdout ?? ""}\n${r.stderr ?? ""}`;
}

function defaultNav(moduleRoots = [{ id: "src", owner_role: "shared" }]) {
  return { module_roots: moduleRoots };
}

function defaultMemory(moduleRoots = [{ id: "src", owner_role: "shared" }]) {
  const lines = ["# Project memory", "", "Baseline notes.", ""];
  for (const r of moduleRoots) {
    lines.push(`- \`${r.id}\` (owner \`${r.owner_role}\`)`);
  }
  lines.push("");
  return lines.join("\n");
}

function makeFixture(opts = {}) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "agent-docs-"));
  fs.mkdirSync(path.join(root, ".ai-workflow", "index"), { recursive: true });
  fs.mkdirSync(path.join(root, "tools"), { recursive: true });
  const agents = opts.agents ?? "# Agent guide\n\nSee [memory](MEMORY.md).\n";
  const memory = opts.memory ?? defaultMemory();
  const nav = opts.nav ?? defaultNav();
  const baseline = opts.baseline ?? { raw_select: [], long_files: [] };
  fs.writeFileSync(path.join(root, "AGENTS.md"), agents);
  fs.writeFileSync(path.join(root, "MEMORY.md"), memory);
  fs.writeFileSync(
    path.join(root, ".ai-workflow", "index", "navigation.json"),
    JSON.stringify(nav, null, 2),
  );
  fs.writeFileSync(
    path.join(root, "tools", "agent-docs-baseline.json"),
    JSON.stringify(baseline, null, 2),
  );
  for (const [rel, content] of Object.entries(opts.files ?? {})) {
    const full = path.join(root, rel);
    fs.mkdirSync(path.dirname(full), { recursive: true });
    fs.writeFileSync(full, content);
  }
  return root;
}

function memoryAtBytes(targetBytes, moduleRoots = [{ id: "src", owner_role: "shared" }]) {
  const base = defaultMemory(moduleRoots);
  const baseBytes = Buffer.byteLength(base, "utf8");
  assert.ok(baseBytes <= targetBytes, `base ${baseBytes} > target ${targetBytes}`);
  const out = base + "z".repeat(targetBytes - baseBytes);
  assert.equal(Buffer.byteLength(out, "utf8"), targetBytes);
  return out;
}

function bulletWithFragments(n) {
  const frags = Array.from({ length: n }, (_, i) => "`" + String.fromCharCode(97 + i) + "`");
  return "- " + frags.join(" ") + "\n";
}

function fileWithLineCount(n) {
  // n content lines, n newline characters, no trailing-empty ambiguity.
  const lines = Array.from({ length: n }, (_, i) => `export const v${i} = ${i};`);
  const content = lines.join("\n") + "\n";
  assert.equal(lines.length, n);
  assert.equal((content.match(/\n/g) || []).length, n);
  return content;
}

test("passing fixture exits 0 and prints one line per rule", () => {
  const root = makeFixture();
  const r = run(["--root", root]);
  assert.equal(r.status, 0, output(r));
  const lines = (r.stdout ?? "")
    .trim()
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);
  for (const name of RULES) {
    assert.ok(lines.some((l) => l.includes(name)), `missing rule line for ${name}: ${r.stdout}`);
  }
  const ruleLines = lines.filter((l) => RULES.some((n) => l.includes(n)));
  assert.equal(ruleLines.length, 9, r.stdout);
});

test("Step 3 in MEMORY.md fails and names MEMORY.md and narration", () => {
  const root = makeFixture({ memory: defaultMemory() + "Step 3 is done.\n" });
  const r = run(["--root", root]);
  assert.notEqual(r.status, 0);
  const out = output(r);
  assert.match(out, /narration/);
  assert.match(out, /MEMORY\.md/);
});

test("broken relative link fails and names broken-link rule and MEMORY.md", () => {
  const root = makeFixture({ memory: defaultMemory() + "\nSee [missing](./nope.md).\n" });
  const r = run(["--root", root]);
  assert.notEqual(r.status, 0);
  const out = output(r);
  assert.match(out, /broken-link/);
  assert.match(out, /MEMORY\.md/);
});

test("MEMORY.md at exactly 80,000 bytes passes and 80,001 fails", () => {
  const roots = [{ id: "src", owner_role: "shared" }];
  const mem80000 = memoryAtBytes(80000, roots);
  assert.equal(Buffer.byteLength(mem80000, "utf8"), 80000);
  const pass = run(["--root", makeFixture({ memory: mem80000, nav: defaultNav(roots) })]);
  assert.equal(pass.status, 0, output(pass));

  const mem80001 = memoryAtBytes(80001, roots);
  assert.equal(Buffer.byteLength(mem80001, "utf8"), 80001);
  const fail = run(["--root", makeFixture({ memory: mem80001, nav: defaultNav(roots) })]);
  assert.notEqual(fail.status, 0);
  const out = output(fail);
  assert.match(out, /memory-size/);
  assert.match(out, /MEMORY\.md/);
});

test("bullet with nine backticked fragments passes and ten fails", () => {
  const nine = defaultMemory() + bulletWithFragments(9);
  const pass = run(["--root", makeFixture({ memory: nine })]);
  assert.equal(pass.status, 0, output(pass));

  const ten = defaultMemory() + bulletWithFragments(10);
  const fail = run(["--root", makeFixture({ memory: ten })]);
  assert.notEqual(fail.status, 0);
  const out = output(fail);
  assert.match(out, /bullet-identifiers/);
  assert.match(out, /MEMORY\.md/);
});

test("raw-select set equal to baseline passes; a thirty-first file fails", () => {
  const files = {};
  const baselinePaths = [];
  for (let i = 1; i <= 30; i++) {
    const rel = `src/components/C${i}.tsx`;
    files[rel] = `export function C${i}() { return <select />; }\n`;
    baselinePaths.push(rel);
  }
  const root = makeFixture({
    baseline: { raw_select: baselinePaths, long_files: [] },
    files,
  });
  const pass = run(["--root", root]);
  assert.equal(pass.status, 0, output(pass));

  const root2 = makeFixture({
    baseline: { raw_select: baselinePaths, long_files: [] },
    files: { ...files, "src/components/C31.tsx": "export function C31() { return <select />; }\n" },
  });
  const fail = run(["--root", root2]);
  assert.notEqual(fail.status, 0);
  const out = output(fail);
  assert.match(out, /raw-select/);
  assert.match(out, /src\/components\/C31\.tsx/);
});

test("tool-literal rejects a new comparison and names the path, rule and fix", () => {
  const root = makeFixture({
    files: { "src/Example.ts": 'export const isClaude = (tool) => tool === "claude";\n' },
  });
  const r = run(["--root", root]);
  assert.notEqual(r.status, 0);
  const out = output(r);
  assert.match(out, /tool-literal/);
  assert.match(out, /src\/Example\.ts/);
  assert.match(out, /Tool::parse/);
});

test("tool-literal rejects an array literal listing all four known tools", () => {
  const root = makeFixture({
    files: {
      "src-tauri/src/registry.rs":
        'pub const TOOLS: [&str; 4] = ["codex", "claude", "opencode", "antigravity"];\n',
    },
  });
  const r = run(["--root", root]);
  assert.notEqual(r.status, 0);
  const out = output(r);
  assert.match(out, /tool-literal/);
  assert.match(out, /src-tauri\/src\/registry\.rs/);
  assert.match(out, /Tool::parse/);
});

test("tool-literal ignores three-of-four lists, tests and the identity module", () => {
  const root = makeFixture({
    files: {
      "src/three.ts": 'export const TOOLS = ["codex", "claude", "opencode"];\n',
      "src/three.test.ts": 'export const near = (tool) => tool === "claude";\n',
      "src/tests/helper.tsx": 'export const near = (tool) => tool !== "codex";\n',
      "src-tauri/src/three.rs": 'pub const TOOLS: [&str; 3] = ["codex", "claude", "opencode"];\n',
      "src-tauri/src/feature/tests.rs": 'fn near(tool: &str) -> bool { tool == "claude" }\n',
      "src-tauri/src/feature/tests/helper.rs": 'fn near(tool: &str) -> bool { tool != "codex" }\n',
      "src-tauri/src/tool.rs":
        'const IDS: [&str; 4] = ["codex", "claude", "opencode", "antigravity"];\nfn is(t: &str) -> bool { t == "claude" }\n',
    },
  });
  const r = run(["--root", root]);
  assert.equal(r.status, 0, output(r));
});

test("findToolLiteralFiles skips test-file names but keeps product files", () => {
  const comparison = 'fn near(tool: &str) -> bool { tool == "claude" }\n';
  const root = makeFixture({
    files: {
      "src-tauri/src/feature/dispatch_tests.rs": comparison,
      "src-tauri/src/feature/dispatch_test.rs": comparison,
      "src-tauri/src/feature/dispatch.rs": comparison,
      "src/banner.ts": 'export const TOOLS = ["codex", "claude", "opencode", "antigravity"];\n',
    },
  });
  const found = findToolLiteralFiles(root);
  assert.equal(found["src-tauri/src/feature/dispatch_tests.rs"], undefined);
  assert.equal(found["src-tauri/src/feature/dispatch_test.rs"], undefined);
  assert.equal(found["src-tauri/src/feature/dispatch.rs"], 1);
  assert.equal(found["src/banner.ts"], 1);
});

test("tool-literal ratchets per file: baseline count passes, an extra site fails", () => {
  const oneSite = 'export const isClaude = (tool) => tool === "claude";\n';
  const twoSites = oneSite + 'export const isCodex = (tool) => tool !== "codex";\n';
  const baseline = { raw_select: [], long_files: [], tool_literal: { "src/Shared.ts": 1 } };

  const pass = run(["--root", makeFixture({ baseline, files: { "src/Shared.ts": oneSite } })]);
  assert.equal(pass.status, 0, output(pass));

  const removed = run(["--root", makeFixture({ baseline, files: { "src/Shared.ts": "" } })]);
  assert.equal(removed.status, 0, output(removed));

  const fail = run(["--root", makeFixture({ baseline, files: { "src/Shared.ts": twoSites } })]);
  assert.notEqual(fail.status, 0);
  const out = output(fail);
  assert.match(out, /tool-literal/);
  assert.match(out, /src\/Shared\.ts/);
  assert.match(out, /Tool::parse/);
});

test("tool-literal reports no violation in the usage aggregation of this repository", () => {
  const r = run(["--root", path.resolve(HERE, "..")]);
  const ruleLine = (r.stdout ?? "")
    .split("\n")
    .find((line) => line.startsWith("tool-literal:"));
  assert.equal(ruleLine, "tool-literal: ok", output(r));
  assert.doesNotMatch(r.stdout ?? "", /ai_sessions\/usage\/aggregation\.rs/);
});

test("file at exactly 1,200 lines passes and 1,201 fails", () => {
  const ok = fileWithLineCount(1200);
  const root = makeFixture({ files: { "src/big.ts": ok } });
  const pass = run(["--root", root]);
  assert.equal(pass.status, 0, output(pass));

  const bad = fileWithLineCount(1201);
  const root2 = makeFixture({ files: { "src/big.ts": bad } });
  const fail = run(["--root", root2]);
  assert.notEqual(fail.status, 0);
  const out = output(fail);
  assert.match(out, /line-count/);
  assert.match(out, /src\/big\.ts/);
});

test("baselined file deleted so it no longer violates passes", () => {
  const root = makeFixture({
    baseline: { raw_select: ["src/components/Gone.tsx"], long_files: ["src/old-big.ts"] },
  });
  const r = run(["--root", root]);
  assert.equal(r.status, 0, output(r));
});

test("baseline entry removed while violation remains fails", () => {
  const root = makeFixture({
    baseline: { raw_select: [], long_files: [] },
    files: { "src/components/New.tsx": "export const X = () => <select />;\n" },
  });
  const r = run(["--root", root]);
  assert.notEqual(r.status, 0);
  const out = output(r);
  assert.match(out, /raw-select/);
  assert.match(out, /src\/components\/New\.tsx/);
});

test("empty module_roots and missing module-root lines both fail", () => {
  const root1 = makeFixture({
    nav: { module_roots: [] },
    memory: defaultMemory([{ id: "src", owner_role: "shared" }]),
  });
  const r1 = run(["--root", root1]);
  assert.notEqual(r1.status, 0);
  assert.match(output(r1), /module-roots/);

  const root2 = makeFixture({
    nav: defaultNav([{ id: "src", owner_role: "shared" }]),
    memory: "# Project memory\n\nNo module roots here.\n",
  });
  const r2 = run(["--root", root2]);
  assert.notEqual(r2.status, 0);
  assert.match(output(r2), /module-roots/);
});

test("module root owner_role disagreement fails", () => {
  const root = makeFixture({
    nav: defaultNav([{ id: "src", owner_role: "shared" }]),
    memory: defaultMemory([{ id: "src", owner_role: "backend" }]),
  });
  const r = run(["--root", root]);
  assert.notEqual(r.status, 0);
  assert.match(output(r), /module-roots/);
});

test("a hand-maintained key mirror fails and names the deleting fix", () => {
  const root = makeFixture({ files: { "en_keys.txt": "aiGateway\n" } });
  const r = run(["--root", root]);
  assert.notEqual(r.status, 0);
  const out = output(r);
  assert.match(out, /key-manifest/);
  assert.match(out, /en_keys\.txt/);
  assert.match(out, /delete/);
  assert.match(out, /src\/i18n\/locales/);
});

test("both retired key mirrors absent passes", () => {
  const root = makeFixture();
  const r = run(["--root", root]);
  assert.equal(r.status, 0, output(r));
});
