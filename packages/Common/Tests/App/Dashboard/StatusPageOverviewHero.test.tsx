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
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

const getItemMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();
const countMock: MockFunction = getJestMockFunction();
const navigateMock: MockFunction = getJestMockFunction();

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
        i18n: {
          resolvedLanguage: "en",
          language: "en",
        },
      };
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
      },
      count: (...args: Array<unknown>): unknown => {
        return countMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Navigation", () => {
  return {
    __esModule: true,
    default: {
      navigate: (...args: Array<unknown>): unknown => {
        return navigateMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Components/Detail/RecordActivityLine", () => {
  return {
    __esModule: true,
    default: (props: { recordId: { toString: () => string } }) => {
      return (
        <div data-testid="record-activity-line">
          {props.recordId.toString()}
        </div>
      );
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/useStatusPageAccess",
  () => {
    return {
      __esModule: true,
      default: (): {
        access: unknown;
        isLoading: boolean;
        error: null;
      } => {
        return {
          access: mockAccessState.access,
          isLoading: false,
          error: null,
        };
      },
    };
  },
);

const mockAccessState: { access: StatusPageAccess | undefined } = {
  access: undefined,
};

import StatusPageOverviewHero, {
  STATUS_PAGE_OVERVIEW_ACCESS_BADGE_TEST_ID,
  STATUS_PAGE_OVERVIEW_DOMAIN_TILE_TEST_ID,
  STATUS_PAGE_OVERVIEW_HERO_TEST_ID,
  STATUS_PAGE_OVERVIEW_OPEN_BUTTON_TEST_ID,
  STATUS_PAGE_OVERVIEW_RESOURCES_TILE_TEST_ID,
  STATUS_PAGE_OVERVIEW_STATUS_PILL_TEST_ID,
  STATUS_PAGE_OVERVIEW_SUBSCRIBERS_TILE_TEST_ID,
  computeStatusPageAggregateStatus,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/StatusPages/View/StatusPageOverviewHero";
import {
  RESOURCE_HERO_CONTROLS_TEST_ID,
  RESOURCE_HERO_IDENTITY_TEST_ID,
  RESOURCE_HERO_TOP_ROW_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/TelemetryResource/ResourceHeroLayout";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import StatusPageDomain from "../../../Models/DatabaseModels/StatusPageDomain";
import StatusPageResource from "../../../Models/DatabaseModels/StatusPageResource";
import Color from "../../../Types/Color";
import ObjectID from "../../../Types/ObjectID";
import { StatusPageAccess } from "../../../Types/StatusPage/StatusPageAccess";
import ProjectUtil from "../../../UI/Utils/Project";
import { STATUS_PAGE_URL } from "../../../UI/Config";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const STATUS_PAGE_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const MONITOR_1_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const MONITOR_2_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);

function makeMonitor(data: {
  id: ObjectID;
  statusName: string;
  isOperational: boolean;
  priority: number;
  colorHex: string;
}): Monitor {
  const status: MonitorStatus = new MonitorStatus();
  status.name = data.statusName;
  status.isOperationalState = data.isOperational;
  status.priority = data.priority;
  status.color = new Color(data.colorHex);

  const monitor: Monitor = new Monitor();
  monitor._id = data.id.toString();
  monitor.currentMonitorStatus = status;
  return monitor;
}

describe("computeStatusPageAggregateStatus", () => {
  test("returns empty when there are no resources", () => {
    expect(
      computeStatusPageAggregateStatus({ resourceCount: 0, monitors: [] }),
    ).toEqual({
      kind: "empty",
      label: "No resources yet",
      affectedCount: 0,
      totalMonitorCount: 0,
    });
  });

  test("returns All Systems Operational when every monitor is operational", () => {
    const monitors: Array<Monitor> = [
      makeMonitor({
        id: MONITOR_1_ID,
        statusName: "Operational",
        isOperational: true,
        priority: 1,
        colorHex: "#22c55e",
      }),
    ];

    expect(
      computeStatusPageAggregateStatus({ resourceCount: 1, monitors }),
    ).toEqual({
      kind: "operational",
      label: "All Systems Operational",
      affectedCount: 0,
      totalMonitorCount: 1,
    });
  });

  test("picks the highest-priority (worst) non-operational status across monitors", () => {
    const monitors: Array<Monitor> = [
      makeMonitor({
        id: MONITOR_1_ID,
        statusName: "Degraded",
        isOperational: false,
        priority: 2,
        colorHex: "#eab308",
      }),
      makeMonitor({
        id: MONITOR_2_ID,
        statusName: "Major Outage",
        isOperational: false,
        priority: 4,
        colorHex: "#ef4444",
      }),
    ];

    expect(
      computeStatusPageAggregateStatus({ resourceCount: 2, monitors }),
    ).toEqual({
      kind: "affected",
      label: "Major Outage",
      colorHex: "#ef4444",
      affectedCount: 2,
      totalMonitorCount: 2,
    });
  });
});

describe("StatusPageOverviewHero", () => {
  let windowOpenSpy: jest.SpiedFunction<typeof window.open>;

  beforeEach(() => {
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    windowOpenSpy = jest
      .spyOn(window, "open")
      .mockImplementation((): Window | null => {
        return null;
      });
    mockAccessState.access = StatusPageAccess.Anyone;
    getItemMock.mockReset();
    getListMock.mockReset();
    countMock.mockReset();
    navigateMock.mockReset();
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("renders live operational status, counts, Public badge, verified custom domain, RecordActivityLine, and 1-click Open Status Page", async () => {
    const page: StatusPage = new StatusPage();
    page._id = STATUS_PAGE_ID.toString();
    page.name = "Acme Public Status";
    page.description = "Live uptime for Acme services.";

    const resource: StatusPageResource = new StatusPageResource();
    resource._id = "res-1";
    resource.monitorId = MONITOR_1_ID;

    const domain: StatusPageDomain = new StatusPageDomain();
    domain._id = "dom-1";
    domain.fullDomain = "status.acme.com";
    domain.isCnameVerified = true;
    domain.isSslProvisioned = true;

    const monitor: Monitor = makeMonitor({
      id: MONITOR_1_ID,
      statusName: "Operational",
      isOperational: true,
      priority: 1,
      colorHex: "#22c55e",
    });

    getItemMock.mockResolvedValue(page);
    countMock.mockResolvedValue(42);
    getListMock.mockImplementation(
      async (params: { modelType: unknown }): Promise<unknown> => {
        if (params.modelType === StatusPageResource) {
          return { data: [resource], count: 1, skip: 0, limit: 100 };
        }
        if (params.modelType === StatusPageDomain) {
          return { data: [domain], count: 1, skip: 0, limit: 100 };
        }
        if (params.modelType === Monitor) {
          return { data: [monitor], count: 1, skip: 0, limit: 100 };
        }
        return { data: [], count: 0, skip: 0, limit: 100 };
      },
    );

    render(<StatusPageOverviewHero statusPageId={STATUS_PAGE_ID} />);

    await waitFor(() => {
      expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent(
        "Acme Public Status",
      );
    });

    expect(
      screen.getByTestId(STATUS_PAGE_OVERVIEW_HERO_TEST_ID),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId(RESOURCE_HERO_TOP_ROW_TEST_ID),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId(RESOURCE_HERO_IDENTITY_TEST_ID),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId(RESOURCE_HERO_CONTROLS_TEST_ID),
    ).toBeInTheDocument();

    expect(
      screen.getByTestId(STATUS_PAGE_OVERVIEW_STATUS_PILL_TEST_ID),
    ).toHaveTextContent("All Systems Operational");
    expect(
      screen.getByTestId(STATUS_PAGE_OVERVIEW_ACCESS_BADGE_TEST_ID),
    ).toHaveTextContent("Public");
    expect(screen.getByTestId("record-activity-line")).toHaveTextContent(
      STATUS_PAGE_ID.toString(),
    );

    expect(
      screen.getByTestId(STATUS_PAGE_OVERVIEW_RESOURCES_TILE_TEST_ID),
    ).toHaveTextContent("1");
    expect(
      screen.getByTestId(STATUS_PAGE_OVERVIEW_SUBSCRIBERS_TILE_TEST_ID),
    ).toHaveTextContent("42");
    expect(
      screen.getByTestId(STATUS_PAGE_OVERVIEW_DOMAIN_TILE_TEST_ID),
    ).toHaveTextContent("status.acme.com");

    fireEvent.click(
      screen.getByTestId(STATUS_PAGE_OVERVIEW_OPEN_BUTTON_TEST_ID),
    );
    expect(windowOpenSpy).toHaveBeenCalledWith(
      "https://status.acme.com",
      "_blank",
      "noopener,noreferrer",
    );

    fireEvent.click(
      screen.getByTestId(STATUS_PAGE_OVERVIEW_RESOURCES_TILE_TEST_ID),
    );
    fireEvent.click(
      screen.getByTestId(STATUS_PAGE_OVERVIEW_SUBSCRIBERS_TILE_TEST_ID),
    );
    fireEvent.click(
      screen.getByTestId(STATUS_PAGE_OVERVIEW_DOMAIN_TILE_TEST_ID),
    );
    expect(navigateMock).toHaveBeenCalledTimes(3);
  });

  test("shows Private badge, degraded status, and falls back Open Status Page to OneUptime preview URL when domain DNS is pending", async () => {
    mockAccessState.access = StatusPageAccess.SignIn;

    const page: StatusPage = new StatusPage();
    page._id = STATUS_PAGE_ID.toString();
    page.name = "Internal Status";

    const resource: StatusPageResource = new StatusPageResource();
    resource._id = "res-1";
    resource.monitorId = MONITOR_1_ID;

    const pendingDomain: StatusPageDomain = new StatusPageDomain();
    pendingDomain._id = "dom-2";
    pendingDomain.fullDomain = "internal.acme.com";
    pendingDomain.isCnameVerified = false;

    const degradedMonitor: Monitor = makeMonitor({
      id: MONITOR_1_ID,
      statusName: "Degraded Performance",
      isOperational: false,
      priority: 3,
      colorHex: "#f59e0b",
    });

    getItemMock.mockResolvedValue(page);
    countMock.mockResolvedValue(5);
    getListMock.mockImplementation(
      async (params: { modelType: unknown }): Promise<unknown> => {
        if (params.modelType === StatusPageResource) {
          return { data: [resource], count: 1, skip: 0, limit: 100 };
        }
        if (params.modelType === StatusPageDomain) {
          return { data: [pendingDomain], count: 1, skip: 0, limit: 100 };
        }
        if (params.modelType === Monitor) {
          return { data: [degradedMonitor], count: 1, skip: 0, limit: 100 };
        }
        return { data: [], count: 0, skip: 0, limit: 100 };
      },
    );

    render(<StatusPageOverviewHero statusPageId={STATUS_PAGE_ID} />);

    await waitFor(() => {
      expect(
        screen.getByTestId(STATUS_PAGE_OVERVIEW_STATUS_PILL_TEST_ID),
      ).toHaveTextContent("Degraded Performance");
    });

    expect(
      screen.getByTestId(STATUS_PAGE_OVERVIEW_ACCESS_BADGE_TEST_ID),
    ).toHaveTextContent("Private");
    expect(
      screen.getByTestId(STATUS_PAGE_OVERVIEW_DOMAIN_TILE_TEST_ID),
    ).toHaveTextContent("DNS verification pending");

    fireEvent.click(
      screen.getByTestId(STATUS_PAGE_OVERVIEW_OPEN_BUTTON_TEST_ID),
    );
    expect(windowOpenSpy).toHaveBeenCalledWith(
      `${STATUS_PAGE_URL.toString()}/${STATUS_PAGE_ID.toString()}`,
      "_blank",
      "noopener,noreferrer",
    );
  });
});
