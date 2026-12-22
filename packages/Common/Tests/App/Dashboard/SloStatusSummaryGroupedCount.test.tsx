import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import type { SpyInstance } from "jest-mock";
import React from "react";
import SloStatusSummaryCards from "../../../../App/FeatureSet/Dashboard/src/Components/Slo/SloStatusSummaryCards";
import {
  countSloStatusSummaryTiles,
  getSloStatusSummaryQuery,
  getSloStatusSummaryTileQuery,
  SLO_STATUS_SUMMARY_GROUP_BY,
  SLO_STATUS_SUMMARY_MIN_INTERVAL_IN_MS,
  SLO_STATUS_SUMMARY_TILES,
  SloStatusSummaryCounts,
  SloStatusSummaryTileKey,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Slo/SloStatusSummaryTiles";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import Query from "../../../Types/BaseDatabase/Query";
import {
  CountByGroupResult,
  CountByGroupRow,
} from "../../../Types/Database/CountByGroup";
import ObjectID from "../../../Types/ObjectID";
import ModelEventType from "../../../Types/Realtime/ModelEventType";
import SloStatus from "../../../Types/ServiceLevelObjective/SloStatus";
import { refreshSideMenuCounts } from "../../../UI/Components/SideMenu/SideMenuCountRefresh";
import { setOpenLiveConnection } from "../../../UI/Utils/LiveConnection";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import type Realtime from "../../../UI/Utils/Realtime";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";

/*
 * THE SLO LIST'S STATUS STRIP, IN ONE READ AND AT ITS OWN PACE (#12442).
 *
 * The strip over the SLO list - Healthy, At Risk, Budget Exhausted, Waiting,
 * Misconfigured, Paused, Disabled - asked a count for each tile: seven
 * requests, and seven scans of the SLOs with the same filters. It asked them
 * again on every read of the table below it: every 5 s while SLOs changed
 * (the list reads itself again as they do), and on every page, sort and
 * search, none of which changes its numbers.
 *
 * Now it asks one grouped count - the project's live SLOs, by whether they
 * are turned on and by status - and reads again as SLOs change: at once
 * after a quiet spell, then at most every 30 s, never while the tab is
 * hidden. A change made from the list, which asks the counts beside it to
 * count again, reads it at once. Held here:
 *
 *   - every tile's number is the number its own count gave, on a project
 *     of many SLOs in every state (and some that no tile counts);
 *   - the strip's reads: what it asks, how often, and what reads it at once.
 *
 * That the SLOs page no longer reads the strip with its table is held where
 * the page is read (App/Tests/Dashboard/SloArchiveWiring).
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12442000-0000-4000-8000-000000000a01",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "12442000-0000-4000-8000-000000000a02",
);

const NOW: Date = new Date("2026-12-04T10:00:00.000Z");
const SECOND: number = 1000;

interface FixtureSlo {
  _id: string;
  projectId: ObjectID;
  isArchived: boolean;
  isEnabled: boolean;
  sloStatus: string | null;
}

const sameValue: (actual: unknown, expected: unknown) => boolean = (
  actual: unknown,
  expected: unknown,
): boolean => {
  if (expected instanceof ObjectID || actual instanceof ObjectID) {
    return String(actual) === String(expected);
  }

  return actual === expected;
};

// Whether an SLO matches a query as Postgres answers it: each column equal.
function matches(
  slo: FixtureSlo,
  query: Query<ServiceLevelObjective>,
): boolean {
  return Object.entries(query as Record<string, unknown>).every(
    ([column, expected]: [string, unknown]): boolean => {
      return sameValue(
        (slo as unknown as Record<string, unknown>)[column],
        expected,
      );
    },
  );
}

// Each tile's number as its own count answered it, before #12442.
function countEachTileAlone(slos: Array<FixtureSlo>): SloStatusSummaryCounts {
  const counts: Partial<SloStatusSummaryCounts> = {};

  for (const tile of SLO_STATUS_SUMMARY_TILES) {
    const query: Query<ServiceLevelObjective> = {
      ...getSloStatusSummaryTileQuery(tile),
      projectId: PROJECT_ID,
    };

    counts[tile.key] = slos.filter((slo: FixtureSlo): boolean => {
      return matches(slo, query);
    }).length;
  }

  return counts as SloStatusSummaryCounts;
}

// The grouped count, as Postgres answers it: GROUP BY the two columns.
function countByGroupOf(
  slos: Array<FixtureSlo>,
  query: Query<ServiceLevelObjective>,
): CountByGroupResult {
  const groups: Map<string, CountByGroupRow> = new Map();

  for (const slo of slos) {
    if (!matches(slo, query)) {
      continue;
    }

    const key: string = `${slo.isEnabled}|${slo.sloStatus}`;
    const group: CountByGroupRow = groups.get(key) || {
      values: { isEnabled: slo.isEnabled, sloStatus: slo.sloStatus },
      count: 0,
    };

    group.count += 1;
    groups.set(key, group);
  }

  return {
    groups: Array.from(groups.values()).sort(
      (a: CountByGroupRow, b: CountByGroupRow): number => {
        return b.count - a.count;
      },
    ),
    hasMore: false,
  };
}

// The strip's numbers, from one grouped count.
function countInOneRead(slos: Array<FixtureSlo>): SloStatusSummaryCounts {
  return countSloStatusSummaryTiles(
    countByGroupOf(slos, getSloStatusSummaryQuery(PROJECT_ID)).groups,
  );
}

function sloOf(index: number, fields: Partial<FixtureSlo>): FixtureSlo {
  return {
    _id: `12442000-0000-4000-8000-0000000c${String(index).padStart(4, "0")}`,
    projectId: PROJECT_ID,
    isArchived: false,
    isEnabled: true,
    sloStatus: SloStatus.Healthy,
    ...fields,
  };
}

/*
 * A project of many SLOs, drawn from a seed: in every status and none,
 * turned on and off, archived or not - with SLOs of another project among
 * them, and a status no tile names.
 */
function fixtureProject(seed: number, size: number): Array<FixtureSlo> {
  const random: SeededRandom = seededRandom(seed);
  const statuses: Array<string | null> = [
    ...Object.values(SloStatus),
    null,
    "Retired Status",
  ];
  const slos: Array<FixtureSlo> = [];

  for (let index: number = 0; index < size; index++) {
    slos.push(
      sloOf(index, {
        projectId: random(10) === 0 ? OTHER_PROJECT_ID : PROJECT_ID,
        isArchived: random(8) === 0,
        isEnabled: random(5) !== 0,
        sloStatus: statuses[random(statuses.length)]!,
      }),
    );
  }

  return slos;
}

describe("every tile's number, from one grouped count", () => {
  test("is the number the tile's own count gave, on a project with an SLO of every kind", () => {
    const slos: Array<FixtureSlo> = [
      sloOf(1, { sloStatus: SloStatus.Healthy }),
      sloOf(2, { sloStatus: SloStatus.Healthy }),
      sloOf(3, { sloStatus: SloStatus.AtRisk }),
      sloOf(4, { sloStatus: SloStatus.BudgetExhausted }),
      sloOf(5, { sloStatus: SloStatus.Waiting }),
      sloOf(6, { sloStatus: SloStatus.Misconfigured }),
      sloOf(7, { sloStatus: SloStatus.Paused }),
      // Disabled, whatever the status it kept.
      sloOf(8, { isEnabled: false, sloStatus: SloStatus.BudgetExhausted }),
      sloOf(9, { isEnabled: false, sloStatus: null }),
      // In no tile: archived, of another project, never evaluated.
      sloOf(10, { isArchived: true }),
      sloOf(11, { isArchived: true, isEnabled: false }),
      sloOf(12, { projectId: OTHER_PROJECT_ID }),
      sloOf(13, { sloStatus: null }),
    ];

    const expected: SloStatusSummaryCounts = {
      [SloStatusSummaryTileKey.Healthy]: 2,
      [SloStatusSummaryTileKey.AtRisk]: 1,
      [SloStatusSummaryTileKey.BudgetExhausted]: 1,
      [SloStatusSummaryTileKey.Waiting]: 1,
      [SloStatusSummaryTileKey.Misconfigured]: 1,
      [SloStatusSummaryTileKey.Paused]: 1,
      [SloStatusSummaryTileKey.Disabled]: 2,
    };

    expect(countEachTileAlone(slos)).toEqual(expected);
    expect(countInOneRead(slos)).toEqual(expected);
  });

  test.each([
    [1, 2000],
    [12442, 2000],
    [7, 25],
  ])(
    "is the number the tile's own count gave, on a project drawn from seed %d (%d SLOs)",
    (seed: number, size: number) => {
      const slos: Array<FixtureSlo> = fixtureProject(seed, size);
      const alone: SloStatusSummaryCounts = countEachTileAlone(slos);

      expect(countInOneRead(slos)).toEqual(alone);

      if (size < 2000) {
        return;
      }

      // Every tile counts some of the project, and some SLOs are in none.
      for (const tile of SLO_STATUS_SUMMARY_TILES) {
        expect([tile.key, alone[tile.key] > 0]).toEqual([tile.key, true]);
      }

      const total: number = Object.values(alone).reduce(
        (sum: number, count: number): number => {
          return sum + count;
        },
        0,
      );

      expect(total).toBeLessThan(size);
    },
  );

  test("asks the project's live SLOs, grouped by whether they are turned on and by status", () => {
    expect(SLO_STATUS_SUMMARY_GROUP_BY).toEqual(["isEnabled", "sloStatus"]);
    expect(getSloStatusSummaryQuery(PROJECT_ID)).toEqual({
      isArchived: false,
      projectId: PROJECT_ID,
    });

    // Each tile's own query is the strip's, narrowed.
    for (const tile of SLO_STATUS_SUMMARY_TILES) {
      expect({
        ...getSloStatusSummaryTileQuery(tile),
        projectId: PROJECT_ID,
      }).toMatchObject(getSloStatusSummaryQuery(PROJECT_ID));
    }
  });

  test("counts no group whose switch is neither on nor off", () => {
    expect(
      countSloStatusSummaryTiles([
        { values: { isEnabled: null, sloStatus: SloStatus.Healthy }, count: 4 },
        {
          values: { isEnabled: "true", sloStatus: SloStatus.AtRisk },
          count: 2,
        },
        { values: { isEnabled: true, sloStatus: SloStatus.AtRisk }, count: 1 },
      ]),
    ).toEqual({
      [SloStatusSummaryTileKey.Healthy]: 0,
      [SloStatusSummaryTileKey.AtRisk]: 1,
      [SloStatusSummaryTileKey.BudgetExhausted]: 0,
      [SloStatusSummaryTileKey.Waiting]: 0,
      [SloStatusSummaryTileKey.Misconfigured]: 0,
      [SloStatusSummaryTileKey.Paused]: 0,
      [SloStatusSummaryTileKey.Disabled]: 0,
    });
  });
});

/*
 * The live connection, faked where the app keeps it (LiveConnection): it
 * delivers an SLO's change to whoever listens for that kind of change of
 * SLOs in the project.
 */
interface FakeSubscription {
  modelName: string;
  eventType: string;
  tenantId: string;
  onEvent: () => void;
  isStopped: boolean;
}

const subscriptions: Array<FakeSubscription> = [];

const fakeConnection: {
  listenToModelEvent: (
    listen: {
      modelType: { name: string };
      eventType: ModelEventType;
      tenantId: ObjectID;
    },
    onEvent: () => void,
  ) => () => void;
} = {
  listenToModelEvent: (
    listen: {
      modelType: { name: string };
      eventType: ModelEventType;
      tenantId: ObjectID;
    },
    onEvent: () => void,
  ): (() => void) => {
    const subscription: FakeSubscription = {
      modelName: listen.modelType.name,
      eventType: listen.eventType,
      tenantId: listen.tenantId.toString(),
      onEvent: onEvent,
      isStopped: false,
    };

    subscriptions.push(subscription);

    return (): void => {
      subscription.isStopped = true;
    };
  },
};

const announceSloChange: (
  eventType?: ModelEventType,
  projectId?: ObjectID,
) => void = (
  eventType: ModelEventType = ModelEventType.Update,
  projectId: ObjectID = PROJECT_ID,
): void => {
  act((): void => {
    for (const subscription of subscriptions) {
      if (
        !subscription.isStopped &&
        subscription.modelName === "ServiceLevelObjective" &&
        subscription.eventType === eventType &&
        subscription.tenantId === projectId.toString()
      ) {
        subscription.onEvent();
      }
    }
  });
};

const settle: () => Promise<void> = async (): Promise<void> => {
  for (let i: number = 0; i < 6; i++) {
    await act(async (): Promise<void> => {
      await Promise.resolve();
    });
  }
};

const advance: (ms: number) => Promise<void> = async (
  ms: number,
): Promise<void> => {
  await act(async (): Promise<void> => {
    jest.advanceTimersByTime(ms);
    await Promise.resolve();
  });
  await settle();
};

let isPageHidden: boolean = false;

describe("the strip's reads", () => {
  // The SLOs on the server, as the strip's reads find them.
  let slos: Array<FixtureSlo> = [];
  let countByGroup: SpyInstance;
  let count: SpyInstance;
  // When each grouped count was asked, from the start of the test.
  let countTimes: Array<number> = [];

  const tile: (key: SloStatusSummaryTileKey) => string = (
    key: SloStatusSummaryTileKey,
  ): string => {
    return screen.getByTestId(`slo-status-count-${key}`).textContent || "";
  };

  function strip(refreshToken?: string): React.ReactElement {
    return (
      <SloStatusSummaryCards
        projectId={PROJECT_ID}
        facetSelections={{}}
        facetOperators={{}}
        refreshToken={refreshToken}
      />
    );
  }

  beforeEach(() => {
    jest.useFakeTimers({ now: NOW });
    window.localStorage.clear();
    subscriptions.length = 0;
    setOpenLiveConnection(fakeConnection as unknown as typeof Realtime);
    isPageHidden = false;

    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      get: (): DocumentVisibilityState => {
        return isPageHidden ? "hidden" : "visible";
      },
    });

    slos = [
      sloOf(1, { sloStatus: SloStatus.Healthy }),
      sloOf(2, { sloStatus: SloStatus.Healthy }),
      sloOf(3, { sloStatus: SloStatus.AtRisk }),
      sloOf(4, { sloStatus: SloStatus.BudgetExhausted }),
      sloOf(5, { isEnabled: false }),
    ];
    countTimes = [];

    countByGroup = jest
      .spyOn(ModelAPI, "countByGroup")
      .mockImplementation((async (data: {
        query: Query<ServiceLevelObjective>;
      }): Promise<CountByGroupResult> => {
        countTimes.push(Date.now() - NOW.getTime());
        return countByGroupOf(slos, data.query);
      }) as never) as unknown as SpyInstance;

    count = jest
      .spyOn(ModelAPI, "count")
      .mockRejectedValue(
        new Error("The strip asks no count of its own.") as never,
      ) as unknown as SpyInstance;
  });

  afterEach(() => {
    cleanup();
    jest.useRealTimers();
    jest.restoreAllMocks();
    setOpenLiveConnection(null as unknown as typeof Realtime);
  });

  test("draws the seven tiles from one grouped count", async () => {
    render(strip());
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(1);
    expect(countByGroup.mock.calls[0]![0]).toEqual({
      modelType: ServiceLevelObjective,
      query: { isArchived: false, projectId: PROJECT_ID },
      groupBy: ["isEnabled", "sloStatus"],
    });
    expect(count).not.toHaveBeenCalled();

    expect(tile(SloStatusSummaryTileKey.Healthy)).toBe("2");
    expect(tile(SloStatusSummaryTileKey.AtRisk)).toBe("1");
    expect(tile(SloStatusSummaryTileKey.BudgetExhausted)).toBe("1");
    expect(tile(SloStatusSummaryTileKey.Disabled)).toBe("1");
    expect(tile(SloStatusSummaryTileKey.Paused)).toBe("0");
  });

  test("an SLO that changes reads the strip at once after a quiet spell, and its numbers follow", async () => {
    render(strip());
    await settle();
    await advance(SLO_STATUS_SUMMARY_MIN_INTERVAL_IN_MS);

    // The worker's evaluation: a healthy SLO's budget runs out.
    slos[0]!.sloStatus = SloStatus.BudgetExhausted;
    announceSloChange();
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(2);
    expect(tile(SloStatusSummaryTileKey.Healthy)).toBe("1");
    expect(tile(SloStatusSummaryTileKey.BudgetExhausted)).toBe("2");

    // Another change, a quiet spell later: read at once too.
    await advance(SLO_STATUS_SUMMARY_MIN_INTERVAL_IN_MS);
    slos[2]!.sloStatus = SloStatus.Healthy;
    announceSloChange();
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(3);
    expect(tile(SloStatusSummaryTileKey.AtRisk)).toBe("0");
    expect(tile(SloStatusSummaryTileKey.Healthy)).toBe("2");
    expect(count).not.toHaveBeenCalled();
  });

  /*
   * The server announces an SLO's changes, not its creation or deletion
   * (ServiceLevelObjective's enableRealtimeEventsOn): an SLO made or
   * deleted from the list reaches the strip as the list's change, below.
   */
  test("an SLO made or deleted from the list reads it at once", async () => {
    render(strip());
    await settle();

    slos.push(sloOf(6, { sloStatus: SloStatus.Waiting }));
    act((): void => {
      refreshSideMenuCounts();
    });
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(2);
    expect(tile(SloStatusSummaryTileKey.Waiting)).toBe("1");

    slos.splice(4, 1);
    act((): void => {
      refreshSideMenuCounts();
    });
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(3);
    expect(tile(SloStatusSummaryTileKey.Disabled)).toBe("0");
  });

  test("a storm of SLO changes reads it at most once every 30 seconds, and its last change is read", async () => {
    render(strip());
    await settle();

    // Five minutes of SLOs changing, one every 1.5 seconds.
    for (let tick: number = 0; tick < 200; tick++) {
      slos[tick % 4]!.sloStatus =
        tick % 2 === 0 ? SloStatus.AtRisk : SloStatus.Healthy;
      announceSloChange();
      await advance(1.5 * SECOND);
    }

    await advance(SLO_STATUS_SUMMARY_MIN_INTERVAL_IN_MS);

    // The read as it is drawn, then the first change at once, then at most one every 30 s.
    const liveReads: Array<number> = countTimes.slice(1);

    expect(liveReads.length).toBeGreaterThan(2);
    expect(liveReads.length).toBeLessThanOrEqual(1 + (300 + 30) / 30);

    for (let index: number = 1; index < liveReads.length; index++) {
      expect(liveReads[index]! - liveReads[index - 1]!).toBeGreaterThanOrEqual(
        SLO_STATUS_SUMMARY_MIN_INTERVAL_IN_MS,
      );
    }

    // Two hundred changes, where each read of the table read it again.
    expect(countByGroup.mock.calls.length).toBeLessThan(15);

    // The numbers are the last change's.
    const expected: SloStatusSummaryCounts = countInOneRead(slos);

    expect(tile(SloStatusSummaryTileKey.Healthy)).toBe(
      String(expected[SloStatusSummaryTileKey.Healthy]),
    );
    expect(tile(SloStatusSummaryTileKey.AtRisk)).toBe(
      String(expected[SloStatusSummaryTileKey.AtRisk]),
    );
  });

  test("reads nothing while the tab is hidden, and once when it is looked at again", async () => {
    render(strip());
    await settle();
    await advance(SLO_STATUS_SUMMARY_MIN_INTERVAL_IN_MS);

    isPageHidden = true;

    for (let tick: number = 0; tick < 20; tick++) {
      announceSloChange();
      await advance(10 * SECOND);
    }

    expect(countByGroup).toHaveBeenCalledTimes(1);

    isPageHidden = false;
    act((): void => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(2);
  });

  test("a change made from the list - a bulk archive, a row's Disable, the list's Refresh - reads it at once, however recent its last read", async () => {
    render(strip());
    await settle();

    // An SLO changes: read at once, and the next not for 30 s.
    announceSloChange();
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(2);

    // The reader turns an SLO off from the list.
    slos[0]!.isEnabled = false;
    announceSloChange();
    act((): void => {
      refreshSideMenuCounts();
    });
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(3);
    expect(tile(SloStatusSummaryTileKey.Disabled)).toBe("2");
    expect(tile(SloStatusSummaryTileKey.Healthy)).toBe("1");

    // Gone, it is asked nothing.
    cleanup();
    act((): void => {
      refreshSideMenuCounts();
    });
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(3);
  });

  test("the page's own refresh reads it at once", async () => {
    const rendered: ReturnType<typeof render> = render(strip("a"));
    await settle();

    announceSloChange();
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(2);

    rendered.rerender(strip("b"));
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(3);
  });

  test("hears only its own project's SLOs, and stops when it is gone", async () => {
    const rendered: ReturnType<typeof render> = render(strip());
    await settle();
    await advance(SLO_STATUS_SUMMARY_MIN_INTERVAL_IN_MS);

    const listening: Array<FakeSubscription> = subscriptions.filter(
      (subscription: FakeSubscription): boolean => {
        return !subscription.isStopped;
      },
    );

    expect(
      listening.map((subscription: FakeSubscription): string => {
        return `${subscription.modelName} ${subscription.eventType} ${subscription.tenantId}`;
      }),
    ).toEqual([
      `ServiceLevelObjective ${ModelEventType.Update} ${PROJECT_ID.toString()}`,
    ]);

    // Another project's SLO changing reads nothing.
    announceSloChange(ModelEventType.Update, OTHER_PROJECT_ID);
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(1);

    rendered.unmount();

    expect(
      subscriptions.every((subscription: FakeSubscription): boolean => {
        return subscription.isStopped;
      }),
    ).toBe(true);
  });
});
