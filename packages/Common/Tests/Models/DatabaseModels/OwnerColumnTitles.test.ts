import AllModelTypes from "../../../Models/DatabaseModels/Index";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import UserTotpAuth from "../../../Models/DatabaseModels/UserTotpAuth";
import UserTwoFactorBackupCode from "../../../Models/DatabaseModels/UserTwoFactorBackupCode";
import UserWebAuthn from "../../../Models/DatabaseModels/UserWebAuthn";
import { TableColumnMetadata } from "../../../Types/Database/TableColumn";
import { describe, expect, test } from "@jest/globals";

/*
 * A TWO-FACTOR METHOD'S userId IS THE PERSON IT BELONGS TO.
 *
 * A column's title and description are what the API reference says of it:
 * the master admin's, for the two-factor models. A TOTP authenticator's
 * userId - the person who signs in with it, and whose authenticators each
 * two-factor sign-in reads by it - was titled "Deleted by User ID" and
 * described as "User ID who deleted this object (if this object was
 * deleted by a User)", the words of a deletedByUserId column. It says what
 * the security keys' and the backup codes' userId say now.
 */

type TwoFactorModel =
  | typeof UserTotpAuth
  | typeof UserWebAuthn
  | typeof UserTwoFactorBackupCode;

describe("the two-factor methods' userId", () => {
  test.each<[string, TwoFactorModel, string]>([
    ["UserTotpAuth", UserTotpAuth, "TOTP authentication"],
    ["UserWebAuthn", UserWebAuthn, "WebAuthn credential"],
    ["UserTwoFactorBackupCode", UserTwoFactorBackupCode, "backup code"],
  ])(
    "%s calls it the ID of the user who owns it",
    (_table: string, modelType: TwoFactorModel, method: string) => {
      const column: TableColumnMetadata =
        new modelType().getTableColumnMetadata("userId");

      expect(column.title).toBe("User ID");
      expect(column.description).toBe(`User ID who owns this ${method}`);
    },
  );

  test("the TOTP authenticator's relation to the user says the same", () => {
    expect(new UserTotpAuth().getTableColumnMetadata("user").description).toBe(
      "Relation to User who owns this TOTP authentication",
    );
  });
});

// Words that say a column holds who deleted the row, and the columns that do.
const DELETED_BY_TITLE: RegExp = /^Deleted by\b/i;
const DELETED_BY_WORDS: RegExp = /\bwho deleted this object\b/i;
const DELETED_BY_COLUMN: RegExp = /^deletedBy/;

describe("every model", () => {
  test("says a column holds who deleted the row only of its deletedBy columns", () => {
    const misdescribed: Array<string> = [];
    let columnsRead: number = 0;

    for (const modelType of AllModelTypes) {
      const model: BaseModel = new modelType();

      for (const name of model.getTableColumns().columns) {
        const column: TableColumnMetadata | undefined =
          model.getTableColumnMetadata(name);
        const words: string = `${column?.title || ""} ${column?.description || ""}`;

        columnsRead++;

        if (
          (DELETED_BY_TITLE.test(column?.title || "") ||
            DELETED_BY_WORDS.test(words)) &&
          !DELETED_BY_COLUMN.test(name)
        ) {
          misdescribed.push(`${model.tableName}.${name}: ${words.trim()}`);
        }
      }
    }

    expect(columnsRead).toBeGreaterThan(1000);
    expect(misdescribed).toEqual([]);
  });
});
