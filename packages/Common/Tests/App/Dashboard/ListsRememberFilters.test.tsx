import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React, { FunctionComponent, ReactElement, ReactNode } from "react";
import { MemoryRouter } from "react-router-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import Label from "../../../Models/DatabaseModels/Label";
import Team from "../../../Models/DatabaseModels/Team";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
import User from "../../../Models/DatabaseModels/User";
import Route from "../../../Types/API/Route";
import OwnedBy from "../../../Types/BaseDatabase/OwnedBy";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import LocalStorage from "../../../UI/Utils/LocalStorage";
import ProjectUtil from "../../../UI/Utils/Project";
import { WHOLE_LIST_QUERY } from "../../../UI/Utils/RememberedFilters";
import TableFilterUrlState from "../../../UI/Utils/TableFilterUrlState";
import { escapeRegExp } from "../../../Utils/RegExpEscape";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * THE LISTS A RESPONDER COMES BACK TO OPEN AS THEY LEFT THEM (#16266).
 *
 * Two whole pages - On-Call Schedules, whose chips are its own, and Active
 * Incidents, whose table is shared - with their real chips, and the table as
 * the fetch boundary: a recorder of what the list asks the server for. A
 * visit is a page opened by its address, as the browser opens it, and left
 * again; what the browser keeps between two visits is the localStorage.
 */

interface CapturedTableProps {
  query: Record<string, unknown>;
  topContent: ReactElement;
  emptyState: { isFiltered?: boolean; onClearFilters?: () => void };
}

let capturedTables: Array<CapturedTableProps> = [];

const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: CapturedTableProps): ReactElement => {
      capturedTables.push(props);
      return <div data-testid="the-list">{props.topContent}</div>;
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
      },
      count: (): Promise<number> => {
        return Promise.resolve(0);
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Billing/PlanLeftoverPage",
  () => {
    return {
      __esModule: true,
      default: (props: { children: ReactNode }): ReactElement => {
        return <>{props.children}</>;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/EventView/useUnresolvedStateIds",
  () => {
    return {
      __esModule: true,
      default: () => {
        return { unresolvedStateIds: [], error: "" };
      },
    };
  },
);

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, opts?: { defaultValue?: string }): string => {
          return opts?.defaultValue ?? key;
        },
      };
    },
  };
});

import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import ActiveIncidentsPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Unresolved";
import SchedulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutySchedules";

const ACME: string = "7d3c1a2b-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
const GLOBEX: string = "8e4d2b3c-5f60-4b7c-9d8e-af102b3c4d5e";
const MORGAN: string = "0d4c9b2e-6a3f-4e1d-9b7a-2c5e8f1a3b60";
const SAM: string = "1e5dac3f-7b40-4f2e-8c8b-3d6f9a2b4c71";
const SEARCH: string = "2f6ebd40-8c51-4a3f-9d9c-4e7a0b3c5d82";
const PAYMENTS: string = "3a7fce51-9d62-4b40-8eaa-5f8b1c4d6e93";
const PRODUCTION: string = "4b80df62-ae73-4c51-9fbb-60c9a2d5e7a4";
const CRITICAL: string = "5c91e073-bf84-4d62-a0cc-71dab3e6f8b5";
const MINOR: string = "6da2f184-c095-4e73-b1dd-82ebc4f709c6";

interface ListPage {
  name: string;
  path: string;
  tableKey: string;
  Page: FunctionComponent<PageComponentProps>;
}

const SCHEDULES: ListPage = {
  name: "On-Call Schedules",
  path: "on-call-duty/schedules",
  tableKey: "on-call-schedules-table",
  Page: SchedulesPage,
};

const ACTIVE_INCIDENTS: ListPage = {
  name: "Active Incidents",
  path: "incidents/unresolved",
  tableKey: "incidents-table",
  Page: ActiveIncidentsPage,
};

// What the project has. A test takes some of it away, or lets a read fail.
let records: Array<Team | TeamMember | Label | IncidentSeverity> = [];
let failingReads: Set<string> = new Set<string>();

const named: <TModel extends Team | Label | IncidentSeverity>(
  record: TModel,
  id: string,
  name: string,
) => TModel = <TModel extends Team | Label | IncidentSeverity>(
  record: TModel,
  id: string,
  name: string,
): TModel => {
  record._id = id;
  record.name = name;
  return record;
};

const memberNamed: (id: string, name: string) => TeamMember = (
  id: string,
  name: string,
): TeamMember => {
  const user: User = new User();
  user._id = id;
  user.name = new Name(name);
  const member: TeamMember = new TeamMember();
  member._id = ObjectID.generate().toString();
  member.user = user;
  return member;
};

const removeFromProject: (id: string) => void = (id: string): void => {
  records = records.filter(
    (record: Team | TeamMember | Label | IncidentSeverity): boolean => {
      return record._id !== id;
    },
  );
};

// Opens the page in a browser tab, as its menu entry or a link does.
const open: (
  page: ListPage,
  options?: { projectId?: string; query?: string },
) => Promise<void> = async (
  page: ListPage,
  options: { projectId?: string; query?: string } = {},
): Promise<void> => {
  const projectId: string = options.projectId || ACME;
  const path: string = `/dashboard/${projectId}/${page.path}`;

  cleanup();
  capturedTables = [];
  window.history.replaceState(
    null,
    "",
    `${path}${options.query ? `?${options.query}` : ""}`,
  );
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(projectId));

  render(
    <MemoryRouter>
      <page.Page
        pageRoute={new Route(path)}
        currentProject={null}
        hasPaymentMethod={false}
      />
    </MemoryRouter>,
  );
  await screen.findByTestId("the-list");
  await act(async () => {});
};

const chip: (label: string) => HTMLElement = (label: string): HTMLElement => {
  return screen.getByRole("button", {
    name: new RegExp(`^${escapeRegExp(label)}(?:$| ·)`),
  });
};

const pick: (label: string, option: string) => Promise<void> = async (
  label: string,
  option: string,
): Promise<void> => {
  const button: HTMLElement = chip(label);

  if (button.getAttribute("aria-expanded") !== "true") {
    fireEvent.click(button);
  }

  const dialog: HTMLElement = button
    .closest('[data-testid="filter-chip"]')!
    .parentElement!.querySelector('[role="dialog"]') as HTMLElement;
  const found: HTMLElement = await within(dialog).findByText(option, {
    exact: true,
  });

  await act(async () => {
    fireEvent.click(found.closest('[role="option"]')!);
  });
};

const clearAll: () => Promise<void> = async (): Promise<void> => {
  await act(async () => {
    fireEvent.click(screen.getByTestId("facet-filter-bar-clear-all"));
  });
};

// The teams a request of the list asks for the records of.
const teamsAskedFor: (
  table: CapturedTableProps | undefined,
) => Array<string> = (table: CapturedTableProps | undefined): Array<string> => {
  const owners: unknown = table?.query["owners"];

  return owners instanceof OwnedBy
    ? (owners.toJSON()["teamIds"] as Array<string>)
    : [];
};

const firstRequest: () => CapturedTableProps | undefined = ():
  | CapturedTableProps
  | undefined => {
  return capturedTables[0];
};

const latestRequest: () => CapturedTableProps | undefined = ():
  | CapturedTableProps
  | undefined => {
  return capturedTables[capturedTables.length - 1];
};

// What the list's own address says, as a link to it with these teams would.
const linkTo: (page: ListPage, teamIds: Array<string>) => string = (
  page: ListPage,
  teamIds: Array<string>,
): string => {
  return new URLSearchParams({
    [TableFilterUrlState.getParamName(page.tableKey, "facets")]: JSON.stringify(
      {
        selectedOwnerKeys: teamIds.map((id: string): string => {
          return `team:${id}`;
        }),
      },
    ),
  }).toString();
};

const signIn: (userId: string) => void = (userId: string): void => {
  LocalStorage.setItem("user_id", userId);
};

beforeEach(() => {
  localStorage.clear();
  signIn(MORGAN);
  failingReads = new Set<string>();
  records = [
    named(new Team(), SEARCH, "Search"),
    named(new Team(), PAYMENTS, "Payments"),
    memberNamed(MORGAN, "Morgan Reyes"),
    named(new Label(), PRODUCTION, "production"),
    named(new IncidentSeverity(), CRITICAL, "Critical"),
    named(new IncidentSeverity(), MINOR, "Minor"),
  ];

  getListMock.mockReset();
  getListMock.mockImplementation((...args: Array<unknown>) => {
    const request: {
      modelType: { new (): unknown; name: string };
      query: Record<string, unknown>;
    } = args[0] as {
      modelType: { new (): unknown; name: string };
      query: Record<string, unknown>;
    };

    if (failingReads.has(request.modelType.name)) {
      return Promise.reject(new Error("No connection"));
    }

    const ids: unknown = request.query["_id"];
    const wanted: string | null = ids ? JSON.stringify(ids) : null;
    const data: Array<unknown> = records.filter(
      (record: Team | TeamMember | Label | IncidentSeverity): boolean => {
        return (
          record instanceof request.modelType &&
          (wanted === null || wanted.includes(record._id!.toString()))
        );
      },
    );

    return Promise.resolve({
      data: data,
      count: data.length,
      skip: 0,
      limit: 50,
    });
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  localStorage.clear();
  window.history.replaceState(null, "", "/");
});

describe.each([SCHEDULES, ACTIVE_INCIDENTS])(
  "$name opens as it was left",
  (page: ListPage) => {
    test("the first request of the next visit is filtered, and the chip says so", async () => {
      await open(page);
      await pick("Owner", "Search");

      await open(page);

      expect(teamsAskedFor(firstRequest())).toEqual([SEARCH]);
      expect(
        await screen.findByRole("button", { name: /^Owner · Search/ }),
      ).toBeVisible();
      expect(screen.getByTestId("facet-filter-bar-clear-all")).toBeVisible();
      // With nothing to show, the list says that the filters hide what there is.
      expect(latestRequest()!.emptyState.isFiltered).toBe(true);
    });

    test("Clear all shows the whole list, now and the next time", async () => {
      await open(page);
      await pick("Owner", "Search");
      await open(page);
      await clearAll();

      expect(teamsAskedFor(latestRequest())).toEqual([]);

      await open(page);

      expect(teamsAskedFor(firstRequest())).toEqual([]);
      expect(latestRequest()!.emptyState.isFiltered).toBe(false);
      expect(screen.queryByTestId("facet-filter-bar-clear-all")).toBeNull();
    });

    test("a link shows what it says, and leaves what was set alone", async () => {
      await open(page);
      await pick("Owner", "Search");

      await open(page, { query: linkTo(page, [PAYMENTS]) });
      expect(teamsAskedFor(firstRequest())).toEqual([PAYMENTS]);

      await open(page);
      expect(teamsAskedFor(firstRequest())).toEqual([SEARCH]);
    });

    test("a link to the whole list shows the whole list", async () => {
      await open(page);
      await pick("Owner", "Search");

      await open(page, {
        query: new URLSearchParams(WHOLE_LIST_QUERY).toString(),
      });

      expect(teamsAskedFor(firstRequest())).toEqual([]);
    });

    test("another project, and another person, have their own", async () => {
      await open(page);
      await pick("Owner", "Search");

      await open(page, { projectId: GLOBEX });
      expect(teamsAskedFor(firstRequest())).toEqual([]);

      signIn(SAM);
      await open(page);
      expect(teamsAskedFor(firstRequest())).toEqual([]);

      signIn(MORGAN);
      await open(page);
      expect(teamsAskedFor(firstRequest())).toEqual([SEARCH]);
    });

    test("a team deleted since goes from the filter, which then hides nothing", async () => {
      await open(page);
      await pick("Owner", "Search");
      await pick("Owner", "Payments");
      removeFromProject(SEARCH);

      await open(page);
      await waitFor(() => {
        expect(teamsAskedFor(latestRequest())).toEqual([PAYMENTS]);
      });

      removeFromProject(PAYMENTS);
      await open(page);
      await waitFor(() => {
        expect(latestRequest()!.query["owners"]).toBeUndefined();
      });
      expect(latestRequest()!.emptyState.isFiltered).toBe(false);

      // Forgotten with it: the next visit does not look for either again.
      await open(page);
      expect(teamsAskedFor(firstRequest())).toEqual([]);
    });

    test("a label deleted since goes from the filter too", async () => {
      await open(page);
      await pick("Labels", "production");
      removeFromProject(PRODUCTION);

      await open(page);
      expect(firstRequest()!.query["labels"]).toBeDefined();
      await waitFor(() => {
        expect(latestRequest()!.query["labels"]).toBeUndefined();
      });
    });

    test("a read that fails calls nothing gone", async () => {
      await open(page);
      await pick("Owner", "Search");
      await pick("Labels", "production");
      failingReads = new Set<string>([Team.name, Label.name]);

      await open(page);
      await act(async () => {});

      expect(teamsAskedFor(latestRequest())).toEqual([SEARCH]);
      expect(latestRequest()!.query["labels"]).toBeDefined();
    });

    test("a link's team that is gone stays, for its reader to see and take out", async () => {
      removeFromProject(SEARCH);
      await open(page, { query: linkTo(page, [SEARCH]) });

      expect(
        await screen.findByRole("button", { name: /^Owner · Deleted team/ }),
      ).toBeVisible();
      expect(teamsAskedFor(latestRequest())).toEqual([SEARCH]);
    });
  },
);

describe("Active Incidents, whose chips name the project's own settings", () => {
  test("a severity deleted since goes from the filter, and the others stay", async () => {
    await open(ACTIVE_INCIDENTS);
    await pick("Severity", "Critical");
    await pick("Severity", "Minor");
    removeFromProject(CRITICAL);

    await open(ACTIVE_INCIDENTS);
    expect(JSON.stringify(firstRequest()!.query)).toContain(CRITICAL);

    await waitFor(() => {
      expect(JSON.stringify(latestRequest()!.query)).not.toContain(CRITICAL);
    });
    expect(JSON.stringify(latestRequest()!.query)).toContain(MINOR);
    expect(
      await screen.findByRole("button", { name: /^Severity · Minor/ }),
    ).toBeVisible();
  });

  test("a link's severity that is gone is called so, never by its id", async () => {
    removeFromProject(CRITICAL);

    await open(ACTIVE_INCIDENTS, {
      query: new URLSearchParams({
        [TableFilterUrlState.getParamName("incidents-table", "facets")]:
          JSON.stringify({
            facetSelections: { incidentSeverity: [CRITICAL] },
          }),
      }).toString(),
    });

    expect(
      await screen.findByRole("button", {
        name: /^Severity · No longer available/,
      }),
    ).toBeVisible();
    expect(JSON.stringify(latestRequest()!.query)).toContain(CRITICAL);
  });
});
