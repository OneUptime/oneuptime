/** @timezone UTC */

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
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

jest.mock(
  "../../../UI/Components/TelemetryViewer/components/TelemetryTimeRangePicker",
  () => {
    const react: typeof React = jest.requireActual("react") as typeof React;

    return {
      __esModule: true,
      default: (props: { value: { range: string } }): ReactElement => {
        return react.createElement(
          "div",
          { "data-testid": "time-range-picker" },
          props.value.range,
        );
      },
    };
  },
);

jest.mock("recharts", () => {
  return {
    __esModule: true,
    ResponsiveContainer: () => {
      return null;
    },
    BarChart: () => {
      return null;
    },
    Bar: () => {
      return null;
    },
    XAxis: () => {
      return null;
    },
    YAxis: () => {
      return null;
    },
    Tooltip: () => {
      return null;
    },
    ReferenceArea: () => {
      return null;
    },
  };
});

import SecurityEventsViewer from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/SecurityEventsViewer";
import {
  SECURITY_EVENTS_LIST_HEADER_TEST_ID,
  SECURITY_EVENTS_SORT_TIME_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/SecurityEventListHeader";
import SecurityEventAttributeUtil from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/SecurityEventAttributeUtil";
import SecurityEvent from "../../../Models/AnalyticsModels/SecurityEvent";
import OcsfSeverity from "../../../Types/SecurityEvent/OcsfSeverity";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import ObjectID from "../../../Types/ObjectID";
import AnalyticsModelAPI from "../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);

interface ListArgs {
  limit: number;
  skip: number;
  sort: Record<string, SortOrder>;
}

let listMock: MockFunction;

function makeEvent(id: string, iso: string): SecurityEvent {
  const event: SecurityEvent = new SecurityEvent();
  event.eventUid = id;
  event.time = new Date(iso);
  event.severityName = OcsfSeverity.High;
  event.severityId = 4;
  event.className = "Authentication";
  event.message = `Event ${id}`;
  return event;
}

function mainListCalls(): Array<ListArgs> {
  return listMock.mock.calls
    .map((call: Array<unknown>): ListArgs => {
      return call[0] as ListArgs;
    })
    .filter((args: ListArgs): boolean => {
      return args.limit !== 1;
    });
}

beforeEach(() => {
  window.history.replaceState({}, "", "/dashboard/project/security-events");

  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  jest
    .spyOn(SecurityEventAttributeUtil, "getAttributeKeys")
    .mockResolvedValue([]);
  jest.spyOn(ModelAPI, "getList").mockResolvedValue({
    data: [],
    count: 0,
  } as never);

  listMock = getJestMockFunction();
  listMock.mockImplementation(async () => {
    return {
      data: [
        makeEvent("evt-1", "2026-12-07T06:13:00.000Z"),
        makeEvent("evt-2", "2026-12-07T06:10:00.000Z"),
      ],
      count: 2,
      hasMore: false,
    };
  });

  jest
    .spyOn(AnalyticsModelAPI, "getList")
    .mockImplementation(listMock as never);
  jest.spyOn(AnalyticsModelAPI, "aggregate").mockResolvedValue({
    data: [],
  } as never);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  window.history.replaceState({}, "", "/");
});

describe("SecurityEventsViewer time sorting", () => {
  test("toggles Time sort between descending and ascending, updates URL, and resets page", async () => {
    window.history.replaceState(
      {},
      "",
      "/dashboard/project/security-events?page=2",
    );

    render(
      <MemoryRouter>
        <SecurityEventsViewer />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(
        screen.getByTestId(SECURITY_EVENTS_LIST_HEADER_TEST_ID),
      ).toBeInTheDocument();
    });

    const timeSortBtn: HTMLElement = screen.getByTestId(
      SECURITY_EVENTS_SORT_TIME_TEST_ID,
    );
    expect(timeSortBtn).toHaveAttribute("aria-sort", "descending");
    expect(mainListCalls()[mainListCalls().length - 1]!.sort).toEqual({
      time: SortOrder.Descending,
    });

    // Toggle to Ascending (oldest first)
    await act(async () => {
      fireEvent.click(timeSortBtn);
    });

    await waitFor(() => {
      expect(mainListCalls()[mainListCalls().length - 1]!.sort).toEqual({
        time: SortOrder.Ascending,
      });
    });

    expect(timeSortBtn).toHaveAttribute("aria-sort", "ascending");
    expect(mainListCalls()[mainListCalls().length - 1]!.skip).toBe(0);
    expect(new URLSearchParams(window.location.search).get("sortOrder")).toBe(
      "ASC",
    );
    expect(new URLSearchParams(window.location.search).get("page")).toBeNull();

    // Toggle back to Descending (newest first) -> clears sortOrder from URL
    await act(async () => {
      fireEvent.click(timeSortBtn);
    });

    await waitFor(() => {
      expect(mainListCalls()[mainListCalls().length - 1]!.sort).toEqual({
        time: SortOrder.Descending,
      });
    });

    expect(timeSortBtn).toHaveAttribute("aria-sort", "descending");
    expect(
      new URLSearchParams(window.location.search).get("sortOrder"),
    ).toBeNull();
  });

  test("restores sortOrder=ASC from URL on mount", async () => {
    window.history.replaceState(
      {},
      "",
      "/dashboard/project/security-events?sortOrder=ASC",
    );

    render(
      <MemoryRouter>
        <SecurityEventsViewer />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(
        screen.getByTestId(SECURITY_EVENTS_SORT_TIME_TEST_ID),
      ).toHaveAttribute("aria-sort", "ascending");
    });

    expect(mainListCalls()[0]!.sort).toEqual({
      time: SortOrder.Ascending,
    });
  });
});
