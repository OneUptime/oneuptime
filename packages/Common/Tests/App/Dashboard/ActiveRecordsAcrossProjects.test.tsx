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
} from "@testing-library/react";
import React, { FunctionComponent, ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * WHAT IS STILL OPEN, IN EVERY PROJECT: FOUR LISTS, ONE SET OF VIEWS
 * (#16253, #16262).
 *
 * Active Alerts and the two episode pages listed only what nobody had
 * acknowledged, under a title that says Active and an empty state that said
 * everything was resolved. All four pages now open on what is not resolved
 * yet, and offer what is not acknowledged, and how much of that waits for
 * the reader or for others alone - the two the bell counts and opens. The
 * server decides each of them, on routes of their own: a view differs from
 * another by its query alone.
 *
 * The table is replaced by a recorder that draws its top content (the
 * views). What is Active Incidents' own: ActiveIncidentsAcrossProjects.
 */

const modelTableMock: MockFunction = getJestMockFunction();
const countMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<unknown> => {
        return ["ProjectAdmin"];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<unknown> } => {
        return { globalPermissions: ["ProjectAdmin"] };
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return false;
      },
      getUserId: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      count: (...args: Array<unknown>): unknown => {
        return countMock(...args);
      },
      getList: async (): Promise<{
        data: Array<unknown>;
        count: number;
        skip: number;
        limit: number;
      }> => {
        return { data: [], count: 0, skip: 0, limit: 10 };
      },
    },
  };
});

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: { topContent?: ReactElement }): ReactElement => {
      modelTableMock(props);
      return <div data-testid="model-table">{props.topContent}</div>;
    },
  };
});

import ActiveAlertEpisodesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Global/ActiveAlertEpisodes";
import ActiveAlertsPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Global/ActiveAlerts";
import ActiveIncidentEpisodesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Global/ActiveIncidentEpisodes";
import ActiveIncidentsPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Global/ActiveIncidents";
import {
  ACTIVE_RECORDS_VIEWS,
  ActiveRecordsView,
  getActiveRecordsModelType,
  getActiveRecordsQuery,
  getActiveRecordsRoute,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ActiveRecords/ActiveRecords";
import { CrossProjectPageProps } from "../../../../App/FeatureSet/Dashboard/src/Types/CrossProjectPageProps";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import Project from "../../../Models/DatabaseModels/Project";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import {
  BELL_KINDS,
  BellKind,
} from "../../../Types/Dashboard/DashboardHeaderCounts";
import ObjectID from "../../../Types/ObjectID";
import { APP_API_URL } from "../../../UI/Config";
import ProjectUtil from "../../../UI/Utils/Project";
import { getJestSpyOn } from "../../Spy";

const OPEN_PROJECT_ID: string = "16262000-0000-4000-8000-0000000000a1";
const OTHER_PROJECT_ID: string = "16262000-0000-4000-8000-0000000000b2";

interface ListPage {
  kind: BellKind;
  title: string;
  address: string;
  // The routes that keep to each project's unresolved states.
  api: string;
  state: string;
  // How the page names one of its records in its own sentences.
  word: string;
  page: FunctionComponent<CrossProjectPageProps>;
  pageMap: PageMap;
  modelType: unknown;
}

const PAGES: Array<ListPage> = [
  {
    kind: BellKind.Incidents,
    title: "Active Incidents",
    address: "/dashboard/active-incidents",
    api: "/incident/active",
    state: "currentIncidentState",
    word: "incident",
    page: ActiveIncidentsPage,
    pageMap: PageMap.ACTIVE_INCIDENTS,
    modelType: Incident,
  },
  {
    kind: BellKind.Alerts,
    title: "Active Alerts",
    address: "/dashboard/active-alerts",
    api: "/alert/active",
    state: "currentAlertState",
    word: "alert",
    page: ActiveAlertsPage,
    pageMap: PageMap.ACTIVE_ALERTS,
    modelType: Alert,
  },
  {
    kind: BellKind.AlertEpisodes,
    title: "Active Alert Episodes",
    address: "/dashboard/active-alert-episodes",
    api: "/alert-episode/active",
    state: "currentAlertState",
    word: "episode",
    page: ActiveAlertEpisodesPage,
    pageMap: PageMap.ACTIVE_ALERT_EPISODES,
    modelType: AlertEpisode,
  },
  {
    kind: BellKind.IncidentEpisodes,
    title: "Active Incident Episodes",
    address: "/dashboard/active-incident-episodes",
    api: "/incident-episode/active",
    state: "currentIncidentState",
    word: "episode",
    page: ActiveIncidentEpisodesPage,
    pageMap: PageMap.ACTIVE_INCIDENT_EPISODES,
    modelType: IncidentEpisode,
  },
];

interface Requested {
  isMultiTenantRequest?: boolean;
  overrideRequestUrl?: URL;
}

interface RecordedTable {
  query: Record<string, unknown>;
  fetchRequestOptions: Requested;
  liveProjectIds: Array<ObjectID>;
  cardProps: { title: string; description: string };
  emptyState: { isAllClear?: boolean; title?: string; description?: string };
  noItemsMessage?: string;
  filters: Array<{ title: string }>;
  onFetchSuccess: () => void;
}

interface CountRequest {
  modelType: unknown;
  query: Record<string, unknown>;
  requestOptions: Requested;
}

function table(): RecordedTable {
  const calls: Array<Array<unknown>> = modelTableMock.mock.calls;

  return calls[calls.length - 1]![0] as RecordedTable;
}

function project(id: string): Project {
  const result: Project = new Project();
  result._id = id;
  result.name = id;
  return result;
}

async function openPage(data: ListPage, view?: string): Promise<void> {
  window.history.replaceState(
    {},
    "",
    `${data.address}${view ? `?view=${view}` : ""}`,
  );

  const ListPageComponent: FunctionComponent<CrossProjectPageProps> = data.page;

  await act(async () => {
    render(
      <ListPageComponent
        pageRoute={RouteMap[data.pageMap] as Route}
        currentProject={null}
        hasPaymentMethod={true}
        projects={[project(OPEN_PROJECT_ID), project(OTHER_PROJECT_ID)]}
      />,
    );
  });
}

beforeEach(() => {
  jest.clearAllMocks();
  countMock.mockResolvedValue(0);
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID(OPEN_PROJECT_ID),
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  window.history.replaceState({}, "", "/");
});

test("every kind the bell counts has its page", () => {
  expect(
    PAGES.map((page: ListPage): BellKind => {
      return page.kind;
    }).sort(),
  ).toEqual([...BELL_KINDS].sort());
});

describe.each(
  PAGES.map((page: ListPage): [string, ListPage] => {
    return [page.title, page];
  }),
)("%s", (_title: string, page: ListPage) => {
  const api: string = `${APP_API_URL.toString().replace(/\/$/, "")}${page.api}`;

  test("opens on everything not resolved yet, in every project the reader belongs to", async () => {
    await openPage(page);

    expect(table().query).toEqual({});
    expect(table().fetchRequestOptions.isMultiTenantRequest).toBe(true);
    expect(table().fetchRequestOptions.overrideRequestUrl?.toString()).toBe(
      `${api}/get-list`,
    );
    expect(
      table().liveProjectIds.map((id: ObjectID): string => {
        return id.toString();
      }),
    ).toEqual([OPEN_PROJECT_ID, OTHER_PROJECT_ID]);
    expect(table().filters[0]!.title).toBe("Project");
  });

  test.each([
    [
      ActiveRecordsView.NotAcknowledged,
      { [page.state]: { isCreatedState: true } },
    ],
    [ActiveRecordsView.WaitingForYou, { waitingFor: "me" }],
    [ActiveRecordsView.WaitingForOthers, { waitingFor: "others" }],
  ])(
    "its address opens it on %s, and picking that view gives the same list and the same address",
    async (view: ActiveRecordsView, query: Record<string, unknown>) => {
      expect(getActiveRecordsRoute(page.kind, view).toString()).toBe(
        `${page.address}?view=${view}`,
      );

      await openPage(page, view);

      expect(table().query).toEqual(query);
      // Still the route that keeps to the unresolved states.
      expect(table().fetchRequestOptions.overrideRequestUrl?.toString()).toBe(
        `${api}/get-list`,
      );
      expect(screen.getByTestId(`active-records-view-${view}`)).toHaveAttribute(
        "aria-checked",
        "true",
      );

      cleanup();
      await openPage(page);
      fireEvent.click(screen.getByTestId(`active-records-view-${view}`));

      expect(table().query).toEqual(query);
      expect(window.location.search).toBe(`?view=${view}`);
    },
  );

  /*
   * REGRESSION: "Nice work! Every alert is resolved." over a list of what is
   * not acknowledged was untrue whenever somebody was working on one.
   */
  test("says of each view what it holds, and what it means that it is empty", async () => {
    const said: Record<string, [string, string, string]> = {};

    for (const view of ACTIVE_RECORDS_VIEWS) {
      await openPage(page, view);
      expect(table().emptyState.isAllClear).toBe(true);
      expect(table().noItemsMessage).toBeUndefined();
      said[view] = [
        table().cardProps.description,
        table().emptyState.title || "",
        table().emptyState.description || "",
      ];
      cleanup();
    }

    const [all, notAcknowledged, forYou, forOthers] = ACTIVE_RECORDS_VIEWS.map(
      (view: ActiveRecordsView): [string, string, string] => {
        return said[view]!;
      },
    ) as [
      [string, string, string],
      [string, string, string],
      [string, string, string],
      [string, string, string],
    ];

    expect(all[0]).toMatch(/that are not resolved yet, from every project/);
    expect(all.slice(1)).toEqual([
      `No active ${page.word}s`,
      `Nice work! Every ${page.word} is resolved.`,
    ]);

    expect(notAcknowledged[0]).toMatch(
      /nobody has acknowledged yet, from every project/,
    );
    expect(notAcknowledged.slice(1)).toEqual([
      `No ${page.word}s to acknowledge`,
      `Every active ${page.word} has someone on it.`,
    ]);

    // Never "resolved": somebody may be working on any number of them.
    expect(forYou).toEqual([
      "Nobody has acknowledged these yet, and they are yours to pick up: you or one of your teams owns them, you are on call for them, or they have no owner.",
      "Nothing is waiting for you",
      "Everything that is yours to pick up has been acknowledged.",
    ]);
    expect(forOthers).toEqual([
      "Nobody has acknowledged these yet, and somebody else is to pick them up: another person or team owns them, or is on call for them.",
      "Nothing is waiting for others",
      "Everything that is for others to pick up has been acknowledged.",
    ]);
  });

  test("each view says how many it holds, counted with every read of the list", async () => {
    // As the views are offered: nine, five of them not acknowledged.
    [9, 5, 2, 3].forEach((count: number): void => {
      countMock.mockResolvedValueOnce(count);
    });

    await openPage(page);
    expect(countMock).not.toHaveBeenCalled();

    await act(async () => {
      table().onFetchSuccess();
    });

    const requests: Array<CountRequest> = countMock.mock.calls.map(
      (call: Array<unknown>): CountRequest => {
        return call[0] as CountRequest;
      },
    );

    expect(
      requests.map((request: CountRequest): Record<string, unknown> => {
        return request.query;
      }),
    ).toEqual([
      {},
      { [page.state]: { isCreatedState: true } },
      { waitingFor: "me" },
      { waitingFor: "others" },
    ]);

    for (const request of requests) {
      expect(request.modelType).toBe(page.modelType);
      expect(request.requestOptions.isMultiTenantRequest).toBe(true);
      expect(request.requestOptions.overrideRequestUrl?.toString()).toBe(
        `${api}/count`,
      );
    }

    expect(
      screen.getAllByRole("radio").map((radio: HTMLElement): string => {
        return radio.textContent || "";
      }),
    ).toEqual([
      "All9",
      "Not acknowledged5",
      "Waiting for you2",
      "Waiting for others3",
    ]);
  });

  test("is about the records the bell counts", () => {
    expect(getActiveRecordsModelType(page.kind)).toBe(page.modelType);
    expect(
      getActiveRecordsQuery(page.kind, ActiveRecordsView.NotAcknowledged),
    ).toEqual({ [page.state]: { isCreatedState: true } });
  });
});
