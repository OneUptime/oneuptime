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
import React, { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * ACTIVE INCIDENTS, ACROSS EVERY PROJECT THE PERSON BELONGS TO (#12604).
 *
 * The page lists the incidents that are not resolved yet - what Active
 * means on a project's own Incidents page - from every project the person
 * belongs to, read from the routes that keep to each project's own
 * unresolved states (IncidentAPI's /incident/active/get-list and count).
 * It used to list only the incidents nobody had acknowledged, under the
 * same title. Not acknowledged is now a view of it, kept in the address
 * (?view=not-acknowledged). So are Waiting for you and Waiting for others,
 * which the bell opens and every page like it has
 * (ActiveRecordsAcrossProjects.test.tsx).
 *
 * Each row is its own project's, and its links open its incident and its
 * monitors there, not in the project open in the Dashboard.
 *
 * The table is replaced by a recorder that draws its top content (the
 * views), so what the page hands it can be read and its cells rendered.
 */

const modelTableMock: MockFunction = getJestMockFunction();
const countMock: MockFunction = getJestMockFunction();
// Named mock*: jest.mock's factory below may reach it.
const mockIncidentsTable: MockFunction = getJestMockFunction();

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

jest.mock("../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined): string | undefined => {
          return value;
        },
        translateValue: (value: unknown): unknown => {
          return value;
        },
      };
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

// A project's own Active Incidents: what it hands its table is recorded.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Incident/IncidentsTable",
  () => {
    return {
      __esModule: true,
      default: (props: unknown): null => {
        mockIncidentsTable(props);
        return null;
      },
    };
  },
);

import ActiveIncidentsPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Global/ActiveIncidents";
import ProjectActiveIncidentsPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Unresolved";
import {
  ACTIVE_RECORDS_VIEW_PARAM,
  ActiveRecordsView,
  getActiveRecordsCountUrl,
  getActiveRecordsListUrl,
  getActiveRecordsRoute,
  getActiveRecordsView,
  getAllProjectsCardButtons,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ActiveRecords/ActiveRecords";
import IncidentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Incident/Incident";
import MonitorElement from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/Monitor";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap, {
  RouteUtil,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import Project from "../../../Models/DatabaseModels/Project";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import { BellKind } from "../../../Types/Dashboard/DashboardHeaderCounts";
import IconProp from "../../../Types/Icon/IconProp";
import ObjectID from "../../../Types/ObjectID";
import { ButtonStyleType } from "../../../UI/Components/Button/Button";
import { CardButtonSchema } from "../../../UI/Components/Card/Card";
import { APP_API_URL } from "../../../UI/Config";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionUtil from "../../../UI/Utils/Permission";
import ProjectUtil from "../../../UI/Utils/Project";
import { getJestSpyOn } from "../../Spy";

// The project open in the Dashboard, and another the person belongs to.
const OPEN_PROJECT_ID: string = "12604000-0000-4000-8000-0000000000a1";
const OTHER_PROJECT_ID: string = "12604000-0000-4000-8000-0000000000b2";
const INCIDENT_ID: string = "12604000-0000-4000-8000-0000000000c3";
const MONITOR_ID: string = "12604000-0000-4000-8000-0000000000d4";

const ALL_DESCRIPTION: string =
  "Incidents that are not resolved yet, from every project you belong to. Open one to see who is responding and to post updates.";
const NOT_ACKNOWLEDGED_DESCRIPTION: string =
  "Incidents nobody has acknowledged yet, from every project you belong to. Open one to acknowledge it.";

// The not-acknowledged view's query: the state new incidents start in.
const NOT_ACKNOWLEDGED_QUERY: Record<string, unknown> = {
  currentIncidentState: { isCreatedState: true },
};

interface RecordedColumn {
  title: string;
  field: Record<string, unknown>;
  getElement?: (item: Incident) => ReactElement;
  hideOnMobile?: boolean;
  hideBelowLargeScreen?: boolean;
  foldInto?: string;
}

interface RecordedTable {
  id: string;
  query: Record<string, unknown>;
  fetchRequestOptions: {
    isMultiTenantRequest?: boolean;
    overrideRequestUrl?: URL;
  };
  liveProjectIds: Array<ObjectID>;
  selectMoreFields: Record<string, unknown>;
  cardProps: { title: string; description: string };
  emptyState: { isAllClear?: boolean; title?: string; description?: string };
  columns: Array<RecordedColumn>;
  onFetchSuccess: (data: Array<Incident>, totalCount: number) => void;
  onViewPage: (item: Incident) => Promise<Route>;
}

interface CountRequest {
  modelType: unknown;
  query: Record<string, unknown>;
  requestOptions: {
    isMultiTenantRequest?: boolean;
    overrideRequestUrl?: URL;
  };
}

function table(): RecordedTable {
  const calls: Array<Array<unknown>> = modelTableMock.mock.calls;

  expect(calls.length).toBeGreaterThan(0);

  return calls[calls.length - 1]![0] as RecordedTable;
}

function column(title: string): RecordedColumn {
  const found: RecordedColumn | undefined = table().columns.find(
    (each: RecordedColumn): boolean => {
      return each.title === title;
    },
  );

  expect({ title: title, found: Boolean(found) }).toEqual({
    title: title,
    found: true,
  });

  return found!;
}

function countRequests(): Array<CountRequest> {
  return countMock.mock.calls.map((call: Array<unknown>): CountRequest => {
    return call[0] as CountRequest;
  });
}

function project(id: string, name: string): Project {
  const result: Project = new Project();
  result._id = id;
  result.name = name;
  return result;
}

const PROJECTS: Array<Project> = [
  project(OPEN_PROJECT_ID, "Payments"),
  project(OTHER_PROJECT_ID, "Storefront"),
];

function openAt(address: string): void {
  window.history.replaceState({}, "", address);
}

function page(): ReactElement {
  return (
    <ActiveIncidentsPage
      pageRoute={RouteMap[PageMap.ACTIVE_INCIDENTS] as Route}
      currentProject={null}
      hasPaymentMethod={true}
      projects={PROJECTS}
    />
  );
}

async function renderPage(): Promise<{
  rerender: (element: ReactElement) => void;
}> {
  let view: ReturnType<typeof render> | undefined;

  await act(async () => {
    view = render(page());
  });

  return { rerender: view!.rerender };
}

// Every answer already given has been taken in.
async function settle(): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, 0);
  });
}

// The table read its rows, as it does on every read: the counts follow.
async function tableRead(): Promise<void> {
  await act(async () => {
    table().onFetchSuccess([], 0);
    await settle();
  });
}

function viewButton(view: ActiveRecordsView): HTMLElement {
  return screen.getByTestId(`active-records-view-${view}`);
}

// An incident of the other project, on a monitor of that project.
function incidentOfTheOtherProject(): Incident {
  const monitor: Monitor = new Monitor();
  monitor._id = MONITOR_ID;
  monitor.name = "Checkout API";
  monitor.projectId = new ObjectID(OTHER_PROJECT_ID);

  const state: IncidentState = new IncidentState();
  state._id = "12604000-0000-4000-8000-0000000000e5";
  state.name = "Investigating";

  const severity: IncidentSeverity = new IncidentSeverity();
  severity._id = "12604000-0000-4000-8000-0000000000f6";
  severity.name = "Critical Incident";

  const incident: Incident = new Incident();
  incident._id = INCIDENT_ID;
  incident.projectId = new ObjectID(OTHER_PROJECT_ID);
  incident.project = project(OTHER_PROJECT_ID, "Storefront");
  incident.incidentNumber = 12;
  incident.incidentNumberWithPrefix = "INC-12";
  incident.title = "Checkout is down";
  incident.currentIncidentState = state;
  incident.incidentSeverity = severity;
  incident.monitors = [monitor];
  incident.declaredAt = new Date(Date.now() - 5 * 60 * 1000);

  return incident;
}

function hrefsIn(element: ReactElement): Array<string> {
  const { container } = render(element);

  return Array.from(container.querySelectorAll("a")).map(
    (anchor: HTMLAnchorElement): string => {
      return anchor.getAttribute("href") || "";
    },
  );
}

const incidentInTheOtherProject: string = `/dashboard/${OTHER_PROJECT_ID}/incidents/${INCIDENT_ID}`;
const monitorInTheOtherProject: string = `/dashboard/${OTHER_PROJECT_ID}/monitors/${MONITOR_ID}`;

beforeEach(() => {
  jest.clearAllMocks();
  // Seven not resolved, three of them not acknowledged: one the reader's.
  countMock.mockImplementation(async (request: unknown): Promise<number> => {
    const query: Record<string, unknown> = (request as CountRequest).query;

    if (query["waitingFor"]) {
      return query["waitingFor"] === "me" ? 1 : 2;
    }

    return query["currentIncidentState"] ? 3 : 7;
  });
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID(OPEN_PROJECT_ID),
  );
  openAt("/dashboard/active-incidents");
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  window.history.replaceState({}, "", "/");
});

describe("the view an address asks for", () => {
  test.each([
    [null, ActiveRecordsView.All],
    [undefined, ActiveRecordsView.All],
    ["", ActiveRecordsView.All],
    ["all", ActiveRecordsView.All],
    ["not-acknowledged", ActiveRecordsView.NotAcknowledged],
    ["NOT-ACKNOWLEDGED", ActiveRecordsView.All],
    ["acknowledged", ActiveRecordsView.All],
    ["resolved", ActiveRecordsView.All],
  ])("%p opens %p", (value: string | null | undefined, view: string) => {
    expect(getActiveRecordsView(value)).toBe(view);
  });

  test("the page's own view needs no query; Not acknowledged is ?view=not-acknowledged", () => {
    expect(
      getActiveRecordsRoute(
        BellKind.Incidents,
        ActiveRecordsView.All,
      ).toString(),
    ).toBe("/dashboard/active-incidents");
    expect(
      getActiveRecordsRoute(
        BellKind.Incidents,
        ActiveRecordsView.NotAcknowledged,
      ).toString(),
    ).toBe("/dashboard/active-incidents?view=not-acknowledged");
    expect(ACTIVE_RECORDS_VIEW_PARAM).toBe("view");
  });

  test("the list and its counts are read from the routes that keep to the unresolved states", () => {
    const api: string = APP_API_URL.toString().replace(/\/$/, "");

    expect(getActiveRecordsListUrl(BellKind.Incidents).toString()).toBe(
      `${api}/incident/active/get-list`,
    );
    expect(getActiveRecordsCountUrl(BellKind.Incidents).toString()).toBe(
      `${api}/incident/active/count`,
    );
  });
});

describe("Active Incidents opens on every incident not resolved yet", () => {
  test("in every project, from the route that keeps to each project's unresolved states", async () => {
    await renderPage();

    expect(table().id).toBe("active-incidents-table");
    // Nothing of its own: the route narrows it to what is not resolved.
    expect(table().query).toEqual({});
    expect(table().fetchRequestOptions.isMultiTenantRequest).toBe(true);
    expect(table().fetchRequestOptions.overrideRequestUrl?.toString()).toBe(
      getActiveRecordsListUrl(BellKind.Incidents).toString(),
    );
  });

  test("hears every project it lists", async () => {
    await renderPage();

    expect(
      table().liveProjectIds.map((id: ObjectID): string => {
        return id.toString();
      }),
    ).toEqual(expect.arrayContaining([OPEN_PROJECT_ID, OTHER_PROJECT_ID]));
  });

  test("says what it holds, and that empty is good news", async () => {
    await renderPage();

    expect(table().cardProps).toEqual({
      title: "Active Incidents",
      description: ALL_DESCRIPTION,
    });
    expect(table().emptyState).toEqual({
      isAllClear: true,
      title: "No active incidents",
      description: "Nice work! Every incident is resolved.",
    });
  });

  test("offers its four views, All picked", async () => {
    await renderPage();

    const views: HTMLElement = screen.getByRole("radiogroup", {
      name: "State",
    });

    expect(
      within(views)
        .getAllByRole("radio")
        .map((radio: HTMLElement): string => {
          return radio.textContent || "";
        }),
    ).toEqual([
      "All",
      "Not acknowledged",
      "Waiting for you",
      "Waiting for others",
    ]);
    expect(viewButton(ActiveRecordsView.All)).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(viewButton(ActiveRecordsView.NotAcknowledged)).toHaveAttribute(
      "aria-checked",
      "false",
    );
  });

  test("an address that names no view it knows opens All", async () => {
    openAt("/dashboard/active-incidents?view=resolved");

    await renderPage();

    expect(table().query).toEqual({});
    expect(viewButton(ActiveRecordsView.All)).toHaveAttribute(
      "aria-checked",
      "true",
    );
  });
});

describe("Not acknowledged", () => {
  test("opened from its address, lists the incidents still in the state new ones start in", async () => {
    openAt("/dashboard/active-incidents?view=not-acknowledged");

    await renderPage();

    expect(table().query).toEqual(NOT_ACKNOWLEDGED_QUERY);
    // Still read from the route that keeps to the unresolved states.
    expect(table().fetchRequestOptions.overrideRequestUrl?.toString()).toBe(
      getActiveRecordsListUrl(BellKind.Incidents).toString(),
    );
    expect(table().cardProps.description).toBe(NOT_ACKNOWLEDGED_DESCRIPTION);
    expect(table().emptyState).toEqual({
      isAllClear: true,
      title: "No incidents to acknowledge",
      description: "Every active incident has someone on it.",
    });
    expect(viewButton(ActiveRecordsView.NotAcknowledged)).toHaveAttribute(
      "aria-checked",
      "true",
    );
  });

  test("picked, the list follows, and the address keeps it beside the table's own", async () => {
    openAt("/dashboard/active-incidents?active-incidents-table-view=abc");

    await renderPage();

    fireEvent.click(viewButton(ActiveRecordsView.NotAcknowledged));

    expect(table().query).toEqual(NOT_ACKNOWLEDGED_QUERY);
    expect(table().cardProps.description).toBe(NOT_ACKNOWLEDGED_DESCRIPTION);

    const params: URLSearchParams = new URLSearchParams(window.location.search);

    expect(params.get("view")).toBe("not-acknowledged");
    expect(params.get("active-incidents-table-view")).toBe("abc");
    expect(window.location.pathname).toBe("/dashboard/active-incidents");

    fireEvent.click(viewButton(ActiveRecordsView.All));

    expect(table().query).toEqual({});
    expect(new URLSearchParams(window.location.search).has("view")).toBe(false);
    expect(
      new URLSearchParams(window.location.search).get(
        "active-incidents-table-view",
      ),
    ).toBe("abc");
  });

  test("the page opened again on it while open - the bell - shows it", async () => {
    const view: { rerender: (element: ReactElement) => void } =
      await renderPage();

    expect(table().query).toEqual({});

    // The router changes the address, and the app draws the page again.
    openAt("/dashboard/active-incidents?view=not-acknowledged");

    await act(async () => {
      view.rerender(page());
    });

    expect(table().query).toEqual(NOT_ACKNOWLEDGED_QUERY);
    expect(viewButton(ActiveRecordsView.NotAcknowledged)).toHaveAttribute(
      "aria-checked",
      "true",
    );
  });
});

describe("each view says how many incidents it holds", () => {
  test("counted with every read of the list, in every project, from the route that keeps to the unresolved states", async () => {
    await renderPage();

    expect(countMock).not.toHaveBeenCalled();

    await tableRead();

    const requests: Array<CountRequest> = countRequests();

    expect(requests).toHaveLength(4);

    for (const request of requests) {
      expect(request.modelType).toBe(Incident);
      expect(request.requestOptions.isMultiTenantRequest).toBe(true);
      expect(request.requestOptions.overrideRequestUrl?.toString()).toBe(
        getActiveRecordsCountUrl(BellKind.Incidents).toString(),
      );
    }

    expect(
      requests.map((request: CountRequest): Record<string, unknown> => {
        return request.query;
      }),
    ).toEqual([
      {},
      NOT_ACKNOWLEDGED_QUERY,
      { waitingFor: "me" },
      { waitingFor: "others" },
    ]);

    expect(viewButton(ActiveRecordsView.All)).toHaveTextContent("All7");
    expect(viewButton(ActiveRecordsView.NotAcknowledged)).toHaveTextContent(
      "Not acknowledged3",
    );
    expect(viewButton(ActiveRecordsView.WaitingForYou)).toHaveTextContent(
      "Waiting for you1",
    );
    expect(viewButton(ActiveRecordsView.WaitingForOthers)).toHaveTextContent(
      "Waiting for others2",
    );

    // Read again with the list: a change, Refresh, another view.
    await tableRead();

    expect(countRequests()).toHaveLength(8);
  });

  test("a view with none says no number", async () => {
    countMock.mockImplementation(async (request: unknown): Promise<number> => {
      return (request as CountRequest).query["currentIncidentState"] ? 0 : 2;
    });

    await renderPage();
    await tableRead();

    expect(viewButton(ActiveRecordsView.All)).toHaveTextContent("All2");
    expect(viewButton(ActiveRecordsView.NotAcknowledged).textContent).toBe(
      "Not acknowledged",
    );
  });

  test("counts that cannot be read leave the views without numbers", async () => {
    await renderPage();
    await tableRead();

    countMock.mockImplementation(async (): Promise<number> => {
      throw new Error("The count could not be read.");
    });

    await tableRead();

    expect(viewButton(ActiveRecordsView.All).textContent).toBe("All");
    expect(viewButton(ActiveRecordsView.NotAcknowledged).textContent).toBe(
      "Not acknowledged",
    );
  });

  test("a read's late answer never replaces a later one's", async () => {
    let answerFirst: (count: number) => void = (): void => {};

    countMock.mockImplementationOnce((): Promise<number> => {
      return new Promise<number>((resolve: (count: number) => void) => {
        answerFirst = resolve;
      });
    });
    countMock.mockImplementationOnce(async (): Promise<number> => {
      return 1;
    });

    await renderPage();
    // The first read waits on its All count; the second answers 7 and 3.
    await tableRead();
    await tableRead();

    expect(viewButton(ActiveRecordsView.All)).toHaveTextContent("All7");

    await act(async () => {
      answerFirst(99);
      await settle();
    });

    expect(viewButton(ActiveRecordsView.All)).toHaveTextContent("All7");
    expect(viewButton(ActiveRecordsView.NotAcknowledged)).toHaveTextContent(
      "Not acknowledged3",
    );
  });
});

describe("each row opens in its own project, not the one open", () => {
  test("the incident's number links to it there, and says when it is private", async () => {
    await renderPage();

    const incident: Incident = incidentOfTheOtherProject();

    expect(hrefsIn(column("Incident Number").getElement!(incident))).toEqual([
      incidentInTheOtherProject,
    ]);
    expect(screen.getByText("INC-12")).toBeInTheDocument();
    expect(screen.queryByText("Private")).toBeNull();

    cleanup();

    incident.isPrivate = true;

    expect(hrefsIn(column("Incident Number").getElement!(incident))).toEqual([
      incidentInTheOtherProject,
    ]);
    expect(screen.getByText("Private")).toBeInTheDocument();
    expect(screen.getByText("Private").closest("span")).toHaveAttribute(
      "title",
      "Private incident — visible only to its owners, Project Admins, and Project Owners",
    );
  });

  test("its title links to it there", async () => {
    await renderPage();

    expect(
      hrefsIn(column("Title").getElement!(incidentOfTheOtherProject())),
    ).toEqual([incidentInTheOtherProject]);
  });

  test("its monitors link to them there", async () => {
    await renderPage();

    expect(
      hrefsIn(
        column("Monitors Affected").getElement!(incidentOfTheOtherProject()),
      ),
    ).toEqual([monitorInTheOtherProject]);
  });

  test("its project links to that project", async () => {
    await renderPage();

    expect(
      hrefsIn(column("Project").getElement!(incidentOfTheOtherProject())),
    ).toEqual([`/dashboard/${OTHER_PROJECT_ID}`]);
  });

  test("View opens it there", async () => {
    await renderPage();

    const route: Route = await table().onViewPage(incidentOfTheOtherProject());

    expect(route.toString()).toBe(incidentInTheOtherProject);
  });

  test("the row reads the fields its links and its lock need", async () => {
    await renderPage();

    expect(table().selectMoreFields).toEqual(
      expect.objectContaining({
        projectId: true,
        incidentNumberWithPrefix: true,
        isPrivate: true,
      }),
    );
    expect(column("Monitors Affected").field).toEqual({
      monitors: { name: true, _id: true, projectId: true },
    });
  });
});

describe("the list's columns", () => {
  test("are the triage facts, the severity folded under the state and the duration under when it was declared", async () => {
    await renderPage();

    expect(
      table().columns.map((each: RecordedColumn): string => {
        return each.title;
      }),
    ).toEqual([
      "Project",
      "Incident Number",
      "Title",
      "State",
      "Severity",
      "Monitors Affected",
      "Declared",
      "Duration",
    ]);
    expect(column("Severity").foldInto).toBe("currentIncidentState");
    expect(column("Severity").hideBelowLargeScreen).toBe(true);
    expect(column("Duration").foldInto).toBe("declaredAt");

    // A phone's card keeps what a list is read for.
    for (const title of [
      "Project",
      "Incident Number",
      "Title",
      "State",
      "Severity",
    ]) {
      expect({
        title: title,
        hidden: Boolean(column(title).hideOnMobile),
      }).toEqual({ title: title, hidden: false });
    }
  });

  test("the duration of one with no declared time is empty, not a guess", async () => {
    await renderPage();

    const incident: Incident = incidentOfTheOtherProject();
    delete incident.declaredAt;

    const { container } = render(column("Duration").getElement!(incident));

    expect(container.textContent).not.toMatch(/\d/);
  });
});

describe("a record's link opens it in its own project", () => {
  test("a route is filled in with the project it is given, or the open one", () => {
    expect(
      RouteUtil.populateRouteParams(RouteMap[PageMap.INCIDENT_VIEW] as Route, {
        modelId: INCIDENT_ID,
        projectId: new ObjectID(OTHER_PROJECT_ID),
      }).toString(),
    ).toBe(incidentInTheOtherProject);

    expect(
      RouteUtil.populateRouteParams(RouteMap[PageMap.INCIDENT_VIEW] as Route, {
        modelId: INCIDENT_ID,
      }).toString(),
    ).toBe(`/dashboard/${OPEN_PROJECT_ID}/incidents/${INCIDENT_ID}`);
  });

  test("a monitor's link, wherever it is drawn: Active Alerts lists every project's too", () => {
    const monitor: Monitor = new Monitor();
    monitor._id = MONITOR_ID;
    monitor.name = "Checkout API";
    monitor.projectId = new ObjectID(OTHER_PROJECT_ID);

    expect(hrefsIn(<MonitorElement monitor={monitor} />)).toEqual([
      monitorInTheOtherProject,
    ]);

    cleanup();

    // A monitor read without its project is the open project's, as before.
    const withoutProject: Monitor = new Monitor();
    withoutProject._id = MONITOR_ID;
    withoutProject.name = "Checkout API";

    expect(hrefsIn(<MonitorElement monitor={withoutProject} />)).toEqual([
      `/dashboard/${OPEN_PROJECT_ID}/monitors/${MONITOR_ID}`,
    ]);
  });

  test("an incident's link, likewise", () => {
    expect(
      hrefsIn(<IncidentElement incident={incidentOfTheOtherProject()} />),
    ).toEqual([incidentInTheOtherProject]);

    cleanup();

    const withoutProject: Incident = new Incident();
    withoutProject._id = INCIDENT_ID;
    withoutProject.title = "Checkout is down";

    expect(hrefsIn(<IncidentElement incident={withoutProject} />)).toEqual([
      `/dashboard/${OPEN_PROJECT_ID}/incidents/${INCIDENT_ID}`,
    ]);
  });
});

/*
 * All Projects, beside a project's own Active Incidents: the way to the
 * list across projects from where someone already looks at what is not
 * resolved - offered to someone in more than one project, by the projects
 * the server last said they belong to.
 */
describe("All Projects, on a project's own Active Incidents", () => {
  const belongTo: (projectIds: Array<string> | null) => void = (
    projectIds: Array<string> | null,
  ): void => {
    getJestSpyOn(PermissionUtil, "getGlobalPermissions").mockReturnValue(
      projectIds
        ? {
            _type: "UserGlobalAccessPermission",
            globalPermissions: [],
            projectIds: projectIds.map((id: string): ObjectID => {
              return new ObjectID(id);
            }),
          }
        : null,
    );
  };

  // The buttons the page hands its table, once it has read its states.
  const buttonsOfThePage: () => Promise<
    Array<CardButtonSchema>
  > = async (): Promise<Array<CardButtonSchema>> => {
    await act(async () => {
      render(
        <ProjectActiveIncidentsPage
          pageRoute={RouteMap[PageMap.INCIDENTS] as Route}
          currentProject={null}
          hasPaymentMethod={true}
        />,
      );
      await settle();
    });

    const calls: Array<Array<unknown>> = mockIncidentsTable.mock.calls;

    expect(calls.length).toBeGreaterThan(0);

    return (
      (calls[calls.length - 1]![0] as { cardButtons?: Array<CardButtonSchema> })
        .cardButtons || []
    );
  };

  test("someone in one project is not offered it: it would show what they see already", async () => {
    belongTo([OPEN_PROJECT_ID]);

    expect(await buttonsOfThePage()).toEqual([]);
  });

  test("nor is it offered before the server has said which projects they are in", () => {
    belongTo(null);

    expect(getAllProjectsCardButtons()).toEqual([]);
  });

  test("someone in two projects is offered it, and it opens every project's active incidents", async () => {
    belongTo([OPEN_PROJECT_ID, OTHER_PROJECT_ID]);

    const navigateSpy: ReturnType<typeof jest.spyOn> = getJestSpyOn(
      Navigation,
      "navigate",
    ).mockImplementation((): void => {
      return undefined;
    });

    const buttons: Array<CardButtonSchema> = await buttonsOfThePage();

    expect(buttons).toHaveLength(1);
    expect(buttons[0]).toEqual(
      expect.objectContaining({
        title: "All Projects",
        tooltip: "Active incidents in every project you belong to",
        icon: IconProp.SquareStack,
        buttonStyle: ButtonStyleType.OUTLINE,
      }),
    );

    buttons[0]!.onClick();

    expect(navigateSpy).toHaveBeenCalledTimes(1);
    // All of them, not only the ones nobody has acknowledged yet.
    expect((navigateSpy.mock.calls[0]![0] as Route).toString()).toBe(
      "/dashboard/active-incidents",
    );
  });

  test("the project's own list is still the project's own", async () => {
    belongTo([OPEN_PROJECT_ID, OTHER_PROJECT_ID]);

    await buttonsOfThePage();

    const calls: Array<Array<unknown>> = mockIncidentsTable.mock.calls;
    const props: { query: Record<string, unknown>; title: string } = calls[
      calls.length - 1
    ]![0] as { query: Record<string, unknown>; title: string };

    expect(props.title).toBe("Active Incidents");
    expect(String(props.query["projectId"])).toBe(OPEN_PROJECT_ID);
  });
});
