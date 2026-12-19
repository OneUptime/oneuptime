#!/usr/bin/env node
"use strict";

/*
 * Writes down, for the Rust server, what a cloud connection's read keeps of
 * each resource it reads (#14927, CloudResourceReadings): which readings a
 * resource of each type keeps (getCloudReadingKeysForType and the Azure
 * alert templates' readings, isCloudReadingKeyOfType), how long one read
 * less often than every read is held (getCloudReadingHoldMs), which
 * inventory properties its rules read (getCloudHealthPropertyPaths), and
 * the rules its health is judged by (CLOUD_HEALTH_RULES). The Dashboard
 * keeps reading the TypeScript; the server's read reads this.
 *
 * Each rule is written as the rule maker it was made with and what it was
 * made of: the module's rule makers are wrapped while it loads, and the
 * innermost one a rule came from names it (cpuHigh is a percentAtOrAbove).
 * A rule written out by hand is written as "inline", with the readings it
 * judges: the server judges each of those by the type and readings.
 *
 *   node Scripts/RustCodegen/GenerateCloudHealthCatalog.js
 *
 * writes rust/crates/ou-domain-core/src/cloud_reads/health_catalog.json.
 * Run it after changing the TypeScript.
 */

const fs = require("fs");
const Module = require("module");
const path = require("path");
const ts = require("typescript");

const REPO_ROOT = path.resolve(__dirname, "../..");
const COMMON = path.join(REPO_ROOT, "packages/Common");
const HEALTH = path.join(COMMON, "Types/Cloud/CloudResourceHealth.ts");
const OUT = path.join(
  REPO_ROOT,
  "rust/crates/ou-domain-core/src/cloud_reads/health_catalog.json",
);

// The rule makers of CloudResourceHealth.ts whose rules the server judges.
const RULE_MAKERS = [
  "failsWhenAboveZero",
  "failsWhenZero",
  "warnsWhenAboveZero",
  "warnsOnCount",
  "warnsWhenAnyAboveZero",
  "percentAtOrAbove",
  "percentBelow",
  "failedShare",
  "failedPercent",
  "backlogAge",
  "storageFromFreeBytes",
  "storagePercent",
  "cpuHigh",
  "memoryHigh",
  "availability",
];

/*
 * The module's source with each rule maker wrapped: the rule it makes says
 * which maker made it and of what, the innermost first.
 */
function withNamedRules(source) {
  let wrapped = source;

  for (const name of RULE_MAKERS) {
    const declaration = new RegExp(`\\nfunction ${name}\\(`);

    if (!declaration.test(wrapped)) {
      throw new Error(`CloudResourceHealth.ts has no rule maker ${name}.`);
    }

    wrapped = wrapped.replace(declaration, `\nfunction ${name}__made(`);
    wrapped += `
function ${name}(...args: Array<any>): any {
  const rule: any = (${name}__made as any)(...args);
  if (!rule.__made) {
    rule.__made = { kind: "${name}", args };
  }
  return rule;
}
`;
  }

  return wrapped;
}

Module._extensions[".ts"] = (module, filename) => {
  const source = fs.readFileSync(filename, "utf8");
  const compiled = ts.transpileModule(
    filename === HEALTH ? withNamedRules(source) : source,
    {
      compilerOptions: {
        module: ts.ModuleKind.CommonJS,
        target: ts.ScriptTarget.ES2022,
        esModuleInterop: true,
        // The models the alert templates import are decorated as the server's are.
        experimentalDecorators: true,
      },
      fileName: filename,
    },
  ).outputText;

  module._compile(compiled, filename);
};

const health = require(HEALTH);
const readingKeys = require(
  path.join(COMMON, "Types/Cloud/CloudReadingKeys.ts"),
);
const alertTemplates = require(
  path.join(COMMON, "Types/Monitor/CloudAlertTemplates.ts"),
);

function typeKey(provider, type) {
  return `${provider.toLowerCase()}|${type.toLowerCase()}`;
}

// Every type something is kept or judged of, by its provider.
function allTypes() {
  const types = new Map();
  const add = (provider, type) => {
    types.set(typeKey(provider, type), { provider, type });
  };

  for (const entry of health.CLOUD_HEALTH_RULES) {
    for (const type of entry.types) {
      add(entry.provider, type);
    }
  }

  for (const entry of health.CLOUD_HEADLINE_READINGS) {
    for (const type of entry.types) {
      add(entry.provider, type);
    }
  }

  for (const template of alertTemplates.getAllCloudAlertTemplates()) {
    for (const type of template.resourceTypes || []) {
      add(template.provider, type);
    }
  }

  return Array.from(types.values()).sort((a, b) => {
    return typeKey(a.provider, a.type) < typeKey(b.provider, b.type) ? -1 : 1;
  });
}

function writeRule(rule) {
  const made = rule.__made;

  return {
    kind: made ? made.kind : "inline",
    ...(made ? { args: made.args } : {}),
    readings: rule.readings,
    ...(rule.properties && rule.properties.length > 0
      ? { properties: rule.properties }
      : {}),
  };
}

function writeCatalog() {
  const types = allTypes().map(({ provider, type }) => {
    const keys = new Set(health.getCloudReadingKeysForType(provider, type));

    for (const key of alertTemplates.getCloudAlertTemplateReadingKeys({
      provider,
      resourceType: type,
    })) {
      keys.add(key);
    }

    const holds = {};

    for (const key of keys) {
      const holdMs = health.getCloudReadingHoldMs({ provider, type, key });

      if (holdMs !== null) {
        holds[key] = holdMs;
      }
    }

    // Kept and judged with the type's other readings: a held reading never is a key alone.
    for (const reading of Object.keys(holds)) {
      keys.add(reading);
    }

    const rules = [];

    for (const entry of health.CLOUD_HEALTH_RULES) {
      if (
        entry.provider === provider &&
        entry.types.some((candidate) => {
          return candidate.toLowerCase() === type.toLowerCase();
        })
      ) {
        rules.push(...entry.rules.map(writeRule));
      }
    }

    return {
      provider,
      type,
      readingKeys: Array.from(keys).sort(),
      ...(Object.keys(holds).length > 0 ? { holds } : {}),
      ...(rules.length > 0 ? { rules } : {}),
    };
  });

  return {
    staleMs: health.CLOUD_READINGS_STALE_MS,
    highestOfTheirSeries: [["gcp", health.GCP_OPS_AGENT_DISK_KEY]].filter(
      ([provider, key]) => {
        return health.isCloudReadingTheHighestOfItsSeries(provider, key);
      },
    ),
    types,
  };
}

const catalog = writeCatalog();

// Each type's keys are what isCloudReadingKeyOfType answers for it.
for (const entry of catalog.types) {
  for (const key of entry.readingKeys) {
    if (
      !readingKeys.isCloudReadingKeyOfType({
        provider: entry.provider,
        resourceType: entry.type,
        key,
      }) &&
      !(entry.holds && entry.holds[key] !== undefined)
    ) {
      throw new Error(`${entry.provider} ${entry.type}: ${key} is not kept.`);
    }
  }
}

fs.writeFileSync(OUT, `${JSON.stringify(catalog, null, 1)}\n`);

// eslint-disable-next-line no-console
console.log(`Wrote ${path.relative(REPO_ROOT, OUT)}`);
