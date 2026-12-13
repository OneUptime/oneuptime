#!/usr/bin/env node
"use strict";
/*
 * Writes rust/crates/ou-db-pg/src/project_reference_tables.rs from Node's
 * sources: the table of every service that extends ProjectReferencesService
 * (itself or through a base class such as LabelAndOwnerRuleBaseService), and
 * for each table what the Rust check needs to do what the service's
 * onBeforeCreate and onBeforeUpdate do:
 *
 *   - the references ProjectReferenceCheck.getReferenceColumns reads from the
 *     model: each list, and each relation with an ID column that is neither
 *     the tenant's nor one the server stamps, to a model with a project of its
 *     own or to a person;
 *   - whether the check also holds OneUptime's own writes (checksServerWrites);
 *   - every relation and list the service may check itself, on some write
 *     (getRelationsCheckedByService, getListsCheckedByService): the Rust check
 *     leaves one of these to the table's hooks only when they say they check
 *     it;
 *   - the JSON columns the service names records in (getJsonReferenceColumns).
 *
 * Run it after a model or a service changes:
 *
 *     node Scripts/RustCodegen/GenerateProjectReferenceTables.js
 *
 * packages/Common/Tests/Server/Utils/Database/RustProjectReferenceTablesGuard.test.ts
 * fails while the file and Node's services differ.
 */
const { spawnSync } = require("child_process");
const fs = require("fs");
const path = require("path");

const ROOT = path.resolve(__dirname, "../..");
const SERVICES = path.join(ROOT, "packages/Common/Server/Services");
const BASE_FILE = path.join(SERVICES, "ProjectReferencesService.ts");
const AFFECTED_RESOURCES = path.join(
  ROOT,
  "packages/Common/Server/Utils/Database/AffectedResourceRelations.ts",
);
const OUTPUT = path.join(
  ROOT,
  "rust/crates/ou-db-pg/src/project_reference_tables.rs",
);
const MEANING_KEYS_FILE = path.join(
  ROOT,
  "packages/Common/Types/MeaningKeys.ts",
);

// ProjectReferenceCheck's SERVER_STAMPED_ID_COLUMNS.
const SERVER_STAMPED_ID_COLUMNS = [
  "createdByUserId",
  "archivedByUserId",
  "lastModifiedByUserId",
];

const CLASS_PATTERN =
  /(?:export\s+)?(default\s+)?(?:abstract\s+)?class\s+(\w+)(?:<[^{]*?>)?\s+extends\s+(\w+)\s*(?:<\s*([\w.]+))?/g;
const DEFAULT_IMPORT_PATTERN =
  /import\s+(\w+)(?:\s*,\s*\{[^}]*\})?\s+from\s+"([^"]+)"/g;
const NAMED_IMPORT_PATTERN =
  /import\s+(?:\w+\s*,\s*)?\{([^}]*)\}\s+from\s+"([^"]+)"/g;
const STRING_PATTERN = /"((?:[^"\\]|\\.)*)"/g;

const sources = new Map();

function read(file) {
  if (!sources.has(file)) {
    sources.set(file, fs.readFileSync(file, "utf8"));
  }
  return sources.get(file);
}

/*
 * TableColumn's withTitleAsItsWord: a column whose title names its meaning
 * ("Table (database object)", one of MeaningKeys' MEANING_KEYS) is named by
 * its word ("Table").
 */
function titleAsItsWord(title) {
  if (!title) {
    return title;
  }
  const source = read(MEANING_KEYS_FILE);
  const start = source.indexOf("export const MEANING_KEYS");
  const end = source.indexOf("];", start);
  if (start < 0 || end < 0) {
    throw new Error(`${MEANING_KEYS_FILE}: MEANING_KEYS is not where it was`);
  }
  const listed = source
    .slice(start, end)
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .replace(/\/\/[^\n]*/g, "");
  const keys = Array.from(listed.matchAll(STRING_PATTERN), (match) => {
    return JSON.parse(`"${match[1]}"`);
  });
  if (!keys.includes(title)) {
    return title;
  }
  // MeaningKeys' MEANING_KEY_PATTERN.
  const word = title.match(/^(\S(?:.*\S)?) \(([^()]+)\)$/);
  return word ? word[1] : title;
}

function walk(directory) {
  const files = [];
  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const full = path.join(directory, entry.name);
    if (entry.isDirectory()) {
      files.push(...walk(full));
    } else if (entry.name.endsWith(".ts")) {
      files.push(full);
    }
  }
  return files.sort();
}

// Identifier -> { file, exported }, exported null for a default import.
function importsOf(source, directory) {
  const found = new Map();
  for (const [, name, module] of source.matchAll(DEFAULT_IMPORT_PATTERN)) {
    found.set(name, {
      file: `${path.resolve(directory, module)}.ts`,
      exported: null,
    });
  }
  for (const [, names, module] of source.matchAll(NAMED_IMPORT_PATTERN)) {
    for (const entry of names.split(",")) {
      const parts = entry.trim().split(/\s+as\s+/);
      if (parts[0]) {
        found.set(parts[parts.length - 1], {
          file: `${path.resolve(directory, module)}.ts`,
          exported: parts[0],
        });
      }
    }
  }
  return found;
}

// The text from an opening brace or bracket at `start` to its match.
function balanced(source, start) {
  const open = source[start];
  const close = open === "{" ? "}" : open === "[" ? "]" : ")";
  let depth = 0;
  let quote = null;
  for (let i = start; i < source.length; i++) {
    const c = source[i];
    if (quote) {
      if (c === "\\") {
        i++;
      } else if (c === quote) {
        quote = null;
      }
    } else if (c === '"' || c === "'" || c === "`") {
      quote = c;
    } else if (c === open) {
      depth++;
    } else if (c === close) {
      depth--;
      if (depth === 0) {
        return source.slice(start, i + 1);
      }
    }
  }
  return source.slice(start);
}

function stringField(text, field) {
  const match = text.match(
    new RegExp(`\\b${field}:\\s*"((?:[^"\\\\]|\\\\.)*)"`),
  );
  return match ? match[1].replace(/\\"/g, '"') : null;
}

// Every service class: its base class, the model it serves, its source.
function serviceClasses() {
  const classes = new Map();
  for (const file of walk(SERVICES)) {
    const source = read(file);
    const imports = importsOf(source, path.dirname(file));
    for (const match of source.matchAll(CLASS_PATTERN)) {
      const [, isDefault, name, base, model] = match;
      const imported = imports.get(base);
      classes.set(`${file}#${name}`, {
        file,
        name,
        isDefault: Boolean(isDefault),
        base: imported
          ? { file: imported.file, name: imported.exported }
          : { file, name: base },
        model,
        imports,
        source,
        start: match.index,
        end: source.length,
      });
    }
  }
  // A class ends where the next one of its file starts.
  const byFile = new Map();
  for (const info of classes.values()) {
    byFile.set(info.file, [...(byFile.get(info.file) || []), info]);
  }
  for (const infos of byFile.values()) {
    infos.sort((a, b) => {
      return a.start - b.start;
    });
    infos.forEach((info, index) => {
      if (index + 1 < infos.length) {
        info.end = infos[index + 1].start;
      }
    });
  }
  // A default import names the class its file exports as default.
  const defaults = new Map();
  for (const info of classes.values()) {
    if (info.isDefault) {
      defaults.set(info.file, info.name);
    }
  }
  for (const info of classes.values()) {
    if (info.base.name === null) {
      info.base.name = defaults.get(info.base.file) || "";
    }
  }
  return classes;
}

// The class and each class above it, up to ProjectReferencesService; null for
// a class that does not extend it.
function chainToBase(key, classes) {
  const chain = [];
  let current = classes.get(key);
  while (current) {
    chain.push(current);
    if (current.base.file === BASE_FILE) {
      return chain;
    }
    current = classes.get(`${current.base.file}#${current.base.name}`);
  }
  return null;
}

// The body of `method` as `info`'s class declares it, if it does.
function methodBody(info, method) {
  const pattern = new RegExp(
    `(?:protected|public|private)\\s+(?:override\\s+)?(?:async\\s+)?${method}\\s*\\(`,
    "g",
  );
  pattern.lastIndex = info.start;
  const match = pattern.exec(info.source);
  if (!match || match.index >= info.end) {
    return null;
  }
  const parameters = balanced(info.source, match.index + match[0].length - 1);
  const bodyStart = info.source.indexOf(
    "{",
    match.index + match[0].length - 1 + parameters.length,
  );
  return balanced(info.source, bodyStart);
}

// The string literals of `text`, through any `...NAME` it spreads.
function literalsOf(text, file, seen = new Set()) {
  const found = [...text.matchAll(STRING_PATTERN)].map((match) => {
    return match[1];
  });
  for (const [, name] of text.matchAll(/\.\.\.([A-Z_][A-Z0-9_]*)\b/g)) {
    const defined = definitionOf(name, file);
    if (defined && !seen.has(`${defined.file}#${name}`)) {
      seen.add(`${defined.file}#${name}`);
      found.push(...literalsOf(defined.text, defined.file, seen));
    }
  }
  return found;
}

// The array a constant `name` is set to, in `file` or the file it comes from.
function definitionOf(name, file) {
  const source = read(file);
  const local = source.match(
    new RegExp(`const\\s+${name}\\s*(?::[^=]+)?=\\s*\\[`),
  );
  if (local) {
    return {
      file,
      text: balanced(source, local.index + local[0].length - 1),
    };
  }
  const imported = importsOf(source, path.dirname(file)).get(name);
  return imported
    ? definitionOf(imported.exported || name, imported.file)
    : null;
}

// The list columns AffectedResourceRelations names, every model's.
function affectedResourceColumns() {
  const source = read(AFFECTED_RESOURCES);
  const start = source.indexOf("function getAllAffectedResourceRelations");
  const body = balanced(source, source.indexOf("[", start));
  return [...body.matchAll(/column:\s*"(\w+)"/g)].map((match) => {
    return match[1];
  });
}

class Model {
  constructor(file) {
    this.file = file;
    this.source = read(file);
    const entity = this.source.match(/@Entity\(\{\s*name:\s*"(\w+)"/);
    this.table = entity ? entity[1] : null;
    const tenant = this.source.match(/@TenantColumn\(\s*"(\w+)"\s*\)/);
    this.tenantColumn = tenant ? tenant[1] : null;
    const metadata = this.source.match(/@TableMetadata\(\{/);
    this.singularName = metadata
      ? stringField(
          balanced(this.source, metadata.index + metadata[0].length - 1),
          "singularName",
        )
      : null;
    this.imports = importsOf(this.source, path.dirname(file));
    const own = this.source.match(/export\s+default\s+class\s+(\w+)/);
    if (own && !this.imports.has(own[1])) {
      // A relation to the model's own rows (a comment's thread).
      this.imports.set(own[1], { file, exported: null });
    }
    // The columns of the class it extends come first, as Node reads them.
    const base = this.source.match(/class\s+\w+\s+extends\s+(\w+)/);
    const baseImport = base ? this.imports.get(base[1]) : null;
    const baseModel = baseImport ? modelAt(baseImport.file) : null;
    this.columns = baseModel ? [...baseModel.columns] : [];
    for (const match of this.source.matchAll(/@TableColumn\(\{/g)) {
      const text = balanced(this.source, match.index + match[0].length - 1);
      const property = /\n\s*public\s+(\w+)\??\s*:/g;
      property.lastIndex = match.index + text.length;
      const declared = property.exec(this.source);
      if (declared) {
        this.columns.push({ name: declared[1], text, imports: this.imports });
      }
    }
  }

  hasColumn(name) {
    return this.columns.some((column) => {
      return column.name === name;
    });
  }
}

const models = new Map();

function modelAt(file) {
  if (!models.has(file)) {
    models.set(file, fs.existsSync(file) ? new Model(file) : null);
  }
  return models.get(file);
}

// ProjectReferenceCheck.getReferenceColumns, read from the model's source.
function referenceColumns(model) {
  const columns = [];
  for (const { name, text, imports } of model.columns) {
    const type = text.match(/type:\s*TableColumnType\.(\w+)/);
    // A lazy modelTypeThunk is read as the modelType it returns.
    const modelType =
      text.match(/modelType:\s*(\w+)/) ||
      text.match(
        /modelTypeThunk:\s*\(\)\s*=>\s*(?:\{\s*return\s+(\w+)\s*;?\s*\}|(\w+))/,
      );
    if (!type || !modelType) {
      continue;
    }
    modelType[1] = modelType[1] || modelType[2];
    const isList = type[1] === "EntityArray";
    const isRelation = type[1] === "Entity";
    if (!isList && !isRelation) {
      continue;
    }
    let idColumn = stringField(text, "manyToOneRelationColumn");
    if (
      isRelation &&
      (!idColumn ||
        idColumn === model.tenantColumn ||
        SERVER_STAMPED_ID_COLUMNS.includes(idColumn))
    ) {
      continue;
    }
    const imported = imports.get(modelType[1]);
    const target = imported ? modelAt(imported.file) : null;
    if (!target || !target.table) {
      throw new Error(`${model.file}: no model for ${name}'s ${modelType[1]}`);
    }
    if (target.table !== "User" && !target.tenantColumn) {
      continue;
    }
    // RelationNames.getIdColumn
    if (isRelation && idColumn === name && model.hasColumn(`${name}Id`)) {
      idColumn = `${name}Id`;
    }
    columns.push({
      column: name,
      idColumn: isRelation ? idColumn : null,
      isList,
      modelName:
        titleAsItsWord(stringField(text, "title")) ||
        target.singularName ||
        name,
      target: target.table,
    });
  }
  return columns;
}

// What the nearest class of `chain` that declares `method` makes of it.
function nearest(chain, method) {
  for (const info of chain) {
    const body = methodBody(info, method);
    if (body !== null) {
      return { info, body };
    }
  }
  return null;
}

function checksServerWrites(chain) {
  const found = nearest(chain, "checksServerWrites");
  if (!found) {
    return true;
  }
  const answer = found.body
    .replace(/\/\*[\s\S]*?\*\/|\/\/[^\n]*/g, "")
    .match(/^\{\s*return\s+(true|false)\s*;\s*\}$/);
  if (!answer) {
    throw new Error(
      `${found.info.file}: checksServerWrites() is more than a literal; write its answer here by hand`,
    );
  }
  return answer[1] === "true";
}

function checkedByService(chain, model, affected) {
  const names = new Set();
  for (const info of chain) {
    for (const method of [
      "getRelationsCheckedByService",
      "getListsCheckedByService",
    ]) {
      const body = methodBody(info, method);
      if (body === null) {
        continue;
      }
      for (const literal of literalsOf(body, info.file)) {
        if (model.hasColumn(literal)) {
          names.add(literal);
        }
      }
      if (body.includes("getAffectedResourceColumns(")) {
        for (const column of affected) {
          if (model.hasColumn(column)) {
            names.add(column);
          }
        }
      }
    }
  }
  return [...names].sort();
}

function jsonReferenceColumns(chain) {
  const found = nearest(chain, "getJsonReferenceColumns");
  if (!found) {
    return [];
  }
  return [...found.body.matchAll(/column:\s*"(\w+)"/g)].map((match) => {
    return match[1];
  });
}

function rustString(value) {
  return JSON.stringify(value);
}

function rustList(values) {
  return `&[${values.map(rustString).join(", ")}]`;
}

function main() {
  const classes = serviceClasses();
  const affected = affectedResourceColumns();
  const tables = new Map();
  for (const [key, info] of classes) {
    const chain = info.model ? chainToBase(key, classes) : null;
    const imported = chain ? info.imports.get(info.model) : null;
    const model = imported ? modelAt(imported.file) : null;
    if (!model || !model.table) {
      continue;
    }
    if (tables.has(model.table)) {
      throw new Error(
        `${model.table} has two services that check references: ${tables.get(model.table).file} and ${info.file}. Say here which one the Rust check follows.`,
      );
    }
    tables.set(model.table, {
      file: info.file,
      model,
      checksServerWrites: checksServerWrites(chain),
      checkedByService: checkedByService(chain, model, affected),
      jsonColumns: jsonReferenceColumns(chain),
    });
  }

  const lines = [
    "//! The tables whose Node service extends `ProjectReferencesService`, each with what the",
    "//! check needs of it. Written by `Scripts/RustCodegen/GenerateProjectReferenceTables.js`",
    "//! from Node's sources: run it after a model or a service changes (Node's",
    "//! `RustProjectReferenceTablesGuard` test says when).",
    "",
    "use crate::project_references::{ProjectReferenceTable, ReferenceColumn};",
    "",
    "/// Every table the check covers, by name.",
    "pub(crate) static PROJECT_REFERENCE_TABLES: &[ProjectReferenceTable] = &[",
  ];
  for (const table of [...tables.keys()].sort()) {
    const entry = tables.get(table);
    lines.push("    ProjectReferenceTable {");
    lines.push(`        table: ${rustString(table)},`);
    lines.push(`        checks_server_writes: ${entry.checksServerWrites},`);
    const columns = referenceColumns(entry.model);
    if (columns.length === 0) {
      lines.push("        columns: &[],");
    } else {
      lines.push("        columns: &[");
      for (const column of columns) {
        lines.push("            ReferenceColumn {");
        lines.push(`                column: ${rustString(column.column)},`);
        lines.push(
          `                id_column: ${column.idColumn ? `Some(${rustString(column.idColumn)})` : "None"},`,
        );
        lines.push(`                is_list: ${column.isList},`);
        lines.push(
          `                model_name: ${rustString(column.modelName)},`,
        );
        lines.push(`                target: ${rustString(column.target)},`);
        lines.push("            },");
      }
      lines.push("        ],");
    }
    lines.push(
      `        checked_by_service: ${rustList(entry.checkedByService)},`,
    );
    lines.push(`        json_columns: ${rustList(entry.jsonColumns)},`);
    lines.push("    },");
  }
  lines.push("];");
  fs.writeFileSync(OUTPUT, `${lines.join("\n")}\n`);
  // As `cargo fmt` leaves it, so the workspace's format check passes.
  const formatted = spawnSync("rustfmt", ["--edition", "2021", OUTPUT], {
    stdio: "inherit",
  });
  if (formatted.status !== 0) {
    throw new Error(
      `rustfmt could not format ${OUTPUT}: install Rust's toolchain (rust/rust-toolchain.toml) and run this again`,
    );
  }
  process.stdout.write(
    `${tables.size} tables written to ${path.relative(ROOT, OUTPUT)}\n`,
  );
}

main();
