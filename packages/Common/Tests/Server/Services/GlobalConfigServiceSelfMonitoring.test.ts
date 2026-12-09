import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import GlobalConfigService, {
  ROOT_ONLY_SELF_MONITORING_COLUMNS,
  SELF_MONITORING_WRITTEN_HERE_MESSAGE,
} from "../../../Server/Services/GlobalConfigService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import { OnCreate, OnUpdate } from "../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import ObjectID from "../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * WHETHER THIS ONEUPTIME MONITORS ITSELF, AS GLOBALCONFIG KEEPS IT (#12833).
 *
 * selfMonitoring is written only through Admin Dashboard > Settings >
 * Monitor This OneUptime's own route, as OneUptime, which makes the project,
 * its ingestion key, dashboard and monitors, and records who turned it on.
 * Master admins bypass the (empty) column ACLs, so without the guard a PUT
 * through the CRUD API could have every OneUptime service send its
 * telemetry with another project's key, or say someone else turned it on.
 */

type GlobalConfigServiceWithHooks = {
  onBeforeCreate(
    createBy: CreateBy<GlobalConfig>,
  ): Promise<OnCreate<GlobalConfig>>;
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

const ROOT_PROPS: DatabaseCommonInteractionProps = {
  isRoot: true,
} as DatabaseCommonInteractionProps;

const ANOTHER_PROJECTS_SETTINGS: Record<string, unknown> = {
  enabled: true,
  projectId: ObjectID.generate().toString(),
  telemetryIngestionKeyId: ObjectID.generate().toString(),
  dashboardId: null,
  monitorIds: [],
  changedAt: new Date().toISOString(),
  changedByUserId: ObjectID.generate().toString(),
};

const makeUpdateBy: (
  data: Record<string, unknown>,
  props: DatabaseCommonInteractionProps,
) => UpdateBy<GlobalConfig> = (
  data: Record<string, unknown>,
  props: DatabaseCommonInteractionProps,
): UpdateBy<GlobalConfig> => {
  return {
    query: { _id: ObjectID.getZeroObjectID().toString() },
    data,
    limit: 1,
    skip: 0,
    props,
  } as unknown as UpdateBy<GlobalConfig>;
};

let updateColumns: SpyInstance<
  typeof GlobalConfigService.updateColumnsByIdWithoutHooks
>;

beforeEach(() => {
  updateColumns = jest
    .spyOn(GlobalConfigService, "updateColumnsByIdWithoutHooks")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(GlobalConfigService, "findOneById")
    .mockResolvedValue(new GlobalConfig());
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("who may write whether this OneUptime monitors itself", () => {
  test("only selfMonitoring, a real JSON column nobody may read or write through the API", () => {
    expect([...ROOT_ONLY_SELF_MONITORING_COLUMNS]).toEqual(["selfMonitoring"]);
    expect(new GlobalConfig().isTableColumn("selfMonitoring")).toBe(true);
  });

  test.each([[{}], [null], [ANOTHER_PROJECTS_SETTINGS]])(
    "a master admin writing %j through the CRUD API is refused, with where to change it",
    async (value: unknown) => {
      const refusal: Promise<unknown> = hooks.onBeforeUpdate(
        makeUpdateBy({ selfMonitoring: value }, MASTER_ADMIN_PROPS),
      );

      await expect(refusal).rejects.toBeInstanceOf(NotAuthorizedException);
      await expect(refusal).rejects.toThrow(
        SELF_MONITORING_WRITTEN_HERE_MESSAGE,
      );
    },
  );

  test("says where to change it", () => {
    expect(SELF_MONITORING_WRITTEN_HERE_MESSAGE).toBe(
      "Whether this OneUptime monitors itself is changed on Admin Dashboard > Settings > Monitor This OneUptime, which sets up its project, and cannot be written here.",
    );
  });

  test("hidden among ordinary settings, it is refused too", async () => {
    await expect(
      hooks.onBeforeUpdate(
        makeUpdateBy(
          { disableSignup: true, selfMonitoring: ANOTHER_PROJECTS_SETTINGS },
          MASTER_ADMIN_PROPS,
        ),
      ),
    ).rejects.toBeInstanceOf(NotAuthorizedException);
  });

  test("on create too", async () => {
    const model: GlobalConfig = new GlobalConfig();
    model.id = ObjectID.getZeroObjectID();
    model.selfMonitoring = ANOTHER_PROJECTS_SETTINGS as never;

    await expect(
      hooks.onBeforeCreate({
        data: model,
        props: MASTER_ADMIN_PROPS,
      } as unknown as CreateBy<GlobalConfig>),
    ).rejects.toBeInstanceOf(NotAuthorizedException);
  });

  test("a master admin's ordinary save, without it, goes on", async () => {
    await expect(
      hooks.onBeforeUpdate(
        makeUpdateBy({ disableSignup: true }, MASTER_ADMIN_PROPS),
      ),
    ).resolves.toBeDefined();
  });

  test("OneUptime itself may write it", async () => {
    await expect(
      hooks.onBeforeUpdate(
        makeUpdateBy({ selfMonitoring: { enabled: false } }, ROOT_PROPS),
      ),
    ).resolves.toBeDefined();
  });
});

describe("writing it", () => {
  test("one statement on the one row, without hooks", async () => {
    await GlobalConfigService.writeSelfMonitoring({ enabled: false });

    expect(updateColumns).toHaveBeenCalledTimes(1);

    const args: Record<string, unknown> = updateColumns.mock
      .calls[0]![0] as unknown as Record<string, unknown>;

    expect(String(args["id"])).toBe(ObjectID.getZeroObjectID().toString());
    expect(args["data"]).toEqual({ selfMonitoring: { enabled: false } });
  });
});
