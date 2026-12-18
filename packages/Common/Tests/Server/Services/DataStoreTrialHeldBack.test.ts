/*
 * A trial or Free project without a card on file adds no store that
 * OneUptime's workers reach outside OneUptime for - a database, a cloud
 * account, an object store - and changes none (Utils/Billing/TrialFeatureGate).
 * OneUptime's own record of the project's telemetry is not held back: saving
 * one connects nothing.
 */
import DataStoreService from "../../../Server/Services/DataStoreService";
import PayAsYouGoBillingService from "../../../Server/Services/PayAsYouGoBillingService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import { OnCreate } from "../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import DataStore from "../../../Models/DatabaseModels/DataStore";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { DataStoreKind } from "../../../Types/DataSecurity/DataStoreKind";
import PaymentRequiredException from "../../../Types/Exception/PaymentRequiredException";
import ObjectID from "../../../Types/ObjectID";
import { setTestBillingEnabled } from "../Enterprise/TestBillingFlag";
import { getJestSpyOn } from "../../Spy";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * Every other suite's project pays (Tests/jest.setup.ts); this one asks
 * the real gate, with the billing answer each test gives it.
 */
jest.unmock("../../../Server/Utils/Billing/TrialFeatureGate");

// OneUptime Cloud: billing on, as setTestBillingEnabled sets it.
jest.mock("../../../Server/EnvironmentConfig", () => {
  const flag: typeof import("../Enterprise/TestBillingFlag") =
    jest.requireActual(
      "../Enterprise/TestBillingFlag",
    ) as typeof import("../Enterprise/TestBillingFlag");

  return flag.withLiveBillingFlag(
    jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >,
  );
});

type CreateHook = (
  createBy: CreateBy<DataStore>,
) => Promise<OnCreate<DataStore>>;

type ReachCheck = (updateBy: UpdateBy<DataStore>) => Promise<boolean>;

function onBeforeCreate(): CreateHook {
  const service: { onBeforeCreate: CreateHook } =
    DataStoreService as unknown as { onBeforeCreate: CreateHook };

  return service.onBeforeCreate.bind(DataStoreService);
}

function updateReachesOutsideOneUptime(): ReachCheck {
  const service: { updateReachesOutsideOneUptime: ReachCheck } =
    DataStoreService as unknown as {
      updateReachesOutsideOneUptime: ReachCheck;
    };

  return service.updateReachesOutsideOneUptime.bind(DataStoreService);
}

function storeOf(kind: DataStoreKind): DataStore {
  const store: DataStore = new DataStore();
  store.projectId = ObjectID.generate();
  store.kind = kind;
  store.name = "orders-db";
  return store;
}

function teammate(): DatabaseCommonInteractionProps {
  return { tenantId: ObjectID.generate(), userId: ObjectID.generate() };
}

function updateOf(
  data: Partial<Record<"kind" | "name", string>>,
  props: DatabaseCommonInteractionProps = teammate(),
): UpdateBy<DataStore> {
  return {
    query: { _id: ObjectID.generate() },
    data: data as never,
    props,
  } as unknown as UpdateBy<DataStore>;
}

function rowsOfKinds(
  ...kinds: Array<DataStoreKind>
): ReturnType<typeof getJestSpyOn> {
  return getJestSpyOn(
    DataStoreService,
    "findRowsAndHoldUpdateToThem",
  ).mockResolvedValue(
    kinds.map((kind: DataStoreKind) => {
      return storeOf(kind);
    }),
  );
}

beforeEach(() => {
  // OneUptime Cloud, and a project on a trial with no card on file.
  setTestBillingEnabled(true);
  getJestSpyOn(
    PayAsYouGoBillingService,
    "paysForHeldBackFeatures",
  ).mockResolvedValue(false);
});

afterEach(() => {
  jest.restoreAllMocks();
  setTestBillingEnabled(false);
});

describe("a trial without a card", () => {
  test("adds no database it runs itself", async () => {
    await expect(
      onBeforeCreate()({
        data: storeOf(DataStoreKind.PostgreSql),
        props: teammate(),
      }),
    ).rejects.toThrow(PaymentRequiredException);
  });

  test("adds OneUptime's own record of its logs as ever", async () => {
    const created: OnCreate<DataStore> = await onBeforeCreate()({
      data: storeOf(DataStoreKind.TelemetryLogs),
      props: teammate(),
    });

    expect(created.createBy.data.kind).toBe(DataStoreKind.TelemetryLogs);
  });
});

describe("an update is held back when it writes a store outside OneUptime", () => {
  test("not one that writes only OneUptime's record of the project's telemetry", async () => {
    rowsOfKinds(DataStoreKind.TelemetryLogs, DataStoreKind.TelemetryMetrics);

    await expect(
      updateReachesOutsideOneUptime()(updateOf({ name: "Logs" })),
    ).resolves.toBe(false);
  });

  test("one that writes a database among them", async () => {
    rowsOfKinds(DataStoreKind.TelemetryLogs, DataStoreKind.PostgreSql);

    await expect(
      updateReachesOutsideOneUptime()(updateOf({ name: "orders-db" })),
    ).resolves.toBe(true);
  });

  test("one that moves a store to a kind outside OneUptime, before reading a row", async () => {
    const read: ReturnType<typeof getJestSpyOn> = rowsOfKinds(
      DataStoreKind.TelemetryLogs,
    );

    await expect(
      updateReachesOutsideOneUptime()(
        updateOf({ kind: DataStoreKind.PostgreSql }),
      ),
    ).resolves.toBe(true);
    expect(read).not.toHaveBeenCalled();
  });

  test("never OneUptime's own, nor a master admin's, which are not read", async () => {
    const read: ReturnType<typeof getJestSpyOn> = rowsOfKinds(
      DataStoreKind.PostgreSql,
    );

    await expect(
      updateReachesOutsideOneUptime()(
        updateOf({ name: "orders-db" }, { isRoot: true }),
      ),
    ).resolves.toBe(false);
    await expect(
      updateReachesOutsideOneUptime()(
        updateOf({ name: "orders-db" }, { isMasterAdmin: true }),
      ),
    ).resolves.toBe(false);
    expect(read).not.toHaveBeenCalled();
  });
});
