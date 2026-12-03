import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, renderHook } from "@testing-library/react";
import type { SpyInstance } from "jest-mock";
import MonitorListTelemetryApi from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorListTelemetryApi";
import useMonitorListTelemetry, {
  MONITOR_TELEMETRY_KEPT_FOR_IN_MS,
  MonitorsFetchedRead,
  UseMonitorListTelemetryResult,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/useMonitorListTelemetry";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorProbe from "../../../Models/DatabaseModels/MonitorProbe";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import {
  MAX_MONITORS_PER_LIST_TELEMETRY_READ,
  MonitorListTelemetryEntryJSON,
  MonitorRowTelemetry,
} from "../../../Types/Monitor/MonitorListTelemetry";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";

/*
 * THE MONITOR LIST ASKS THE SERVER FOR ITS "LAST CHECKED" AND "RESPONSE
 * TIME" (#12427).
 *
 * For each read of the list (a page, a sort, a search, a live update), the
 * page's probe-based monitors are sent to POST /monitor/list-telemetry in
 * one request, and the cells show what comes back. The list no longer reads
 * MonitorProbe rows, and with them every step's response body and headers.
 * The server's side has its own suites (MonitorListTelemetryAPI, -Query and
 * -Postgres). Held here:
 *
 *   - the client: the route, the ids, the project's headers; a page larger
 *     than one request takes, in several; a refusal or an answer that
 *     cannot be read fails the read;
 *   - the hook: one request a read, for the probe-based monitors only;
 *     nothing for a reader who may not read probes; the cells show the
 *     answer; an answer to an older read never paints over a newer one; a
 *     failed read leaves the cells as they were;
 *   - the list keeping itself current (#12436): its reads of the same
 *     monitors - every 5 s while monitors change - keep the readings on
 *     show for a minute and read them again after it, never shown loading;
 *     a read the reader makes, or one that brings other monitors, reads at
 *     once.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12427000-0000-4000-8000-0000000000aa",
);

interface Ask {
  url: string;
  monitorIds: Array<string>;
  headers: unknown;
}

const server: {
  asks: Array<Ask>;
  // Each monitor's answer; a monitor not here is not in the answer.
  telemetry: Map<string, MonitorListTelemetryEntryJSON>;
  // Set: the next request's answer, in place of the server's.
  nextAnswer: (() => unknown) | null;
  // Set: requests wait until the test lets them answer.
  hold: boolean;
  held: Array<() => void>;
} = {
  asks: [],
  telemetry: new Map(),
  nextAnswer: null,
  hold: false,
  held: [],
};

let postSpy: SpyInstance;
let getListSpy: SpyInstance;

function monitorOf(monitorType: MonitorType | undefined): Monitor {
  return Object.assign(new Monitor(), {
    _id: ObjectID.generate().toString(),
    monitorType: monitorType,
  });
}

function entryOf(
  monitor: Monitor,
  lastCheckedAt: string | null,
  responseTimeInMs: number | null,
): MonitorListTelemetryEntryJSON {
  return {
    monitorId: monitor._id!.toString(),
    lastCheckedAt,
    responseTimeInMs,
  };
}

async function settle(): Promise<void> {
  for (let i: number = 0; i < 5; i++) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

beforeEach(() => {
  server.asks = [];
  server.telemetry = new Map();
  server.nextAnswer = null;
  server.hold = false;
  server.held = [];

  jest.spyOn(ModelAPI, "getCommonHeaders").mockReturnValue({
    tenantid: PROJECT_ID.toString(),
  } as never);
  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  jest
    .spyOn(PermissionGate, "check")
    .mockReturnValue({ isAllowed: true } as never);
  getListSpy = jest.spyOn(ModelAPI, "getList") as unknown as SpyInstance;

  postSpy = jest.spyOn(API, "post").mockImplementation((async (request: {
    url: unknown;
    data: { monitorIds: Array<string> };
    headers: unknown;
  }): Promise<unknown> => {
    server.asks.push({
      url: String(request.url),
      monitorIds: request.data.monitorIds,
      headers: request.headers,
    });

    const answerNow: () => unknown =
      server.nextAnswer ||
      ((): unknown => {
        return {
          monitors: request.data.monitorIds
            .map((monitorId: string) => {
              return server.telemetry.get(monitorId);
            })
            .filter(Boolean),
        };
      });
    server.nextAnswer = null;

    if (server.hold) {
      await new Promise<void>((resolve: () => void) => {
        server.held.push(resolve);
      });
    }

    const body: unknown = answerNow();

    if (body instanceof Error) {
      throw body;
    }

    return body instanceof HTTPErrorResponse
      ? body
      : new HTTPResponse<JSONObject>(200, body as JSONObject, {});
  }) as never) as unknown as SpyInstance;
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("asking the server for a page's Last checked and Response time", () => {
  test("posts the monitor ids to /monitor/list-telemetry, with the project's headers, and reads the answer by monitor", async () => {
    const monitor: Monitor = monitorOf(MonitorType.Website);
    server.telemetry.set(
      monitor._id!.toString(),
      entryOf(monitor, "2026-12-03T10:00:00.000Z", 42),
    );

    const telemetry: Map<string, MonitorRowTelemetry> =
      await MonitorListTelemetryApi.fetchTelemetry([monitor._id!.toString()]);

    expect(server.asks).toHaveLength(1);
    expect(server.asks[0]!.url).toMatch(/\/monitor\/list-telemetry$/);
    expect(server.asks[0]!.monitorIds).toEqual([monitor._id!.toString()]);
    expect(server.asks[0]!.headers).toEqual({
      tenantid: PROJECT_ID.toString(),
    });
    expect(telemetry).toEqual(
      new Map([
        [
          monitor._id!.toString(),
          {
            lastCheckedAt: new Date("2026-12-03T10:00:00.000Z"),
            responseTimeInMs: 42,
          },
        ],
      ]),
    );
  });

  test(`a page of more than ${MAX_MONITORS_PER_LIST_TELEMETRY_READ} monitors is asked about in requests the server takes, at once, and every answer is kept`, async () => {
    const ids: Array<string> = Array.from({ length: 230 }, (): string => {
      return ObjectID.generate().toString();
    });

    for (const monitorId of ids) {
      server.telemetry.set(monitorId, {
        monitorId,
        lastCheckedAt: null,
        responseTimeInMs: 1,
      });
    }

    const telemetry: Map<string, MonitorRowTelemetry> =
      await MonitorListTelemetryApi.fetchTelemetry(ids);

    expect(
      server.asks.map((ask: Ask): number => {
        return ask.monitorIds.length;
      }),
    ).toEqual([100, 100, 30]);
    expect(telemetry.size).toBe(230);
  });

  test("no monitors, no request", async () => {
    expect((await MonitorListTelemetryApi.fetchTelemetry([])).size).toBe(0);
    expect(postSpy).not.toHaveBeenCalled();
  });

  test("a refusal, a failed request or an answer that cannot be read fails the read", async () => {
    const monitorId: string = ObjectID.generate().toString();

    server.nextAnswer = () => {
      return new HTTPErrorResponse(
        403,
        {
          message:
            "You do not have permission to read this project's monitor probes.",
        },
        {},
      );
    };
    await expect(
      MonitorListTelemetryApi.fetchTelemetry([monitorId]),
    ).rejects.toBeInstanceOf(HTTPErrorResponse);

    server.nextAnswer = () => {
      return new Error("Network Error");
    };
    await expect(
      MonitorListTelemetryApi.fetchTelemetry([monitorId]),
    ).rejects.toThrow("Network Error");

    server.nextAnswer = () => {
      return { data: [] };
    };
    await expect(
      MonitorListTelemetryApi.fetchTelemetry([monitorId]),
    ).rejects.toThrow();
  });
});

describe("useMonitorListTelemetry", () => {
  function mount(): { current: UseMonitorListTelemetryResult } {
    return renderHook(() => {
      return useMonitorListTelemetry();
    }).result;
  }

  test("one request for each read of the list, with its probe-based monitors only - and no MonitorProbe rows read", async () => {
    const website: Monitor = monitorOf(MonitorType.Website);
    const synthetic: Monitor = monitorOf(MonitorType.SyntheticMonitor);
    const ping: Monitor = monitorOf(MonitorType.Ping);
    const manual: Monitor = monitorOf(MonitorType.Manual);
    const server_: Monitor = monitorOf(MonitorType.Server);
    const untyped: Monitor = monitorOf(undefined);

    const hook: { current: UseMonitorListTelemetryResult } = mount();

    act(() => {
      hook.current.onMonitorsFetched([
        website,
        manual,
        synthetic,
        server_,
        ping,
        untyped,
      ]);
    });
    await settle();

    expect(server.asks).toHaveLength(1);
    expect(server.asks[0]!.monitorIds).toEqual([
      website._id,
      synthetic._id,
      ping._id,
    ]);
    expect(getListSpy).not.toHaveBeenCalled();

    // Another read of the list - a page, a search: one more request.
    act(() => {
      hook.current.onMonitorsFetched([website, ping]);
    });
    await settle();

    expect(server.asks).toHaveLength(2);
    expect(server.asks[1]!.monitorIds).toEqual([website._id, ping._id]);
  });

  test("the cells show the answer: each probe-based monitor its own values, one with no answer dashes, the others their own rows'", async () => {
    const website: Monitor = monitorOf(MonitorType.Website);
    const api: Monitor = monitorOf(MonitorType.API);
    const incoming: Monitor = Object.assign(
      monitorOf(MonitorType.IncomingRequest),
      {
        incomingRequestMonitorHeartbeatCheckedAt: new Date(
          "2026-12-03T09:00:00.000Z",
        ),
      },
    );

    server.telemetry.set(
      website._id!.toString(),
      entryOf(website, "2026-12-03T10:00:00.000Z", 245.5),
    );

    const hook: { current: UseMonitorListTelemetryResult } = mount();

    act(() => {
      hook.current.onMonitorsFetched([website, api, incoming]);
    });

    expect(hook.current.isTelemetryLoadingForMonitor(website)).toBe(true);
    expect(hook.current.isTelemetryLoadingForMonitor(incoming)).toBe(false);

    await settle();

    expect(hook.current.isTelemetryLoadingForMonitor(website)).toBe(false);
    expect(hook.current.getTelemetryForMonitor(website)).toEqual({
      lastCheckedAt: new Date("2026-12-03T10:00:00.000Z"),
      responseTimeInMs: 245.5,
    });
    expect(hook.current.getTelemetryForMonitor(api)).toEqual({
      lastCheckedAt: null,
      responseTimeInMs: null,
    });
    expect(hook.current.getTelemetryForMonitor(incoming)).toEqual({
      lastCheckedAt: new Date("2026-12-03T09:00:00.000Z"),
      responseTimeInMs: null,
    });
  });

  test("a reader who may not read monitor probes, or a list with no project, asks nothing", async () => {
    const website: Monitor = monitorOf(MonitorType.Website);
    const hook: { current: UseMonitorListTelemetryResult } = mount();

    jest.spyOn(PermissionGate, "check").mockImplementation(((
      model: unknown,
    ) => {
      return { isAllowed: !(model instanceof MonitorProbe) };
    }) as never);

    act(() => {
      hook.current.onMonitorsFetched([website]);
    });
    await settle();

    jest
      .spyOn(PermissionGate, "check")
      .mockReturnValue({ isAllowed: true } as never);
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(null);

    act(() => {
      hook.current.onMonitorsFetched([website]);
    });
    await settle();

    expect(postSpy).not.toHaveBeenCalled();
    expect(hook.current.isTelemetryLoadingForMonitor(website)).toBe(false);
  });

  test("an answer to an older read never paints over a newer one", async () => {
    const website: Monitor = monitorOf(MonitorType.Website);
    const hook: { current: UseMonitorListTelemetryResult } = mount();

    server.hold = true;
    server.telemetry.set(
      website._id!.toString(),
      entryOf(website, "2026-12-03T10:00:00.000Z", 100),
    );

    act(() => {
      hook.current.onMonitorsFetched([website]);
    });
    await settle();

    server.telemetry.set(
      website._id!.toString(),
      entryOf(website, "2026-12-03T10:01:00.000Z", 200),
    );

    act(() => {
      hook.current.onMonitorsFetched([website]);
    });
    await settle();

    expect(server.held).toHaveLength(2);

    // The newer read lands first, then the older one.
    await act(async () => {
      server.held[1]!();
    });
    await settle();
    await act(async () => {
      server.held[0]!();
    });
    await settle();

    expect(hook.current.getTelemetryForMonitor(website)).toEqual({
      lastCheckedAt: new Date("2026-12-03T10:01:00.000Z"),
      responseTimeInMs: 200,
    });
    expect(hook.current.isTelemetryLoadingForMonitor(website)).toBe(false);
  });

  test("a failed read leaves the cells as they were, and stops loading", async () => {
    const website: Monitor = monitorOf(MonitorType.Website);
    const hook: { current: UseMonitorListTelemetryResult } = mount();

    server.telemetry.set(
      website._id!.toString(),
      entryOf(website, "2026-12-03T10:00:00.000Z", 100),
    );

    act(() => {
      hook.current.onMonitorsFetched([website]);
    });
    await settle();

    server.nextAnswer = () => {
      return new HTTPErrorResponse(500, { message: "Server error" }, {});
    };

    act(() => {
      hook.current.onMonitorsFetched([website]);
    });
    await settle();

    expect(server.asks).toHaveLength(2);
    expect(hook.current.isTelemetryLoadingForMonitor(website)).toBe(false);
    expect(hook.current.getTelemetryForMonitor(website)).toEqual({
      lastCheckedAt: new Date("2026-12-03T10:00:00.000Z"),
      responseTimeInMs: 100,
    });
  });
});

describe("the list keeping itself current reads the readings at most once a minute (#12436)", () => {
  const NOW: Date = new Date("2026-12-03T10:00:00.000Z");
  const SECOND: number = 1000;
  // A read the list makes to keep itself current (useLiveRows).
  const LIVE: MonitorsFetchedRead = { isBackground: true };

  function mount(): { current: UseMonitorListTelemetryResult } {
    return renderHook(() => {
      return useMonitorListTelemetry();
    }).result;
  }

  const wait: (ms: number) => void = (ms: number): void => {
    act(() => {
      jest.advanceTimersByTime(ms);
    });
  };

  const idsOf: (monitors: Array<Monitor>) => Array<string> = (
    monitors: Array<Monitor>,
  ): Array<string> => {
    return monitors
      .map((monitor: Monitor): string => {
        return monitor._id!.toString();
      })
      .sort();
  };

  beforeEach(() => {
    jest.useFakeTimers({ now: NOW });
  });

  afterEach(() => {
    jest.useRealTimers();
  });

  test("its reads of the same monitors keep the readings on show for a minute, and read them again after it - never shown loading", async () => {
    expect(MONITOR_TELEMETRY_KEPT_FOR_IN_MS).toBe(60 * SECOND);

    const website: Monitor = monitorOf(MonitorType.Website);
    const ping: Monitor = monitorOf(MonitorType.Ping);
    const manual: Monitor = monitorOf(MonitorType.Manual);

    server.telemetry.set(
      website._id!.toString(),
      entryOf(website, "2026-12-03T10:00:00.000Z", 120),
    );

    const hook: { current: UseMonitorListTelemetryResult } = mount();

    act(() => {
      hook.current.onMonitorsFetched([website, ping, manual]);
    });
    await settle();

    expect(server.asks).toHaveLength(1);

    // Every 5 s for 55 s: the same monitors, in another order, or with one that has no readings.
    for (let second: number = 5; second < 60; second += 5) {
      wait(5 * SECOND);

      act(() => {
        hook.current.onMonitorsFetched(
          second % 10 === 0 ? [ping, website] : [website, manual, ping],
          LIVE,
        );
      });
      await settle();
    }

    expect(server.asks).toHaveLength(1);
    expect(hook.current.getTelemetryForMonitor(website)).toEqual({
      lastCheckedAt: new Date("2026-12-03T10:00:00.000Z"),
      responseTimeInMs: 120,
    });

    // A minute on, the next read asks again: the readings stay on show while it does.
    server.telemetry.set(
      website._id!.toString(),
      entryOf(website, "2026-12-03T10:01:00.000Z", 90),
    );
    server.hold = true;
    wait(5 * SECOND);

    act(() => {
      hook.current.onMonitorsFetched([website, ping, manual], LIVE);
    });
    await settle();

    expect(server.asks).toHaveLength(2);
    expect([...server.asks[1]!.monitorIds].sort()).toEqual(
      idsOf([website, ping]),
    );
    expect(hook.current.isTelemetryLoadingForMonitor(website)).toBe(false);
    expect(hook.current.getTelemetryForMonitor(website)).toEqual({
      lastCheckedAt: new Date("2026-12-03T10:00:00.000Z"),
      responseTimeInMs: 120,
    });

    await act(async () => {
      server.held[0]!();
    });
    await settle();

    expect(hook.current.getTelemetryForMonitor(website)).toEqual({
      lastCheckedAt: new Date("2026-12-03T10:01:00.000Z"),
      responseTimeInMs: 90,
    });

    // And the minute starts again from that read.
    wait(30 * SECOND);
    act(() => {
      hook.current.onMonitorsFetched([website, ping], LIVE);
    });
    await settle();

    expect(server.asks).toHaveLength(2);
  });

  test("a read that brings other monitors reads at once", async () => {
    const website: Monitor = monitorOf(MonitorType.Website);
    const ping: Monitor = monitorOf(MonitorType.Ping);
    const api: Monitor = monitorOf(MonitorType.API);
    const hook: { current: UseMonitorListTelemetryResult } = mount();

    act(() => {
      hook.current.onMonitorsFetched([website, ping]);
    });
    await settle();

    // A monitor gone from the page.
    wait(5 * SECOND);
    act(() => {
      hook.current.onMonitorsFetched([website], LIVE);
    });
    await settle();

    // A monitor made.
    wait(5 * SECOND);
    act(() => {
      hook.current.onMonitorsFetched([api, website], LIVE);
    });
    await settle();

    // The same again: kept.
    wait(5 * SECOND);
    act(() => {
      hook.current.onMonitorsFetched([website, api], LIVE);
    });
    await settle();

    expect(
      server.asks.map((ask: Ask): Array<string> => {
        return [...ask.monitorIds].sort();
      }),
    ).toEqual([
      idsOf([website, ping]),
      idsOf([website]),
      idsOf([website, api]),
    ]);
  });

  test("a read the reader makes - a page, a search, Refresh - reads at once, and shows the readings loading", async () => {
    const website: Monitor = monitorOf(MonitorType.Website);
    const hook: { current: UseMonitorListTelemetryResult } = mount();

    act(() => {
      hook.current.onMonitorsFetched([website]);
    });
    await settle();

    wait(5 * SECOND);
    act(() => {
      hook.current.onMonitorsFetched([website], { isBackground: false });
    });

    expect(hook.current.isTelemetryLoadingForMonitor(website)).toBe(true);

    await settle();

    expect(server.asks).toHaveLength(2);
    expect(hook.current.isTelemetryLoadingForMonitor(website)).toBe(false);
  });

  test("a read that failed is asked again by the list's next read", async () => {
    const website: Monitor = monitorOf(MonitorType.Website);
    const hook: { current: UseMonitorListTelemetryResult } = mount();

    server.telemetry.set(
      website._id!.toString(),
      entryOf(website, "2026-12-03T10:00:00.000Z", 100),
    );
    server.nextAnswer = () => {
      return new HTTPErrorResponse(502, { message: "Bad gateway" }, {});
    };

    act(() => {
      hook.current.onMonitorsFetched([website]);
    });
    await settle();

    expect(hook.current.getTelemetryForMonitor(website)).toEqual({
      lastCheckedAt: null,
      responseTimeInMs: null,
    });

    wait(5 * SECOND);
    act(() => {
      hook.current.onMonitorsFetched([website], LIVE);
    });
    await settle();

    expect(server.asks).toHaveLength(2);
    expect(hook.current.getTelemetryForMonitor(website)).toEqual({
      lastCheckedAt: new Date("2026-12-03T10:00:00.000Z"),
      responseTimeInMs: 100,
    });

    // Read now: kept.
    wait(5 * SECOND);
    act(() => {
      hook.current.onMonitorsFetched([website], LIVE);
    });
    await settle();

    expect(server.asks).toHaveLength(2);
  });

  test("a read still on its way is not asked again by the list's reads", async () => {
    const website: Monitor = monitorOf(MonitorType.Website);
    const hook: { current: UseMonitorListTelemetryResult } = mount();

    server.hold = true;
    server.telemetry.set(
      website._id!.toString(),
      entryOf(website, "2026-12-03T10:00:00.000Z", 100),
    );

    act(() => {
      hook.current.onMonitorsFetched([website]);
    });
    await settle();

    for (let read: number = 0; read < 3; read++) {
      wait(5 * SECOND);
      act(() => {
        hook.current.onMonitorsFetched([website], LIVE);
      });
      await settle();
    }

    expect(server.asks).toHaveLength(1);
    expect(hook.current.isTelemetryLoadingForMonitor(website)).toBe(true);

    await act(async () => {
      server.held[0]!();
    });
    await settle();

    expect(hook.current.isTelemetryLoadingForMonitor(website)).toBe(false);
    expect(hook.current.getTelemetryForMonitor(website)).toEqual({
      lastCheckedAt: new Date("2026-12-03T10:00:00.000Z"),
      responseTimeInMs: 100,
    });
  });

  test("the same monitors in another project are other readings: read at once", async () => {
    const website: Monitor = monitorOf(MonitorType.Website);
    const hook: { current: UseMonitorListTelemetryResult } = mount();

    act(() => {
      hook.current.onMonitorsFetched([website]);
    });
    await settle();

    jest
      .spyOn(ProjectUtil, "getCurrentProjectId")
      .mockReturnValue(new ObjectID("12436000-0000-4000-8000-0000000000bb"));

    wait(5 * SECOND);
    act(() => {
      hook.current.onMonitorsFetched([website], LIVE);
    });
    await settle();

    expect(server.asks).toHaveLength(2);
  });
});
