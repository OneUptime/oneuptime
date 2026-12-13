import DatabaseBaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseService from "../../../../Server/Services/DatabaseService";
import LabelAndOwnerRuleBaseService from "../../../../Server/Services/LabelAndOwnerRuleBaseService";
import { describe, expect, jest, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE RUST DATABASE LAYER RUNS A BASE CLASS'S HOOKS ON THE TABLES NODE DOES.
 *
 * A Node service that extends one of the generic base classes below runs
 * that class's hooks whether it overrides anything or not. Rust's
 * ou-model-hooks registers each base class's hooks under the tables listed
 * in its source (PgHookRegistry::register_base), beneath whatever hooks the
 * table's own crate registers. This holds each list to the services that
 * extend the class, as they load: a service that starts or stops extending
 * one fails here until the list says so too.
 */

const REPOSITORY_DIRECTORY: string = path.resolve(
  __dirname,
  "../../../../../..",
);
const SERVICES_DIRECTORY: string = path.resolve(
  __dirname,
  "../../../../Server/Services",
);

interface BaseClassList {
  // The Node base class.
  baseClass: abstract new (...args: Array<never>) => unknown;
  // The Rust file and the constant that list its tables.
  file: string;
  constant: string;
}

const BASE_CLASS_LISTS: Array<BaseClassList> = [
  {
    baseClass: LabelAndOwnerRuleBaseService,
    file: "rust/crates/ou-model-hooks/src/label_and_owner_rules.rs",
    constant: "LABEL_AND_OWNER_RULE_TABLES",
  },
];

// A Rust string literal's text.
const STRING_LITERAL: RegExp = /"((?:[^"\\]|\\.)*)"/g;

// The tables a Rust constant lists: `pub const NAME: [&str; N] = [ "A", "B" ];`.
function readRustTables(list: BaseClassList): Array<string> {
  const source: string = fs.readFileSync(
    path.join(REPOSITORY_DIRECTORY, list.file),
    "utf8",
  );
  const start: number = source.indexOf(`pub const ${list.constant}:`);

  if (start < 0) {
    throw new Error(`${list.file} does not define ${list.constant}`);
  }

  const body: string = source.slice(
    source.indexOf("= [", start),
    source.indexOf("];", start),
  );

  return Array.from(body.matchAll(STRING_LITERAL)).map(
    (match: RegExpMatchArray): string => {
      return JSON.parse(`"${match[1]!}"`) as string;
    },
  );
}

// A service file exports its instance as its default.
const DEFAULT_EXPORT: RegExp = /^export default\b/m;

// Every service instance Node exports.
function loadServices(): Array<DatabaseService<DatabaseBaseModel>> {
  return fs
    .readdirSync(SERVICES_DIRECTORY)
    .filter((file: string): boolean => {
      return (
        file.endsWith(".ts") &&
        DEFAULT_EXPORT.test(
          fs.readFileSync(path.join(SERVICES_DIRECTORY, file), "utf8"),
        )
      );
    })
    .map((file: string): unknown => {
      return (
        jest.requireActual(path.join(SERVICES_DIRECTORY, file)) as {
          default: unknown;
        }
      ).default;
    })
    .filter(
      (service: unknown): service is DatabaseService<DatabaseBaseModel> => {
        return service instanceof DatabaseService;
      },
    );
}

function sorted(names: Array<string>): Array<string> {
  return [...names].sort((a: string, b: string): number => {
    return a < b ? -1 : a > b ? 1 : 0;
  });
}

describe("RustBaseClassTablesGuard", () => {
  const services: Array<DatabaseService<DatabaseBaseModel>> = loadServices();

  for (const list of BASE_CLASS_LISTS) {
    test(`${list.constant} lists the tables of every ${list.baseClass.name} subclass, in order`, () => {
      const rustTables: Array<string> = readRustTables(list);
      const nodeTables: Array<string> = services
        .filter((service: DatabaseService<DatabaseBaseModel>): boolean => {
          return service instanceof list.baseClass;
        })
        .map((service: DatabaseService<DatabaseBaseModel>): string => {
          return service.getModel().tableName as string;
        });

      expect(rustTables.length).toBeGreaterThan(0);
      // Rust finds a table by a binary search of the list.
      expect(rustTables).toEqual(sorted(rustTables));
      expect(new Set(rustTables).size).toBe(rustTables.length);
      expect(rustTables).toEqual(sorted(nodeTables));
    });
  }
});
