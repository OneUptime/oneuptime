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
  waitFor,
} from "@testing-library/react";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import MetricType from "../../../Models/DatabaseModels/MetricType";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import { ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

const getItemMock: MockFunction = getJestMockFunction();
const loadAllMetricsTypesMock: MockFunction = getJestMockFunction();
const readByNamesMock: MockFunction = getJestMockFunction();
const currentProjectIdMock: MockFunction = getJestMockFunction();
let lastCanvasMetricTypes: Array<MetricType> = [];

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>) => {
        return getItemMock(...args);
      },
      updateById: () => {
        return Promise.resolve();
      },
      getCommonHeaders: () => {
        return {};
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return currentProjectIdMock();
      },
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return ["ProjectAdmin"];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): null => {
        return null;
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/Utils/Metrics",
  () => {
    return {
      __esModule: true,
      default: {
        loadAllMetricsTypes: (...args: Array<unknown>) => {
          return loadAllMetricsTypesMock(...args);
        },
        getTelemetryAttributes: () => {
          return Promise.resolve([]);
        },
        getTelemetryAttributeValues: () => {
          return Promise.resolve([]);
        },
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/Utils/MetricTypeReads",
  () => {
    const actual: Record<string, unknown> = jest.requireActual(
      "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/Utils/MetricTypeReads",
    ) as Record<string, unknown>;
    const ActualClass: {
      getMetricNamesIn: (value: unknown) => Array<string>;
      merge: (
        known: Array<MetricType>,
        read: Array<MetricType>,
      ) => Array<MetricType>;
    } = actual["default"] as {
      getMetricNamesIn: (value: unknown) => Array<string>;
      merge: (
        known: Array<MetricType>,
        read: Array<MetricType>,
      ) => Array<MetricType>;
    };

    return {
      __esModule: true,
      ...actual,
      default: {
        getMetricNamesIn: ActualClass.getMetricNamesIn,
        merge: ActualClass.merge,
        readByNames: (...args: Array<unknown>) => {
          return readByNamesMock(...args);
        },
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Canvas/Index",
  () => {
    const reactModule: typeof React = jest.requireActual(
      "react",
    ) as typeof React;

    return {
      __esModule: true,
      getDashboardWidgetBoxId: (id: string) => {
        return `dashboard-component-${id}`;
      },
      default: (props: { metrics: { metricTypes: Array<MetricType> } }) => {
        const mts: Array<MetricType> = props.metrics?.metricTypes || [];
        lastCanvasMetricTypes = mts;
        return reactModule.createElement("div", {
          "data-testid": "canvas-stub",
          "data-metric-names": mts
            .map((m: MetricType) => {
              return m.name;
            })
            .join(","),
        });
      },
    };
  },
);

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      getFriendlyErrorMessage: (err: Error) => {
        return err.message;
      },
      getFriendlyMessage: (err: Error) => {
        return err.message;
      },
    },
  };
});

import DashboardViewer, {
  clearDashboardMetricTypeCatalogCache,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/DashboardView";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const DASHBOARD_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);

function makeMetricType(name: string, unit: string): MetricType {
  const mt: MetricType = new MetricType();
  mt.name = name;
  mt.unit = unit;
  return mt;
}

function chartDashboard(metricNames: Array<string>): Record<string, unknown> {
  return {
    name: "CPU Dashboard",
    description: "",
    dashboardViewConfig: {
      _type: ObjectType.DashboardViewConfig,
      heightInDashboardUnits: 6,
      components: metricNames.map((metricName: string, index: number) => {
        return {
          _type: ObjectType.DashboardComponent,
          componentId: new ObjectID(
            `55555555-5555-4555-8555-55555555555${index}`,
          ),
          componentType: DashboardComponentType.Chart,
          topInDashboardUnits: 0,
          leftInDashboardUnits: 0,
          widthInDashboardUnits: 6,
          heightInDashboardUnits: 3,
          minWidthInDashboardUnits: 1,
          minHeightInDashboardUnits: 1,
          arguments: {
            metricQueryConfigs: [
              {
                metricQueryData: {
                  filterData: {
                    metricName,
                  },
                },
              },
            ],
          },
        };
      }),
    },
  };
}

describe("DashboardView scoped MetricType fetch (#11751)", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    clearDashboardMetricTypeCatalogCache();
    lastCanvasMetricTypes = [];
    currentProjectIdMock.mockReturnValue(PROJECT_ID);
    readByNamesMock.mockResolvedValue([
      makeMetricType("cpu.usage", "%"),
      makeMetricType("mem.used", "bytes"),
    ]);
    loadAllMetricsTypesMock.mockResolvedValue({
      metricTypes: [
        makeMetricType("cpu.usage", "%"),
        makeMetricType("disk.io", "bytes/s"),
        makeMetricType("mem.used", "bytes"),
        makeMetricType("net.rx", "bytes/s"),
      ],
      telemetryAttributes: [],
    });
  });

  afterEach(() => {
    cleanup();
    clearDashboardMetricTypeCatalogCache();
  });

  test("in View mode, fetches only charted MetricTypes by name and skips full catalog scan", async () => {
    getItemMock.mockResolvedValue(chartDashboard(["cpu.usage", "mem.used"]));

    render(<DashboardViewer dashboardId={DASHBOARD_ID} />);

    await waitFor(() => {
      expect(screen.getByTestId("canvas-stub")).toBeInTheDocument();
    });

    expect(readByNamesMock).toHaveBeenCalledTimes(1);
    expect(readByNamesMock).toHaveBeenCalledWith(["cpu.usage", "mem.used"]);
    expect(loadAllMetricsTypesMock).not.toHaveBeenCalled();
    expect(
      lastCanvasMetricTypes.map((m: MetricType) => {
        return m.name;
      }),
    ).toEqual(["cpu.usage", "mem.used"]);
  });

  test("in View mode with no charted metrics, fires zero MetricType queries", async () => {
    getItemMock.mockResolvedValue(chartDashboard([]));

    render(<DashboardViewer dashboardId={DASHBOARD_ID} />);

    await waitFor(() => {
      expect(screen.getByTestId("canvas-stub")).toBeInTheDocument();
    });

    expect(readByNamesMock).not.toHaveBeenCalled();
    expect(loadAllMetricsTypesMock).not.toHaveBeenCalled();
  });

  test("lazy-loads full MetricType catalog when entering Edit mode and caches it for the project", async () => {
    getItemMock.mockResolvedValue(chartDashboard(["cpu.usage"]));
    readByNamesMock.mockResolvedValue([makeMetricType("cpu.usage", "%")]);

    const firstView: ReturnType<typeof render> = render(
      <DashboardViewer dashboardId={DASHBOARD_ID} />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("canvas-stub")).toBeInTheDocument();
    });
    expect(loadAllMetricsTypesMock).not.toHaveBeenCalled();

    // Enter Edit mode via More menu -> Edit Dashboard.
    await act(async () => {
      fireEvent.click(screen.getByLabelText("More dashboard options"));
    });
    await act(async () => {
      fireEvent.click(screen.getByText("Edit Dashboard"));
    });

    await waitFor(() => {
      expect(loadAllMetricsTypesMock).toHaveBeenCalledTimes(1);
    });
    expect(loadAllMetricsTypesMock).toHaveBeenCalledWith({
      includeAttributes: false,
    });
    await waitFor(() => {
      expect(
        lastCanvasMetricTypes.map((m: MetricType) => {
          return m.name;
        }),
      ).toEqual(["cpu.usage", "disk.io", "mem.used", "net.rx"]);
    });

    firstView.unmount();

    // Re-opening a dashboard in the same project reuses the cached full catalog with zero extra fetches.
    readByNamesMock.mockClear();
    render(<DashboardViewer dashboardId={DASHBOARD_ID} />);

    await waitFor(() => {
      expect(screen.getByTestId("canvas-stub")).toBeInTheDocument();
    });

    expect(readByNamesMock).not.toHaveBeenCalled();
    expect(loadAllMetricsTypesMock).toHaveBeenCalledTimes(1);
  });
});
