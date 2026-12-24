import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  RenderResult,
  screen,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * THE EMAILS TO ALL USERS, under the form that sends one (#18864): when each was
 * sent and by whom, how many people it went out to, how many still wait and
 * how many did not get it; why the mail server takes none for now; and who
 * did not get it. It follows an email until nobody waits for it any more.
 */

const mockGet: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  const actual: { getFriendlyMessage: (err: unknown) => string } =
    jest.requireActual<{
      default: { getFriendlyMessage: (err: unknown) => string };
    }>("../../../UI/Utils/API/API").default;

  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockGet(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        return actual.getFriendlyMessage(err);
      },
    },
  };
});

import EmailsToAllUsersCard, {
  EMAILS_TO_ALL_USERS_COPY,
  EMAILS_TO_ALL_USERS_REFRESH_MS,
  EmailToAllUsers,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/More/EmailsToAllUsersCard";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { JSONObject } from "../../../Types/JSON";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

const NEWS: EmailToAllUsers = {
  id: "00000000-0000-4000-8000-000000000001",
  subject: "Maintenance on Sunday",
  askedAt: "2026-12-04T12:40:30.000Z",
  askedBy: "Ada Smith",
  sent: 1480,
  waiting: 0,
  failed: 0,
  waitsBecause: null,
  waitsUntil: null,
  leftOut: [],
};

function respond(emails: Array<EmailToAllUsers>): void {
  mockGet.mockResolvedValue(
    new HTTPResponse<JSONObject>(
      200,
      { emails: emails } as unknown as JSONObject,
      {},
    ),
  );
}

async function settle(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 8; i++) {
      await Promise.resolve();
    }
  });
}

async function letTimePass(milliseconds: number): Promise<void> {
  act(() => {
    jest.advanceTimersByTime(milliseconds);
  });
  await settle();
}

function card(sentToAllCount: number): ReactElement {
  return (
    <MemoryRouter>
      <EmailsToAllUsersCard sentToAllCount={sentToAllCount} />
    </MemoryRouter>
  );
}

async function open(): Promise<RenderResult> {
  const page: RenderResult = render(card(0));
  await settle();
  return page;
}

function pageText(): string {
  return withoutIsolateMarks(document.body.textContent || "");
}

beforeEach(() => {
  mockGet.mockReset();
  jest.useFakeTimers();
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
});

describe("the emails to all users", () => {
  test("say who sent each and how far it has come", async () => {
    respond([{ ...NEWS, waiting: 27 }]);

    await open();

    const url: URL = (mockGet.mock.calls[0]?.[0] as { url: URL }).url;
    expect(new globalThis.URL(url.toString()).pathname).toMatch(
      /\/admin\/email\/sent-to-all-users$/,
    );
    const text: string = pageText();
    expect(text).toContain("Maintenance on Sunday");
    expect(text).toContain("Ada Smith");
    expect(text).toContain("1,480");
    expect(text).toContain("27");
    expect(
      screen.queryByTestId("emails-to-all-users-waits"),
    ).not.toBeInTheDocument();
  });

  test("say why the mail server takes none for now, and when it is tried again", async () => {
    respond([
      {
        ...NEWS,
        waiting: 27,
        waitsBecause: "Connection refused",
        waitsUntil: "2026-12-04T12:48:30.000Z",
      },
    ]);

    await open();

    const note: string = withoutIsolateMarks(
      screen.getByTestId("emails-to-all-users-waits").textContent || "",
    );
    expect(note).toContain("Last error: Connection refused");
    expect(note).toContain("Next try: ");
  });

  test("say who did not get one, and why", async () => {
    respond([
      {
        ...NEWS,
        failed: 101,
        leftOut: [
          {
            email: "ada@example.com",
            why: "550 5.1.1 No such user",
            mayHaveIt: false,
          },
          { email: "bob@example.com", why: null, mayHaveIt: true },
        ],
      },
    ]);

    await open();
    fireEvent.click(
      screen.getByRole("button", {
        name: EMAILS_TO_ALL_USERS_COPY.whoDidNotGetIt,
      }),
    );
    await settle();

    const people: Array<string> = screen
      .getAllByTestId("emails-to-all-users-left-out")
      .map((person: HTMLElement): string => {
        return withoutIsolateMarks(person.textContent || "");
      });
    expect(people).toEqual([
      "ada@example.comLast error: 550 5.1.1 No such user",
      `bob@example.com${EMAILS_TO_ALL_USERS_COPY.mayHaveArrived}`,
    ]);
    expect(pageText()).toContain("Showing 2 of 101");
  });

  test("are read again while somebody waits, and after another was sent", async () => {
    respond([{ ...NEWS, waiting: 27 }]);
    const page: RenderResult = await open();
    expect(mockGet).toHaveBeenCalledTimes(1);

    respond([{ ...NEWS, sent: 1507 }]);
    await letTimePass(EMAILS_TO_ALL_USERS_REFRESH_MS);
    expect(mockGet).toHaveBeenCalledTimes(2);
    expect(pageText()).toContain("1,507");

    // Nobody waits any more.
    await letTimePass(4 * EMAILS_TO_ALL_USERS_REFRESH_MS);
    expect(mockGet).toHaveBeenCalledTimes(2);

    page.rerender(card(1));
    await settle();
    expect(mockGet).toHaveBeenCalledTimes(3);
  });

  test("none yet, or could not be read", async () => {
    respond([]);
    const page: RenderResult = await open();
    // The table draws it without its full stop.
    expect(pageText()).toContain(
      EMAILS_TO_ALL_USERS_COPY.noEmailsYet.replace(/\.$/, ""),
    );

    mockGet.mockResolvedValue(
      new HTTPErrorResponse(
        500,
        { message: "PostgreSQL is not connected" } as JSONObject,
        {},
      ),
    );
    page.rerender(card(1));
    await settle();
    expect(pageText()).toContain("PostgreSQL is not connected");
  });
});
