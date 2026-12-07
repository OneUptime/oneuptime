import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AllModelTypes from "../../Models/DatabaseModels/Index";
import InstanceVapidKey from "../../Models/DatabaseModels/InstanceVapidKey";
import { ColumnAccessControl } from "../../Types/BaseDatabase/AccessControl";
import Dictionary from "../../Types/Dictionary";
import TableColumnType from "../../Types/Database/TableColumnType";
import { TABLES_OF_NO_PRODUCT } from "../../Types/Product/TablesOfNoProduct";
import { describe, expect, test } from "@jest/globals";
import { getMetadataArgsStorage } from "typeorm";
import type { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";

/*
 * InstanceVapidKey holds the key pair the installation pushes to browsers
 * with when neither VAPID key is set (#12843). Whoever reads its private key
 * can push to every browser registered with the server, as the server, so
 * what is pinned here is that nothing but the server itself, as root, can
 * reach it:
 *
 *   - it has no CRUD route, and no permission opens any operation on the
 *     table or on any column;
 *   - it is not offered as MCP tools, documented as an API, or a workflow
 *     trigger or step;
 *   - it holds exactly the public key and the private key - encrypted at
 *     rest - both required.
 *
 * The public key is public: env.js gives it to every browser.
 */

type ModelType = { new (): BaseModel };

const NO_ACCESS: ColumnAccessControl = { create: [], read: [], update: [] };

const BASE_COLUMNS: Array<string> = new BaseModel().getTableColumns().columns;

const model: InstanceVapidKey = new InstanceVapidKey();

function typeormColumn(propertyName: string): ColumnMetadataArgs {
  const column: ColumnMetadataArgs | undefined =
    getMetadataArgsStorage().columns.find(
      (entry: ColumnMetadataArgs): boolean => {
        return (
          entry.target === InstanceVapidKey &&
          entry.propertyName === propertyName
        );
      },
    );

  if (!column) {
    throw new Error(`InstanceVapidKey.${propertyName} has no @Column`);
  }

  return column;
}

describe("InstanceVapidKey", () => {
  test("is a registered model with a table of its own, of no product", () => {
    expect(model.tableName).toBe("InstanceVapidKey");

    const owners: Array<string> = (AllModelTypes as Array<ModelType>)
      .filter((candidate: ModelType): boolean => {
        return new candidate().tableName === "InstanceVapidKey";
      })
      .map((candidate: ModelType): string => {
        return candidate.name;
      });

    expect(owners).toEqual(["InstanceVapidKey"]);
    expect(TABLES_OF_NO_PRODUCT["InstanceVapidKey"]).toBeTruthy();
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

  test("holds exactly the public key and the private key, both required", () => {
    expect(
      model.getTableColumns().columns.filter((column: string): boolean => {
        return !BASE_COLUMNS.includes(column);
      }),
    ).toEqual(["publicKey", "privateKey"]);

    for (const column of ["publicKey", "privateKey"]) {
      expect(model.getTableColumnMetadata(column).type).toBe(
        TableColumnType.VeryLongText,
      );
      expect(model.getTableColumnMetadata(column).required).toBe(true);
      expect(typeormColumn(column).options.nullable).toBe(false);
      expect(typeormColumn(column).options.type).toBe("text");
    }
  });

  test("keeps the private key encrypted at rest, and the public key as it is", () => {
    expect(model.getTableColumnMetadata("privateKey").encrypted).toBe(true);
    expect(model.getTableColumnMetadata("publicKey").encrypted).toBeFalsy();
  });
});
