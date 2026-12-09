"use strict";

/*
 * Checks what a doctor printed with --json against
 * Scripts/Install/DoctorReport.schema.json (#12821), so the tests of
 * npm run doctor, diagnose.sh and the quickstart's doctor hold all three to
 * the one shape. It reads the part of JSON Schema (draft-07) that file uses
 * - type, const, enum, pattern, minLength, required, properties,
 * additionalProperties: false, items, and $ref to its own definitions - so
 * the tests need no validator package; keywordsBeyond() names any other the
 * file comes to use, which would otherwise be passed over unread.
 */

const fs = require("fs");
const path = require("path");

const SCHEMA_PATH = path.resolve(
  __dirname,
  "../../../Scripts/Install/DoctorReport.schema.json",
);
const SCHEMA = JSON.parse(fs.readFileSync(SCHEMA_PATH, "utf8"));

const KNOWN_KEYWORDS = [
  "$schema",
  "$id",
  "$ref",
  "title",
  "description",
  "type",
  "const",
  "enum",
  "pattern",
  "minLength",
  "required",
  "properties",
  "additionalProperties",
  "items",
  "definitions",
];

const typeOf = (value) => {
  if (value === null) {
    return "null";
  }

  if (Array.isArray(value)) {
    return "array";
  }

  if (typeof value === "number") {
    return Number.isInteger(value) ? "integer" : "number";
  }

  return typeof value;
};

const isOfType = (value, type) => {
  const actual = typeOf(value);

  return actual === type || (type === "number" && actual === "integer");
};

// What does not match `schema`, one line each, `where` naming the place.
const problemsOf = (value, schema, where) => {
  if (schema.$ref) {
    return problemsOf(
      value,
      SCHEMA.definitions[schema.$ref.replace("#/definitions/", "")],
      where,
    );
  }

  if (schema.type !== undefined) {
    const types = [].concat(schema.type);

    if (
      !types.some((type) => {
        return isOfType(value, type);
      })
    ) {
      return [`${where} is ${typeOf(value)}, not ${types.join(" or ")}`];
    }
  }

  const problems = [];

  if (schema.const !== undefined && value !== schema.const) {
    problems.push(
      `${where} is ${JSON.stringify(value)}, not ${JSON.stringify(schema.const)}`,
    );
  }

  if (schema.enum !== undefined && schema.enum.indexOf(value) === -1) {
    problems.push(
      `${where} is ${JSON.stringify(value)}, none of ${JSON.stringify(schema.enum)}`,
    );
  }

  if (typeof value === "string") {
    if (schema.pattern && !new RegExp(schema.pattern).test(value)) {
      problems.push(
        `${where} is ${JSON.stringify(value)}, not of the form ${schema.pattern}`,
      );
    }

    if (schema.minLength !== undefined && value.length < schema.minLength) {
      problems.push(`${where} is shorter than ${schema.minLength}`);
    }
  }

  if (typeOf(value) === "object") {
    for (const name of schema.required || []) {
      if (!Object.prototype.hasOwnProperty.call(value, name)) {
        problems.push(`${where}.${name} is missing`);
      }
    }

    for (const name of Object.keys(value)) {
      if (schema.properties && schema.properties[name]) {
        problems.push(
          ...problemsOf(
            value[name],
            schema.properties[name],
            `${where}.${name}`,
          ),
        );
      } else if (schema.additionalProperties === false) {
        problems.push(`${where}.${name} is not in the schema`);
      }
    }
  }

  if (Array.isArray(value) && schema.items) {
    value.forEach((item, index) => {
      problems.push(...problemsOf(item, schema.items, `${where}[${index}]`));
    });
  }

  return problems;
};

// Pure: what in `report` does not match the schema; empty when it all does.
const reportProblemsOf = (report) => {
  return problemsOf(report, SCHEMA, "report");
};

// The keywords the schema uses that problemsOf does not read.
const keywordsBeyond = () => {
  const beyond = [];
  const walk = (schema, within) => {
    for (const keyword of Object.keys(schema)) {
      if (KNOWN_KEYWORDS.indexOf(keyword) === -1) {
        beyond.push(`${within}.${keyword}`);
      }
    }

    for (const group of ["properties", "definitions"]) {
      for (const name of Object.keys(schema[group] || {})) {
        walk(schema[group][name], `${within}.${group}.${name}`);
      }
    }

    if (schema.items) {
      walk(schema.items, `${within}.items`);
    }
  };

  walk(SCHEMA, "schema");

  return beyond;
};

module.exports = {
  SCHEMA,
  SCHEMA_PATH,
  reportProblemsOf,
  keywordsBeyond,
};
