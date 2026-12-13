import Entities from "../../../../../Models/DatabaseModels/Index";
import BaseModel from "../../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import OwnedScopePermission from "../../../../../Server/Types/Database/Permissions/OwnedScopePermission";
import { OwnedThroughMetadata } from "../../../../../Types/Database/AccessControl/OwnedThrough";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE RUST OWNED SCOPE READS THE MODELS NODE'S DOES.
 *
 * Rust's ou-db-pg works out what a grant scoped to Owned narrows, and the
 * tables a kind's records hand their owners to (what POST
 * /<record>/record-ownership answers), from OWNED_THROUGH in
 * rust/crates/ou-db-pg/src/owned_scope.rs: every model whose records take
 * their owners from another, in AllModelTypes' order, by its table, with
 * the column its rows name that record by and the tables of the kinds it
 * takes them from - declared!(...) for a model given @OwnedThrough,
 * owner_table!(...) for an owner table of a kind in the owner table
 * registry. This holds the list to OwnedScopePermission.getOwnedThrough
 * over every model: a model that takes its owners from another, or stops
 * taking them, fails here until its line in owned_scope.rs is changed to
 * the one this prints.
 */

const REPOSITORY_DIRECTORY: string = path.resolve(
  __dirname,
  "../../../../../../..",
);
const RUST_OWNED_SCOPE_FILE: string = path.join(
  REPOSITORY_DIRECTORY,
  "rust/crates/ou-db-pg/src/owned_scope.rs",
);

const MODELS: Array<{ new (): BaseModel }> = Entities as Array<{
  new (): BaseModel;
}>;

// The table of a model class, as the Rust list names models.
const tableOf: (modelType: unknown) => string = (
  modelType: unknown,
): string => {
  return new (modelType as { new (): BaseModel })().tableName || "";
};

// One line of OWNED_THROUGH, as owned_scope.rs writes it.
const lineOf: (data: {
  isOwnerTable: boolean;
  tableName: string;
  key: string;
  parents: Array<string>;
}) => string = (data: {
  isOwnerTable: boolean;
  tableName: string;
  key: string;
  parents: Array<string>;
}): string => {
  return `${data.isOwnerTable ? "owner_table" : "declared"}!(${[
    data.tableName,
    data.key,
    ...data.parents,
  ]
    .map((text: string): string => {
      return JSON.stringify(text);
    })
    .join(", ")})`;
};

// The lines of OWNED_THROUGH in owned_scope.rs, each on one line.
const readRustLines: () => Array<string> = (): Array<string> => {
  const source: string = fs.readFileSync(RUST_OWNED_SCOPE_FILE, "utf8");
  const start: number = source.indexOf(
    "pub const OWNED_THROUGH: &[OwnedThrough] = &[",
  );
  const end: number = source.indexOf("\n];", start);

  expect(start).toBeGreaterThan(-1);
  expect(end).toBeGreaterThan(start);

  return Array.from(
    source.slice(start, end).matchAll(/\b(declared|owner_table)!\(([^)]*)\)/g),
  ).map((match: RegExpMatchArray): string => {
    const texts: Array<string> = Array.from(
      (match[2] || "").matchAll(/"((?:[^"\\]|\\.)*)"/g),
    ).map((text: RegExpMatchArray): string => {
      return JSON.parse(`"${text[1]}"`) as string;
    });

    return `${match[1]}!(${texts
      .map((text: string): string => {
        return JSON.stringify(text);
      })
      .join(", ")})`;
  });
};

describe("Rust's OWNED_THROUGH is Node's getOwnedThrough", () => {
  test("every model that takes its owners from another is listed, in AllModelTypes' order, and nothing else", () => {
    const nodeLines: Array<string> = [];

    for (const modelType of MODELS) {
      const ownedThrough: OwnedThroughMetadata | null =
        OwnedScopePermission.getOwnedThrough(modelType);

      if (!ownedThrough) {
        continue;
      }

      nodeLines.push(
        lineOf({
          isOwnerTable: OwnedScopePermission.isOwnerTable(modelType),
          tableName: tableOf(modelType),
          key: ownedThrough.fkColumn,
          parents: ownedThrough.parentModels.map(tableOf),
        }),
      );
    }

    expect(nodeLines.length).toBeGreaterThan(0);
    expect(readRustLines()).toEqual(nodeLines);
  });
});
