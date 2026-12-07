import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import SchemaMigrations from "../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddServerAlertDestinations1809212000000 } from "../../../Server/Infrastructure/Postgres/SchemaMigrations/1809212000000-AddServerAlertDestinations";
import { AddWeeklyHealthDigest1809212010000 } from "../../../Server/Infrastructure/Postgres/SchemaMigrations/1809212010000-AddWeeklyHealthDigest";
import GlobalConfigService from "../../../Server/Services/GlobalConfigService";
import { OnUpdate } from "../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import TableColumnType from "../../../Types/Database/TableColumnType";
import ObjectID from "../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * WHETHER THE WEEK OF ONEUPTIME HEALTH IS EMAILED, AS GLOBALCONFIG KEEPS IT
 * (#12801).
 *
 * A switch on the one settings row, a master admin's to turn off on the
 * Outage Notifications card. Null until one chooses: the job reads it as
 * on for a self-hosted server and off on OneUptime Cloud. Additive and
 * nullable: a server of the release before ignores the column.
 */

type GlobalConfigServiceWithHooks = {
  onBeforeUpdate(
    updateBy: UpdateBy<GlobalConfig>,
  ): Promise<OnUpdate<GlobalConfig>>;
};

const hooks: GlobalConfigServiceWithHooks =
  GlobalConfigService as unknown as GlobalConfigServiceWithHooks;

const MASTER_ADMIN_PROPS: DatabaseCommonInteractionProps = {
  userId: ObjectID.generate(),
  isMasterAdmin: true,
} as DatabaseCommonInteractionProps;

async function statementsOf(direction: "up" | "down"): Promise<Array<string>> {
  const statements: Array<string> = [];
  const runner: QueryRunner = {
    query: async (sql: string): Promise<void> => {
      statements.push(sql);
    },
  } as unknown as QueryRunner;
  const migration: MigrationInterface =
    new AddWeeklyHealthDigest1809212010000();

  if (direction === "up") {
    await migration.up(runner);
  } else {
    await migration.down(runner);
  }

  return statements;
}

beforeEach(() => {
  jest
    .spyOn(GlobalConfigService, "findOneById")
    .mockResolvedValue(new GlobalConfig());
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the switch", () => {
  test("a boolean nobody reads or writes through the API by its column, empty until chosen", () => {
    const model: GlobalConfig = new GlobalConfig();

    expect(model.getTableColumnMetadata("isWeeklyHealthDigestOn").type).toBe(
      TableColumnType.Boolean,
    );
    expect(
      model.getTableColumnMetadata("isWeeklyHealthDigestOn").required,
    ).toBeFalsy();
    expect(model.getColumnAccessControlFor("isWeeklyHealthDigestOn")).toEqual({
      create: [],
      read: [],
      update: [],
    });
  });

  test("a master admin turns it off through the card's form", async () => {
    await expect(
      hooks.onBeforeUpdate({
        query: { _id: ObjectID.getZeroObjectID().toString() },
        data: { isWeeklyHealthDigestOn: false },
        limit: 1,
        skip: 0,
        props: MASTER_ADMIN_PROPS,
      } as unknown as UpdateBy<GlobalConfig>),
    ).resolves.toBeTruthy();
  });
});

describe("AddWeeklyHealthDigest1809212010000", () => {
  test("adds the switch to GlobalConfig, nullable, and down drops it", async () => {
    expect(await statementsOf("up")).toEqual([
      `ALTER TABLE "GlobalConfig" ADD "isWeeklyHealthDigestOn" boolean`,
    ]);
    expect(await statementsOf("down")).toEqual([
      `ALTER TABLE "GlobalConfig" DROP COLUMN "isWeeklyHealthDigestOn"`,
    ]);
  });

  test("is registered, after the alert destinations' migration", () => {
    const migrations: Array<unknown> = SchemaMigrations as Array<unknown>;
    const index: number = migrations.indexOf(
      AddWeeklyHealthDigest1809212010000,
    );

    expect(index).toBeGreaterThan(
      migrations.indexOf(AddServerAlertDestinations1809212000000),
    );
    expect(new AddWeeklyHealthDigest1809212010000().name).toBe(
      "AddWeeklyHealthDigest1809212010000",
    );
  });
});
