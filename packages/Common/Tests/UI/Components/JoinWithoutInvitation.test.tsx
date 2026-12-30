import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import { act, cleanup, render, screen } from "@testing-library/react";
import React, { ReactElement } from "react";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import {
  getAddToTeamDescription,
  JOIN_WITHOUT_INVITATION_COPY,
  useJoinsWithoutInvitation,
} from "../../../UI/Components/InvitationLink/JoinWithoutInvitation";
import { INVITATION_LINK_COPY } from "../../../UI/Components/InvitationLink/InvitationLinkModal";
import GlobalConfigUtil from "../../../UI/Utils/GlobalConfig";
import API from "../../../Utils/API";

/*
 * WHETHER PEOPLE JOIN A TEAM WITHOUT AN INVITATION, AS A FORM SAYS IT
 * (#14611).
 *
 * The server says so in GET /global-config/vars. A form says that people
 * join only on an answer that says true: while the answer is on its way,
 * when it cannot be read and from an older server, it says what it always
 * said, that they are emailed an invitation. The server decides either way.
 */

// A spy on API.get, without the type parameter a spy's type cannot carry.
let get: SpyInstance<
  (...args: Parameters<typeof API.get>) => ReturnType<typeof API.get>
>;

function answer(data: JSONObject): HTTPResponse<JSONObject> {
  return new HTTPResponse<JSONObject>(200, data, {});
}

beforeEach(() => {
  GlobalConfigUtil.clearCache();
  get = jest.spyOn(API, "get");
});

afterEach(() => {
  cleanup();
  GlobalConfigUtil.clearCache();
  jest.restoreAllMocks();
});

describe("useJoinsWithoutInvitation", () => {
  const Probe: () => ReactElement = (): ReactElement => {
    return <p data-testid="joins">{String(useJoinsWithoutInvitation())}</p>;
  };

  async function draw(): Promise<void> {
    await act(async (): Promise<void> => {
      render(<Probe />);
    });
  }

  test("an invitation while the answer is on its way, then what it says", async () => {
    let resolve: (value: unknown) => void = (): void => {
      return undefined;
    };

    get.mockReturnValue(
      new Promise((done: (value: unknown) => void) => {
        resolve = done;
      }) as never,
    );

    await draw();
    expect(screen.getByTestId("joins")).toHaveTextContent("false");

    await act(async (): Promise<void> => {
      resolve(answer({ addTeamMembersWithoutInvitation: true }));
    });
    expect(screen.getByTestId("joins")).toHaveTextContent("true");
  });

  test.each([
    [{ addTeamMembersWithoutInvitation: true }, "true"],
    [{ addTeamMembersWithoutInvitation: false }, "false"],
    // An older server, which does not say.
    [{}, "false"],
    // Only true is true.
    [{ addTeamMembersWithoutInvitation: null }, "false"],
    [{ addTeamMembersWithoutInvitation: "true" }, "false"],
    [{ addTeamMembersWithoutInvitation: 1 }, "false"],
  ])("an answer of %j reads as %s", async (data: JSONObject, says: string) => {
    get.mockResolvedValue(answer(data) as never);

    await draw();

    expect(get).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("joins")).toHaveTextContent(says);
  });

  test("a refused answer and one that never came say an invitation", async () => {
    get.mockResolvedValueOnce(
      new HTTPErrorResponse(500, { message: "Server Error" }, {}) as never,
    );
    await draw();
    expect(screen.getByTestId("joins")).toHaveTextContent("false");

    cleanup();
    GlobalConfigUtil.clearCache();
    get.mockRejectedValueOnce(new Error("Network Error"));
    await draw();
    expect(screen.getByTestId("joins")).toHaveTextContent("false");
    expect(get).toHaveBeenCalledTimes(2);
  });

  test("a page left before the answer came draws nothing more", async () => {
    let resolve: (value: unknown) => void = (): void => {
      return undefined;
    };
    const complaints: SpyInstance<typeof console.error> = jest
      .spyOn(console, "error")
      .mockImplementation((): void => {});

    get.mockReturnValue(
      new Promise((done: (value: unknown) => void) => {
        resolve = done;
      }) as never,
    );
    await draw();
    cleanup();

    await act(async (): Promise<void> => {
      resolve(answer({ addTeamMembersWithoutInvitation: true }));
    });
    expect(complaints).not.toHaveBeenCalled();
  });
});

describe("getAddToTeamDescription", () => {
  const INVITES: string = "We email them an invitation to this team.";
  const JOINS: string = "They join this team at once.";

  test.each([
    // [joins, cannot send email, master admin, the form's own join line, says]
    [false, false, false, undefined, INVITES],
    [false, false, true, JOINS, INVITES],
    [false, true, false, JOINS, INVITATION_LINK_COPY.inviteDescription],
    [false, true, true, JOINS, INVITATION_LINK_COPY.inviteDescriptionForAdmin],
    [true, false, false, JOINS, JOINS],
    [true, false, true, JOINS, JOINS],
    [
      true,
      false,
      false,
      undefined,
      JOIN_WITHOUT_INVITATION_COPY.joinDescription,
    ],
    [
      true,
      true,
      false,
      JOINS,
      JOIN_WITHOUT_INVITATION_COPY.joinWithoutEmailDescription,
    ],
    [
      true,
      true,
      true,
      JOINS,
      JOIN_WITHOUT_INVITATION_COPY.joinWithoutEmailDescriptionForAdmin,
    ],
  ])(
    "joins %p, cannot send %p, master admin %p, its own line %p: %p",
    (
      joinsWithoutInvitation: boolean,
      cannotSendEmail: boolean,
      isMasterAdmin: boolean,
      joinDescription: string | undefined,
      says: string,
    ) => {
      expect(
        getAddToTeamDescription({
          joinsWithoutInvitation,
          cannotSendEmail,
          isMasterAdmin,
          inviteDescription: INVITES,
          joinDescription,
        }),
      ).toBe(says);
    },
  );

  test("where people join, nothing speaks of an invitation, and where no email goes, none is promised", () => {
    for (const sentence of Object.values(JOIN_WITHOUT_INVITATION_COPY)) {
      expect(sentence).not.toMatch(/invit/i);
      expect(sentence).toMatch(/They join the team at once|still added/);
    }

    for (const sentence of [
      JOIN_WITHOUT_INVITATION_COPY.joinWithoutEmailDescription,
      JOIN_WITHOUT_INVITATION_COPY.joinWithoutEmailDescriptionForAdmin,
    ]) {
      expect(sentence).toContain("they get no email about it");
    }
  });
});
