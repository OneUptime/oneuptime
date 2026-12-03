import StatusPageOverviewCache, {
  STATUS_PAGE_OVERVIEW_BASE_FORM,
  StatusPageOverviewBase,
} from "../../../../Server/Utils/StatusPage/StatusPageOverviewCache";
import { PreEncodedJsonPayload } from "../../../../Server/Utils/Response";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import FakeGlobalCacheStrings from "../../TestingUtils/Redis/FakeGlobalCacheStrings";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

jest.mock("../../../../Server/Utils/Logger");

/*
 * A status page's overview is built without its timeline rows (issue
 * #12393): up to 10,000 rows the status page draws nothing from, read from
 * Postgres on every build. A reader that asks for them has them read once
 * per overview, for every zone, kept on the overview - and in Redis with it,
 * so they are read once for every pod - and is sent the overview with them:
 * a response of its own, never served to a reader that did not ask.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "77000000-0000-4000-8000-000000000011",
);
const PAGE_ID: ObjectID = new ObjectID("78000000-0000-4000-8000-000000000011");

let redis: FakeGlobalCacheStrings;

function overviewBase(build: number): StatusPageOverviewBase {
  return {
    response: {
      build: build,
      overallStatus: { name: "Operational", color: "#00ff00" },
      statusPageResources: [{ _id: "resource-1", displayName: "API" }],
    },
    uptimeHistory: {
      monitorIds: [new ObjectID("79000000-0000-4000-8000-000000000011")],
      monitorGroups: [],
      rankedMonitorStatusIds: ["operational", "offline"],
      startDate: new Date("2026-09-04T10:00:00.000Z"),
      endDate: new Date("2026-12-03T10:00:00.000Z"),
    },
  };
}

function builder(): Mock<() => Promise<StatusPageOverviewBase>> {
  let built: number = 0;

  return jest.fn(async (): Promise<StatusPageOverviewBase> => {
    built++;
    return overviewBase(built);
  });
}

async function overviewOf(
  build: () => Promise<StatusPageOverviewBase>,
): Promise<StatusPageOverviewBase> {
  return await StatusPageOverviewCache.getOrBuild<StatusPageOverviewBase>({
    statusPageId: PAGE_ID,
    readProjectId: async (): Promise<ObjectID | null> => {
      return PROJECT_ID;
    },
    build: build,
    shared: STATUS_PAGE_OVERVIEW_BASE_FORM,
  });
}

function historyBuilder(): Mock<
  () => Promise<{ json: JSONObject; cutIn: string }>
> {
  return jest.fn(async (): Promise<{ json: JSONObject; cutIn: string }> => {
    return {
      json: { uptimeDailyAggregate: { timezone: "UTC", monitors: [] } },
      cutIn: "UTC",
    };
  });
}

// The rows, as buildMonitorStatusTimelines reads them; numbered by read.
function rowsReader(): Mock<() => Promise<JSONObject>> {
  let read: number = 0;

  return jest.fn(async (): Promise<JSONObject> => {
    read++;
    return {
      monitorStatusTimelines: [
        { _id: `row-${read}-1`, monitorId: "monitor" },
        { _id: `row-${read}-2`, monitorId: "monitor" },
      ],
    };
  });
}

async function inZone(data: {
  overview: StatusPageOverviewBase;
  timezone?: string;
  buildHistory: () => Promise<{ json: JSONObject; cutIn: string }>;
  readRows?: (() => Promise<JSONObject>) | undefined;
}): Promise<JSONObject> {
  return await StatusPageOverviewCache.getOrBuildOverviewInZone({
    overview: data.overview,
    timezone: data.timezone || "UTC",
    build: data.buildHistory,
    buildMonitorStatusTimelines: data.readRows,
  });
}

async function encodedInZone(data: {
  overview: StatusPageOverviewBase;
  buildHistory: () => Promise<{ json: JSONObject; cutIn: string }>;
  readRows?: (() => Promise<JSONObject>) | undefined;
}): Promise<PreEncodedJsonPayload> {
  return await StatusPageOverviewCache.getOrBuildEncodedOverviewInZone({
    overview: data.overview,
    timezone: "UTC",
    build: data.buildHistory,
    buildMonitorStatusTimelines: data.readRows,
  });
}

// Lets the writes the builds started (not awaited) land.
async function settle(): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, 0);
  });
}

// Another pod: its own memory, the same Redis.
function becomeAnotherPod(): void {
  StatusPageOverviewCache.clear();
}

beforeEach(() => {
  StatusPageOverviewCache.clear();
  redis = new FakeGlobalCacheStrings().install();
});

afterEach(() => {
  jest.restoreAllMocks();
  StatusPageOverviewCache.clear();
});

describe("a status page's overview, without its timeline rows", () => {
  test("is the overview and its uptime history, and reads no rows", async () => {
    const readRows: Mock<() => Promise<JSONObject>> = rowsReader();
    const overview: StatusPageOverviewBase = await overviewOf(builder());

    const response: JSONObject = await inZone({
      overview: overview,
      buildHistory: historyBuilder(),
    });

    expect(response).toEqual({
      ...overview.response,
      uptimeDailyAggregate: { timezone: "UTC", monitors: [] },
    });
    expect(response).not.toHaveProperty("monitorStatusTimelines");
    expect(readRows).not.toHaveBeenCalled();
  });
});

describe("a status page's overview, with its timeline rows", () => {
  test("is the overview without them, its rows and its uptime history", async () => {
    const overview: StatusPageOverviewBase = await overviewOf(builder());
    const readRows: Mock<() => Promise<JSONObject>> = rowsReader();

    const response: JSONObject = await inZone({
      overview: overview,
      buildHistory: historyBuilder(),
      readRows: readRows,
    });

    expect(response).toEqual({
      ...overview.response,
      monitorStatusTimelines: [
        { _id: "row-1-1", monitorId: "monitor" },
        { _id: "row-1-2", monitorId: "monitor" },
      ],
      uptimeDailyAggregate: { timezone: "UTC", monitors: [] },
    });
  });

  test("reads the rows once per overview, for every zone, and once for requests that ask together", async () => {
    const overview: StatusPageOverviewBase = await overviewOf(builder());
    const readRows: Mock<() => Promise<JSONObject>> = rowsReader();
    const buildHistory: Mock<
      () => Promise<{ json: JSONObject; cutIn: string }>
    > = historyBuilder();

    const [berlin, berlinAgain, shanghai]: Array<JSONObject> =
      await Promise.all([
        inZone({
          overview,
          timezone: "Europe/Berlin",
          buildHistory,
          readRows,
        }),
        inZone({
          overview,
          timezone: "Europe/Berlin",
          buildHistory,
          readRows,
        }),
        inZone({
          overview,
          timezone: "Asia/Shanghai",
          buildHistory,
          readRows,
        }),
      ]);

    expect(readRows).toHaveBeenCalledTimes(1);
    expect(berlinAgain).toBe(berlin);
    expect(shanghai["monitorStatusTimelines"]).toBe(
      berlin["monitorStatusTimelines"],
    );

    // A visitor who asks again is handed the very same response.
    expect(
      await inZone({
        overview,
        timezone: "Asia/Shanghai",
        buildHistory,
        readRows,
      }),
    ).toBe(shanghai);
    expect(readRows).toHaveBeenCalledTimes(1);
  });

  test("is a response of its own: never served to a reader that did not ask, nor the other way round", async () => {
    const overview: StatusPageOverviewBase = await overviewOf(builder());
    const readRows: Mock<() => Promise<JSONObject>> = rowsReader();
    const buildHistory: Mock<
      () => Promise<{ json: JSONObject; cutIn: string }>
    > = historyBuilder();

    const withRows: PreEncodedJsonPayload = await encodedInZone({
      overview,
      buildHistory,
      readRows,
    });
    const withoutRows: PreEncodedJsonPayload = await encodedInZone({
      overview,
      buildHistory,
    });

    expect(withRows.jsonObject).toHaveProperty("monitorStatusTimelines");
    expect(withoutRows.jsonObject).not.toHaveProperty("monitorStatusTimelines");
    expect(withoutRows.etag).not.toBe(withRows.etag);
    expect(withoutRows.bytes).toBeLessThan(withRows.bytes);

    // Each is encoded once, and kept.
    expect(await encodedInZone({ overview, buildHistory })).toBe(withoutRows);
    expect(await encodedInZone({ overview, buildHistory, readRows })).toBe(
      withRows,
    );

    // The history is cut once for both.
    expect(buildHistory).toHaveBeenCalledTimes(1);
    expect(readRows).toHaveBeenCalledTimes(1);
  });

  test("a failed read of the rows is never kept: the next request reads them again", async () => {
    const overview: StatusPageOverviewBase = await overviewOf(builder());
    const buildHistory: Mock<
      () => Promise<{ json: JSONObject; cutIn: string }>
    > = historyBuilder();
    const readRows: Mock<() => Promise<JSONObject>> = jest
      .fn(async (): Promise<JSONObject> => {
        return { monitorStatusTimelines: [{ _id: "row" }] };
      })
      .mockRejectedValueOnce(new Error("Postgres went away"));

    await expect(inZone({ overview, buildHistory, readRows })).rejects.toThrow(
      "Postgres went away",
    );

    expect(
      (await inZone({ overview, buildHistory, readRows }))[
        "monitorStatusTimelines"
      ],
    ).toEqual([{ _id: "row" }]);
    expect(readRows).toHaveBeenCalledTimes(2);

    // And the overview without them never waited on them.
    expect(await inZone({ overview, buildHistory })).not.toHaveProperty(
      "monitorStatusTimelines",
    );
  });

  test("a new overview reads its own rows", async () => {
    const readRows: Mock<() => Promise<JSONObject>> = rowsReader();
    const buildHistory: Mock<
      () => Promise<{ json: JSONObject; cutIn: string }>
    > = historyBuilder();

    const first: JSONObject = await inZone({
      overview: overviewBase(1),
      buildHistory,
      readRows,
    });
    const second: JSONObject = await inZone({
      overview: overviewBase(2),
      buildHistory,
      readRows,
    });

    expect(readRows).toHaveBeenCalledTimes(2);
    expect(first["monitorStatusTimelines"]).not.toEqual(
      second["monitorStatusTimelines"],
    );
  });

  test("another pod serves the rows one pod read for the overview in Redis", async () => {
    const build: Mock<() => Promise<StatusPageOverviewBase>> = builder();
    const readRows: Mock<() => Promise<JSONObject>> = rowsReader();
    const buildHistory: Mock<
      () => Promise<{ json: JSONObject; cutIn: string }>
    > = historyBuilder();

    const here: JSONObject = await inZone({
      overview: await overviewOf(build),
      buildHistory,
      readRows,
    });
    await settle();

    becomeAnotherPod();

    const there: JSONObject = await inZone({
      overview: await overviewOf(build),
      buildHistory,
      readRows,
    });

    expect(build).toHaveBeenCalledTimes(1);
    expect(readRows).toHaveBeenCalledTimes(1);
    expect(there).toEqual(here);
    expect(
      redis.keys().some((key: string): boolean => {
        return key.includes("|monitor-status-timelines");
      }),
    ).toBe(true);
  });

  test("while Redis cannot be reached, each pod reads its own", async () => {
    const build: Mock<() => Promise<StatusPageOverviewBase>> = builder();
    const readRows: Mock<() => Promise<JSONObject>> = rowsReader();
    const buildHistory: Mock<
      () => Promise<{ json: JSONObject; cutIn: string }>
    > = historyBuilder();

    redis.isReachable = false;

    await inZone({ overview: await overviewOf(build), buildHistory, readRows });
    becomeAnotherPod();
    await inZone({ overview: await overviewOf(build), buildHistory, readRows });

    expect(readRows).toHaveBeenCalledTimes(2);
  });
});

describe("StatusPageOverviewCache.getResponseKey", () => {
  test("keeps the responses with the rows and without them apart, per zone", () => {
    const keys: Array<string> = [
      StatusPageOverviewCache.getResponseKey({
        timezone: "UTC",
        withMonitorStatusTimelines: true,
      }),
      StatusPageOverviewCache.getResponseKey({
        timezone: "UTC",
        withMonitorStatusTimelines: false,
      }),
      StatusPageOverviewCache.getResponseKey({
        timezone: "Europe/Berlin",
        withMonitorStatusTimelines: true,
      }),
      StatusPageOverviewCache.getResponseKey({
        timezone: "Europe/Berlin",
        withMonitorStatusTimelines: false,
      }),
    ];

    expect(new Set(keys).size).toBe(4);
  });
});
