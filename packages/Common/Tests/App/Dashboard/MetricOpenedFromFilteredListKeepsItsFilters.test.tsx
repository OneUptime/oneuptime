import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A METRIC OPENED FROM A FILTERED METRICS LIST KEEPS THE LIST'S FILTERS
 * (#12631).
 *
 * A metrics list filtered by `@k8s.pod.name:web-* @k8s.pod.name:*-eu
 * @deployment.environment:""` shows the metrics, and since #12599 the
 * sparklines, of the matching pods in no environment. Clicking a row
 * opened a chart of the metric across every pod and every environment:
 * the row's link dropped the empty value, the link's reader dropped the
 * two filters on one key, and the chart's read and form had no way to
 * hold either.
 *
 * The real list builds the row's link from the real search parser; the
 * real link reader, query rebuild, chart read and query form take it from
 * there. Only the list's table (a row and its click), the network and the
 * names of services are stood in for.
 */

jest.mock("../../../UI/Components/TelemetryViewer/TelemetryViewer", () => {
  return {
    __esModule: true,
    default: (props: {
      renderRow: (metric: MetricType) => React.ReactElement;
    }) => {
      return props.renderRow({ name: "k8s.pod.cpu.usage" } as MetricType);
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/MetricRow",
  () => {
    return {
      __esModule: true,
      default: (props: { onClick: () => void }) => {
        return <button onClick={props.onClick}>Open metric</button>;
      },
    };
  },
);

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: () => {
        return Promise.resolve({ data: [], count: 0 });
      },
      getCommonHeaders: () => {
        return {};
      },
    },
  };
});

const aggregateMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: () => {
        return Promise.resolve({ data: [], count: 0 });
      },
      aggregate: (...args: Array<unknown>) => {
        return aggregateMock(...args);
      },
      getCommonHeaders: () => {
        return {};
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: () => {
        return Promise.resolve({ data: { facets: {}, attributes: [] } });
      },
      getFriendlyMessage: (error: unknown) => {
        return error instanceof Error ? error.message : "Something went wrong";
      },
    },
  };
});

jest.mock("../../../UI/Utils/Telemetry/UseTelemetryEntityNames", () => {
  return {
    __esModule: true,
    default: () => {
      return {};
    },
    useTelemetryEntityLookup: () => {
      return { names: {}, notFound: new Set<string>() };
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Telemetry/useServiceNames",
  () => {
    return {
      __esModule: true,
      default: () => {
        return {};
      },
    };
  },
);

import MetricsViewer from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/MetricsViewer";
import MetricQuery from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/MetricQuery";
import MetricUtil from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/Utils/Metrics";
import MetricTypeSearch from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/Utils/MetricTypeReads";
import { buildQueryConfigsFromSerializedQueries } from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/Utils/MetricConfigReconstruct";
import MetricExplorerUrl, {
  MetricExplorerUrlParam,
  SerializedMetricQuery,
} from "../../../Utils/Metrics/MetricExplorerUrl";
import MetricType from "../../../Models/DatabaseModels/MetricType";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import IsNull from "../../../Types/BaseDatabase/IsNull";
import Search from "../../../Types/BaseDatabase/Search";
import Wildcard from "../../../Types/BaseDatabase/Wildcard";
import Dictionary from "../../../Types/Dictionary";
import MetricQueryConfigData from "../../../Types/Metrics/MetricQueryConfigData";
import MetricQueryData from "../../../Types/Metrics/MetricQueryData";
import ObjectID from "../../../Types/ObjectID";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import { getJestSpyOn } from "../../Spy";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const POD: string = "k8s.pod.name";
const ENVIRONMENT: string = "deployment.environment";
const LIST_SEARCH: string = `@${POD}:web-* @${POD}:*-eu @${ENVIRONMENT}:""`;

// The filters the list matched its names on, as the chart reads them.
function listFilters(): Dictionary<unknown> {
  return {
    [POD]: [new Wildcard<string>(["web-*"]), new Wildcard<string>(["*-eu"])],
    [ENVIRONMENT]: new IsNull(),
  };
}

let navigateSpy: ReturnType<typeof jest.spyOn>;
let read: number = 0;

async function settle(): Promise<void> {
  for (let round: number = 0; round < 10; round++) {
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
  }
}

// The reader opens the list with a search, and clicks its row.
async function openRowFromList(search: string): Promise<MetricQueryConfigData> {
  window.history.replaceState(
    {},
    "",
    `/dashboard/project/metrics?search=${encodeURIComponent(search)}`,
  );

  await act(async () => {
    render(<MetricsViewer />);
  });
  await settle();

  fireEvent.click(screen.getByRole("button", { name: "Open metric" }));

  const links: Array<globalThis.URL> = navigateSpy.mock.calls
    .map((call: Array<unknown>): globalThis.URL => {
      return new globalThis.URL(String(call[0]));
    })
    .filter((url: globalThis.URL): boolean => {
      return url.searchParams.has(MetricExplorerUrlParam.MetricQueries);
    });

  expect(links).toHaveLength(1);

  const queries: Array<SerializedMetricQuery> =
    MetricExplorerUrl.parseMetricQueriesParam(
      links[0]!.searchParams.get(MetricExplorerUrlParam.MetricQueries)!,
    );

  expect(queries).toHaveLength(1);

  cleanup();

  return buildQueryConfigsFromSerializedQueries(queries)[0]!;
}

// The attribute filters each chart read sent to the server.
async function chartReadFilters(
  query: MetricQueryConfigData,
): Promise<Array<unknown>> {
  aggregateMock.mockClear();
  read += 1;

  await MetricUtil.fetchResults({
    metricViewData: {
      queryConfigs: [query],
      formulaConfigs: [],
      startAndEndDate: new InBetween<Date>(
        new Date("2026-12-03T09:00:00.000Z"),
        new Date("2026-12-03T10:00:00.000Z"),
      ),
    },
    refreshNonce: read,
  });

  return [
    ...aggregateMock.mock.calls.map((call: Array<unknown>): unknown => {
      return (
        call[0] as {
          aggregateBy: { query: { attributes?: unknown } };
        }
      ).aggregateBy.query.attributes;
    }),
  ];
}

beforeEach(() => {
  window.history.replaceState({}, "", "/");
  aggregateMock.mockReset();
  aggregateMock.mockImplementation(async () => {
    return { data: [] };
  });

  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  getJestSpyOn(MetricTypeSearch, "readByName").mockResolvedValue(null);
  navigateSpy = jest.spyOn(Navigation, "navigate").mockImplementation(() => {
    return undefined;
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  window.history.replaceState({}, "", "/");
});

describe("a metric opened from a list filtered twice on one key and by an empty value", () => {
  test("the row's link carries both filters on the key, and the empty value as is empty", async () => {
    const query: MetricQueryConfigData = await openRowFromList(LIST_SEARCH);

    expect(query.metricQueryData.filterData.metricName).toBe(
      "k8s.pod.cpu.usage",
    );
    expect(query.metricQueryData.filterData.attributes).toStrictEqual(
      listFilters(),
    );
  });

  test("the chart reads the metric under the filters the list matched it on", async () => {
    const query: MetricQueryConfigData = await openRowFromList(LIST_SEARCH);

    expect(await chartReadFilters(query)).toStrictEqual([listFilters()]);
  });

  test("Copy Link on the chart keeps both, and so does the chart it opens", async () => {
    const query: MetricQueryConfigData = await openRowFromList(LIST_SEARCH);

    const params: Dictionary<string> =
      MetricExplorerUrl.buildQueryParamsFromMetricViewData({
        queryConfigs: [query],
        formulaConfigs: [],
        startAndEndDate: null,
      });
    const copied: MetricQueryConfigData =
      buildQueryConfigsFromSerializedQueries(
        MetricExplorerUrl.parseMetricQueriesParam(
          params[MetricExplorerUrlParam.MetricQueries]!,
        ),
      )[0]!;

    expect(copied.metricQueryData.filterData.attributes).toStrictEqual(
      listFilters(),
    );
    expect(await chartReadFilters(copied)).toStrictEqual([listFilters()]);
  });

  test("the chart's filter form shows each filter as its own row", async () => {
    const query: MetricQueryConfigData = await openRowFromList(LIST_SEARCH);

    render(
      <MetricQuery
        data={query.metricQueryData}
        onDataChanged={() => {
          return undefined;
        }}
        metricTypes={[]}
        telemetryAttributes={[]}
        defaultShowAdvancedFilters={true}
      />,
    );

    const rows: Array<HTMLElement> = screen.getAllByTestId("dictionary-row");

    expect(
      rows.map((row: HTMLElement): Array<string> => {
        const value: HTMLInputElement | null =
          within(row).queryByPlaceholderText("Value");

        return [
          (within(row).getByPlaceholderText("Key") as HTMLInputElement).value,
          within(row).getByTestId("dropdown-value-label").textContent || "",
          value ? value.value : "",
        ];
      }),
    ).toEqual([
      [POD, "matches", "web-*"],
      [POD, "matches", "*-eu"],
      [ENVIRONMENT, "is empty", ""],
    ]);
  });

  test("editing one of the key's rows keeps the other, and the chart reads both", async () => {
    const query: MetricQueryConfigData = await openRowFromList(LIST_SEARCH);
    const changes: Array<MetricQueryData> = [];

    render(
      <MetricQuery
        data={query.metricQueryData}
        onDataChanged={(data: MetricQueryData) => {
          changes.push(data);
        }}
        metricTypes={[]}
        telemetryAttributes={[]}
        defaultShowAdvancedFilters={true}
      />,
    );

    const secondGlob: HTMLInputElement = within(
      screen.getAllByTestId("dictionary-row")[1]!,
    ).getByPlaceholderText("Value") as HTMLInputElement;
    fireEvent.change(secondGlob, { target: { value: "*-us" } });

    const edited: Dictionary<unknown> = {
      [POD]: [new Wildcard<string>(["web-*"]), new Wildcard<string>(["*-us"])],
      [ENVIRONMENT]: new IsNull(),
    };
    const last: MetricQueryData = changes[changes.length - 1]!;

    expect(last.filterData.attributes).toStrictEqual(edited);
    expect(
      await chartReadFilters({ ...query, metricQueryData: last }),
    ).toStrictEqual([edited]);
  });
});

describe("the list's other filters go on as they did", () => {
  test("a plain value and a contains reach the chart unchanged", async () => {
    const query: MetricQueryConfigData = await openRowFromList(
      "@service.version:1.4.2 @process.owner:~svc",
    );

    const filters: Dictionary<unknown> = {
      "service.version": "1.4.2",
      "process.owner": new Search<string>("svc"),
    };

    expect(query.metricQueryData.filterData.attributes).toStrictEqual(filters);
    expect(await chartReadFilters(query)).toStrictEqual([filters]);
  });
});
