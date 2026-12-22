import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * #12432: AN ENTITY'S METRICS TAB READS ITS ROWS' SPARKLINES TOGETHER.
 *
 * A host's, a Kubernetes cluster's, a database's (or any entity's) Metrics
 * tab read each row's sparkline with an aggregate request of its own: up to
 * 50 for a page, again on every page, range, filter or refresh, past the
 * aggregate cache. MetricUtil.fetchSparklineAggregates, which reads the
 * project-wide list's page together (`name IN (...)`, grouped by name),
 * now takes the entity's scope too: its entity keys and its entity scope,
 * on every request it sends, with the reader's attribute filters exactly
 * as the list's own name match reads them.
 *
 * EntityScopedSparklinesClickhouse (App) reads both ways against a real
 * ClickHouse and holds every row's points to the same; this holds what is
 * asked.
 */

const aggregateMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI", () => {
  return {
    __esModule: true,
    default: {
      aggregate: (...args: Array<unknown>) => {
        return aggregateMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: () => {
        return Promise.resolve({ data: {} });
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: () => {
        return {};
      },
      getList: () => {
        return Promise.resolve({ data: [], count: 0, skip: 0, limit: 0 });
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return new ObjectID("12432000-0000-4000-8000-000000000001");
      },
    },
  };
});

import MetricUtil from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/Utils/Metrics";
import AggregatedResult from "../../../Types/BaseDatabase/AggregatedResult";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import Includes from "../../../Types/BaseDatabase/Includes";
import Search from "../../../Types/BaseDatabase/Search";
import StartsWith from "../../../Types/BaseDatabase/StartsWith";
import EndsWith from "../../../Types/BaseDatabase/EndsWith";
import Wildcard from "../../../Types/BaseDatabase/Wildcard";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import MetricsAggregationType from "../../../Types/Metrics/MetricsAggregationType";
import ObjectID from "../../../Types/ObjectID";
import TimeRange from "../../../Types/Time/TimeRange";
import { RangeStartAndEndDateTimeUtil } from "../../../Types/Time/RangeStartAndEndDateTime";
import Dictionary from "../../../Types/Dictionary";
import { DictionaryEntryValue } from "../../../UI/Components/Dictionary/DictionaryFilterOperator";

const HOST_KEY: string = "3f9a6c1e2b4d5a70";
const PG16_KEYS: Array<string> = ["6a1f0c9d2b3e4f50", "8c3d2e1f4a5b6c70"];

// Pages/Host/View/Metrics.tsx passes these.
const HOST_ATTRIBUTES: Dictionary<DictionaryEntryValue> = {
  "resource.host.name": "web-01",
};
const HOST_SCOPE: {
  entityKeys: Array<string>;
  attributeKey: string;
  attributeValue: string;
} = {
  entityKeys: [HOST_KEY],
  attributeKey: "resource.host.name",
  attributeValue: "web-01",
};

// A page of rows: what the list asks sparklines for (DEFAULT_PAGE_SIZE).
const PAGE_OF_NAMES: Array<string> = Array.from(
  { length: 50 },
  (_value: unknown, index: number): string => {
    return `system.reading.${String(index).padStart(2, "0")}`;
  },
);

const POINT_TIME: Date = new Date("2026-12-03T10:00:00.000Z");

/*
 * Every test reads its own hour, so the aggregate cache (a few seconds) never
 * answers one test with another's.
 */
let hourOfTest: number = 0;

function nextWindow(): InBetween<Date> {
  hourOfTest += 1;
  const end: Date = new Date(
    Date.UTC(2026, 11, 3, 0, 0, 0) + hourOfTest * 60 * 60 * 1000,
  );
  return new InBetween<Date>(new Date(end.getTime() - 60 * 60 * 1000), end);
}

interface SentAggregate {
  query: Record<string, unknown>;
  groupBy?: Record<string, unknown>;
  aggregationType: MetricsAggregationType;
  limit: number;
}

function sent(): Array<SentAggregate> {
  return aggregateMock.mock.calls.map((call: Array<unknown>): SentAggregate => {
    return (call[0] as { aggregateBy: SentAggregate }).aggregateBy;
  });
}

function namesOf(request: SentAggregate): Array<string> {
  const name: unknown = request.query["name"];
  return name instanceof Includes
    ? (name.values as Array<string>)
    : [name as string];
}

beforeEach(() => {
  aggregateMock.mockReset();
  // The server's answer: a point for each name asked, labelled when grouped.
  aggregateMock.mockImplementation(async (...args: Array<unknown>) => {
    const request: SentAggregate = (args[0] as { aggregateBy: SentAggregate })
      .aggregateBy;
    const isGrouped: boolean = Boolean(request.groupBy?.["name"]);

    return {
      data: namesOf(request).map((name: string, index: number) => {
        return {
          timestamp: POINT_TIME,
          value: index + 1,
          ...(isGrouped ? { name } : {}),
        };
      }),
    };
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("an entity's Metrics tab reads its rows' sparklines together (#12432)", () => {
  test("a host's tab: a page of 50 rows is one request, under the host's scope, where it was 50", async () => {
    const window: InBetween<Date> = nextWindow();
    const results: Map<string, AggregatedResult> =
      await MetricUtil.fetchSparklineAggregates({
        metricNames: PAGE_OF_NAMES,
        attributes: HOST_ATTRIBUTES,
        startAndEndDate: window,
        entityKeys: [],
        entityScope: HOST_SCOPE,
      });

    expect(aggregateMock).toHaveBeenCalledTimes(1);
    const request: SentAggregate = sent()[0]!;
    expect(namesOf(request)).toEqual(PAGE_OF_NAMES);
    expect(request.groupBy).toEqual({ name: true });
    expect(request.aggregationType).toBe(MetricsAggregationType.Avg);
    expect(request.limit).toBe(LIMIT_PER_PROJECT);
    // The query the tab's own reads sent, with the names together.
    expect(request.query["projectId"]).toEqual(
      new ObjectID("12432000-0000-4000-8000-000000000001"),
    );
    expect(request.query["time"]).toBe(window);
    expect(request.query["attributes"]).toEqual(HOST_ATTRIBUTES);
    expect(request.query["entityScope"]).toEqual(HOST_SCOPE);
    expect(request.query).not.toHaveProperty("entityKeys");

    // Each row has its own points back.
    expect(results.size).toBe(PAGE_OF_NAMES.length);
    PAGE_OF_NAMES.forEach((name: string, index: number) => {
      expect(results.get(name)!.data).toEqual([
        { timestamp: POINT_TIME, value: index + 1, name },
      ]);
    });
  });

  test("a database's tab: its entity keys alone, on the request as `entityKeys`", async () => {
    await MetricUtil.fetchSparklineAggregates({
      metricNames: PAGE_OF_NAMES.slice(0, 12),
      attributes: {},
      startAndEndDate: nextWindow(),
      entityKeys: PG16_KEYS,
    });

    expect(aggregateMock).toHaveBeenCalledTimes(1);
    const request: SentAggregate = sent()[0]!;
    expect(request.query["entityKeys"]).toEqual(new Includes(PG16_KEYS));
    expect(request.query).not.toHaveProperty("entityScope");
    // No filter of the reader's: none sent.
    expect(request.query).not.toHaveProperty("attributes");
  });

  test("a row with an aggregation of its own: one request an aggregation, each under the scope", async () => {
    const summed: Array<string> = PAGE_OF_NAMES.slice(0, 5);

    await MetricUtil.fetchSparklineAggregates({
      metricNames: PAGE_OF_NAMES,
      attributes: HOST_ATTRIBUTES,
      startAndEndDate: nextWindow(),
      getAggregationType: (name: string): MetricsAggregationType => {
        return summed.includes(name)
          ? MetricsAggregationType.Sum
          : MetricsAggregationType.Avg;
      },
      entityScope: HOST_SCOPE,
    });

    expect(aggregateMock).toHaveBeenCalledTimes(2);
    const byAggregation: Map<MetricsAggregationType, SentAggregate> = new Map(
      sent().map((request: SentAggregate) => {
        return [request.aggregationType, request];
      }),
    );
    expect(namesOf(byAggregation.get(MetricsAggregationType.Sum)!)).toEqual(
      summed,
    );
    expect(namesOf(byAggregation.get(MetricsAggregationType.Avg)!)).toEqual(
      PAGE_OF_NAMES.slice(5),
    );
    for (const request of sent()) {
      expect(request.query["entityScope"]).toEqual(HOST_SCOPE);
      expect(request.query["attributes"]).toEqual(HOST_ATTRIBUTES);
    }
  });

  test.each(
    Object.values(TimeRange).filter((range: TimeRange): boolean => {
      return range !== TimeRange.CUSTOM;
    }),
  )(
    "over %s, a page of 50 rows is one request an aggregation",
    async (range: TimeRange) => {
      const window: InBetween<Date> =
        RangeStartAndEndDateTimeUtil.getStartAndEndDate({ range });

      await MetricUtil.fetchSparklineAggregates({
        metricNames: PAGE_OF_NAMES,
        attributes: HOST_ATTRIBUTES,
        startAndEndDate: window,
        entityScope: HOST_SCOPE,
      });

      // The issue asked for two at most: every range the list offers fits one.
      expect(aggregateMock).toHaveBeenCalledTimes(1);
      expect(namesOf(sent()[0]!)).toEqual(PAGE_OF_NAMES);
    },
  );

  test("a lone row is read by its name, as before, under the scope", async () => {
    await MetricUtil.fetchSparklineAggregates({
      metricNames: ["system.cpu.utilization"],
      attributes: {},
      startAndEndDate: nextWindow(),
      entityKeys: PG16_KEYS,
    });

    const request: SentAggregate = sent()[0]!;
    expect(request.query["name"]).toBe("system.cpu.utilization");
    expect(request.groupBy).toBeUndefined();
    expect(request.query["entityKeys"]).toEqual(new Includes(PG16_KEYS));
  });

  /*
   * The tab's name match reads the reader's filters as they are, and so did
   * each row's own read: `@k:a* @k:*b` is two operators on one key (an
   * array), and `@k:""` a key the rows do not carry. The page's read keeps
   * both, so every row's sparkline is of the series the row was matched on.
   */
  test("the reader's own filters go as the list matched its names on them", async () => {
    const readerFilters: Record<string, unknown> = {
      ...HOST_ATTRIBUTES,
      "process.command": [new StartsWith("java"), new EndsWith("server")],
      "process.owner": new Search("svc"),
      "deployment.environment": "",
    };

    await MetricUtil.fetchSparklineAggregates({
      metricNames: PAGE_OF_NAMES.slice(0, 3),
      attributes: readerFilters as Dictionary<DictionaryEntryValue>,
      startAndEndDate: nextWindow(),
      entityScope: HOST_SCOPE,
    });

    const request: SentAggregate = sent()[0]!;
    expect(request.query["attributes"]).toEqual(readerFilters);
  });

  test("the page's read is cached a moment, as the project-wide list's is; another entity's is its own", async () => {
    const window: InBetween<Date> = nextWindow();
    const read: (scope: typeof HOST_SCOPE) => Promise<unknown> = (
      scope: typeof HOST_SCOPE,
    ): Promise<unknown> => {
      return MetricUtil.fetchSparklineAggregates({
        metricNames: PAGE_OF_NAMES,
        attributes: { "resource.host.name": scope.attributeValue },
        startAndEndDate: window,
        entityScope: scope,
      });
    };

    await read(HOST_SCOPE);
    // A row opened in the explorer, or the tab drawn again: from the cache.
    await read(HOST_SCOPE);
    expect(aggregateMock).toHaveBeenCalledTimes(1);

    await read({
      entityKeys: ["9d8c7b6a5f4e3d20"],
      attributeKey: "resource.host.name",
      attributeValue: "web-02",
    });
    expect(aggregateMock).toHaveBeenCalledTimes(2);
  });

  test("a failed read leaves its rows without a sparkline, and the list goes on", async () => {
    aggregateMock.mockRejectedValue(new Error("Network error") as never);

    const results: Map<string, AggregatedResult> =
      await MetricUtil.fetchSparklineAggregates({
        metricNames: PAGE_OF_NAMES.slice(0, 4),
        attributes: HOST_ATTRIBUTES,
        startAndEndDate: nextWindow(),
        entityScope: HOST_SCOPE,
      });

    expect(Array.from(results.keys())).toEqual(PAGE_OF_NAMES.slice(0, 4));
    for (const result of results.values()) {
      expect(result).toEqual({ data: [] });
    }
  });

  test("the project-wide list is read as before: no entity on the request", async () => {
    await MetricUtil.fetchSparklineAggregates({
      metricNames: PAGE_OF_NAMES.slice(0, 3),
      startAndEndDate: nextWindow(),
    });

    const request: SentAggregate = sent()[0]!;
    expect(request.query).not.toHaveProperty("entityKeys");
    expect(request.query).not.toHaveProperty("entityScope");
    expect(request.query).not.toHaveProperty("attributes");
  });
});

/*
 * #12599: THE PROJECT-WIDE LIST'S SPARKLINES READ THE FILTERS ITS NAMES WERE
 * MATCHED ON.
 *
 * The list matches its names on the reader's filters as they are
 * (MetricsViewer's name match). Its rows' sparklines were read through
 * sanitizeAttributeFilters, which tidies the chart's filter form, unless the
 * list was pinned to an entity: two operators on one key (`@k:a* @k:*b`, an
 * array) and a value typed as `""` were dropped, so a row listed for the pods
 * matching both globs drew its name's series across the whole project. Every
 * list now sends the reader's filters as they are, on every request.
 */
describe("every list reads its rows' sparklines under the filters its names were matched on (#12599)", () => {
  // `@k8s.pod.name:web-* @k8s.pod.name:*-eu`, as the search bar parses it.
  const BOTH_GLOBS: Record<string, unknown> = {
    "k8s.pod.name": [new Wildcard(["web-*"]), new Wildcard(["*-eu"])],
  };

  // `@deployment.environment:""`, as the search bar parses it.
  const TYPED_EMPTY: Record<string, unknown> = {
    "deployment.environment": "",
  };

  const READER_FILTERS: Record<string, unknown> = {
    ...BOTH_GLOBS,
    ...TYPED_EMPTY,
    "process.owner": new Search("svc"),
    "service.version": "1.4.2",
  };

  function readProjectWide(
    filters: Record<string, unknown>,
    names: Array<string> = PAGE_OF_NAMES.slice(0, 3),
  ): Promise<Map<string, AggregatedResult>> {
    return MetricUtil.fetchSparklineAggregates({
      metricNames: names,
      attributes: filters as Dictionary<DictionaryEntryValue>,
      startAndEndDate: nextWindow(),
    });
  }

  test("two operators on one key go on the request, both, where they were dropped", async () => {
    await readProjectWide(BOTH_GLOBS);

    expect(aggregateMock).toHaveBeenCalledTimes(1);
    const request: SentAggregate = sent()[0]!;
    expect(request.query["attributes"]).toStrictEqual({
      "k8s.pod.name": [new Wildcard(["web-*"]), new Wildcard(["*-eu"])],
    });
    // Still the project-wide list: no entity on the request.
    expect(request.query).not.toHaveProperty("entityKeys");
    expect(request.query).not.toHaveProperty("entityScope");
  });

  test("a value typed as empty goes on the request as it is, where it was dropped", async () => {
    await readProjectWide(TYPED_EMPTY);

    const request: SentAggregate = sent()[0]!;
    expect(request.query["attributes"]).toStrictEqual({
      "deployment.environment": "",
    });
  });

  test("the reader's filters go whole, beside one another", async () => {
    await readProjectWide(READER_FILTERS);

    expect(sent()[0]!.query["attributes"]).toStrictEqual(READER_FILTERS);
  });

  test("a pinned list and the project-wide list send the reader's filters alike", async () => {
    await readProjectWide(READER_FILTERS);
    await MetricUtil.fetchSparklineAggregates({
      metricNames: PAGE_OF_NAMES.slice(0, 3),
      attributes: READER_FILTERS as Dictionary<DictionaryEntryValue>,
      startAndEndDate: nextWindow(),
      entityScope: HOST_SCOPE,
    });

    expect(aggregateMock).toHaveBeenCalledTimes(2);
    const [projectWide, pinned] = sent() as [SentAggregate, SentAggregate];
    expect(projectWide.query["attributes"]).toStrictEqual(
      pinned.query["attributes"],
    );
    expect(pinned.query["entityScope"]).toEqual(HOST_SCOPE);
  });

  test("every request of the page carries them: one an aggregation, and a lone row's", async () => {
    const summed: Array<string> = PAGE_OF_NAMES.slice(0, 1);

    await MetricUtil.fetchSparklineAggregates({
      metricNames: PAGE_OF_NAMES,
      attributes: READER_FILTERS as Dictionary<DictionaryEntryValue>,
      startAndEndDate: nextWindow(),
      getAggregationType: (name: string): MetricsAggregationType => {
        return summed.includes(name)
          ? MetricsAggregationType.Sum
          : MetricsAggregationType.Avg;
      },
    });

    // The lone summed row is read by its name; the other 49 together.
    expect(aggregateMock).toHaveBeenCalledTimes(2);
    const byAggregation: Map<MetricsAggregationType, SentAggregate> = new Map(
      sent().map((request: SentAggregate) => {
        return [request.aggregationType, request];
      }),
    );
    expect(byAggregation.get(MetricsAggregationType.Sum)!.query["name"]).toBe(
      summed[0],
    );
    expect(namesOf(byAggregation.get(MetricsAggregationType.Avg)!)).toEqual(
      PAGE_OF_NAMES.slice(1),
    );
    for (const request of sent()) {
      expect(request.query["attributes"]).toStrictEqual(READER_FILTERS);
    }
  });

  test("with no filters, none go on the request, pinned or not", async () => {
    await readProjectWide({});
    await MetricUtil.fetchSparklineAggregates({
      metricNames: PAGE_OF_NAMES.slice(0, 3),
      attributes: {},
      startAndEndDate: nextWindow(),
      entityScope: HOST_SCOPE,
    });

    expect(aggregateMock).toHaveBeenCalledTimes(2);
    for (const request of sent()) {
      expect(request.query).not.toHaveProperty("attributes");
    }
  });

  test("the cache tells two filters on one key apart: each is read once", async () => {
    const window: InBetween<Date> = nextWindow();
    const read: (filters: Record<string, unknown>) => Promise<unknown> = (
      filters: Record<string, unknown>,
    ): Promise<unknown> => {
      return MetricUtil.fetchSparklineAggregates({
        metricNames: PAGE_OF_NAMES.slice(0, 3),
        attributes: filters as Dictionary<DictionaryEntryValue>,
        startAndEndDate: window,
      });
    };

    await read(BOTH_GLOBS);
    // The same filters drawn again: from the cache.
    await read({
      "k8s.pod.name": [new Wildcard(["web-*"]), new Wildcard(["*-eu"])],
    });
    expect(aggregateMock).toHaveBeenCalledTimes(1);

    // The globs swapped round to a prefix the other way: its own read.
    await read({
      "k8s.pod.name": [new Wildcard(["*-web"]), new Wildcard(["eu-*"])],
    });
    // One glob of the two: its own read.
    await read({ "k8s.pod.name": new Wildcard(["web-*"]) });
    expect(aggregateMock).toHaveBeenCalledTimes(3);
  });
});
