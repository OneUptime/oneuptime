import "@testing-library/jest-dom";
import { act, cleanup, render } from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A LIVE READ OF THE MONITORS LIST IS THE LIST'S OWN REQUEST (#12436).
 *
 * The Monitors list keeps itself current: as monitors change - in an
 * outage, all the time - it reads its rows again, every 5 s at most. Each
 * such read also read the rows' owners (two requests), their Last checked
 * and Response time (one), and the status strip above the list (five: the
 * project's statuses and a count a tile): eight requests besides the
 * list's own, every 5 s, for every open Monitors tab. A page, a sort or a
 * search paid the same.
 *
 * The real MonitorTable is drawn here, with its real owners, readings and
 * strip, and every request they send is counted where it leaves
 * (API.fetch). The table's rows stand in for its reads: ModelTable is
 * replaced, and the list's reads are its onFetchSuccess, told whether the
 * list made the read to keep itself current. Held here:
 *
 *   - a live read of the same rows sends nothing more for a minute after
 *     the readings were read, and the readings alone once they are older;
 *     the owners are read again every five minutes (#12431);
 *   - the strip reads on its own pace as monitors change - at most every
 *     30 s - and never with the list's reads;
 *   - a read that brings other rows, or one the reader makes, reads their
 *     owners and readings at once - and still not the strip;
 *   - ten minutes of a storm, in numbers.
 */

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string): string => {
          return key;
        },
      };
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: () => {
        return [];
      },
      getProjectPermissions: () => {
        return [];
      },
      getGlobalPermissions: () => {
        return [];
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: () => {
        return false;
      },
      getUserId: () => {
        return null;
      },
    },
  };
});

type FetchSuccess = (
  data: Array<Monitor>,
  totalCount: number,
  read?: { isBackground: boolean } | undefined,
) => void;

type CapturedTableProps = {
  onFetchSuccess?: FetchSuccess | undefined;
};

let capturedTableProps: CapturedTableProps | null = null;

// The table's reads are the test's: what it draws is not what is counted.
jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: CapturedTableProps) => {
      capturedTableProps = props;
      return null;
    },
  };
});

// Read once as the list is drawn, never with its reads: not counted here.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/CustomFields/useCustomFieldFacets",
  () => {
    return {
      __esModule: true,
      default: () => {
        return { facets: [], isLoading: false };
      },
    };
  },
);

jest.mock("../../../UI/Components/BulkUpdate/BulkLabelActions", () => {
  return {
    __esModule: true,
    default: () => {
      return { bulkActions: [], modals: null };
    },
  };
});

jest.mock("../../../UI/Components/BulkUpdate/BulkOwnerActions", () => {
  return {
    __esModule: true,
    default: () => {
      return { rowActions: [], bulkActions: [], modals: null };
    },
  };
});

jest.mock("../../../../App/FeatureSet/Dashboard/src/Utils/Probe", () => {
  return {
    __esModule: true,
    default: {
      getAllProbes: async () => {
        return [];
      },
    },
  };
});

import MonitorTable from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorTable";
import { MONITOR_STATUS_SUMMARY_MIN_INTERVAL_IN_MS } from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorStatusSummaryTiles";
import { MONITOR_TELEMETRY_KEPT_FOR_IN_MS } from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/useMonitorListTelemetry";
import { OWNERS_KEPT_FOR_IN_MS } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/useResourceOwners";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import ModelEventType from "../../../Types/Realtime/ModelEventType";
import API from "../../../UI/Utils/API/API";
import { setOpenLiveConnection } from "../../../UI/Utils/LiveConnection";
import ModelListCache from "../../../UI/Utils/ModelListCache";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";
import type Realtime from "../../../UI/Utils/Realtime";

const PROJECT_ID: ObjectID = new ObjectID(
  "12436000-0000-4000-8000-0000000000f1",
);
const OPERATIONAL_STATUS_ID: string = "12436000-0000-4000-8000-0000000000f2";

const NOW: Date = new Date("2026-12-03T10:00:00.000Z");
const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
// How often the list reads its rows again while monitors change (useLiveRows).
const LIVE_READ_EVERY_IN_MS: number = 5 * SECOND;

// What each request the page sends is for, by where it goes.
enum Sent {
  Strip = "strip",
  Statuses = "statuses",
  Owners = "owners",
  Readings = "readings",
  Other = "other",
}

// Each request the page sent: what for, where to, and when (from the test's start).
let sent: Array<{ what: Sent; path: string; at: number }> = [];

const kindOf: (path: string) => Sent = (path: string): Sent => {
  if (path.endsWith("/monitor/count-by-group")) {
    return Sent.Strip;
  }

  if (path.endsWith("/monitor-status/get-list")) {
    return Sent.Statuses;
  }

  if (
    path.endsWith("/monitor-owner-user/get-list") ||
    path.endsWith("/monitor-owner-team/get-list")
  ) {
    return Sent.Owners;
  }

  if (path.endsWith("/monitor/list-telemetry")) {
    return Sent.Readings;
  }

  return Sent.Other;
};

// The server's answers: the shape each read is answered in.
const answerTo: (path: string) => HTTPResponse<JSONObject> = (
  path: string,
): HTTPResponse<JSONObject> => {
  switch (kindOf(path)) {
    case Sent.Strip:
      return new HTTPResponse<JSONObject>(
        200,
        {
          groups: [
            {
              values: {
                currentMonitorStatusId: OPERATIONAL_STATUS_ID,
                disableActiveMonitoring: false,
              },
              count: 3,
            },
          ],
          hasMore: false,
        },
        {},
      );
    case Sent.Statuses:
      return new HTTPResponse<JSONObject>(
        200,
        {
          data: [
            {
              _id: OPERATIONAL_STATUS_ID,
              isOperationalState: true,
              isOfflineState: false,
            },
          ],
          count: 1,
          skip: 0,
          limit: 10000,
        },
        {},
      );
    case Sent.Readings:
      return new HTTPResponse<JSONObject>(200, { monitors: [] }, {});
    default:
      return new HTTPResponse<JSONObject>(
        200,
        path.endsWith("/count")
          ? { count: 0 }
          : { data: [], count: 0, skip: 0, limit: 10 },
        {},
      );
  }
};

// The requests sent since `from` (an index into `sent`), by what they are for.
const countSince: (from: number) => Record<Sent, number> = (
  from: number,
): Record<Sent, number> => {
  const counts: Record<Sent, number> = {
    [Sent.Strip]: 0,
    [Sent.Statuses]: 0,
    [Sent.Owners]: 0,
    [Sent.Readings]: 0,
    [Sent.Other]: 0,
  };

  for (const request of sent.slice(from)) {
    counts[request.what] += 1;
  }

  return counts;
};

/*
 * The live connection, faked where the app keeps it: a monitor's change
 * reaches whoever listens for changes of the project's monitors.
 */
const listeners: Array<{
  modelName: string;
  eventType: ModelEventType;
  onEvent: () => void;
  isStopped: boolean;
}> = [];

const fakeConnection: unknown = {
  listenToModelEvent: (
    listen: { modelType: { name: string }; eventType: ModelEventType },
    onEvent: () => void,
  ): (() => void) => {
    const listener: {
      modelName: string;
      eventType: ModelEventType;
      onEvent: () => void;
      isStopped: boolean;
    } = {
      modelName: listen.modelType.name,
      eventType: listen.eventType,
      onEvent: onEvent,
      isStopped: false,
    };

    listeners.push(listener);

    return (): void => {
      listener.isStopped = true;
    };
  },
};

const settle: () => Promise<void> = async (): Promise<void> => {
  for (let i: number = 0; i < 8; i++) {
    await act(async (): Promise<void> => {
      await Promise.resolve();
    });
  }
};

const wait: (ms: number) => Promise<void> = async (
  ms: number,
): Promise<void> => {
  await act(async (): Promise<void> => {
    jest.advanceTimersByTime(ms);
    await Promise.resolve();
  });
  await settle();
};

function monitorOf(index: number, monitorType: MonitorType): Monitor {
  return Object.assign(new Monitor(), {
    _id: `12436000-0000-4000-8000-0000000d${String(index).padStart(4, "0")}`,
    monitorType: monitorType,
    name: `Monitor ${index}`,
  });
}

// A page of the list: probe-based monitors, and others.
const PAGE: Array<Monitor> = [
  monitorOf(1, MonitorType.Website),
  monitorOf(2, MonitorType.API),
  monitorOf(3, MonitorType.Ping),
  monitorOf(4, MonitorType.Manual),
  monitorOf(5, MonitorType.IncomingRequest),
];

// A monitor changes: the server announces it, and the list reads its rows again.
const monitorChanged: () => void = (): void => {
  act((): void => {
    for (const listener of listeners) {
      if (
        !listener.isStopped &&
        listener.modelName === "Monitor" &&
        listener.eventType === ModelEventType.Update
      ) {
        listener.onEvent();
      }
    }
  });
};

const listRead: (
  rows: Array<Monitor>,
  read: { isBackground: boolean },
) => Promise<void> = async (
  rows: Array<Monitor>,
  read: { isBackground: boolean },
): Promise<void> => {
  act((): void => {
    capturedTableProps!.onFetchSuccess!(rows, rows.length, read);
  });
  await settle();
};

const LIVE: { isBackground: boolean } = { isBackground: true };
const READER: { isBackground: boolean } = { isBackground: false };

// The list, drawn, and its first read in: what it sends from here on is counted.
const drawList: () => Promise<void> = async (): Promise<void> => {
  render(
    <MemoryRouter>
      <MonitorTable query={{}} />
    </MemoryRouter>,
  );
  await settle();

  expect(capturedTableProps?.onFetchSuccess).toBeDefined();

  await listRead(PAGE, READER);
};

beforeEach(() => {
  jest.useFakeTimers({ now: NOW });
  capturedTableProps = null;
  sent = [];
  listeners.length = 0;
  window.localStorage.clear();
  ModelListCache.invalidate();
  setOpenLiveConnection(fakeConnection as typeof Realtime);

  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: (): DocumentVisibilityState => {
      return "visible";
    },
  });

  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  // The reader may read monitors, their owners and their probes.
  jest
    .spyOn(PermissionGate, "check")
    .mockReturnValue({ isAllowed: true } as never);

  jest.spyOn(API, "fetch").mockImplementation((async (options: {
    method: unknown;
    url: unknown;
  }): Promise<HTTPResponse<JSONObject>> => {
    const path: string = String(options.url).replace(/^[a-z]+:\/\/[^/]+/, "");

    sent.push({
      what: kindOf(path),
      path: path,
      at: Date.now() - NOW.getTime(),
    });

    return answerTo(path);
  }) as never);

  Navigation.setLocation({
    pathname: `/dashboard/${PROJECT_ID.toString()}/monitors`,
  } as unknown as Parameters<typeof Navigation.setLocation>[0]);
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
  ModelListCache.invalidate();
  setOpenLiveConnection(null as unknown as typeof Realtime);
});

describe("a live read of the same rows", () => {
  test("sends nothing besides the list's own request for a minute, and the readings alone once they are older", async () => {
    await drawList();

    // The reader's read read the rows' owners and readings.
    const drawn: number = sent.length;

    for (let second: number = 5; second < 60; second += 5) {
      await wait(LIVE_READ_EVERY_IN_MS);
      await listRead(PAGE, LIVE);
    }

    expect(countSince(drawn)).toEqual({
      [Sent.Strip]: 0,
      [Sent.Statuses]: 0,
      [Sent.Owners]: 0,
      [Sent.Readings]: 0,
      [Sent.Other]: 0,
    });

    // A minute on: the readings, and nothing else.
    await wait(LIVE_READ_EVERY_IN_MS);
    const atAMinute: number = sent.length;
    await listRead(PAGE, LIVE);

    expect(countSince(atAMinute)).toEqual({
      [Sent.Strip]: 0,
      [Sent.Statuses]: 0,
      [Sent.Owners]: 0,
      [Sent.Readings]: 1,
      [Sent.Other]: 0,
    });
  });

  test("whose rows changed reads the new rows' owners and readings at once", async () => {
    await drawList();

    await wait(LIVE_READ_EVERY_IN_MS);
    const before: number = sent.length;

    // A monitor made comes onto the page.
    await listRead([monitorOf(6, MonitorType.Website), ...PAGE], LIVE);

    expect(countSince(before)).toEqual({
      [Sent.Strip]: 0,
      [Sent.Statuses]: 0,
      [Sent.Owners]: 2,
      [Sent.Readings]: 1,
      [Sent.Other]: 0,
    });
  });
});

describe("a read the reader makes - a page, a sort, a search", () => {
  test("reads its rows' owners and readings, and not the strip above the list", async () => {
    await drawList();

    for (let read: number = 0; read < 5; read++) {
      await wait(2 * SECOND);
      const before: number = sent.length;

      await listRead(PAGE, READER);

      expect(countSince(before)).toEqual({
        [Sent.Strip]: 0,
        [Sent.Statuses]: 0,
        [Sent.Owners]: 2,
        [Sent.Readings]: 1,
        [Sent.Other]: 0,
      });
    }
  });
});

describe("the strip above the list", () => {
  test("is one grouped count as it is drawn, with the project's statuses", async () => {
    render(
      <MemoryRouter>
        <MonitorTable query={{}} />
      </MemoryRouter>,
    );
    await settle();

    expect(countSince(0)[Sent.Strip]).toBe(1);
    expect(countSince(0)[Sent.Statuses]).toBe(1);
  });

  test("reads as monitors change, at most every 30 s - not with the list's reads", async () => {
    await drawList();

    const drawn: number = sent.length;

    // Two minutes of monitors changing, and the list reading its rows again, every 5 s.
    for (let tick: number = 1; tick <= 24; tick++) {
      await wait(LIVE_READ_EVERY_IN_MS);

      monitorChanged();
      await settle();

      // The list's own read of its rows asks the strip nothing.
      const before: number = sent.length;
      await listRead(PAGE, LIVE);

      expect(countSince(before)[Sent.Strip]).toBe(0);
    }

    // When the strip read: the first change at once, then every 30 s.
    const stripReadAt: Array<number> = sent
      .slice(drawn)
      .filter((request: { what: Sent }): boolean => {
        return request.what === Sent.Strip;
      })
      .map((request: { at: number }): number => {
        return request.at;
      });

    expect(stripReadAt[0]).toBe(LIVE_READ_EVERY_IN_MS);
    expect(stripReadAt.length).toBeGreaterThanOrEqual(4);
    expect(stripReadAt.length).toBeLessThanOrEqual(
      1 + (2 * MINUTE) / MONITOR_STATUS_SUMMARY_MIN_INTERVAL_IN_MS,
    );

    for (let index: number = 1; index < stripReadAt.length; index++) {
      expect(
        stripReadAt[index]! - stripReadAt[index - 1]!,
      ).toBeGreaterThanOrEqual(MONITOR_STATUS_SUMMARY_MIN_INTERVAL_IN_MS);
    }
  });
});

describe("ten minutes of monitors changing, every 5 s", () => {
  test("cost a few dozen requests besides the list's own, where they cost almost a thousand", async () => {
    expect(OWNERS_KEPT_FOR_IN_MS).toBe(5 * MINUTE);
    expect(MONITOR_TELEMETRY_KEPT_FOR_IN_MS).toBe(MINUTE);

    await drawList();

    const drawn: number = sent.length;
    const reads: number = (10 * MINUTE) / LIVE_READ_EVERY_IN_MS;
    // Each live read's requests besides the list's own, the strip's apart.
    const fanOut: Array<number> = [];

    for (let tick: number = 1; tick <= reads; tick++) {
      await wait(LIVE_READ_EVERY_IN_MS);

      monitorChanged();
      await settle();

      const before: number = sent.length;
      await listRead(PAGE, LIVE);

      const read: Record<Sent, number> = countSince(before);
      fanOut.push(read[Sent.Owners] + read[Sent.Readings] + read[Sent.Other]);
    }

    const storm: Record<Sent, number> = countSince(drawn);

    // The readings once a minute at most, the owners once every five.
    expect(storm[Sent.Readings]).toBeLessThanOrEqual(10);
    expect(storm[Sent.Owners]).toBeLessThanOrEqual(2 * 2);
    // The strip every 30 s at most, its statuses from the cache: a minute each.
    expect(storm[Sent.Strip]).toBeLessThanOrEqual(1 + 20);
    expect(storm[Sent.Statuses]).toBeLessThanOrEqual(1 + 10);
    expect(storm[Sent.Other]).toBe(0);

    /*
     * Every live read is the list's own request and one more at most - but
     * the read, every five minutes, that reads the owners again (#12431).
     */
    const readsWithOwners: number = fanOut.filter((count: number): boolean => {
      return count > 1;
    }).length;

    expect(readsWithOwners).toBeLessThanOrEqual(2);
    expect(Math.max(...fanOut)).toBeLessThanOrEqual(3);

    /*
     * Each read sent eight besides the list's own - the owners, the readings
     * and the strip's five - so ten minutes of them sent 960.
     */
    const total: number =
      storm[Sent.Strip] +
      storm[Sent.Statuses] +
      storm[Sent.Owners] +
      storm[Sent.Readings];

    expect(total).toBeLessThanOrEqual(46);
  });
});
