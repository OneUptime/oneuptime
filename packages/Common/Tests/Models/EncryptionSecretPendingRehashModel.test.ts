import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AllModelTypes from "../../Models/DatabaseModels/Index";
import EncryptionSecretPendingRehash from "../../Models/DatabaseModels/EncryptionSecretPendingRehash";
import { ColumnAccessControl } from "../../Types/BaseDatabase/AccessControl";
import Dictionary from "../../Types/Dictionary";
import TableColumnType from "../../Types/Database/TableColumnType";
import { PENDING_REHASH_TABLE } from "../../Server/Utils/EncryptionSecretRotation/RotationTables";
import { describe, expect, test } from "@jest/globals";

/*
 * EncryptionSecretPendingRehash lists the credentials kept only as a hash of
 * the previous ENCRYPTION_SECRET that have not been presented since it was
 * rotated (#12875). Only the server writes it - a rotation fills it, and
 * presenting a credential takes it off - and only the rotation command reads
 * it, so what is pinned here is that nothing but the server can reach it:
 *
 *   - it has no CRUD route, and no permission opens any operation on the
 *     table or on any column;
 *   - it is not offered as MCP tools, documented as an API, or a workflow
 *     trigger or step;
 *   - it names a credential by its table, its column and its row - never
 *     the credential, nor its hash - with the row indexed, as presenting a
 *     credential deletes by it;
 *   - it is the table the rotation and RehashOnUse write by name.
 */

type ModelType = { new (): BaseModel };

const NO_ACCESS: ColumnAccessControl = { create: [], read: [], update: [] };

const BASE_COLUMNS: Array<string> = new BaseModel().getTableColumns().columns;

const model: EncryptionSecretPendingRehash =
  new EncryptionSecretPendingRehash();

describe("EncryptionSecretPendingRehash", () => {
  test("is a registered model with a table of its own, the one the rotation writes", () => {
    expect(model.tableName).toBe("EncryptionSecretPendingRehash");
    expect(model.tableName).toBe(PENDING_REHASH_TABLE);

    const owners: Array<string> = (AllModelTypes as Array<ModelType>)
      .filter((candidate: ModelType): boolean => {
        return new candidate().tableName === "EncryptionSecretPendingRehash";
      })
      .map((candidate: ModelType): string => {
        return candidate.name;
      });

    expect(owners).toEqual(["EncryptionSecretPendingRehash"]);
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
    expect(model.enableRealtimeEventsOn).toBeFalsy();
    expect(model.requiresEnterprise).toBeFalsy();
  });

  test("belongs to no project or user", () => {
    expect(model.getTenantColumn()).toBeFalsy();
    expect(model.getUserColumn()).toBeFalsy();
  });

  test("names a credential by its table, column and row, and holds nothing of it", () => {
    expect(
      model.getTableColumns().columns.filter((column: string): boolean => {
        return !BASE_COLUMNS.includes(column);
      }),
    ).toEqual(["credentialTable", "credentialColumn", "credentialId"]);

    for (const column of ["credentialTable", "credentialColumn"]) {
      expect(model.getTableColumnMetadata(column).type).toBe(
        TableColumnType.ShortText,
      );
      expect(model.getTableColumnMetadata(column).required).toBe(true);
    }

    expect(model.getTableColumnMetadata("credentialId").type).toBe(
      TableColumnType.ObjectID,
    );
    expect(model.getTableColumnMetadata("credentialId").required).toBe(true);

    for (const column of model.getTableColumns().columns) {
      expect(model.getTableColumnMetadata(column)?.encrypted).toBeFalsy();
    }
  });
});
