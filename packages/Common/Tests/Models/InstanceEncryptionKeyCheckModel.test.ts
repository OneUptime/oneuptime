import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AllModelTypes from "../../Models/DatabaseModels/Index";
import InstanceEncryptionKeyCheck from "../../Models/DatabaseModels/InstanceEncryptionKeyCheck";
import { ColumnAccessControl } from "../../Types/BaseDatabase/AccessControl";
import Dictionary from "../../Types/Dictionary";
import TableColumnType from "../../Types/Database/TableColumnType";
import { describe, expect, test } from "@jest/globals";
import { getMetadataArgsStorage } from "typeorm";
import type { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";

/*
 * InstanceEncryptionKeyCheck holds a known text encrypted with
 * ENCRYPTION_SECRET, which says whether ENCRYPTION_SECRET is the key the
 * database was encrypted with (#12874). Only the server writes it - at the
 * first boot, or in a rotation's transaction (#12875) - so what is pinned
 * here is that nothing but the server, as root, can reach it:
 *
 *   - it has no CRUD route, and no permission opens any operation on the
 *     table or on any column;
 *   - it is not offered as MCP tools, documented as an API, or a workflow
 *     trigger or step;
 *   - it holds one column of its own, long enough for the check's
 *     ciphertext, and not `encrypted: true`: the services' encryption must
 *     never wrap the ciphertext a second time, nor a rotation's walk of the
 *     encrypted columns re-encrypt it on its own.
 */

type ModelType = { new (): BaseModel };

const NO_ACCESS: ColumnAccessControl = { create: [], read: [], update: [] };

const BASE_COLUMNS: Array<string> = new BaseModel().getTableColumns().columns;

const model: InstanceEncryptionKeyCheck = new InstanceEncryptionKeyCheck();

function typeormColumn(propertyName: string): ColumnMetadataArgs {
  const column: ColumnMetadataArgs | undefined =
    getMetadataArgsStorage().columns.find(
      (entry: ColumnMetadataArgs): boolean => {
        return (
          entry.target === InstanceEncryptionKeyCheck &&
          entry.propertyName === propertyName
        );
      },
    );

  if (!column) {
    throw new Error(
      `InstanceEncryptionKeyCheck.${propertyName} has no @Column`,
    );
  }

  return column;
}

describe("InstanceEncryptionKeyCheck", () => {
  test("is a registered model with a table of its own", () => {
    expect(model.tableName).toBe("InstanceEncryptionKeyCheck");

    const owners: Array<string> = (AllModelTypes as Array<ModelType>)
      .filter((candidate: ModelType): boolean => {
        return new candidate().tableName === "InstanceEncryptionKeyCheck";
      })
      .map((candidate: ModelType): string => {
        return candidate.name;
      });

    expect(owners).toEqual(["InstanceEncryptionKeyCheck"]);
  });

  test("has no CRUD route", () => {
    expect(model.getCrudApiPath()).toBeFalsy();
  });

  test("grants no permission any operation on the table", () => {
    expect(model.createRecordPermissions).toEqual([]);
    expect(model.readRecordPermissions).toEqual([]);
    expect(model.updateRecordPermissions).toEqual([]);
    expect(model.deleteRecordPermissions).toEqual([]);
  });

  test("denies every operation on every column", () => {
    const accessControl: Dictionary<ColumnAccessControl> =
      model.getColumnAccessControlForAllColumns();

    for (const column of model.getTableColumns().columns) {
      const control: ColumnAccessControl | undefined = accessControl[column];

      if (!control) {
        expect(column).toBe("version");
        continue;
      }

      expect({ column, control }).toEqual({ column, control: NO_ACCESS });
    }
  });

  test("is not offered as MCP tools, documented as an API, or used by workflows", () => {
    expect(model.enableMCP).toBeFalsy();
    expect(model.enableDocumentation).toBeFalsy();
    expect(model.isMasterAdminApiDocs).toBeFalsy();
    expect(model.enableWorkflowOn).toBeFalsy();
    expect(model.requiresEnterprise).toBeFalsy();
  });

  test("streams no change to a realtime listener", () => {
    expect(model.enableRealtimeEventsOn).toBeFalsy();
  });

  test("belongs to no project or user", () => {
    expect(model.getTenantColumn()).toBeFalsy();
    expect(model.getUserColumn()).toBeFalsy();
  });

  test("holds exactly the check, required, and long enough for its ciphertext", () => {
    expect(
      model.getTableColumns().columns.filter((column: string): boolean => {
        return !BASE_COLUMNS.includes(column);
      }),
    ).toEqual(["keyCheck", "rotationKeyCheck"]);

    expect(model.getTableColumnMetadata("keyCheck").type).toBe(
      TableColumnType.LongText,
    );
    expect(model.getTableColumnMetadata("keyCheck").required).toBe(true);
    expect(typeormColumn("keyCheck").options.nullable).toBe(false);
    // "oneuptime-encryption-key-check" encrypted is 64 characters of base64.
    expect(
      Number(typeormColumn("keyCheck").options.length),
    ).toBeGreaterThanOrEqual(64);
  });

  test("is not encrypted by the services: the check is a ciphertext already", () => {
    for (const column of ["keyCheck", "rotationKeyCheck"]) {
      expect(model.getTableColumnMetadata(column).encrypted).toBeFalsy();
      expect(model.getTableColumnMetadata(column).type).not.toBe(
        TableColumnType.HashedString,
      );
    }
  });

  /*
   * The check encrypted with the key a rotation of ENCRYPTION_SECRET rotates
   * to (#12875): empty until a rotation begins, and as long as the check.
   */
  test("holds the rotation's check too, empty until a rotation begins", () => {
    expect(model.getTableColumnMetadata("rotationKeyCheck").type).toBe(
      TableColumnType.LongText,
    );
    expect(model.getTableColumnMetadata("rotationKeyCheck").required).toBe(
      false,
    );
    expect(typeormColumn("rotationKeyCheck").options.nullable).toBe(true);
    expect(Number(typeormColumn("rotationKeyCheck").options.length)).toBe(
      Number(typeormColumn("keyCheck").options.length),
    );
  });
});
