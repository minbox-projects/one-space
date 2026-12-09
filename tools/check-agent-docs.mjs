#!/usr/bin/env node
// Agent documentation consistency check.
//
// Usage:
//   node tools/check-agent-docs.mjs
//   node tools/check-agent-docs.mjs --root <dir>
//   node tools/check-agent-docs.mjs --root <dir> --baseline <file>
//
// The checker uses only Node built-ins. It prints exactly one line per rule,
// names both the offending repository-relative path and the rule for every
// violation, and exits non-zero when any rule is violated. No-argument mode
// checks the repository that contains this script and reads
// <root>/tools/agent-docs-baseline.json.
//
// Baselines are ratchets: `raw_select` and `long_files` list paths that are
// already known to violate, and `tool_literal` maps a path to its known
// duplicate-site count, so only new violations or new sites in a listed file
// fail. Entries whose files are gone or clean are not violations.

import { existsSync, readFileSync, readdirSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const SCRIPT_ROOT = path.resolve(HERE, "..");

export const RULES = [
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

const DOC_FILES = ["AGENTS.md", "MEMORY.md"];
const NAVIGATION = ".ai-workflow/index/navigation.json";
const BASELINE_REL = "tools/agent-docs-baseline.json";
const MEMORY_LIMIT_BYTES = 80_000;
const BULLET_FRAGMENT_LIMIT = 10;
const LINE_LIMIT = 1_200;
const RAW_SELECT_EXEMPT = new Set(["src/components/common/CustomSelect.tsx"]);
// The tool identity module owns the four known IDs and their capabilities, so
// it is the one source file where those literals are the definition rather than
// a duplicated branch.
const TOOL_LITERAL_EXEMPT = new Set(["src-tauri/src/tool.rs"]);
const TOOL_IDS = ["codex", "claude", "opencode", "antigravity"];
const TOOL_LITERAL_SCOPES = [
  ["src", [".ts", ".tsx"]],
  ["src-tauri/src", [".rs"]],
];
// [directory, extensions] for the tracked source scopes.
const LINE_SCOPES = [
  ["src", [".ts", ".tsx"]],
  ["src-tauri/src", [".rs"]],
  ["tools", [".mjs", ".ts"]],
];

function readText(absolute) {
  try {
    return readFileSync(absolute, "utf8");
  } catch {
    return null;
  }
}

function readFileText(root, relative) {
  return readText(path.join(root, relative));
}

export function isExcludedName(name) {
  return (
    name.includes(".test.") ||
    name === "tests.rs" ||
    name.endsWith("_tests.rs") ||
    name.endsWith("_test.rs")
  );
}

// Recursive, symlink- and node_modules-skipping file walk. Paths stay relative
// to the root and always use `/` separators so baselines are portable.
export function listFiles(root, startRelative, accept) {
  const results = [];
  const visit = (relative) => {
    let entries;
    try {
      entries = readdirSync(path.join(root, relative), { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      if (entry.name === "node_modules") continue;
      const child = `${relative}/${entry.name}`;
      if (entry.isDirectory()) visit(child);
      else if (entry.isFile() && accept(child)) results.push(child);
    }
  };
  visit(startRelative);
  return results;
}

export function countLines(root, relative) {
  let bytes;
  try {
    bytes = readFileSync(path.join(root, relative));
  } catch {
    return 0;
  }
  if (bytes.length === 0) return 0;
  let newlines = 0;
  for (const byte of bytes) if (byte === 10) newlines += 1;
  return bytes[bytes.length - 1] === 10 ? newlines : newlines + 1;
}

function isInside(root, resolved) {
  return resolved === root || resolved.startsWith(`${root}${path.sep}`);
}

function docLines(root, file) {
  const text = readFileText(root, file);
  if (text === null) return [];
  return text.split(/\r?\n/).map((line, index) => ({ line, number: index + 1 }));
}

function checkNarration(root) {
  const violations = [];
  // A standalone run of seven or more [0-9a-f] characters is a digest or plan
  // identifier regardless of whether it happens to contain a digit. The
  // surrounding lookarounds keep a hexadecimal-looking run inside a longer
  // alphanumeric word from counting as an identifier.
  const patterns = [
    ["requirement id", (line) => /(?:REQ|AC)-\d{3}/.test(line)],
    ["step reference", (line) => /\bStep\s+\d+/.test(line)],
    ["plan directory id", (line) => /\b\d{8}-[a-z]/.test(line)],
    [
      "hex identifier",
      (line) => /(?<![0-9a-zA-Z])[0-9a-f]{7,}(?![0-9a-zA-Z])/.test(line),
    ],
    ["delivery narration", (line) => /已交付|已合并至|已收口|plan is completed/i.test(line)],
  ];
  for (const file of DOC_FILES) {
    for (const { line, number } of docLines(root, file)) {
      for (const [label, matches] of patterns) {
        if (matches(line)) violations.push(`${file}:${number}: narration (${label})`);
      }
    }
  }
  return violations;
}

const LINK_PATTERN = /\[[^\]]*\]\(([^)\s]+)(?:\s+"[^"]*")?\)/g;
const ABSOLUTE_TARGET = /^(?:[a-z][a-z0-9+.-]*:|\/\/)/i;

function checkBrokenLinks(root) {
  const violations = [];
  for (const file of DOC_FILES) {
    for (const { line, number } of docLines(root, file)) {
      for (const match of line.matchAll(LINK_PATTERN)) {
        const raw = match[1].trim();
        if (raw === "" || raw.startsWith("#")) continue;
        if (ABSOLUTE_TARGET.test(raw)) continue;
        const target = raw.split("#")[0].split("?")[0];
        if (target === "") continue;
        const resolved = path.resolve(root, target);
        if (!isInside(root, resolved) || !existsSync(resolved)) {
          violations.push(`${file}:${number}: broken-link ${target}`);
        }
      }
    }
  }
  return violations;
}

function checkMemorySize(root) {
  let bytes;
  try {
    bytes = readFileSync(path.join(root, "MEMORY.md"));
  } catch {
    return ["MEMORY.md: memory-size missing (0 bytes)"];
  }
  if (bytes.length <= MEMORY_LIMIT_BYTES) return [];
  return [`MEMORY.md: memory-size ${bytes.length} bytes exceeds ${MEMORY_LIMIT_BYTES}`];
}

function checkBulletIdentifiers(root) {
  const violations = [];
  for (const { line, number } of docLines(root, "MEMORY.md")) {
    if (!line.startsWith("- ")) continue;
    const fragments = (line.match(/`[^`\n]*`/g) ?? []).length;
    if (fragments >= BULLET_FRAGMENT_LIMIT) {
      violations.push(
        `MEMORY.md:${number}: bullet-identifiers ${fragments} backticked fragments`,
      );
    }
  }
  return violations;
}

const MODULE_ROOT_LINE = /^-\s+`([^`]+)`\s+\(owner\s+`([^`]+)`\)/;

function checkModuleRoots(root) {
  const violations = [];
  let registered = [];
  const navText = readFileText(root, NAVIGATION);
  if (navText !== null) {
    try {
      const nav = JSON.parse(navText);
      if (Array.isArray(nav?.module_roots)) registered = nav.module_roots;
    } catch {
      registered = [];
    }
  }
  if (registered.length === 0) {
    violations.push(`${NAVIGATION}: module-roots registers no module roots`);
  }

  const expected = new Map();
  for (const entry of registered) {
    if (!entry || typeof entry.id !== "string") continue;
    expected.set(entry.id, { owner: entry.owner_role, line: 0 });
  }

  const declared = new Map();
  for (const { line, number } of docLines(root, "MEMORY.md")) {
    const match = line.match(MODULE_ROOT_LINE);
    if (match) declared.set(match[1], { owner: match[2], line: number });
  }

  for (const [id, entry] of expected) {
    const found = declared.get(id);
    if (!found) {
      violations.push(`MEMORY.md: module-roots missing module-root line for \`${id}\``);
    } else if (found.owner !== entry.owner) {
      violations.push(
        `MEMORY.md:${found.line}: module-roots owner \`${found.owner}\` does not match navigation.json owner \`${entry.owner}\` for \`${id}\``,
      );
    }
  }
  for (const [id, found] of declared) {
    if (!expected.has(id)) {
      violations.push(
        `MEMORY.md:${found.line}: module-roots module root \`${id}\` not registered in navigation.json`,
      );
    }
  }
  return violations;
}

// A hand-maintained mirror of the translation keys drifts from the runtime
// bundle, because every feature has to remember to update it. The locale
// bundles are the only key authority; `src/i18n.test.ts` asserts en/zh parity.
const KEY_MANIFESTS = ["en_keys.txt", "zh_keys.txt"];

function checkKeyManifests(root) {
  return KEY_MANIFESTS.filter((file) => existsSync(path.join(root, file))).map(
    (file) =>
      `${file}: key-manifest delete this mirror; src/i18n/locales/{en,zh} is the only key authority`,
  );
}

// Every `src/**/*.tsx` file that still renders a bare `<select>`. Paths are
// repository-relative and sorted so they can be written straight into the
// baseline.
export function findRawSelectFiles(root) {
  const accept = (relative) => {
    const name = path.posix.basename(relative);
    return (
      relative.endsWith(".tsx") &&
      !name.includes(".test.") &&
      !RAW_SELECT_EXEMPT.has(relative)
    );
  };
  return listFiles(root, "src", accept)
    .filter((relative) => {
      const text = readFileText(root, relative);
      return text !== null && text.includes("<select");
    })
    .sort();
}

function checkRawSelect(root, baseline) {
  const allowed = new Set(Array.isArray(baseline.raw_select) ? baseline.raw_select : []);
  return findRawSelectFiles(root)
    .filter((relative) => !allowed.has(relative))
    .map((relative) => `${relative}: raw-select not in baseline`);
}

// Per-file count of two duplication shapes: a comparison against a known tool
// ID and an array literal listing all four known IDs. The identity module is
// the only authority for both.
export function countToolLiteralSites(text) {
  let count = 0;
  const comparison = /(?:===|!==|==|!=)\s*["'](codex|claude|opencode|antigravity)["']|["'](codex|claude|opencode|antigravity)["']\s*(?:===|!==|==|!=)/g;
  count += (text.match(comparison) ?? []).length;
  for (const array of text.match(/\[[^\[\]]*\]/g) ?? []) {
    const present = TOOL_IDS.filter((id) => array.includes(`"${id}"`) || array.includes(`'${id}'`));
    if (present.length === TOOL_IDS.length) count += 1;
  }
  return count;
}

export function findToolLiteralFiles(root) {
  const found = {};
  for (const [directory, extensions] of TOOL_LITERAL_SCOPES) {
    const accept = (relative) => {
      const name = path.posix.basename(relative);
      if (isExcludedName(name) || inTestsDirectory(relative)) return false;
      if (TOOL_LITERAL_EXEMPT.has(relative)) return false;
      return extensions.some((extension) => relative.endsWith(extension));
    };
    for (const relative of listFiles(root, directory, accept)) {
      const text = readFileText(root, relative);
      if (text === null) continue;
      const count = countToolLiteralSites(text);
      if (count > 0) found[relative] = count;
    }
  }
  return found;
}

function checkToolLiteral(root, baseline) {
  const allowed =
    baseline && typeof baseline.tool_literal === "object" && baseline.tool_literal !== null
      ? baseline.tool_literal
      : {};
  return Object.entries(findToolLiteralFiles(root))
    .filter(([relative, count]) => count > (Number.isInteger(allowed[relative]) ? allowed[relative] : 0))
    .sort(([left], [right]) => left.localeCompare(right))
    .map(
      ([relative, count]) =>
        `${relative}: tool-literal ${count} site(s) exceed baseline; read capabilities through Tool::parse`,
    );
}

function inTestsDirectory(relative) {
  return relative.split("/").slice(0, -1).includes("tests");
}

// Every tracked source file above the line limit, with its measured line count.
export function findLongFiles(root) {
  const found = [];
  const seen = new Set();
  for (const [directory, extensions] of LINE_SCOPES) {
    const accept = (relative) => {
      const name = path.posix.basename(relative);
      if (isExcludedName(name) || inTestsDirectory(relative)) return false;
      return extensions.some((extension) => relative.endsWith(extension));
    };
    for (const relative of listFiles(root, directory, accept)) {
      if (seen.has(relative)) continue;
      seen.add(relative);
      const lines = countLines(root, relative);
      if (lines > LINE_LIMIT) found.push({ path: relative, lines });
    }
  }
  return found.sort((a, b) => a.path.localeCompare(b.path));
}

function checkLineCount(root, baseline) {
  const allowed = new Set(Array.isArray(baseline.long_files) ? baseline.long_files : []);
  return findLongFiles(root)
    .filter((entry) => !allowed.has(entry.path))
    .map((entry) => `${entry.path}: line-count ${entry.lines} lines exceeds ${LINE_LIMIT}`);
}

export function checkAll(root, baseline = {}) {
  return [
    ["narration", checkNarration(root)],
    ["broken-link", checkBrokenLinks(root)],
    ["memory-size", checkMemorySize(root)],
    ["bullet-identifiers", checkBulletIdentifiers(root)],
    ["module-roots", checkModuleRoots(root)],
    ["key-manifest", checkKeyManifests(root)],
    ["raw-select", checkRawSelect(root, baseline)],
    ["tool-literal", checkToolLiteral(root, baseline)],
    ["line-count", checkLineCount(root, baseline)],
  ].map(([name, violations]) => ({ name, violations }));
}

function loadBaseline(file) {
  const text = readText(file);
  if (text === null) return {};
  try {
    const parsed = JSON.parse(text);
    return parsed && typeof parsed === "object" ? parsed : {};
  } catch {
    return {};
  }
}

function usageText() {
  return `check-agent-docs.mjs - agent documentation consistency check

Usage:
  node tools/check-agent-docs.mjs
  node tools/check-agent-docs.mjs --root <dir>
  node tools/check-agent-docs.mjs --root <dir> --baseline <file>

Options:
  --root <dir>       Repository to check (default: the repository holding this script).
  --baseline <file>  Baseline JSON (default: <root>/tools/agent-docs-baseline.json).
  --help             Print this help and exit 0.
`;
}

function parseArgs(argv) {
  const options = { root: SCRIPT_ROOT, baseline: null };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    const next = () => {
      index += 1;
      if (index >= argv.length) throw new Error(`missing value for ${arg}`);
      return argv[index];
    };
    if (arg === "--help" || arg === "-h") options.help = true;
    else if (arg === "--root") options.root = path.resolve(process.cwd(), next());
    else if (arg === "--baseline") options.baseline = path.resolve(process.cwd(), next());
    else throw new Error(`unknown argument: ${arg}`);
  }
  return options;
}

function main() {
  let options;
  try {
    options = parseArgs(process.argv.slice(2));
  } catch (error) {
    process.stderr.write(`check-agent-docs: ${error.message}\n`);
    process.stdout.write(usageText());
    process.exitCode = 2;
    return;
  }
  if (options.help) {
    process.stdout.write(usageText());
    return;
  }

  const root = options.root;
  const baseline = loadBaseline(options.baseline ?? path.join(root, BASELINE_REL));
  const results = checkAll(root, baseline);
  const failed = results.some((entry) => entry.violations.length > 0);

  let output = "";
  for (const { name, violations } of results) {
    const status = violations.length === 0 ? "ok" : `${violations.length} violation(s)`;
    output += `${name}: ${status}\n`;
    for (const violation of violations) output += `  ${violation}\n`;
  }
  process.stdout.write(output);
  process.exitCode = failed ? 1 : 0;
}

const invokedDirectly =
  process.argv[1] !== undefined && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (invokedDirectly) main();
