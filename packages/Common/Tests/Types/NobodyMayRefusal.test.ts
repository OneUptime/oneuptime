import PermissionRefusalUtil from "../../Types/PermissionRefusal";
import { meetsErrorMessageRule } from "../../Types/Exception/ErrorMessageRule";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { readRustModuleSource } from "../Helpers/RustSource";

/*
 * AN OPERATION NO PERMISSION ALLOWS, AS A SENTENCE (#7276).
 *
 * A table whose permission list for an operation is empty - an alert's
 * feed is never updated, an invoice never created or deleted, through the
 * Dashboard or the API - refused with "update on Alert Feed is not
 * allowed.": the operation in lower case first, and nothing about why. It
 * says now that nobody may, and that OneUptime keeps such records itself.
 */

describe("an operation no permission allows", () => {
  test.each([
    [
      "update",
      "Alert Feed",
      "Alert Feed records cannot be updated through the Dashboard or the API: OneUptime keeps them itself.",
    ],
    [
      "create",
      "Invoice",
      "Invoice records cannot be created through the Dashboard or the API: OneUptime keeps them itself.",
    ],
    [
      "delete",
      "Invoice",
      "Invoice records cannot be deleted through the Dashboard or the API: OneUptime keeps them itself.",
    ],
    [
      "read",
      "Workspace User Auth Token",
      "Workspace User Auth Token records cannot be read through the Dashboard or the API: OneUptime keeps them itself.",
    ],
  ])("%s on %s", (operation: string, recordName: string, words: string) => {
    const refusal: string = PermissionRefusalUtil.getNobodyMayRefusal({
      recordName: recordName,
      operation: operation,
    });

    expect(refusal).toBe(words);
    expect(meetsErrorMessageRule(refusal)).toBe(true);
  });

  test("a record with no name still reads as a sentence", () => {
    expect(
      PermissionRefusalUtil.getNobodyMayRefusal({
        recordName: undefined,
        operation: "update",
      }),
    ).toBe(
      "These records cannot be updated through the Dashboard or the API: OneUptime keeps them itself.",
    );
  });

  test("the database and the analytics models enforce empty-permission refusals without the old wording", () => {
    const repoRoot: string = path.resolve(__dirname, "../../../..");

    const pgRbac: string = readRustModuleSource(
      path.join(repoRoot, "rust/crates/ou-db-pg/src/rbac"),
    );
    const chScope: string = fs.readFileSync(
      path.join(repoRoot, "rust/crates/ou-analytics-api/src/scope.rs"),
      "utf8",
    );

    expect(pgRbac).toContain("Self::table_permissions(table, op)");
    expect(pgRbac).toContain("held.is_granted_any(accepted, wildcard)");
    expect(pgRbac).not.toContain("is not allowed.`");

    expect(chScope).toContain("pub fn required_table_permissions(");
    expect(chScope).toContain("empty: nobody may");
    expect(chScope).not.toContain("is not allowed.`");
  });
});
