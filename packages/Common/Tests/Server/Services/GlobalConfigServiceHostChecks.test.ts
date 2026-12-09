import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import GlobalConfigService, {
  ROOT_ONLY_HOST_CHECKS_COLUMNS,
} from "../../../Server/Services/GlobalConfigService";
import HostChecksStore from "../../../Server/Utils/InstanceHealth/HostChecksStore";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import { OnCreate, OnUpdate } from "../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import {
  HostChecksFact,
  HostChecksReport,
  HostChecksSource,
} from "../../../Types/InstallationHealth/HostChecks";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import TableColumnType from "../../../Types/Database/TableColumnType";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";

/*
 * WHAT THE SCHEDULED DOCTOR REPORTED, AS GLOBALCONFIG KEEPS IT (#12820).
 *
 * hostChecks holds the last report of `npm run doctor -- --report` on the
 * Docker Compose server and of the Helm chart's doctor CronJob, and
 * OneUptime Health lists what each found. Only the doctors may say what
 * the host and the cluster saw, with the server's cluster key (POST
 * /api/admin/health/host-checks): master admins bypass the (empty) column
 * ACLs, so through the CRUD API a session - or one stolen from them - could
 * otherwise clear what the cluster said of a pod that keeps crashing. Its
 * write is bookkeeping: one statement, no hooks, updatedAt left as it was.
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

const RECEIVED: string = "2026-12-06T08:00:00.000Z";

function report(source: HostChecksSource): HostChecksReport {
  return {
    source: source,
    receivedAt: RECEIVED,
    checkedAt: "2026-12-06T07:59:30.000Z",
    everyMinutes: 15,
    findings: [
      {
        id: "container-restarting",
        level: "fix",
        component: "app",
        title: "app restarted 6 times in the last hour.",
        fix: "Run npm run logs --services=app.",
      },
    ],
    skipped: [],
  };
}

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
let kept: JSONObject | undefined;

beforeEach(() => {
  kept = undefined;
  updateColumns = jest
    .spyOn(GlobalConfigService, "updateColumnsByIdWithoutHooks")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(GlobalConfigService, "findOneById")
    .mockImplementation(async (): Promise<GlobalConfig> => {
      const config: GlobalConfig = new GlobalConfig();

      if (kept) {
        config.hostChecks = kept;
      }

      return config;
    });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("who may say what the host and the cluster saw", () => {
  test("only hostChecks, a JSON column nobody may read or write through the API", () => {
    const model: GlobalConfig = new GlobalConfig();

    expect([...ROOT_ONLY_HOST_CHECKS_COLUMNS]).toEqual(["hostChecks"]);
    expect(model.getTableColumnMetadata("hostChecks").type).toBe(
      TableColumnType.JSON,
    );
    expect(model.getColumnAccessControlFor("hostChecks")).toEqual({
      create: [],
      read: [],
      update: [],
    });
  });

  test.each([[{}], [null], [{ host: report(HostChecksSource.Host) }]])(
    "a master admin writing %j through the CRUD API is refused",
    async (value: unknown) => {
      await expect(
        hooks.onBeforeUpdate(
          makeUpdateBy(
            { disableSignup: true, hostChecks: value },
            MASTER_ADMIN_PROPS,
          ),
        ),
      ).rejects.toBeInstanceOf(NotAuthorizedException);
    },
  );

  test("on create too", async () => {
    const model: GlobalConfig = new GlobalConfig();
    model.id = ObjectID.getZeroObjectID();
    model.hostChecks = {};

    await expect(
      hooks.onBeforeCreate({
        data: model,
        props: MASTER_ADMIN_PROPS,
      } as unknown as CreateBy<GlobalConfig>),
    ).rejects.toBeInstanceOf(NotAuthorizedException);
  });

  test("a master admin's ordinary save, without it, goes on; OneUptime itself may write it", async () => {
    await expect(
      hooks.onBeforeUpdate(
        makeUpdateBy({ disableSignup: true }, MASTER_ADMIN_PROPS),
      ),
    ).resolves.toBeDefined();
    await expect(
      hooks.onBeforeUpdate(makeUpdateBy({ hostChecks: {} }, ROOT_PROPS)),
    ).resolves.toBeDefined();
  });
});

describe("keeping the reports", () => {
  test("one statement on the one row, no hooks, updatedAt kept", async () => {
    await GlobalConfigService.writeHostChecks({});

    expect(updateColumns).toHaveBeenCalledTimes(1);

    const args: Record<string, any> = updateColumns.mock.calls[0]![0] as Record<
      string,
      any
    >;

    expect(args["id"].toString()).toBe(ObjectID.getZeroObjectID().toString());
    expect(args["skipUpdateDateColumn"]).toBe(true);
    expect(args["data"]).toEqual({ hostChecks: {} });
  });

  test("a report replaces the last of its source, and the other source's stays", async () => {
    kept = {
      cluster: report(HostChecksSource.Cluster),
    } as unknown as JSONObject;

    await HostChecksStore.record(report(HostChecksSource.Host));

    expect(
      (updateColumns.mock.calls[0]![0] as Record<string, any>)["data"],
    ).toEqual({
      hostChecks: {
        cluster: report(HostChecksSource.Cluster),
        host: report(HostChecksSource.Host),
      },
    });
  });

  test("a schedule turned off forgets its source's report, and writes nothing when there was none", async () => {
    kept = {
      cluster: report(HostChecksSource.Cluster),
      host: report(HostChecksSource.Host),
    } as unknown as JSONObject;

    expect(await HostChecksStore.forget(HostChecksSource.Host)).toBe(true);
    expect(
      (updateColumns.mock.calls[0]![0] as Record<string, any>)["data"],
    ).toEqual({
      hostChecks: { cluster: report(HostChecksSource.Cluster) },
    });

    kept = undefined;
    updateColumns.mockClear();

    expect(await HostChecksStore.forget(HostChecksSource.Host)).toBe(false);
    expect(updateColumns).not.toHaveBeenCalled();
  });

  test("what OneUptime Health reads: what was kept, read strictly", async () => {
    kept = {
      host: report(HostChecksSource.Host),
      cluster: { source: "cluster", receivedAt: "never" },
    } as unknown as JSONObject;

    const facts: Array<HostChecksFact> = await HostChecksStore.readFacts(
      new Date("2026-12-06T08:10:00.000Z"),
    );

    expect(facts).toEqual([
      { report: report(HostChecksSource.Host), isOverdue: false },
    ]);
  });
});
