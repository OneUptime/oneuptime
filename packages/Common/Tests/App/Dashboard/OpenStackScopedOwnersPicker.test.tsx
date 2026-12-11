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
  configure,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import OpenStackScopedRulesCard from "../../../../App/FeatureSet/Dashboard/src/Components/OpenStack/OpenStackScopedRulesCard";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import OpenStackCloudOwnerRule from "../../../Models/DatabaseModels/OpenStackCloudOwnerRule";
import Team from "../../../Models/DatabaseModels/Team";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
import User from "../../../Models/DatabaseModels/User";
import Includes from "../../../Types/BaseDatabase/Includes";
import Search from "../../../Types/BaseDatabase/Search";
import Email from "../../../Types/Email";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI, { ListResult } from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";

/*
 * #13790: AN OPENSTACK PROJECT'S "ADD OWNERS" OFFERS THE PROJECT'S PEOPLE
 * AND TEAMS.
 *
 * The dialog asked for owners with a Teams dropdown beside a Users one, and
 * the Users dropdown listed the User model: the server keeps a member who is
 * not a master admin to their own User, so a project owner was offered only
 * themself - and a master admin every account on the instance, of every
 * project. It has the one Owners picker every form that asks for owners has
 * (getOwnersFormField, Docs/ux/README.md#one-control-for-one-job): the
 * project's people, read through its memberships, and its teams.
 *
 * ModelAPI answers as the server answers a project owner who is not a master
 * admin: their own User only, the project's memberships and teams.
 */

configure({ asyncUtilTimeout: 10000 });
jest.setTimeout(60000);

const PROJECT_ID: string = "8f2a1b3c-4d5e-4f60-9a7b-1c2d3e4f5a6b";
const OPENSTACK_PROJECT_ID: string = "4f1c8a2b3d4e";

const OLGA_ID: string = "b0000000-0000-4000-8000-000000000001";
const BEN_ID: string = "b0000000-0000-4000-8000-000000000002";
const PLATFORM_ID: string = "c0000000-0000-4000-8000-000000000001";

const USER_MODEL_REFUSAL: string =
  "You do not have permission to access another user's User.";

type ListOptions = Parameters<typeof ModelAPI.getList<BaseModel>>[0];

let listed: Array<ListOptions> = [];
let created: Array<BaseModel> = [];

function makeUser(id: string, name: string, email: string): User {
  const user: User = new User();
  user._id = id;
  user.name = new Name(name);
  user.email = new Email(email);
  return user;
}

const OLGA: User = makeUser(OLGA_ID, "Olga Owner", "olga@example.com");
const BEN: User = makeUser(BEN_ID, "Ben Builder", "ben@example.com");

function textOf(value: unknown): string {
  return String(value || "").toLowerCase();
}

// The rows of a list, as the server answers Olga in her project.
function answer(options: ListOptions): Array<BaseModel> {
  const query: Record<string, unknown> = (options.query || {}) as Record<
    string,
    unknown
  >;

  if (options.modelType === User) {
    const asked: unknown = query["_id"];
    const ids: Array<string> =
      asked instanceof Includes
        ? asked.values.map(textOf)
        : asked
          ? [textOf(asked)]
          : [];

    if (
      ids.some((id: string): boolean => {
        return id !== OLGA_ID;
      })
    ) {
      throw new Error(USER_MODEL_REFUSAL);
    }

    // Her own account: the only User she may read.
    return [OLGA];
  }

  if (options.modelType === TeamMember) {
    const user: Record<string, unknown> =
      (query["user"] as Record<string, unknown>) || {};

    return [OLGA, BEN]
      .filter((person: User): boolean => {
        const name: unknown = user["name"];
        const email: unknown = user["email"];

        return (
          (!(name instanceof Search) ||
            textOf(person.name).includes(textOf(name.toString()))) &&
          (!(email instanceof Search) ||
            textOf(person.email).includes(textOf(email.toString()))) &&
          (!(query["userId"] instanceof Includes) ||
            query["userId"].values.map(textOf).includes(textOf(person._id)))
        );
      })
      .map((person: User): TeamMember => {
        const member: TeamMember = new TeamMember();
        member._id = ObjectID.generate().toString();
        member.user = person;
        return member;
      });
  }

  if (options.modelType === Team) {
    const team: Team = new Team();
    team._id = PLATFORM_ID;
    team.name = "Platform";

    const name: unknown = query["name"];

    return !(name instanceof Search) ||
      textOf(team.name).includes(textOf(name.toString()))
      ? [team]
      : [];
  }

  // The rules already there: none.
  return [];
}

beforeEach(() => {
  listed = [];
  created = [];

  jest.spyOn(PermissionGate, "check").mockReturnValue({ isAllowed: true });
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));

  jest.spyOn(ModelAPI, "getList").mockImplementation((async (
    options: ListOptions,
  ): Promise<ListResult<BaseModel>> => {
    listed.push(options);

    const data: Array<BaseModel> = answer(options);

    return { data: data, count: data.length, skip: 0, limit: options.limit };
  }) as never);

  jest.spyOn(ModelAPI, "create").mockImplementation((async (data: {
    model: BaseModel;
  }): Promise<unknown> => {
    created.push(data.model);
    return { data: data.model };
  }) as never);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

// The text a person reads: an avatar's initials are drawn for the eye only.
function readText(element: HTMLElement): string {
  const copy: HTMLElement = element.cloneNode(true) as HTMLElement;

  copy.querySelectorAll('[aria-hidden="true"]').forEach((hidden: Element) => {
    hidden.remove();
  });

  return (copy.textContent || "").trim();
}

function dialog(): HTMLElement {
  return screen.getByRole("dialog", { name: "Add Owners" });
}

// The card of an OpenStack project, its Add Owners dialog open.
async function openAddOwners(): Promise<void> {
  render(
    <MemoryRouter>
      <OpenStackScopedRulesCard
        mode="owner"
        scope={{
          kind: "project",
          id: OPENSTACK_PROJECT_ID,
          name: "payments",
        }}
      />
    </MemoryRouter>,
  );

  await screen.findByTestId("openstack-scoped-rules-empty");

  await act(async (): Promise<void> => {
    fireEvent.click(screen.getByTestId("openstack-scoped-rule-add"));
  });

  await screen.findByRole("dialog", { name: "Add Owners" });
}

// The picker's list, open: every option's name.
async function openOwnersList(): Promise<HTMLElement> {
  await act(async (): Promise<void> => {
    fireEvent.click(
      within(dialog()).getByRole("button", { name: "Add owner" }),
    );
  });

  const list: HTMLElement = await screen.findByRole("dialog", {
    name: "Add owner",
  });

  await within(list).findAllByRole("option");

  return list;
}

function optionNames(list: HTMLElement): Array<string> {
  return within(list)
    .getAllByRole("option")
    .map((option: HTMLElement): string => {
      return readText(option);
    });
}

async function pick(list: HTMLElement, name: string): Promise<void> {
  const option: HTMLElement | undefined = within(list)
    .getAllByRole("option")
    .find((candidate: HTMLElement): boolean => {
      return readText(candidate).startsWith(name);
    });

  if (!option) {
    throw new Error(`No option named ${name}`);
  }

  await act(async (): Promise<void> => {
    fireEvent.click(option);
  });
}

async function submit(): Promise<void> {
  await act(async (): Promise<void> => {
    fireEvent.mouseDown(document.body);
  });

  await act(async (): Promise<void> => {
    fireEvent.click(within(dialog()).getByTestId("modal-footer-submit-button"));
  });
}

describe("an OpenStack project's Add Owners (#13790)", () => {
  test("asks with one Owners picker - no Teams dropdown beside a Users one", async () => {
    await openAddOwners();

    expect(
      within(dialog()).getByRole("button", { name: "Add owner" }),
    ).toBeInTheDocument();
    expect(within(dialog()).queryByText("Users")).toBeNull();
    expect(within(dialog()).queryByText("Teams")).toBeNull();
  });

  test("offers the project's people and teams - never a list of the User model", async () => {
    await openAddOwners();

    const list: HTMLElement = await openOwnersList();
    const names: Array<string> = optionNames(list);

    for (const name of ["Ben Builder", "Olga Owner", "Platform"]) {
      expect(
        names.some((option: string): boolean => {
          return option.startsWith(name);
        }),
      ).toBe(true);
    }

    expect(
      listed.filter((options: ListOptions): boolean => {
        return options.modelType === User;
      }),
    ).toHaveLength(0);

    const memberReads: Array<ListOptions> = listed.filter(
      (options: ListOptions): boolean => {
        return options.modelType === TeamMember;
      },
    );

    expect(memberReads.length).toBeGreaterThan(0);

    for (const read of memberReads) {
      expect(String((read.query as Record<string, unknown>)["projectId"])).toBe(
        PROJECT_ID,
      );
    }
  });

  test("adds a rule naming the people and teams picked", async () => {
    await openAddOwners();

    const list: HTMLElement = await openOwnersList();

    await pick(list, "Ben Builder");
    await pick(list, "Platform");
    await submit();

    await waitFor(() => {
      expect(created).toHaveLength(1);
    });

    const rule: OpenStackCloudOwnerRule = created[0] as OpenStackCloudOwnerRule;

    expect(rule).toBeInstanceOf(OpenStackCloudOwnerRule);
    expect(rule.openStackProjectId).toBe(OPENSTACK_PROJECT_ID);
    expect(String(rule.projectId)).toBe(PROJECT_ID);
    expect(
      (rule.ownerUsers || []).map((user: User): string => {
        return String(user._id);
      }),
    ).toEqual([BEN_ID]);
    expect(
      (rule.ownerTeams || []).map((team: Team): string => {
        return String(team._id);
      }),
    ).toEqual([PLATFORM_ID]);
  });

  test("adds no rule that names nobody", async () => {
    await openAddOwners();

    await submit();

    await waitFor(() => {
      expect(within(dialog()).getByText(/Owners is required/i)).toBeVisible();
    });

    expect(created).toHaveLength(0);
  });
});
