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
  within,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A SCHEDULE'S OVERRIDES PAGE (issues #11675 and #16273), on the real page
 * with only the network stubbed:
 *
 *   - it lists what changes who is on call for this schedule: its own
 *     overrides, the global ones and those of each policy that uses it. Each
 *     row says what it applies to and which other schedules it changes, and
 *     the filter pills are named after the same;
 *   - Add Override is for this schedule as it opens, and saves an override
 *     on it; one for every policy, or for one of them, is picked under
 *     "Applies to", and what the rows hold stays;
 *   - somebody whose permission covers only some policies and schedules is
 *     offered those, as the server answers, and told why where there is none;
 *   - a "Get cover" link opens Add on the window in its address;
 *   - Delete says whose override it is, and what else it changes.
 */

const PROJECT: string = "11675100-0000-4000-8000-000000000001";
const SCHEDULE: string = "11675100-0000-4000-8000-000000000002";
const POLICY: string = "11675100-0000-4000-8000-000000000003";
const TEAM_LABEL: string = "11675100-0000-4000-8000-0000000000e1";
const ALICE: string = "11675100-0000-4000-8000-0000000000aa";
const BOB: string = "11675100-0000-4000-8000-0000000000bb";
const CARLA: string = "11675100-0000-4000-8000-0000000000cc";

const NAMES: Record<string, string> = {
  [ALICE]: "Alice Adams",
  [BOB]: "Bob Brown",
  [CARLA]: "Carla Cruz",
};

let allPermissionsForTest: Array<string> = [];
let projectRowsForTest: Array<unknown> = [];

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
          projectId: "11675100-0000-4000-8000-000000000001",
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
        return false;
      },
      isLoggedIn: (): boolean => {
        return true;
      },
      // Alice is signed in.
      getUserId: (): { toString: () => string } => {
        return {
          toString: (): string => {
            return "11675100-0000-4000-8000-0000000000aa";
          },
        };
      },
      getProfilePictureRoute: (): string => {
        return "/picture";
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
            return "11675100-0000-4000-8000-000000000001";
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

const getListMock: MockFunction = getJestMockFunction();
const createOrUpdateMock: MockFunction = getJestMockFunction();
const deleteItemMock: MockFunction = getJestMockFunction();
const postMock: MockFunction = getJestMockFunction();

/*
 * The arrow wrappers are load bearing: jest.mock is hoisted above the
 * consts, so they are dereferenced at call time.
 */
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
      getItem: async (params: any): Promise<unknown> => {
        const item: any = new params.modelType();
        item._id = params.id.toString();
        item.timezone = "UTC";
        return item;
      },
      createOrUpdate: (...args: Array<any>) => {
        return createOrUpdateMock(...args);
      },
      deleteItem: (...args: Array<any>) => {
        return deleteItemMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<any>) => {
        return postMock(...args);
      },
      getFriendlyMessage: (error: unknown): string => {
        return error instanceof Error ? error.message : String(error);
      },
      getFriendlyErrorMessage: (error: Error): string => {
        return error.message;
      },
    },
  };
});

import ScheduleOverridesTable from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/UserOverrides/ScheduleOverridesTable";
import { SCHEDULE_OVERRIDE_ADD_REFUSAL } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/UserOverrides/GlobalUserOverrideLock";
import ScheduleSideMenu from "../../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutySchedule/SideMenu";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRuleSchedule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleSchedule";
import OnCallDutyPolicyScheduleLayerUser from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import OnCallDutyPolicyUserOverride from "../../../Models/DatabaseModels/OnCallDutyPolicyUserOverride";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
import User from "../../../Models/DatabaseModels/User";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Includes from "../../../Types/BaseDatabase/Includes";
import IsNull from "../../../Types/BaseDatabase/IsNull";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import OneUptimeDate from "../../../Types/Date";
import Email from "../../../Types/Email";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";
import Timezone from "../../../Types/Timezone";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionGate from "../../../UI/Utils/PermissionGate";

jest.setTimeout(30000);

// The page is read at noon on 13 November 2026, UTC.
const NOW: Date = OneUptimeDate.fromString("2026-11-13T12:00:00.000Z");

const at: (iso: string) => Date = (iso: string): Date => {
  return OneUptimeDate.fromString(iso);
};

interface SavedOverride {
  id: string;
  away: string;
  cover: string | null;
  // One of the two, or neither: a global override.
  schedule?: string | undefined;
  policy?: string | undefined;
  startsAt: Date;
  endsAt: Date;
}

const OWN: SavedOverride = {
  id: "11675100-0000-4000-8000-000000000101",
  away: ALICE,
  cover: BOB,
  schedule: SCHEDULE,
  startsAt: at("2026-11-16T09:00:00.000Z"),
  endsAt: at("2026-11-17T09:00:00.000Z"),
};

const GLOBAL: SavedOverride = {
  id: "11675100-0000-4000-8000-000000000102",
  away: BOB,
  cover: CARLA,
  startsAt: at("2026-11-18T09:00:00.000Z"),
  endsAt: at("2026-11-19T09:00:00.000Z"),
};

const OF_POLICY: SavedOverride = {
  id: "11675100-0000-4000-8000-000000000103",
  // Carla is not in this schedule's layers.
  away: CARLA,
  cover: ALICE,
  policy: POLICY,
  startsAt: at("2026-11-20T09:00:00.000Z"),
  endsAt: at("2026-11-21T09:00:00.000Z"),
};

let saved: Array<SavedOverride> = [];
let overrideQueries: Array<Record<string, unknown>> = [];

function user(id: string): User {
  const person: User = new User();
  person._id = id;
  person.name = new Name(NAMES[id]!);
  person.email = new Email(`${id}@example.com`);
  return person;
}

function policyModel(): OnCallDutyPolicy {
  const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
  policy._id = POLICY;
  policy.name = "Primary API";
  return policy;
}

function toModel(override: SavedOverride): OnCallDutyPolicyUserOverride {
  const model: OnCallDutyPolicyUserOverride =
    new OnCallDutyPolicyUserOverride();
  model._id = override.id;
  model.overrideUserId = new ObjectID(override.away);
  model.overrideUser = user(override.away);

  if (override.cover) {
    model.routeAlertsToUserId = new ObjectID(override.cover);
    model.routeAlertsToUser = user(override.cover);
  }

  if (override.schedule) {
    model.onCallDutyPolicyScheduleId = new ObjectID(override.schedule);
  }

  if (override.policy) {
    model.onCallDutyPolicyId = new ObjectID(override.policy);
    model.onCallDutyPolicy = policyModel();
  }

  model.startsAt = override.startsAt;
  model.endsAt = override.endsAt;
  return model;
}

// Whether a column of a saved override answers what a query says of it.
function answers(value: string | undefined, asked: unknown): boolean {
  if (asked === undefined) {
    return true;
  }

  if (asked instanceof IsNull) {
    return !value;
  }

  if (asked instanceof Includes) {
    return (asked.values as Array<unknown>).map(String).includes(value || "");
  }

  return String(asked) === value;
}

function list(data: Array<unknown>): unknown {
  return { data: data, count: data.length, skip: 0, limit: 50 };
}

const grant: (
  permission: Permission,
  labelIds?: Array<string>,
) => UserPermission = (
  permission: Permission,
  labelIds: Array<string> = [],
): UserPermission => {
  return {
    _type: "UserPermission",
    permission: permission,
    labelIds: labelIds.map((id: string): ObjectID => {
      return new ObjectID(id);
    }),
    scope: labelIds.length > 0 ? PermissionScope.Labels : PermissionScope.All,
    isBlockPermission: false,
  };
};

function holding(rows: Array<UserPermission>): void {
  projectRowsForTest = rows;
  allPermissionsForTest = rows.map((row: UserPermission): string => {
    return row.permission;
  });
  PermissionGate.clearPermissionPropsCache();
}

// Somebody who may add overrides on what carries their team's label only.
const LIMITED: Array<UserPermission> = [
  grant(Permission.OnCallViewer),
  grant(Permission.CreateOnCallDutyPolicyUserOverride, [TEAM_LABEL]),
];

// What the server answers them: where they may add one.
function serverAllows(data: {
  global?: boolean;
  policies?: Array<string>;
  schedules?: Array<string>;
}): void {
  postMock.mockResolvedValue(
    new HTTPResponse(
      200,
      {
        global: data.global || false,
        onCallDutyPolicyIds: data.policies || [],
        onCallDutyPolicyScheduleIds: data.schedules || [],
      },
      {},
    ),
  );
}

beforeEach(() => {
  holding([grant(Permission.ProjectAdmin)]);
  saved = [OWN, GLOBAL, OF_POLICY];
  overrideQueries = [];
  window.localStorage.clear();
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
  OneUptimeDate.setUserTimezone(Timezone.UTC);

  getListMock.mockImplementation(async (params: any): Promise<unknown> => {
    const query: Record<string, unknown> = params.query || {};

    if (params.modelType === OnCallDutyPolicyEscalationRuleSchedule) {
      const join: OnCallDutyPolicyEscalationRuleSchedule =
        new OnCallDutyPolicyEscalationRuleSchedule();
      join.onCallDutyPolicyId = new ObjectID(POLICY);
      join.onCallDutyPolicy = policyModel();
      return list([join]);
    }

    if (params.modelType === OnCallDutyPolicyScheduleLayerUser) {
      return list(
        [ALICE, BOB].map((id: string): OnCallDutyPolicyScheduleLayerUser => {
          const layerUser: OnCallDutyPolicyScheduleLayerUser =
            new OnCallDutyPolicyScheduleLayerUser();
          layerUser.userId = new ObjectID(id);
          return layerUser;
        }),
      );
    }

    if (params.modelType === OnCallDutyPolicyUserOverride) {
      // The table's own reads; the others ask whether two of one person overlap.
      if (!query["overrideUserId"]) {
        overrideQueries.push(query);
      }

      return list(
        saved
          .filter((override: SavedOverride): boolean => {
            return (
              answers(override.schedule, query["onCallDutyPolicyScheduleId"]) &&
              answers(override.policy, query["onCallDutyPolicyId"]) &&
              answers(override.away, query["overrideUserId"])
            );
          })
          .map(toModel),
      );
    }

    // The people pickers.
    if (params.modelType === TeamMember) {
      return list(
        [ALICE, BOB, CARLA]
          .filter((id: string): boolean => {
            return answers(id, query["userId"]);
          })
          .map((id: string): TeamMember => {
            const member: TeamMember = new TeamMember();
            member.user = user(id);
            return member;
          }),
      );
    }

    return list([]);
  });

  createOrUpdateMock.mockImplementation(async (data: any): Promise<any> => {
    return { data: data.model };
  });
  deleteItemMock.mockResolvedValue(undefined);
});

afterEach(() => {
  cleanup();
  getListMock.mockReset();
  createOrUpdateMock.mockReset();
  deleteItemMock.mockReset();
  postMock.mockReset();
  jest.restoreAllMocks();
  OneUptimeDate.setUserTimezone(null);
});

async function openPage(search: string = ""): Promise<void> {
  const path: string = `/dashboard/${PROJECT}/on-call-duty/schedules/${SCHEDULE}/overrides`;
  window.history.replaceState(null, "", `${path}${search}`);
  Navigation.setLocation({
    pathname: path,
    search: search,
    hash: "",
    state: null,
    key: "test",
  } as never);

  render(
    <MemoryRouter>
      <ScheduleOverridesTable
        onCallDutyPolicyScheduleId={new ObjectID(SCHEDULE)}
        projectId={new ObjectID(PROJECT)}
      />
    </MemoryRouter>,
  );

  await waitFor(() => {
    expect(overrideQueries).toHaveLength(3);
  });
  await act(async (): Promise<void> => {});
}

// What each row says it applies to, in the order drawn.
function appliesTo(): Array<string> {
  return screen
    .queryAllByTestId("override-scope-pill")
    .map((pill: HTMLElement): string => {
      return pill.parentElement?.textContent || "";
    });
}

const OWN_SAYS: string = "This scheduleNo other schedule";
const GLOBAL_SAYS: string = "All policiesEvery schedule and policy";
const POLICY_SAYS: string = "Only for Primary APIEvery schedule it uses";

function rowOf(name: string): HTMLElement {
  const row: HTMLElement | undefined = screen
    .getAllByRole("row")
    .find((candidate: HTMLElement): boolean => {
      // Who is away is the first cell.
      return (
        candidate.querySelector("td")?.textContent?.includes(name) || false
      );
    });

  if (!row) {
    throw new Error(`No row of ${name}`);
  }

  return row;
}

async function openAdd(): Promise<HTMLElement> {
  fireEvent.click(screen.getByRole("button", { name: "Add Override" }));
  return await dialog();
}

async function dialog(): Promise<HTMLElement> {
  const modal: HTMLElement = await screen.findByTestId("modal");
  await within(modal).findByRole("heading", { name: "Add New User Override" });
  await within(modal).findByText("Who covers?");
  // You, once the form has filled in what it starts with.
  await waitFor(() => {
    expect(
      within(within(modal).getByRole("group", { name: "Who is away?" }))
        .getAllByTestId("people-chip")
        .map((chip: HTMLElement): string | null => {
          return chip.getAttribute("data-id");
        }),
    ).toEqual([ALICE]);
  });
  await act(async (): Promise<void> => {});
  return modal;
}

function pickerOf(modal: HTMLElement): HTMLElement {
  return within(modal).getByTestId("schedule-override-scope-picker");
}

function choice(modal: HTMLElement): HTMLElement {
  return within(modal).getByRole("combobox", { name: /^Applies to/ });
}

// The choices "Applies to" lists.
async function choicesOf(modal: HTMLElement): Promise<Array<string>> {
  fireEvent.keyDown(choice(modal), { key: "ArrowDown", code: "ArrowDown" });

  const options: Array<HTMLElement> = await screen.findAllByRole("option");
  return options.map((option: HTMLElement): string => {
    return (
      within(option).getByTestId("dropdown-option-label").textContent || ""
    );
  });
}

async function pick(modal: HTMLElement, label: string): Promise<void> {
  const choices: Array<string> = await choicesOf(modal);

  await act(async (): Promise<void> => {
    fireEvent.click(screen.getAllByRole("option")[choices.indexOf(label)]!);
  });
}

function timeInput(modal: HTMLElement, title: string): HTMLInputElement {
  return within(modal).getByLabelText(
    new RegExp(`^${title}`),
  ) as HTMLInputElement;
}

function setTime(modal: HTMLElement, title: string, value: Date): void {
  fireEvent.change(timeInput(modal, title), {
    target: { value: OneUptimeDate.toDateTimeLocalString(value) },
  });
}

// From the morning of the first of December to the evening of the second.
function setTimes(modal: HTMLElement): void {
  setTime(modal, "Starts", at("2026-12-01T08:00:00.000Z"));
  setTime(modal, "Ends", at("2026-12-02T18:30:00.000Z"));
}

async function save(modal: HTMLElement): Promise<OnCallDutyPolicyUserOverride> {
  await act(async (): Promise<void> => {
    fireEvent.click(
      within(modal).getByRole("button", { name: "Add User Override" }),
    );
  });
  await waitFor(() => {
    expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
  });

  return (createOrUpdateMock.mock.calls[0]![0] as any)
    .model as OnCallDutyPolicyUserOverride;
}

const idOf: (id: ObjectID | undefined) => string | undefined = (
  id: ObjectID | undefined,
): string | undefined => {
  return id?.toString();
};

test("Overrides comes right after Layers in the schedule's side menu", () => {
  render(
    <MemoryRouter>
      <ScheduleSideMenu modelId={new ObjectID(SCHEDULE)} />
    </MemoryRouter>,
  );

  const titles: Array<string> = screen
    .getAllByRole("link")
    .map((link: HTMLElement) => {
      return link.textContent?.trim() || "";
    });

  expect(titles).toContain("Layers");
  expect(titles[titles.indexOf("Layers") + 1]).toBe("Overrides");
});

describe("the list", () => {
  test("each override says what it applies to and which other schedules it changes", async () => {
    await openPage();

    // The latest first.
    expect(appliesTo()).toEqual([POLICY_SAYS, GLOBAL_SAYS, OWN_SAYS]);
    // On a schedule's page "This policy" named a policy that is not on it.
    expect(document.body.textContent).not.toContain("This policy");
  });

  test("it reads the schedule's own, the global ones and its policies', each once", async () => {
    // One on another schedule is not this page's.
    saved = [
      ...saved,
      {
        ...OWN,
        id: "11675100-0000-4000-8000-000000000104",
        schedule: "11675100-0000-4000-8000-000000000099",
      },
    ];
    await openPage();

    expect(appliesTo()).toEqual([POLICY_SAYS, GLOBAL_SAYS, OWN_SAYS]);

    const [own, global, ofPolicies] = overrideQueries;

    expect(String(own!["onCallDutyPolicyScheduleId"])).toBe(SCHEDULE);
    /*
     * One on a schedule names no policy: without the second condition every
     * override on another schedule would be listed as a global one.
     */
    expect(global!["onCallDutyPolicyId"]).toBeInstanceOf(IsNull);
    expect(global!["onCallDutyPolicyScheduleId"]).toBeInstanceOf(IsNull);
    expect(
      ((ofPolicies!["onCallDutyPolicyId"] as Includes).values || []).map(
        String,
      ),
    ).toEqual([POLICY]);
  });

  test("the filter pills are named after the same, and leave those", async () => {
    await openPage();

    const pills: HTMLElement = screen.getByTestId(
      "schedule-overrides-filter-bar",
    );
    expect(
      within(pills)
        .getAllByRole("radio")
        .map((pill: HTMLElement) => {
          return pill.textContent;
        }),
    ).toEqual(["All", "This schedule", "All policies", "Primary API"]);

    for (const [value, says] of [
      ["Schedule", [OWN_SAYS]],
      ["Global", [GLOBAL_SAYS]],
      [POLICY, [POLICY_SAYS]],
      ["All", [POLICY_SAYS, GLOBAL_SAYS, OWN_SAYS]],
    ] as Array<[string, Array<string>]>) {
      fireEvent.click(
        screen.getByTestId(`schedule-overrides-filter-${value}`),
      );
      expect(appliesTo()).toEqual(says);
    }
  });

  test("filters that leave none say so, and offer to show every override again", async () => {
    await openPage();

    // Nobody of the policy's override is in this schedule's layers.
    fireEvent.click(screen.getByTestId(`schedule-overrides-filter-${POLICY}`));
    fireEvent.click(
      screen.getByTestId("schedule-overrides-only-schedule-users"),
    );
    expect(appliesTo()).toEqual([]);
    expect(
      screen.getByText("No overrides match the current filters"),
    ).toBeInTheDocument();
    // The one in the card's header: nothing is missing here that one would add.
    expect(screen.getAllByRole("button", { name: "Add Override" })).toHaveLength(
      1,
    );

    fireEvent.click(screen.getByRole("button", { name: "Clear Filters" }));
    expect(appliesTo()).toEqual([POLICY_SAYS, GLOBAL_SAYS, OWN_SAYS]);
  });

  test("with none saved, there is nothing to filter and one to add", async () => {
    saved = [];
    await openPage();

    expect(screen.getByText("No overrides yet")).toBeInTheDocument();
    expect(screen.queryByTestId("schedule-overrides-filter-bar")).toBeNull();
    expect(screen.getAllByRole("button", { name: "Add Override" })).toHaveLength(
      2,
    );
  });

  test("Delete names whose override it is, and says what it was for", async () => {
    await openPage();

    for (const [name, says, id] of [
      [
        "Alice Adams",
        "This override is for this schedule only: it applies whichever on-call policy escalates here, and changes nothing else.",
        OWN.id,
      ],
      [
        "Bob Brown",
        "This is a global override, so it applies to every on-call policy and every schedule.",
        GLOBAL.id,
      ],
    ] as Array<[string, string, string]>) {
      deleteItemMock.mockClear();
      fireEvent.click(
        within(rowOf(name)).getByTestId("row-actions-more-button"),
      );
      fireEvent.click(
        within(screen.getByRole("menu")).getByRole("menuitem", {
          name: "Delete",
        }),
      );

      const modal: HTMLElement = await screen.findByTestId("modal");
      expect(
        within(modal).getByRole("heading", {
          name: `Delete the override for ${name}?`,
        }),
      ).toBeInTheDocument();
      expect(modal).toHaveTextContent(says);

      await act(async (): Promise<void> => {
        fireEvent.click(within(modal).getByRole("button", { name: "Delete" }));
      });
      expect(deleteItemMock).toHaveBeenCalledTimes(1);
      expect(String((deleteItemMock.mock.calls[0]![0] as any).id)).toBe(id);
      await waitFor(() => {
        expect(screen.queryByTestId("modal")).toBeNull();
      });
    }
  });
});

describe("Add Override", () => {
  test("is for this schedule as it opens, says so, and saves an override on it", async () => {
    await openPage();
    const modal: HTMLElement = await openAdd();

    expect(pickerOf(modal)).toHaveTextContent("This schedule");
    expect(pickerOf(modal)).toHaveTextContent(
      "Only shifts on this schedule, whichever policies use it. No other schedule changes.",
    );

    setTimes(modal);
    const sent: OnCallDutyPolicyUserOverride = await save(modal);

    expect(idOf(sent.onCallDutyPolicyScheduleId)).toBe(SCHEDULE);
    expect(sent.onCallDutyPolicyId).toBeUndefined();
    expect(idOf(sent.overrideUserId)).toBe(ALICE);
    // Saved: the dialog closes, and the list reads its overrides again.
    await waitFor(() => {
      expect(screen.queryByTestId("modal")).toBeNull();
      expect(overrideQueries).toHaveLength(6);
    });
  });

  test("offers every policy, and each that uses the schedule, and saves what was picked", async () => {
    await openPage();
    const modal: HTMLElement = await openAdd();

    expect(await choicesOf(modal)).toEqual([
      "This schedule",
      "All policies",
      "Primary API",
    ]);
    await pick(modal, "Primary API");
    expect(pickerOf(modal)).toHaveTextContent(
      "Only pages from Primary API, on every schedule it uses.",
    );

    setTimes(modal);
    const sent: OnCallDutyPolicyUserOverride = await save(modal);

    expect(idOf(sent.onCallDutyPolicyId)).toBe(POLICY);
    expect(sent.onCallDutyPolicyScheduleId).toBeUndefined();
  });

  test("another choice keeps what the rows hold, and an override for all names neither", async () => {
    await openPage();
    const modal: HTMLElement = await openAdd();

    setTimes(modal);
    await pick(modal, "All policies");

    expect(pickerOf(modal)).toHaveTextContent(
      "Every schedule and every policy that pages the person who is away.",
    );
    expect(timeInput(modal, "Starts").value).toContain("2026-12-01T08:00");
    expect(timeInput(modal, "Ends").value).toContain("2026-12-02T18:30");

    const sent: OnCallDutyPolicyUserOverride = await save(modal);

    expect(sent.onCallDutyPolicyId).toBeUndefined();
    expect(sent.onCallDutyPolicyScheduleId).toBeUndefined();
    expect(OneUptimeDate.fromString(sent.startsAt!).toISOString()).toBe(
      "2026-12-01T08:00:00.000Z",
    );
    expect(OneUptimeDate.fromString(sent.endsAt!).toISOString()).toBe(
      "2026-12-02T18:30:00.000Z",
    );
  });
});

describe("somebody whose permission covers only some policies and schedules", () => {
  test("is asked about by schedule and by policy, and offered what the server allows", async () => {
    holding(LIMITED);
    serverAllows({ schedules: [SCHEDULE], policies: [POLICY] });
    await openPage();

    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: "Add Override" }),
      ).not.toHaveAttribute("aria-disabled", "true");
    });
    expect((postMock.mock.calls[0]![0] as any).data).toMatchObject({
      onCallDutyPolicyIds: [POLICY],
      onCallDutyPolicyScheduleIds: [SCHEDULE],
    });

    const modal: HTMLElement = await openAdd();
    // Never all of them.
    expect(await choicesOf(modal)).toEqual(["This schedule", "Primary API"]);
  });

  test("who may add one on the schedule alone is told so, not asked", async () => {
    holding(LIMITED);
    serverAllows({ schedules: [SCHEDULE] });
    await openPage();
    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: "Add Override" }),
      ).not.toHaveAttribute("aria-disabled", "true");
    });

    const modal: HTMLElement = await openAdd();
    expect(
      within(modal).getByTestId("schedule-override-scope-only"),
    ).toHaveTextContent("This schedule");
    expect(
      within(modal).queryByTestId("schedule-override-scope-dropdown"),
    ).toBeNull();

    setTimes(modal);
    const sent: OnCallDutyPolicyUserOverride = await save(modal);
    expect(idOf(sent.onCallDutyPolicyScheduleId)).toBe(SCHEDULE);
  });

  test("who may add one nowhere here finds Add locked, and a Get cover link says why", async () => {
    holding(LIMITED);
    serverAllows({});
    await openPage(
      "?coverStartsAt=2026-11-20T09:00:00.000Z&coverEndsAt=2026-11-20T17:00:00.000Z",
    );

    expect(
      await screen.findByTestId("schedule-override-cover-locked"),
    ).toHaveTextContent(SCHEDULE_OVERRIDE_ADD_REFUSAL);
    expect(
      screen.getByRole("button", { name: "Add Override" }),
    ).toHaveAttribute("aria-disabled", "true");
    expect(screen.queryByTestId("modal")).toBeNull();
  });
});

describe("a Get cover link", () => {
  test("opens Add on the shift's window, with you away, and leaves the address clean", async () => {
    await openPage(
      "?coverStartsAt=2026-11-20T09:00:00.000Z&coverEndsAt=2026-11-20T17:00:00.000Z",
    );
    const modal: HTMLElement = await dialog();

    expect(pickerOf(modal)).toHaveTextContent("This schedule");
    expect(timeInput(modal, "Starts").value).toContain("2026-11-20T09:00");
    expect(timeInput(modal, "Ends").value).toContain("2026-11-20T17:00");
    // A reload does not open it again.
    expect(window.location.search).toBe("");

    const sent: OnCallDutyPolicyUserOverride = await save(modal);

    expect(idOf(sent.overrideUserId)).toBe(ALICE);
    expect(idOf(sent.onCallDutyPolicyScheduleId)).toBe(SCHEDULE);
    expect(OneUptimeDate.fromString(sent.endsAt!).toISOString()).toBe(
      "2026-11-20T17:00:00.000Z",
    );
  });

  test("whose shift is over opens nothing", async () => {
    await openPage(
      "?coverStartsAt=2026-11-10T09:00:00.000Z&coverEndsAt=2026-11-10T17:00:00.000Z",
    );

    expect(screen.queryByTestId("modal")).toBeNull();
    expect(screen.queryByTestId("schedule-override-cover-locked")).toBeNull();
    expect(window.location.search).toBe("");
  });
});
