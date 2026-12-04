import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import type { SpyInstance } from "jest-mock";
import React from "react";
import { MemoryRouter } from "react-router-dom";

/*
 * THE COUNTS OVER FIVE LISTS, EACH IN ONE READ (#12442).
 *
 * Five strips of numbers over a list asked a count for each number: the
 * Postmortems list's tiles (a count a postmortem status), the AI insights'
 * triage strip (a count a status, and one of them all), the exceptions'
 * Error Class facet (a count a class), the Databases list's stat strip
 * (nine counts) and the Data Flows page (a count a kind of flow). Each asks
 * one grouped count now - the Databases strip one more count, of the
 * databases seen lately, a time no group holds - and works each number out
 * of the groups. Held here, strip by strip:
 *
 *   - each number is the number its own count gave, on a fixture of many
 *     records in every state, with some that no number counts, as Postgres
 *     answers both (an in-memory GROUP BY, and an in-memory WHERE);
 *   - the reads a strip makes: one grouped count where it was many.
 *
 * The SLO list's strip is held in SloStatusSummaryGroupedCount, and the
 * Monitors list's in MonitorStatusSummaryGroupedCount (#12436).
 */

// The list's own table, as a stand-in that says which kind it lists.
jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: { query?: { kind?: string } }) => {
      return <div data-testid="flow-kind-table">{props.query?.kind || ""}</div>;
    },
  };
});

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
      };
    },
  };
});

import PostmortemStatusSummaryCards from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/PostmortemStatusSummaryCards";
import {
  POSTMORTEM_STATUS_SUMMARY_GROUP_BY,
  PostmortemStatusTile,
  countPostmortemStatusTiles,
  getPostmortemStatusSummaryQuery,
  getPostmortemStatusTileQuery,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/PostmortemStatusTiles";
import {
  INSIGHT_STATUS_COUNTS_GROUP_BY,
  countInsightStatusBuckets,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AIInsights/InsightStatusCounts";
import {
  EXCEPTION_ERROR_CLASS_GROUP_BY,
  getErrorClassFacetValues,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/ExceptionErrorClassFacet";
import { fetchDatabaseFleetCounts } from "../../../../App/FeatureSet/Dashboard/src/Components/DatabaseServer/DatabaseServerSummaryStrip";
import {
  DATABASE_FLEET_SUMMARY_GROUP_BY,
  DatabaseFleetCounts,
  countDatabaseFleet,
  getDatabaseFleetSummaryQuery,
  getDatabasesSeenRecentlyQuery,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Database/Utils/DatabaseServerSummary";
import { DATABASE_SERVER_LIVE_WINDOW_MINUTES } from "../../../../App/FeatureSet/Dashboard/src/Pages/Database/Utils/DatabaseServerPresentation";
import {
  FLOW_KINDS,
  FLOW_KINDS_GROUP_BY,
  countFlowsByKind,
} from "../../../../App/FeatureSet/Dashboard/src/Components/DataSecurity/FlowKinds";
import DataSecurityDataFlowsPage from "../../../../App/FeatureSet/Dashboard/src/Pages/DataSecurity/DataFlows";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import DatabaseServer from "../../../Models/DatabaseModels/DatabaseServer";
import DataSecurityFlow from "../../../Models/DatabaseModels/DataSecurityFlow";
import Incident from "../../../Models/DatabaseModels/Incident";
import Route from "../../../Types/API/Route";
import AIInsightStatus from "../../../Types/AI/AIInsightStatus";
import GreaterThan from "../../../Types/BaseDatabase/GreaterThan";
import {
  CountByGroupResult,
  CountByGroupRow,
} from "../../../Types/Database/CountByGroup";
import DatabaseServerDiscoverySource, {
  DATABASE_SERVER_DISCOVERY_SOURCES,
} from "../../../Types/DatabaseServer/DatabaseServerDiscoverySource";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import ErrorClass from "../../../Types/Telemetry/ErrorClass";
import { FacetValue } from "../../../UI/Components/TelemetryViewer/types";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";
import { PostmortemProgress } from "../../../Utils/Incident/PostmortemStatus";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";

const PROJECT_ID: ObjectID = new ObjectID(
  "12442000-0000-4000-8000-000000000b01",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "12442000-0000-4000-8000-000000000b02",
);

type Row = Record<string, unknown>;

/*
 * Whether a record matches one condition of a query as Postgres answers it:
 * an id in any case, a time after another, any other value word for word.
 */
function matchesValue(actual: unknown, expected: unknown): boolean {
  if (expected instanceof GreaterThan) {
    return (
      actual instanceof Date &&
      actual.getTime() > (expected.value as Date).getTime()
    );
  }

  if (expected instanceof ObjectID || actual instanceof ObjectID) {
    return (
      actual !== null &&
      actual !== undefined &&
      String(actual).toLowerCase() === String(expected).toLowerCase()
    );
  }

  return actual === expected;
}

function matches(row: Row, query: unknown): boolean {
  return Object.entries(query as Row).every(
    ([column, expected]: [string, unknown]): boolean => {
      return matchesValue(row[column], expected);
    },
  );
}

// A count, as Postgres answers it: the records the query matches.
function countOf(rows: Array<Row>, query: unknown): number {
  return rows.filter((row: Row): boolean => {
    return matches(row, query);
  }).length;
}

// A grouped count, as Postgres answers it: GROUP BY the columns, largest first.
function countByGroupOf(
  rows: Array<Row>,
  query: unknown,
  columns: ReadonlyArray<string>,
): CountByGroupResult {
  const groups: Map<string, CountByGroupRow> = new Map();

  for (const row of rows) {
    if (!matches(row, query)) {
      continue;
    }

    const key: string = JSON.stringify(
      columns.map((column: string): unknown => {
        return row[column] ?? null;
      }),
    );
    const group: CountByGroupRow = groups.get(key) || {
      values: Object.fromEntries(
        columns.map((column: string): [string, unknown] => {
          return [column, row[column] ?? null];
        }),
      ) as CountByGroupRow["values"],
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

function pick<T>(random: SeededRandom, values: ReadonlyArray<T>): T {
  return values[random(values.length)]!;
}

function idOf(prefix: string, index: number): string {
  return `12442000-0000-4000-8000-${prefix}${String(index).padStart(8, "0")}`;
}

const SEEDS: Array<number> = [1, 12442, 7];

/*
 * THE POSTMORTEMS LIST'S TILES: one a postmortem status the project uses.
 */
describe("the Postmortems list's tiles", () => {
  const NOT_STARTED: string = idOf("0001", 1);
  const DRAFT: string = idOf("0001", 2);
  const COMPLETED: string = idOf("0001", 3);
  const NOT_NEEDED: string = idOf("0001", 4);
  // Archived: no tile, though incidents are in it.
  const OLD_PROCESS: string = idOf("0001", 5);
  // Another project's.
  const ELSEWHERE: string = idOf("0001", 6);

  function tileOf(statusId: string, name: string): PostmortemStatusTile {
    return {
      statusId: statusId,
      name: name,
      description: `${name}: what it means.`,
      color: "#6366f1",
      progress: PostmortemProgress.NotStarted,
    };
  }

  const TILES: Array<PostmortemStatusTile> = [
    tileOf(NOT_STARTED, "Not Started"),
    tileOf(DRAFT, "Draft"),
    tileOf(COMPLETED, "Completed"),
    tileOf(NOT_NEEDED, "Not Needed"),
  ];

  function incidents(seed: number, size: number): Array<Row> {
    const random: SeededRandom = seededRandom(seed);
    const statuses: Array<string | null> = [
      NOT_STARTED,
      DRAFT.toUpperCase(),
      COMPLETED,
      NOT_NEEDED,
      OLD_PROCESS,
      ELSEWHERE,
      null,
    ];
    const rows: Array<Row> = [];

    for (let index: number = 0; index < size; index++) {
      rows.push({
        _id: idOf("0002", index),
        projectId: random(10) === 0 ? OTHER_PROJECT_ID : PROJECT_ID,
        postmortemStatusId: pick(random, statuses),
      });
    }

    return rows;
  }

  // Each tile's number as its own count answered it, before #12442.
  function countEachTileAlone(rows: Array<Row>): Record<string, number> {
    const counts: Record<string, number> = {};

    for (const tile of TILES) {
      counts[tile.statusId] = countOf(
        rows,
        getPostmortemStatusTileQuery({ tile: tile, projectId: PROJECT_ID }),
      );
    }

    return counts;
  }

  function countInOneRead(rows: Array<Row>): Record<string, number> {
    return countPostmortemStatusTiles({
      groups: countByGroupOf(
        rows,
        getPostmortemStatusSummaryQuery(PROJECT_ID),
        POSTMORTEM_STATUS_SUMMARY_GROUP_BY,
      ).groups,
      tiles: TILES,
    });
  }

  test.each(SEEDS)(
    "each tile's number is its own count's, on incidents drawn from seed %d",
    (seed: number) => {
      const rows: Array<Row> = incidents(seed, 1500);
      const alone: Record<string, number> = countEachTileAlone(rows);

      expect(countInOneRead(rows)).toEqual(alone);

      // Every tile counts some, and some incidents are in no tile.
      for (const tile of TILES) {
        expect([tile.name, alone[tile.statusId]! > 0]).toEqual([
          tile.name,
          true,
        ]);
      }

      expect(
        Object.values(alone).reduce((sum: number, count: number): number => {
          return sum + count;
        }, 0),
      ).toBeLessThan(rows.length);
    },
  );

  test("asks the project's incidents, grouped by postmortem status", () => {
    expect(POSTMORTEM_STATUS_SUMMARY_GROUP_BY).toEqual(["postmortemStatusId"]);
    expect(getPostmortemStatusSummaryQuery(PROJECT_ID)).toEqual({
      projectId: PROJECT_ID,
    });

    // Each tile's own query is the strip's, narrowed to its status.
    for (const tile of TILES) {
      expect(
        getPostmortemStatusTileQuery({ tile: tile, projectId: PROJECT_ID }),
      ).toEqual({
        projectId: PROJECT_ID,
        postmortemStatusId: new ObjectID(tile.statusId),
      });
    }
  });

  describe("the strip", () => {
    let rows: Array<Row> = [];
    let countByGroup: SpyInstance;
    let count: SpyInstance;

    function strip(refreshToken?: string): React.ReactElement {
      return (
        <PostmortemStatusSummaryCards
          projectId={PROJECT_ID}
          tiles={TILES}
          facetSelections={{}}
          facetOperators={{}}
          refreshToken={refreshToken}
        />
      );
    }

    beforeEach(() => {
      rows = incidents(12442, 200);
      countByGroup = jest
        .spyOn(ModelAPI, "countByGroup")
        .mockImplementation((async (data: {
          query: unknown;
          groupBy: Array<string>;
        }): Promise<CountByGroupResult> => {
          return countByGroupOf(rows, data.query, data.groupBy);
        }) as never) as unknown as SpyInstance;
      count = jest
        .spyOn(ModelAPI, "count")
        .mockRejectedValue(
          new Error("The strip asks no count of its own.") as never,
        ) as unknown as SpyInstance;
    });

    afterEach(() => {
      cleanup();
      jest.restoreAllMocks();
    });

    test("draws every tile from one grouped count of the project's incidents", async () => {
      render(strip());

      await screen.findByTestId(`postmortem-status-count-${NOT_STARTED}`);

      expect(countByGroup).toHaveBeenCalledTimes(1);
      expect(countByGroup.mock.calls[0]![0]).toEqual({
        modelType: Incident,
        query: { projectId: PROJECT_ID },
        groupBy: ["postmortemStatusId"],
      });
      expect(count).not.toHaveBeenCalled();

      const alone: Record<string, number> = countEachTileAlone(rows);

      for (const tile of TILES) {
        expect(
          screen.getByTestId(`postmortem-status-count-${tile.statusId}`),
        ).toHaveTextContent(String(alone[tile.statusId]));
      }
    });

    test("a move made from the list reads it again, once", async () => {
      const rendered: ReturnType<typeof render> = render(strip("0"));
      await screen.findByTestId(`postmortem-status-count-${NOT_STARTED}`);

      // A postmortem moved from Not Started to Completed.
      const moved: Row | undefined = rows.find((row: Row): boolean => {
        return (
          row["projectId"] === PROJECT_ID &&
          row["postmortemStatusId"] === NOT_STARTED
        );
      });
      moved!["postmortemStatusId"] = COMPLETED;

      rendered.rerender(strip("1"));

      await waitFor(() => {
        expect(
          screen.getByTestId(`postmortem-status-count-${COMPLETED}`),
        ).toHaveTextContent(String(countEachTileAlone(rows)[COMPLETED]));
      });

      expect(countByGroup).toHaveBeenCalledTimes(2);
      expect(count).not.toHaveBeenCalled();
    });

    test("a failed count hides the strip", async () => {
      countByGroup.mockRejectedValue(new Error("count failed") as never);

      render(strip());

      await act(async () => {
        await Promise.resolve();
      });

      expect(
        screen.queryByTestId("postmortem-status-summary-cards"),
      ).toBeNull();
    });
  });
});

/*
 * THE AI INSIGHTS' TRIAGE STRIP: every insight the filters find, and each
 * status.
 */
describe("the AI insights' triage strip", () => {
  const ALL: string = "All";
  const BUCKETS: Array<string> = [
    ALL,
    AIInsightStatus.ActionRequired,
    AIInsightStatus.FixOpened,
    AIInsightStatus.Resolved,
    AIInsightStatus.Dismissed,
  ];

  function insights(seed: number, size: number): Array<Row> {
    const random: SeededRandom = seededRandom(seed);
    // Detected has no bucket of its own; it is in All.
    const statuses: Array<string | null> = [
      ...Object.values(AIInsightStatus),
      null,
    ];
    const rows: Array<Row> = [];

    for (let index: number = 0; index < size; index++) {
      rows.push({
        projectId: random(10) === 0 ? OTHER_PROJECT_ID : PROJECT_ID,
        status: pick(random, statuses),
        severity: pick(random, ["High", "Medium", "Low"]),
      });
    }

    return rows;
  }

  test.each(SEEDS)(
    "each bucket's number is its own count's, on insights drawn from seed %d, for every filter",
    (seed: number) => {
      const rows: Array<Row> = insights(seed, 1500);

      for (const filters of [
        { projectId: PROJECT_ID },
        { projectId: PROJECT_ID, severity: "High" },
        { projectId: OTHER_PROJECT_ID, severity: "Low" },
      ]) {
        // Before #12442: the filters, and the bucket's status but for All.
        const alone: Record<string, number> = {};

        for (const bucket of BUCKETS) {
          alone[bucket] = countOf(
            rows,
            bucket === ALL ? filters : { ...filters, status: bucket },
          );
        }

        expect(
          countInsightStatusBuckets({
            groups: countByGroupOf(
              rows,
              filters,
              INSIGHT_STATUS_COUNTS_GROUP_BY,
            ).groups,
            bucketValues: BUCKETS,
            allValue: ALL,
          }),
        ).toEqual(alone);

        // All counts more than its buckets: the Detected and the unset.
        expect(alone[ALL]).toBeGreaterThan(
          BUCKETS.slice(1).reduce((sum: number, bucket: string): number => {
            return sum + alone[bucket]!;
          }, 0),
        );
      }
    },
  );

  test("groups by status, and has every bucket even with no insight", () => {
    expect(INSIGHT_STATUS_COUNTS_GROUP_BY).toEqual(["status"]);
    expect(
      countInsightStatusBuckets({
        groups: [],
        bucketValues: BUCKETS,
        allValue: ALL,
      }),
    ).toEqual({
      [ALL]: 0,
      [AIInsightStatus.ActionRequired]: 0,
      [AIInsightStatus.FixOpened]: 0,
      [AIInsightStatus.Resolved]: 0,
      [AIInsightStatus.Dismissed]: 0,
    });
  });
});

/*
 * THE EXCEPTIONS' ERROR CLASS FACET: one value a class with exceptions.
 */
describe("the exceptions' Error Class facet", () => {
  function exceptionGroups(seed: number, size: number): Array<Row> {
    const random: SeededRandom = seededRandom(seed);
    // A value an older release wrote, and a class in other letters: no class's.
    const classes: Array<string> = [
      ...Object.values(ErrorClass),
      ErrorClass.CodeFault,
      ErrorClass.CodeFault,
      "unclassified",
      "Code-Fault",
    ];
    const rows: Array<Row> = [];

    for (let index: number = 0; index < size; index++) {
      rows.push({
        projectId: random(10) === 0 ? OTHER_PROJECT_ID : PROJECT_ID,
        isResolved: random(3) === 0,
        errorClass: pick(random, classes),
      });
    }

    return rows;
  }

  // The facet as each class's own count made it, before #12442.
  function facetOfCountsAlone(rows: Array<Row>, query: Row): Array<FacetValue> {
    const values: Array<FacetValue> = [];

    for (const errorClass of Object.values(ErrorClass)) {
      const count: number = countOf(rows, { ...query, errorClass: errorClass });

      if (count > 0) {
        values.push({ value: errorClass, count: count });
      }
    }

    return values.sort((a: FacetValue, b: FacetValue): number => {
      return b.count - a.count;
    });
  }

  test.each(SEEDS)(
    "its values are its counts', on exceptions drawn from seed %d",
    (seed: number) => {
      const rows: Array<Row> = exceptionGroups(seed, 1500);
      const query: Row = { projectId: PROJECT_ID, isResolved: false };
      const alone: Array<FacetValue> = facetOfCountsAlone(rows, query);

      expect(
        getErrorClassFacetValues(
          countByGroupOf(rows, query, EXCEPTION_ERROR_CLASS_GROUP_BY).groups,
        ),
      ).toEqual(alone);
      expect(alone).toHaveLength(Object.values(ErrorClass).length);
    },
  );

  test("leaves out a class with none, and keeps the classes' order between equals", () => {
    expect(EXCEPTION_ERROR_CLASS_GROUP_BY).toEqual(["errorClass"]);

    const rows: Array<Row> = [
      { errorClass: ErrorClass.Unknown },
      { errorClass: ErrorClass.UserError },
      { errorClass: ErrorClass.CodeFault },
      { errorClass: ErrorClass.CodeFault },
    ];

    expect(
      getErrorClassFacetValues(
        countByGroupOf(rows, {}, EXCEPTION_ERROR_CLASS_GROUP_BY).groups,
      ),
    ).toEqual(facetOfCountsAlone(rows, {}));
    expect(
      getErrorClassFacetValues(
        countByGroupOf(rows, {}, EXCEPTION_ERROR_CLASS_GROUP_BY).groups,
      ),
    ).toEqual([
      { value: ErrorClass.CodeFault, count: 2 },
      { value: ErrorClass.UserError, count: 1 },
      { value: ErrorClass.Unknown, count: 1 },
    ]);
  });
});

/*
 * THE DATABASES LIST'S STAT STRIP: the databases, those with engine metrics
 * connected, those seen lately and each source's share.
 */
describe("the Databases list's stat strip", () => {
  const NOW: Date = new Date("2026-12-04T10:00:00.000Z");

  function databases(seed: number, size: number): Array<Row> {
    const random: SeededRandom = seededRandom(seed);
    const sources: Array<string | null> = [
      ...DATABASE_SERVER_DISCOVERY_SOURCES,
      "retired-source",
      null,
    ];
    const statuses: Array<string | null> = [
      "connected",
      "connected",
      "Connected",
      "disconnected",
      "unknown",
      null,
    ];
    const rows: Array<Row> = [];

    for (let index: number = 0; index < size; index++) {
      rows.push({
        isArchived: random(8) === 0,
        discoverySource: pick(random, sources),
        otelCollectorStatus: pick(random, statuses),
        lastSeenAt:
          random(6) === 0
            ? null
            : new Date(NOW.getTime() - random(4 * 60) * 60 * 1000),
      });
    }

    return rows;
  }

  // The strip's numbers as its nine counts made them, before #12442.
  function countedAlone(
    rows: Array<Row>,
    seenSince: Date,
  ): DatabaseFleetCounts {
    const total: number = countOf(rows, { isArchived: false });
    const bySource: Record<string, number> = {};

    for (const source of DATABASE_SERVER_DISCOVERY_SOURCES) {
      bySource[source] = countOf(rows, {
        isArchived: false,
        discoverySource: source,
      });
    }

    return {
      total: total,
      engineMetricsConnected: Math.min(
        total,
        countOf(rows, { isArchived: false, otelCollectorStatus: "connected" }),
      ),
      seenRecently: Math.min(
        total,
        countOf(rows, {
          isArchived: false,
          lastSeenAt: new GreaterThan<Date>(seenSince),
        }),
      ),
      bySource: bySource,
    };
  }

  test.each(SEEDS)(
    "every number is its own count's, on databases drawn from seed %d",
    (seed: number) => {
      const rows: Array<Row> = databases(seed, 1500);
      const seenSince: Date = new Date(
        NOW.getTime() - DATABASE_SERVER_LIVE_WINDOW_MINUTES * 60 * 1000,
      );
      const alone: DatabaseFleetCounts = countedAlone(rows, seenSince);

      expect(
        countDatabaseFleet({
          groups: countByGroupOf(
            rows,
            getDatabaseFleetSummaryQuery(),
            DATABASE_FLEET_SUMMARY_GROUP_BY,
          ).groups,
          seenRecently: countOf(rows, getDatabasesSeenRecentlyQuery(seenSince)),
        }),
      ).toEqual(alone);

      // Every number counts some, and none counts every database.
      expect(alone.engineMetricsConnected).toBeGreaterThan(0);
      expect(alone.engineMetricsConnected).toBeLessThan(alone.total);
      expect(alone.seenRecently).toBeGreaterThan(0);
      expect(alone.seenRecently).toBeLessThan(alone.total);

      for (const source of DATABASE_SERVER_DISCOVERY_SOURCES) {
        expect([source, alone.bySource[source]! > 0]).toEqual([source, true]);
      }
    },
  );

  test("seen lately is never more than the databases, though it is read apart", () => {
    expect(
      countDatabaseFleet({
        groups: [
          {
            values: {
              discoverySource: DatabaseServerDiscoverySource.Manual,
              otelCollectorStatus: "connected",
            },
            count: 2,
          },
        ],
        seenRecently: 5,
      }).seenRecently,
    ).toBe(2);
  });

  describe("its reads", () => {
    let rows: Array<Row> = [];
    let countByGroup: SpyInstance;
    let count: SpyInstance;

    beforeEach(() => {
      jest.useFakeTimers({ now: NOW });
      rows = databases(12442, 300);
      countByGroup = jest
        .spyOn(ModelAPI, "countByGroup")
        .mockImplementation((async (data: {
          query: unknown;
          groupBy: Array<string>;
        }): Promise<CountByGroupResult> => {
          return countByGroupOf(rows, data.query, data.groupBy);
        }) as never) as unknown as SpyInstance;
      count = jest.spyOn(ModelAPI, "count").mockImplementation((async (data: {
        query: unknown;
      }): Promise<number> => {
        return countOf(rows, data.query);
      }) as never) as unknown as SpyInstance;
    });

    afterEach(() => {
      jest.useRealTimers();
      jest.restoreAllMocks();
    });

    test("two requests, where it was nine: a grouped count, and the databases seen lately", async () => {
      const counts: DatabaseFleetCounts = await fetchDatabaseFleetCounts();

      expect(countByGroup).toHaveBeenCalledTimes(1);
      expect(countByGroup.mock.calls[0]![0]).toEqual({
        modelType: DatabaseServer,
        query: { isArchived: false },
        groupBy: ["discoverySource", "otelCollectorStatus"],
      });

      const seenSince: Date = OneUptimeDate.getSomeMinutesAgo(
        DATABASE_SERVER_LIVE_WINDOW_MINUTES,
      );

      expect(count).toHaveBeenCalledTimes(1);
      expect(count.mock.calls[0]![0]).toEqual({
        modelType: DatabaseServer,
        query: {
          isArchived: false,
          lastSeenAt: new GreaterThan<Date>(seenSince),
        },
      });

      expect(counts).toEqual(countedAlone(rows, seenSince));
    });
  });
});

/*
 * THE DATA FLOWS PAGE: how many flows of each kind, and a list for each
 * kind with some.
 */
describe("the Data Flows page's kinds", () => {
  function flows(seed: number, size: number): Array<Row> {
    const random: SeededRandom = seededRandom(seed);
    const kinds: Array<string | null> = [...FLOW_KINDS, "Legacy Kind", null];
    const rows: Array<Row> = [];

    for (let index: number = 0; index < size; index++) {
      rows.push({
        projectId: random(10) === 0 ? OTHER_PROJECT_ID : PROJECT_ID,
        kind: pick(random, kinds),
      });
    }

    return rows;
  }

  test.each(SEEDS)(
    "each kind's number is its own count's, on flows drawn from seed %d",
    (seed: number) => {
      const rows: Array<Row> = flows(seed, 1000);
      const query: Row = { projectId: PROJECT_ID };
      const alone: Record<string, number> = {};

      for (const kind of FLOW_KINDS) {
        alone[kind] = countOf(rows, { ...query, kind: kind });
        expect([kind, alone[kind]! > 0]).toEqual([kind, true]);
      }

      expect(
        countFlowsByKind(
          countByGroupOf(rows, query, FLOW_KINDS_GROUP_BY).groups,
        ),
      ).toEqual(alone);
    },
  );

  test("a kind with no flow is 0", () => {
    expect(FLOW_KINDS_GROUP_BY).toEqual(["kind"]);
    expect(countFlowsByKind([])).toEqual(
      Object.fromEntries(
        FLOW_KINDS.map((kind: string): [string, number] => {
          return [kind, 0];
        }),
      ),
    );
  });

  describe("the page", () => {
    let rows: Array<Row> = [];
    let countByGroup: SpyInstance;
    let count: SpyInstance;

    const PAGE_PROPS: PageComponentProps = {
      pageRoute: new Route(`/dashboard/${PROJECT_ID.toString()}/data-flows`),
      currentProject: null,
      hasPaymentMethod: true,
    } as unknown as PageComponentProps;

    beforeEach(() => {
      jest
        .spyOn(ProjectUtil, "getCurrentProjectId")
        .mockReturnValue(PROJECT_ID);
      // Two kinds with flows, two with none.
      rows = [
        ...Array.from({ length: 3 }, (): Row => {
          return { projectId: PROJECT_ID, kind: "AI Provider" };
        }),
        ...Array.from({ length: 5 }, (): Row => {
          return { projectId: PROJECT_ID, kind: "Uses" };
        }),
        { projectId: OTHER_PROJECT_ID, kind: "Copy" },
      ];
      countByGroup = jest
        .spyOn(ModelAPI, "countByGroup")
        .mockImplementation((async (data: {
          query: unknown;
          groupBy: Array<string>;
        }): Promise<CountByGroupResult> => {
          return countByGroupOf(rows, data.query, data.groupBy);
        }) as never) as unknown as SpyInstance;
      count = jest
        .spyOn(ModelAPI, "count")
        .mockRejectedValue(
          new Error("The page asks no count a kind.") as never,
        ) as unknown as SpyInstance;
      jest.spyOn(ModelAPI, "getList").mockResolvedValue({
        data: [],
        count: 0,
        skip: 0,
        limit: 0,
      } as never);
    });

    afterEach(() => {
      cleanup();
      jest.restoreAllMocks();
    });

    test("one grouped count of the project's flows by kind, and a list for each kind with some", async () => {
      render(
        <MemoryRouter>
          <DataSecurityDataFlowsPage {...PAGE_PROPS} />
        </MemoryRouter>,
      );

      await waitFor(() => {
        expect(screen.getAllByTestId("flow-kind-table")).toHaveLength(2);
      });

      expect(countByGroup).toHaveBeenCalledTimes(1);
      expect(countByGroup.mock.calls[0]![0]).toEqual({
        modelType: DataSecurityFlow,
        query: { projectId: PROJECT_ID },
        groupBy: ["kind"],
      });
      expect(count).not.toHaveBeenCalled();

      expect(
        screen
          .getAllByTestId("flow-kind-table")
          .map((table: HTMLElement): string => {
            return table.textContent || "";
          }),
      ).toEqual(["AI Provider", "Uses"]);
    });
  });
});
