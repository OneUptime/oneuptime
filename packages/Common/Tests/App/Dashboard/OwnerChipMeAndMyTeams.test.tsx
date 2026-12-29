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
import { chooseDropdownOption } from "../../DropdownPicks";
import {
  FILTER_OPERATOR_LABELS,
  FilterOperator,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDropdownTypes";
import React, { ReactElement, ReactNode } from "react";
import { MemoryRouter } from "react-router-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Team from "../../../Models/DatabaseModels/Team";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
import User from "../../../Models/DatabaseModels/User";
import Route from "../../../Types/API/Route";
import Includes from "../../../Types/BaseDatabase/Includes";
import OwnedBy, { OwnedByMatch } from "../../../Types/BaseDatabase/OwnedBy";
import Permission from "../../../Types/Permission";
import { JSONObject } from "../../../Types/JSON";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import TableFilterUrlState from "../../../UI/Utils/TableFilterUrlState";
import UserUtil from "../../../UI/Utils/User";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * "Add 'Me' and 'My Teams' quick options to the shared Owner filter across
 * all modules" (#12702).
 *
 * The production On-Call Schedules page with the real Owner chip
 * (useResourceOwners, FilterChipDropdown) - the one every list with owners
 * draws (App/Tests/Dashboard/OwnerChipOnEveryList) - and the table as the
 * fetch boundary:
 *
 *   - Me and My teams come first, above People and Teams: Me drawn as the
 *     person signed in, My teams as teams, with their teams' names under
 *     it - and My teams only for someone in a team;
 *   - picking them asks for the records of the person reading and of their
 *     teams as words the server reads for each request, never as ids the
 *     page worked out, under every operator;
 *   - a link and a saved view keep the words, so whoever opens one sees
 *     their own: the first request already asks for theirs, and the chip
 *     names Me and My teams at once, without a read;
 *   - the reader's teams are read once, when the chip first lists its
 *     options, never with the list.
 */

interface CapturedTableProps {
  id: string;
  query: Record<string, unknown>;
  topContent: ReactElement;
  currentFacetState: JSONObject;
  onFacetStateRestored: (state: JSONObject | null) => void;
}

let capturedTableProps: CapturedTableProps | null = null;
let capturedQueries: Array<Record<string, unknown>> = [];

const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: CapturedTableProps): ReactElement => {
      capturedTableProps = props;
      capturedQueries.push(props.query);
      return <div data-testid="schedules-table">{props.topContent}</div>;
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

jest.mock("../../../UI/Components/BulkUpdate/BulkLabelActions", () => {
  return {
    __esModule: true,
    default: () => {
      return { bulkActions: [], modals: null };
    },
  };
});

jest.mock("../../../UI/Components/BulkUpdate/BulkOwnerActions", () => {
  return {
    __esModule: true,
    default: () => {
      return { rowActions: [], bulkActions: [], modals: null };
    },
  };
});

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

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<Permission> => {
        return [];
      },
      getProjectPermissions: (): Array<Permission> => {
        return [];
      },
      getGlobalPermissions: (): Array<Permission> => {
        return [];
      },
    },
  };
});

import OnCallDutySchedulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutySchedules";

const PROJECT_ID: ObjectID = new ObjectID(
  "7d3c1a2b-4e5f-4a6b-8c7d-9e0f1a2b3c4d",
);
const ADA_ID: string = "0d4c9b2e-6a3f-4e1d-9b7a-2c5e8f1a3b60";
const GRACE_ID: string = "1e5dac3f-7b40-4f2e-8c8b-3d6f9a2b4c71";
const SRE_TEAM_ID: string = "2f6ebd40-8c51-4a3f-9d9c-4e7a0b3c5d82";
const PAYMENTS_TEAM_ID: string = "3a7fce51-9d62-4b40-8eaa-5f8b1c4d6e93";
const TABLE_ID: string = "on-call-schedules-table";

const user: (id: string, name: string) => User = (
  id: string,
  name: string,
): User => {
  const value: User = new User();
  value._id = id;
  value.name = new Name(name);
  return value;
};

const team: (id: string, name: string) => Team = (
  id: string,
  name: string,
): Team => {
  const value: Team = new Team();
  value._id = id;
  value.name = name;
  return value;
};

const teamMember: (member: User) => TeamMember = (member: User): TeamMember => {
  const value: TeamMember = new TeamMember();
  value._id = ObjectID.generate().toString();
  value.user = member;
  return value;
};

// A team's dark tile (PeopleAvatar's group palette), which My teams is drawn as.
const TEAM_TILE_STOP: RegExp = /from-(?:slate|gray|stone|zinc|neutral)-700/;

const ADA: User = user(ADA_ID, "Ada Lovelace");
const GRACE: User = user(GRACE_ID, "Grace Hopper");
const SRE: Team = team(SRE_TEAM_ID, "SRE");
const PAYMENTS: Team = team(PAYMENTS_TEAM_ID, "Payments");

// The project's teams, as a read of them answers: by name.
const TEAMS: Array<Team> = [PAYMENTS, SRE];

interface ListRequest {
  modelType: { name: string };
  query: Record<string, unknown>;
}

// The teams the person signed in is a member of.
let viewerTeams: Array<Team> = [];

// A read of the signed-in person's own memberships (fetchMyTeams).
const isMembershipRead: (request: ListRequest) => boolean = (
  request: ListRequest,
): boolean => {
  return (
    request.modelType.name === TeamMember.name &&
    request.query["hasAcceptedInvitation"] === true &&
    request.query["userId"] instanceof ObjectID
  );
};

const requests: () => Array<ListRequest> = (): Array<ListRequest> => {
  return getListMock.mock.calls.map((call: Array<unknown>): ListRequest => {
    return call[0] as ListRequest;
  });
};

const membershipReads: () => Array<ListRequest> = (): Array<ListRequest> => {
  return requests().filter(isMembershipRead);
};

const answerLists: () => void = (): void => {
  getListMock.mockImplementation((...args: Array<unknown>) => {
    const request: ListRequest = args[0] as ListRequest;
    let data: Array<unknown> = [];

    if (isMembershipRead(request)) {
      data = viewerTeams.map((member: Team): TeamMember => {
        const membership: TeamMember = new TeamMember();
        membership._id = ObjectID.generate().toString();
        membership.teamId = new ObjectID(member._id!.toString());
        return membership;
      });
    } else if (request.modelType.name === TeamMember.name) {
      data = [teamMember(ADA), teamMember(GRACE)];
    } else if (request.modelType.name === Team.name) {
      const ids: unknown = request.query["_id"];

      data =
        ids instanceof Includes
          ? TEAMS.filter((candidate: Team): boolean => {
              return ids.values
                .map((id: unknown): string => {
                  return String(id);
                })
                .includes(candidate._id!.toString());
            })
          : TEAMS;
    }

    return Promise.resolve({
      data: data,
      count: data.length,
      skip: 0,
      limit: 50,
    });
  });
};

// The person the Dashboard is signed in as.
const signIn: (person: User) => void = (person: User): void => {
  jest
    .spyOn(UserUtil, "getUserId")
    .mockReturnValue(new ObjectID(person._id!.toString()));
  jest.spyOn(UserUtil, "getName").mockReturnValue(person.name as Name);
  jest.spyOn(UserUtil, "getEmail").mockReturnValue(null);
  jest.spyOn(UserUtil, "getProfilePicId").mockReturnValue(null);
};

const renderPage: () => void = (): void => {
  render(
    <MemoryRouter>
      <OnCallDutySchedulesPage
        pageRoute={
          new Route(
            `/dashboard/${PROJECT_ID.toString()}/on-call-duty/schedules`,
          )
        }
        currentProject={null}
        hasPaymentMethod={false}
      />
    </MemoryRouter>,
  );
};

const getTable: () => CapturedTableProps = (): CapturedTableProps => {
  expect(capturedTableProps).not.toBeNull();
  return capturedTableProps!;
};

const ownerChip: () => HTMLElement = (): HTMLElement => {
  return screen.getByRole("button", { name: /^Owner(?:$| ·)/ });
};

// The chip's button, and the popover it opens.
const openChip: () => HTMLElement = (): HTMLElement => {
  const chip: HTMLElement = ownerChip();

  if (chip.getAttribute("aria-expanded") !== "true") {
    fireEvent.click(chip);
  }

  return chip
    .closest('[data-testid="filter-chip"]')!
    .parentElement!.querySelector('[role="dialog"]') as HTMLElement;
};

// The option the open chip lists under this name.
const optionNamed: (
  dialog: HTMLElement,
  name: string,
) => Promise<HTMLElement> = async (
  dialog: HTMLElement,
  name: string,
): Promise<HTMLElement> => {
  const label: HTMLElement = await within(dialog).findByText(name, {
    exact: true,
  });

  return label.closest('[role="option"]') as HTMLElement;
};

const pick: (option: string) => Promise<void> = async (
  option: string,
): Promise<void> => {
  const found: HTMLElement = await optionNamed(openChip(), option);

  await act(async () => {
    fireEvent.click(found);
  });
};

const setOperator: (operator: FilterOperator) => Promise<void> = async (
  operator: FilterOperator,
): Promise<void> => {
  openChip();

  const dialog: HTMLElement = await waitFor((): HTMLElement => {
    const found: HTMLElement | null = ownerChip()
      .closest('[data-testid="filter-chip"]')!
      .parentElement!.querySelector('[role="dialog"]');
    expect(found).not.toBeNull();
    return found as HTMLElement;
  });

  chooseDropdownOption(
    within(dialog).getByRole("combobox", { name: "Owner operator" }),
    FILTER_OPERATOR_LABELS[operator],
  );
  await act(async () => {});
};

// The owners filter of the table's latest request, as the API carries it.
const ownersOfLatestQuery: () => JSONObject | null = (): JSONObject | null => {
  const owners: unknown = getTable().query["owners"];

  if (owners === undefined) {
    return null;
  }

  expect(owners).toBeInstanceOf(OwnedBy);
  return (owners as OwnedBy).toJSON();
};

// The names the open chip lists, in its order.
const listedNames: (dialog: HTMLElement) => Array<string> = (
  dialog: HTMLElement,
): Array<string> => {
  return within(within(dialog).getByRole("listbox"))
    .getAllByRole("option")
    .map((option: HTMLElement): string => {
      return (
        option.querySelector("span.min-w-0 > span.font-medium")?.textContent ||
        "?"
      ).trim();
    });
};

const SCHEDULES_ADDRESS: string = `/dashboard/${PROJECT_ID.toString()}/on-call-duty/schedules`;

// The page's address once the chip has written its picks into it.
const addressWithPicks: () => Promise<string> = async (): Promise<string> => {
  await waitFor(() => {
    expect(
      new URLSearchParams(window.location.search).has(
        TableFilterUrlState.getParamName(TABLE_ID, "facets"),
      ),
    ).toBe(true);
  });

  return window.location.pathname + window.location.search;
};

beforeEach(() => {
  // The page opens with the filters last set on it: here, those of the test before.
  localStorage.clear();
  capturedTableProps = null;
  capturedQueries = [];
  viewerTeams = [SRE, PAYMENTS];
  getListMock.mockReset();
  answerLists();
  signIn(ADA);
  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  Navigation.setLocation({
    pathname: SCHEDULES_ADDRESS,
  } as unknown as Parameters<typeof Navigation.setLocation>[0]);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  window.history.replaceState(null, "", "/");
});

describe("The Owner chip's Me and My teams: what it lists", () => {
  test("Me and My teams come first, above People and Teams, with the reader's teams named under My teams", async () => {
    renderPage();

    const dialog: HTMLElement = openChip();

    await optionNamed(dialog, "My teams");

    expect(listedNames(dialog)).toEqual([
      "Me",
      "My teams",
      "Ada Lovelace",
      "Grace Hopper",
      "Payments",
      "SRE",
    ]);

    // Under no heading of their own: People and Teams follow them.
    expect(
      within(dialog)
        .getAllByTestId("filter-chip-group-heading")
        .map((heading: HTMLElement): string => {
          return heading.textContent || "";
        }),
    ).toEqual(["People", "Teams"]);

    const myTeams: HTMLElement = await optionNamed(dialog, "My teams");

    expect(within(myTeams).getByText("Payments, SRE")).toBeVisible();
  });

  test("Me is drawn as the person signed in, My teams as teams", async () => {
    renderPage();

    const dialog: HTMLElement = openChip();
    const me: HTMLElement = await optionNamed(dialog, "Me");
    const myTeams: HTMLElement = await optionNamed(dialog, "My teams");

    // Ada's initials on her gradient, as the Owners column draws her.
    expect(me.textContent).toContain("AL");
    expect(me.innerHTML).toContain("bg-gradient-to-br");

    // A dark team tile with a people icon: teams, never somebody.
    expect(
      within(myTeams).getByTestId("filter-chip-teams-avatar"),
    ).toBeTruthy();
    expect(myTeams.innerHTML).toMatch(TEAM_TILE_STOP);
  });

  test("someone in no team is offered Me, and no My teams that would list nothing", async () => {
    viewerTeams = [];
    renderPage();

    const dialog: HTMLElement = openChip();

    await optionNamed(dialog, "Ada Lovelace");

    expect(listedNames(dialog)).toEqual([
      "Me",
      "Ada Lovelace",
      "Grace Hopper",
      "Payments",
      "SRE",
    ]);
    expect(within(dialog).queryByText("My teams")).toBeNull();
  });

  /*
   * Who is signed in is read from the browser's cookies and storage, and an
   * email kept there is checked as it is read: every list with owners draws
   * this chip, so a detail of Me that cannot be read never stops a list.
   */
  test("a picture of the reader that cannot be read leaves Me by their initials", async () => {
    jest.spyOn(UserUtil, "getProfilePicId").mockImplementation(() => {
      throw new Error("The profile picture cookie cannot be read.");
    });

    renderPage();

    const me: HTMLElement = await optionNamed(openChip(), "Me");

    expect(me.textContent).toContain("AL");
  });

  test("a name that cannot be read leaves Me offered, under its own word", async () => {
    jest.spyOn(UserUtil, "getName").mockImplementation(() => {
      throw new Error("The name cookie cannot be read.");
    });

    renderPage();

    const dialog: HTMLElement = openChip();

    await optionNamed(dialog, "My teams");

    expect(listedNames(dialog).slice(0, 2)).toEqual(["Me", "My teams"]);
  });

  test("who it is that cannot be read: the list draws, Me is offered - the server knows who asks - and My teams, whose teams it cannot read, is not", async () => {
    jest.spyOn(UserUtil, "getUserId").mockImplementation(() => {
      throw new Error("The user id cookie cannot be read.");
    });

    renderPage();

    const dialog: HTMLElement = openChip();

    await optionNamed(dialog, "Ada Lovelace");

    expect(listedNames(dialog)).toEqual([
      "Me",
      "Ada Lovelace",
      "Grace Hopper",
      "Payments",
      "SRE",
    ]);
    // Nobody's teams are read for it.
    expect(membershipReads()).toHaveLength(0);

    await pick("Me");

    await waitFor(() => {
      expect(ownersOfLatestQuery()).toEqual({
        _type: "OwnedBy",
        match: OwnedByMatch.AnyOf,
        userIds: [],
        teamIds: [],
        me: true,
      });
    });
  });

  test("a search lists them when it is part of their name", async () => {
    renderPage();

    const dialog: HTMLElement = openChip();

    await optionNamed(dialog, "My teams");

    await act(async () => {
      fireEvent.change(within(dialog).getByRole("textbox"), {
        target: { value: "team" },
      });
    });

    await waitFor(() => {
      expect(listedNames(dialog)[0]).toBe("My teams");
    });
    expect(listedNames(dialog)).not.toContain("Me");
  });

  test("the reader's teams are read once, when the chip first lists its options - never with the list", async () => {
    renderPage();

    // The list alone reads nobody's teams.
    expect(membershipReads()).toHaveLength(0);

    const dialog: HTMLElement = openChip();

    await optionNamed(dialog, "My teams");

    expect(membershipReads()).toHaveLength(1);
    expect(membershipReads()[0]!.query).toEqual(
      expect.objectContaining({
        userId: new ObjectID(ADA_ID),
        projectId: PROJECT_ID,
        hasAcceptedInvitation: true,
      }),
    );

    // A search reads the people and teams again, not the reader's teams.
    await act(async () => {
      fireEvent.change(within(dialog).getByRole("textbox"), {
        target: { value: "a" },
      });
    });

    await waitFor(() => {
      expect(
        requests().filter((request: ListRequest): boolean => {
          return (
            request.modelType.name === Team.name &&
            request.query["name"] !== undefined
          );
        }).length,
      ).toBeGreaterThan(0);
    });
    await optionNamed(dialog, "My teams");

    expect(membershipReads()).toHaveLength(1);
  });
});

describe("The Owner chip's Me and My teams: what the list asks for", () => {
  test("Me: the schedules the person reading owns, as a word the server reads for them - not their id", async () => {
    renderPage();
    await pick("Me");

    await waitFor(() => {
      expect(ownersOfLatestQuery()).toEqual({
        _type: "OwnedBy",
        match: OwnedByMatch.AnyOf,
        userIds: [],
        teamIds: [],
        me: true,
      });
    });

    expect(JSON.stringify(ownersOfLatestQuery())).not.toContain(ADA_ID);
    expect(getTable().query["_id"]).toBeUndefined();
    expect(ownerChip()).toHaveAccessibleName(/^Owner · Me/);
  });

  test("My teams: the schedules their teams own, as a word - never the teams' ids", async () => {
    renderPage();
    await pick("My teams");

    await waitFor(() => {
      expect(ownersOfLatestQuery()).toEqual({
        _type: "OwnedBy",
        match: OwnedByMatch.AnyOf,
        userIds: [],
        teamIds: [],
        myTeams: true,
      });
    });

    const sent: string = JSON.stringify(ownersOfLatestQuery());

    expect(sent).not.toContain(SRE_TEAM_ID);
    expect(sent).not.toContain(PAYMENTS_TEAM_ID);
  });

  test("Me, My teams and a person together; is not: none of them", async () => {
    renderPage();
    await pick("Me");
    await pick("My teams");
    await pick("Grace Hopper");

    await waitFor(() => {
      expect(ownersOfLatestQuery()).toEqual({
        _type: "OwnedBy",
        match: OwnedByMatch.AnyOf,
        userIds: [GRACE_ID],
        teamIds: [],
        me: true,
        myTeams: true,
      });
    });

    await setOperator("is_not");

    await waitFor(() => {
      expect(ownersOfLatestQuery()).toEqual({
        _type: "OwnedBy",
        match: OwnedByMatch.NoneOf,
        userIds: [GRACE_ID],
        teamIds: [],
        me: true,
        myTeams: true,
      });
    });
  });

  test("is empty asks whether a schedule has owners at all, whoever was picked", async () => {
    renderPage();
    await pick("Me");
    await setOperator("is_empty");

    await waitFor(() => {
      expect(ownersOfLatestQuery()).toEqual({
        _type: "OwnedBy",
        match: OwnedByMatch.NoOwner,
        userIds: [],
        teamIds: [],
      });
    });
  });
});

describe("The Owner chip's Me and My teams: kept in a link or a saved view", () => {
  test("a link keeps the words: opened by Grace, the first request asks for hers, and the chip names Me at once, as her", async () => {
    window.history.replaceState(null, "", SCHEDULES_ADDRESS);

    renderPage();
    await pick("Me");

    const address: string = await addressWithPicks();

    expect(decodeURIComponent(address)).not.toContain(ADA_ID);

    cleanup();
    capturedTableProps = null;
    capturedQueries = [];
    getListMock.mockClear();
    signIn(GRACE);
    window.history.replaceState(null, "", address);

    renderPage();

    // Every request, the first among them, asks for the reader's own.
    expect(capturedQueries.length).toBeGreaterThan(0);
    for (const query of capturedQueries) {
      expect((query["owners"] as OwnedBy).toJSON()).toEqual({
        _type: "OwnedBy",
        match: OwnedByMatch.AnyOf,
        userIds: [],
        teamIds: [],
        me: true,
      });
    }

    // Named at once, without looking anybody up.
    expect(ownerChip()).toHaveAccessibleName(/^Owner · Me/);
    await act(async () => {});
    expect(
      requests().filter((request: ListRequest): boolean => {
        return (
          request.query["userId"] instanceof Includes ||
          request.query["_id"] instanceof Includes
        );
      }),
    ).toHaveLength(0);

    // Drawn as Grace, who reads it now.
    const me: HTMLElement = await optionNamed(openChip(), "Me");

    expect(me.textContent).toContain("GH");
    expect(me.textContent).not.toContain("AL");
  });

  test("a saved view keeps Me and My teams as words, never the ids of who saved it", async () => {
    renderPage();
    await pick("Me");
    await pick("My teams");

    await waitFor(() => {
      expect(getTable().currentFacetState).toEqual(
        expect.objectContaining({
          selectedOwnerKeys: ["me", "my-teams"],
          ownerOperator: "is",
        }),
      );
    });

    const saved: string = JSON.stringify(getTable().currentFacetState);

    expect(saved).not.toContain(ADA_ID);
    expect(saved).not.toContain(SRE_TEAM_ID);
    expect(saved).not.toContain(PAYMENTS_TEAM_ID);
  });

  test("a saved view restored by someone else asks for their records", async () => {
    signIn(GRACE);
    renderPage();

    await act(async () => {
      getTable().onFacetStateRestored({
        selectedOwnerKeys: ["me", "my-teams"],
        ownerOperator: "is_not",
      });
    });

    await waitFor(() => {
      expect(ownersOfLatestQuery()).toEqual({
        _type: "OwnedBy",
        match: OwnedByMatch.NoneOf,
        userIds: [],
        teamIds: [],
        me: true,
        myTeams: true,
      });
    });
  });

  test("a view with My teams, opened by someone in no team, lists it saying so, to take out", async () => {
    viewerTeams = [];
    signIn(GRACE);
    renderPage();

    await act(async () => {
      getTable().onFacetStateRestored({
        selectedOwnerKeys: ["my-teams"],
        ownerOperator: "is",
      });
    });

    expect(ownerChip()).toHaveAccessibleName(/^Owner · My teams/);

    const dialog: HTMLElement = openChip();
    const myTeams: HTMLElement = await optionNamed(dialog, "My teams");

    expect(within(myTeams).getByText("You are not in any team")).toBeVisible();
    expect(myTeams).toHaveAttribute("aria-selected", "true");

    await act(async () => {
      fireEvent.click(myTeams);
    });

    await waitFor(() => {
      expect(ownersOfLatestQuery()).toBeNull();
    });
  });
});
