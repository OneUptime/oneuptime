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
import React from "react";
import { MemoryRouter } from "react-router-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import path from "path";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * THE HOLIDAY CALENDAR PAGES SAY WHO MAY CHANGE A CALENDAR
 * (Dashboard/src/Components/OnCallPolicy/HolidayCalendar/HolidayCalendarLock).
 *
 * Every team's schedules can follow a holiday calendar, so the server takes
 * a permission over the whole project to change one or a holiday in it, as
 * it does for a global user override. On the real pages, with only the
 * network stubbed: somebody whose on-call role covers only their team's
 * schedules reads the calendars, and finds every button that changes one
 * locked, with the words the server refuses with; somebody whose role covers
 * the whole project changes them as before.
 */

let allPermissionsForTest: Array<string> = [];
let projectRowsForTest: Array<unknown> = [];
let isMasterAdminForTest: boolean = false;

const PROJECT_ID: string = "0d519000-0000-4000-8000-000000000001";

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return allPermissionsForTest;
      },
      getProjectPermissions: (): unknown => {
        return {
          _type: "UserTenantAccessPermission",
          projectId: "0d519000-0000-4000-8000-000000000001",
          permissions: projectRowsForTest,
        };
      },
      getGlobalPermissions: (): { globalPermissions: Array<string> } => {
        return { globalPermissions: [] };
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return isMasterAdminForTest;
      },
      getUserId: (): { toString: () => string } => {
        return {
          toString: (): string => {
            return "0d519000-0000-4000-8000-0000000000a1";
          },
        };
      },
      getProfilePictureRoute: (): string => {
        return "/picture";
      },
    },
  };
});

const getListMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: () => {
        return {};
      },
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
      getItem: (...args: Array<any>) => {
        return getItemMock(...args);
      },
      count: async (): Promise<number> => {
        return 0;
      },
      deleteItem: async (): Promise<void> => {
        return undefined;
      },
      updateById: async (): Promise<void> => {
        return undefined;
      },
      createOrUpdate: async (): Promise<{ data: null }> => {
        return { data: null };
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): { toString: () => string } => {
        return {
          toString: (): string => {
            return "0d519000-0000-4000-8000-000000000001";
          },
        };
      },
      getCurrentProject: (): null => {
        return null;
      },
      getCurrentPlan: (): null => {
        return null;
      },
    },
  };
});

import {
  HOLIDAY_CALENDAR_CHANGE_REFUSAL,
  HolidayCalendarAction,
  getHolidayCalendarLock,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/HolidayCalendar/HolidayCalendarLock";
import HolidayCalendarView from "../../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/HolidayCalendarView";
import HolidayCalendarsPage from "../../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/HolidayCalendars";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import Holiday from "../../../Models/DatabaseModels/Holiday";
import HolidayCalendar from "../../../Models/DatabaseModels/HolidayCalendar";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import HeldPermissionsUtil, {
  HeldPermissions,
} from "../../../Types/HeldPermissions";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionGate, { ModelAction } from "../../../UI/Utils/PermissionGate";
import TableFilterUrlState from "../../../UI/Utils/TableFilterUrlState";

jest.setTimeout(30000);

const CALENDAR_ID: string = "0d519000-0000-4000-8000-0000000000c1";
const TEAM_A_LABEL: string = "0d519000-0000-4000-8000-0000000000a3";

const ACTIONS: ReadonlyArray<HolidayCalendarAction> = [
  ModelAction.Create,
  ModelAction.Update,
  ModelAction.Delete,
];

const pageProps: PageComponentProps = {
  hasPaymentMethod: true,
  currentProject: null,
} as unknown as PageComponentProps;

const row: (
  permission: Permission,
  data?: {
    scope?: PermissionScope;
    labelIds?: Array<string>;
    isBlock?: boolean;
  },
) => UserPermission = (
  permission: Permission,
  data?: {
    scope?: PermissionScope;
    labelIds?: Array<string>;
    isBlock?: boolean;
  },
): UserPermission => {
  return {
    _type: "UserPermission",
    permission: permission,
    labelIds: (data?.labelIds || []).map((id: string): ObjectID => {
      return new ObjectID(id);
    }),
    scope: data?.scope || PermissionScope.All,
    isBlockPermission: Boolean(data?.isBlock),
  };
};

const ON_CALL_MEMBER_ON_TEAM_A_LABEL: UserPermission = row(
  Permission.OnCallMember,
  { scope: PermissionScope.Labels, labelIds: [TEAM_A_LABEL] },
);
const ON_CALL_MEMBER_ON_OWNED: UserPermission = row(Permission.OnCallMember, {
  scope: PermissionScope.Owned,
});
const READS_EVERYTHING: UserPermission = row(Permission.Viewer);

// The reader holds these rows, as the permission snapshot carries them.
function holding(rows: Array<UserPermission>): void {
  projectRowsForTest = rows;
  allPermissionsForTest = Array.from(
    new Set<string>(
      rows
        .filter((candidate: UserPermission): boolean => {
          return !candidate.isBlockPermission;
        })
        .map((candidate: UserPermission): string => {
          return candidate.permission;
        }),
    ),
  );
}

// What locks each change of a calendar, and of a holiday in it, for a reader holding `rows`.
function locksFor(rows: Array<UserPermission>): Array<string | undefined> {
  const held: HeldPermissions = HeldPermissionsUtil.fromRows({ rows });

  return [new HolidayCalendar(), new Holiday()].flatMap(
    (model: HolidayCalendar | Holiday): Array<string | undefined> => {
      return ACTIONS.map((action: HolidayCalendarAction) => {
        return getHolidayCalendarLock(model, action, { held });
      });
    },
  );
}

const ALL_LOCKED: Array<string> = new Array<string>(6).fill(
  HOLIDAY_CALENDAR_CHANGE_REFUSAL,
);
const NONE_LOCKED: Array<undefined> = new Array<undefined>(6).fill(undefined);

function list(data: Array<unknown>): JSONObject {
  return { data, count: data.length, skip: 0, limit: 50 } as JSONObject;
}

let calendarHost: string | undefined = undefined;

function denmark(): HolidayCalendar {
  const calendar: HolidayCalendar = new HolidayCalendar();
  calendar._id = CALENDAR_ID;
  calendar.name = "Denmark";

  if (calendarHost) {
    calendar.calendarHost = calendarHost;
    calendar.lastReadAt = new Date("2026-12-03T09:00:00.000Z");
  }

  return calendar;
}

function christmas(): Holiday {
  const holiday: Holiday = new Holiday();
  holiday._id = "0d519000-0000-4000-8000-0000000000d1";
  holiday.name = "Christmas Day";
  holiday.startsOn = "2026-12-25";
  holiday.endsOn = "2026-12-25";
  return holiday;
}

beforeEach(() => {
  holding([row(Permission.ProjectAdmin)]);
  isMasterAdminForTest = false;
  calendarHost = undefined;
  PermissionGate.clearPermissionPropsCache();
  TableFilterUrlState.resetClaimedKeys();
  window.localStorage.clear();

  getItemMock.mockImplementation(async (): Promise<HolidayCalendar> => {
    return denmark();
  });
  getListMock.mockImplementation(async (params: any): Promise<any> => {
    if (params.modelType === HolidayCalendar) {
      return list([denmark()]);
    }

    return list(
      params.query?.isFromCalendarLink === false ? [christmas()] : [],
    );
  });
});

afterEach(() => {
  cleanup();
  getListMock.mockReset();
  getItemMock.mockReset();
  jest.restoreAllMocks();
});

async function renderPage(page: "list" | "calendar"): Promise<void> {
  const address: string =
    page === "list"
      ? `/dashboard/${PROJECT_ID}/on-call-duty/holiday-calendars`
      : `/dashboard/${PROJECT_ID}/on-call-duty/holiday-calendars/${CALENDAR_ID}`;

  window.history.replaceState(window.history.state, "", address);
  Navigation.setLocation({
    pathname: address,
    search: "",
    hash: "",
    state: null,
    key: "test",
  } as never);

  render(
    <MemoryRouter>
      {page === "list" ? (
        <HolidayCalendarsPage {...pageProps} />
      ) : (
        <HolidayCalendarView {...pageProps} />
      )}
    </MemoryRouter>,
  );

  // The rows are drawn: the calendar's own, or its holiday's.
  await screen.findByText(page === "list" ? "Denmark" : "Christmas Day");
}

// A card's button by its words, once it is drawn.
async function cardButton(title: string): Promise<HTMLElement> {
  return await waitFor((): HTMLElement => {
    const found: HTMLElement | undefined = screen
      .getAllByTestId("card-button")
      .find((candidate: HTMLElement): boolean => {
        return (candidate.textContent || "").trim() === title;
      });

    if (!found) {
      throw new Error(`No ${title} button yet`);
    }

    return found;
  });
}

// The button is there, opens nothing, and says why when it is pressed.
async function expectLocked(title: string): Promise<void> {
  const button: HTMLElement = await cardButton(title);

  expect(button).toHaveAttribute("aria-disabled", "true");

  fireEvent.click(button);
  await act(async (): Promise<void> => {});
  expect(screen.queryByTestId("modal")).toBeNull();

  fireEvent.click(button.closest("span[tabindex]") as HTMLElement);
  await waitFor(() => {
    expect(document.body).toHaveTextContent(HOLIDAY_CALENDAR_CHANGE_REFUSAL);
  });
}

// What the row's ⋯ menu offers, each with why it is locked, or null.
async function rowMenu(name: string): Promise<Record<string, string | null>> {
  const tableRow: HTMLElement = (await screen.findByText(name)).closest("tr")!;

  fireEvent.click(within(tableRow).getByTestId("row-actions-more-button"));

  const items: Record<string, string | null> = {};

  for (const item of within(screen.getByRole("menu")).getAllByRole(
    "menuitem",
  )) {
    const describedBy: string | null = item.getAttribute("aria-describedby");

    items[item.getAttribute("aria-label") || item.textContent || ""] =
      item.getAttribute("aria-disabled") === "true" && describedBy
        ? document.getElementById(describedBy)?.textContent || ""
        : null;
  }

  return items;
}

describe("why changing a holiday calendar is locked", () => {
  test("a role limited to labels, or to what its holder owns, changes no calendar and no holiday", () => {
    expect(locksFor([ON_CALL_MEMBER_ON_TEAM_A_LABEL])).toEqual(ALL_LOCKED);
    expect(locksFor([ON_CALL_MEMBER_ON_OWNED, READS_EVERYTHING])).toEqual(
      ALL_LOCKED,
    );
  });

  test("a role over the whole project changes them, also beside a narrower one", () => {
    for (const permission of [
      Permission.OnCallMember,
      Permission.OnCallAdmin,
      Permission.ProjectMember,
      Permission.ProjectAdmin,
    ]) {
      expect({ permission, locks: locksFor([row(permission)]) }).toEqual({
        permission,
        locks: NONE_LOCKED,
      });
    }

    expect(
      locksFor([ON_CALL_MEMBER_ON_OWNED, row(Permission.OnCallMember)]),
    ).toEqual(NONE_LOCKED);
  });

  test("a block with labels locks what it takes away: a calendar reaches the blocked schedules too", () => {
    const held: HeldPermissions = HeldPermissionsUtil.fromRows({
      rows: [
        row(Permission.OnCallMember),
        row(Permission.EditProjectOnCallDutyPolicySchedule, {
          isBlock: true,
          labelIds: [TEAM_A_LABEL],
        }),
      ],
    });

    expect(
      ACTIONS.map((action: HolidayCalendarAction) => {
        return getHolidayCalendarLock(new Holiday(), action, { held });
      }),
    ).toEqual([undefined, HOLIDAY_CALENDAR_CHANGE_REFUSAL, undefined]);
  });

  test("a reader who may not change schedules at all is left to the page's own lock, which names the permission", () => {
    expect(locksFor([READS_EVERYTHING])).toEqual(NONE_LOCKED);
    expect(
      PermissionGate.check(new Holiday(), ModelAction.Create, {
        held: HeldPermissionsUtil.fromRows({ rows: [READS_EVERYTHING] }),
      }).isAllowed,
    ).toBe(false);
  });

  test("a master admin is never locked", () => {
    isMasterAdminForTest = true;

    expect(locksFor([ON_CALL_MEMBER_ON_OWNED])).toEqual(NONE_LOCKED);
  });

  test("the server refuses with the same words", () => {
    const server: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../..",
        "rust/crates/ou-domain-incidents/src/hooks/oncall/holiday_calendar_access.rs",
      ),
      "utf8",
    );

    expect(server).toContain(`"${HOLIDAY_CALENDAR_CHANGE_REFUSAL}"`);
  });
});

describe("the Holiday Calendars page", () => {
  test("for a role that covers only its holder's schedules, Create and Delete are locked and say why", async () => {
    holding([ON_CALL_MEMBER_ON_OWNED, READS_EVERYTHING]);

    await renderPage("list");

    await expectLocked("Create Holiday Calendar");
    expect((await rowMenu("Denmark"))["Delete"]).toBe(
      HOLIDAY_CALENDAR_CHANGE_REFUSAL,
    );
  });

  test("for a role over the whole project, both are open", async () => {
    holding([row(Permission.OnCallMember)]);

    await renderPage("list");

    expect(await cardButton("Create Holiday Calendar")).not.toHaveAttribute(
      "aria-disabled",
      "true",
    );
    expect((await rowMenu("Denmark"))["Delete"]).toBeNull();
  });
});

describe("a holiday calendar's page", () => {
  test("for a role that covers only its holder's schedules, every change is locked and says why", async () => {
    holding([ON_CALL_MEMBER_ON_OWNED, READS_EVERYTHING]);

    await renderPage("calendar");

    await expectLocked("Edit Holiday Calendar");
    await expectLocked("Add Holiday");
    await expectLocked("Add link");

    const menu: Record<string, string | null> = await rowMenu("Christmas Day");

    expect(menu["Delete"]).toBe(HOLIDAY_CALENDAR_CHANGE_REFUSAL);
  });

  test("for the same role, a holiday's Edit is locked too", async () => {
    holding([ON_CALL_MEMBER_ON_OWNED, READS_EVERYTHING]);

    await renderPage("calendar");

    const tableRow: HTMLElement = (
      await screen.findByText("Christmas Day")
    ).closest("tr")!;
    const edit: HTMLElement = within(tableRow).getByRole("button", {
      name: /^Edit/,
    });

    expect(edit).toHaveAttribute("aria-disabled", "true");
    fireEvent.click(edit);
    await act(async (): Promise<void> => {});
    expect(screen.queryByTestId("modal")).toBeNull();
  });

  test("for the same role, the calendar link is neither read now, changed nor removed", async () => {
    holding([ON_CALL_MEMBER_ON_OWNED, READS_EVERYTHING]);
    calendarHost = "calendar.example.com";

    await renderPage("calendar");

    await expectLocked("Read now");
    await expectLocked("Change link");
    await expectLocked("Remove link");
  });

  test("for a role over the whole project, every change is open", async () => {
    holding([row(Permission.OnCallMember)]);
    calendarHost = "calendar.example.com";

    await renderPage("calendar");

    for (const title of [
      "Edit Holiday Calendar",
      "Add Holiday",
      "Read now",
      "Change link",
      "Remove link",
    ]) {
      expect(await cardButton(title)).not.toHaveAttribute(
        "aria-disabled",
        "true",
      );
    }

    expect((await rowMenu("Christmas Day"))["Delete"]).toBeNull();
  });
});
