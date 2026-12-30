"use strict";

/*
 * Environment variable names read by OneUptime's Rust server crates (and any
 * remaining TypeScript shared modules), for ComposeSettingsByName.test.js and
 * SettingRegistry.test.js (#12878, #12879).
 */

const fs = require("fs");
const path = require("path");

// Standalone non-app Rust crates (CLI, host/K8s agents, ops CLI, probe, home,
// ingress sidecar, test/codegen tooling) whose settings do not belong on the
// Compose `app` container.
const EXCLUDED_RUST_CRATES = new Set([
  "ou-agent",
  "ou-ai-eval",
  "ou-cli",
  "ou-ops",
  "ou-probe",
  "ou-home",
  "ou-ingress",
  "ou-testkit",
  "ou-schema-ir",
  "ou-codegen",
]);

// Rust env-read call patterns with a literal UPPER_SNAKE_CASE setting name; the
// call may stand on a line of its own.
const RUST_ENV_READ =
  /\b(?:env|env_source|source|self)\s*\.(?:get|get_non_empty|get_bool|get_u64|get_usize|get_i64|get_string|var|read|parse_bool|parse_switch|parse_u64|parse_usize|parse_i64|parse_enum|parse_string|parse_duration|parse_port|parse_int)\w*\s*\(\s*"([A-Z][A-Z0-9_]{2,})"|std::env::var(?:_os)?\s*\(\s*"([A-Z][A-Z0-9_]{2,})"|\bparse_(?:boolean|whole_number|int|int_env_var|u64|usize|bool|number|enum|positive_int|duration)\w*\s*\([^,()]*,\s*"([A-Z][A-Z0-9_]{2,})"/g;

// Helper closures inside ou-config/src/{datastores,setup}.rs that read env keys.
const OU_CONFIG_HELPER_READ =
  /\b(?:text|flag|optional|trimmed|read_env|env_var|env_str|env_bool|env_u64|env_usize|env_opt)\s*\(\s*"([A-Z][A-Z0-9_]{2,})"/g;

// Strip inline Rust unit-test modules (`#[cfg(test)]`) so test fixtures are not
// counted as production environment reads.
function stripRustTests(source) {
  const idx = source.indexOf("#[cfg(test)]");

  return idx === -1 ? source : source.slice(0, idx);
}

// Every Rust app-server source file and shared TypeScript file under `root`.
function serverSourceFiles(root) {
  const files = [];

  const walk = (dir, ext) => {
    if (!fs.existsSync(dir)) {
      return;
    }

    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      if (
        [
          "target",
          "tests",
          "Tests",
          "benches",
          "examples",
          "fixtures",
          "node_modules",
          "build",
          "dist",
        ].includes(entry.name)
      ) {
        continue;
      }

      const full = path.join(dir, entry.name);

      if (entry.isDirectory()) {
        walk(full, ext);
      } else if (
        entry.name.endsWith(ext) &&
        entry.name !== `tests${ext}` &&
        entry.name !== `test${ext}` &&
        !entry.name.endsWith(`_test${ext}`) &&
        !entry.name.endsWith(`_tests${ext}`) &&
        !entry.name.endsWith(`.test${ext}`) &&
        !entry.name.endsWith(".d.ts")
      ) {
        files.push(full);
      }
    }
  };

  const cratesDir = path.join(root, "rust", "crates");

  if (fs.existsSync(cratesDir)) {
    for (const entry of fs.readdirSync(cratesDir, { withFileTypes: true })) {
      if (entry.isDirectory() && !EXCLUDED_RUST_CRATES.has(entry.name)) {
        walk(path.join(cratesDir, entry.name, "src"), ".rs");
      }
    }
  }

  walk(path.join(root, "rust", "bins", "oneuptime", "src"), ".rs");
  walk(path.join(root, "ee", "Rust"), ".rs");
  walk(path.join(root, "packages", "Common", "Types"), ".ts");
  walk(path.join(root, "packages", "Common", "Utils"), ".ts");

  return files.sort();
}

function serverEnvironmentReads(_ts, files) {
  const names = new Map();
  const readers = new Map();
  const unresolved = [];
  let parsedCount = 0;

  const add = (name, file) => {
    if (!names.has(name)) {
      names.set(name, new Set());
    }

    names.get(name).add(file);
  };

  for (const file of files) {
    const raw = fs.readFileSync(file, "utf8");
    parsedCount += 1;

    if (file.endsWith(".rs")) {
      const text = stripRustTests(raw);
      const isOuConfig = file.includes(
        `${path.sep}ou-config${path.sep}src${path.sep}`,
      );

      for (const match of text.matchAll(RUST_ENV_READ)) {
        const name = match[1] || match[2] || match[3];

        if (name) {
          add(name, file);
        }
      }

      if (isOuConfig) {
        for (const match of text.matchAll(OU_CONFIG_HELPER_READ)) {
          add(match[1], file);
        }

        if (text.includes("pub const SECRETS_READ_FROM_FILES")) {
          const section = text
            .split("pub const SECRETS_READ_FROM_FILES: &[&str] = &[")[1]
            .split("];")[0];

          for (const match of section.matchAll(/"([A-Z0-9_]+)"/g)) {
            add(match[1], file);
          }
        }
      }
    } else if (file.endsWith(".ts")) {
      for (const match of raw.matchAll(
        /\bprocess\.env(?:\.([A-Z][A-Z0-9_]{2,})|\[\s*["']([A-Z][A-Z0-9_]{2,})["']\s*\])/g,
      )) {
        add(match[1] || match[2], file);
      }
    }
  }

  return { names, readers, unresolved, parsedCount };
}

module.exports = { serverEnvironmentReads, serverSourceFiles };
