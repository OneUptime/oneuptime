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
import React from "react";
import ServerSendingTopAlert, {
  getServerSendingAlert,
  ServerSendingAlertKind,
} from "../../../UI/Components/ServerSending/ServerSendingTopAlert";
import ServerSendingStatusLoader from "../../../UI/Utils/ServerSending";
import API from "../../../UI/Utils/API/API";
import User from "../../../UI/Utils/User";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import {
  ServerHealthFindingCounts,
  ServerSendingChannel,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "../../../Types/ServerSending/ServerSendingStatus";

/*
 * ONEUPTIME HEALTH FINDS SOMETHING TO FIX, ON EVERY PAGE (#12790).
 *
 * A master admin spends the day in the Dashboard, not the Admin Dashboard:
 * a failed migration or ClickHouse refusing inserts waited there until
 * someone thought to look. While the Workers' latest check finds something
 * to fix, the banner says how many, names the first, and opens OneUptime
 * Health - after what the server cannot send, one banner at a time, and
 * only while it lasts: something to watch alone, or nothing, draws none,
 * and nobody but a master admin reads it.
 */

type FetchSpy = SpyInstance<
  (...args: Parameters<typeof API.fetch>) => ReturnType<typeof API.fetch>
>;

const HEALTH: Route = new Route("/admin/health");

const health: (
  data: Partial<ServerHealthFindingCounts>,
) => ServerHealthFindingCounts = (
  data: Partial<ServerHealthFindingCounts>,
): ServerHealthFindingCounts => {
  return {
    fixCount: 0,
    warnCount: 0,
    worstTitle: null,
    checkedAt: "2026-12-05T10:00:00.000Z",
    ...data,
  };
};

const answer: (data: {
  email?: ServerSendingState;
  health?: ServerHealthFindingCounts | null;
}) => ServerSendingStatusAnswer = (data: {
  email?: ServerSendingState;
  health?: ServerHealthFindingCounts | null;
}): ServerSendingStatusAnswer => {
  const email: ServerSendingState = data.email || ServerSendingState.Working;

  return {
    channels: [
      {
        channel: ServerSendingChannel.Email,
        state: email,
        hasWorked: email === ServerSendingState.Working,
        lastWorkedAt: null,
        failingSince: null,
        lastFailure: null,
        setUpProblem: email === ServerSendingState.NotSetUp ? "Not set." : null,
      },
    ],
    globalProbes: null,
    ...(data.health !== undefined ? { health: data.health } : {}),
  };
};

// An answer to draw, or undefined: the one the page reads.
const draw: (
  value: ServerSendingStatusAnswer | null | undefined,
  healthLink?: Route | undefined,
) => void = (
  value: ServerSendingStatusAnswer | null | undefined,
  healthLink?: Route | undefined,
): void => {
  render(
    <ServerSendingTopAlert
      emailSettingsLink={new Route("/admin/settings/smtp")}
      globalProbesLink={new Route("/admin/settings/probes")}
      healthLink={healthLink}
      answer={value}
    />,
  );
};

const respond: (value: ServerSendingStatusAnswer) => never = (
  value: ServerSendingStatusAnswer,
): never => {
  return new HTTPResponse<JSONObject>(
    200,
    JSON.parse(JSON.stringify(value)) as JSONObject,
    {},
  ) as never;
};

beforeEach(() => {
  ServerSendingStatusLoader.clear();
});

afterEach(() => {
  cleanup();
  ServerSendingStatusLoader.clear();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("what the banner says of OneUptime Health", () => {
  test("something to fix: how many and the first, after what cannot be sent", () => {
    const toFix: ServerHealthFindingCounts = health({
      fixCount: 2,
      warnCount: 3,
      worstTitle: "Migrations",
    });

    expect(getServerSendingAlert(answer({ health: toFix }))).toEqual({
      kind: ServerSendingAlertKind.HealthNeedsFixing,
      fixCount: 2,
      worstTitle: "Migrations",
    });
    expect(
      getServerSendingAlert(
        answer({ email: ServerSendingState.NotSetUp, health: toFix }),
      )?.kind,
    ).toBe(ServerSendingAlertKind.EmailNotSetUp);
  });

  test("only things to watch, nothing, or no check kept: no banner", () => {
    expect(
      getServerSendingAlert(answer({ health: health({ warnCount: 4 }) })),
    ).toBeNull();
    expect(getServerSendingAlert(answer({ health: health({}) }))).toBeNull();
    expect(getServerSendingAlert(answer({ health: null }))).toBeNull();
    expect(getServerSendingAlert(answer({}))).toBeNull();
  });

  test("several: how many, the first and how many more, and Open OneUptime Health", () => {
    draw(
      answer({ health: health({ fixCount: 3, worstTitle: "Migrations" }) }),
      HEALTH,
    );

    expect(screen.getByTestId("server-sending-alert")).toHaveAttribute(
      "data-kind",
      ServerSendingAlertKind.HealthNeedsFixing,
    );
    expect(
      screen.getByText("OneUptime Health: 3 things need fixing"),
    ).toBeInTheDocument();
    expect(
      screen.getByText("Migrations and 2 others.", { exact: false }),
    ).toBeInTheDocument();

    const action: HTMLElement = screen.getByTestId(
      "server-sending-alert-action",
    );

    expect(action).toHaveTextContent("Open OneUptime Health");
    expect(action.getAttribute("href")).toContain("/admin/health");
  });

  test("one: the thing itself", () => {
    draw(
      answer({ health: health({ fixCount: 1, worstTitle: "Certificate" }) }),
      HEALTH,
    );

    expect(
      screen.getByText("OneUptime Health: 1 thing needs fixing"),
    ).toBeInTheDocument();
    expect(
      screen.getByText("Certificate.", { exact: false }),
    ).toBeInTheDocument();
  });

  test("a page that names no OneUptime Health - OneUptime Health itself - draws none", () => {
    draw(
      answer({ health: health({ fixCount: 1, worstTitle: "Certificate" }) }),
    );

    expect(screen.queryByTestId("server-sending-alert")).toBeNull();
  });
});

describe("who reads it, and for how long", () => {
  test("a project member is never asked, and never shown it", async () => {
    jest.spyOn(User, "isMasterAdmin").mockReturnValue(false);
    const fetch: FetchSpy = jest
      .spyOn(API, "fetch")
      .mockResolvedValue(
        respond(answer({ health: health({ fixCount: 2, worstTitle: "X" }) })),
      );

    await act(async () => {
      draw(undefined, HEALTH);
    });

    expect(fetch).not.toHaveBeenCalled();
    expect(screen.queryByTestId("server-sending-alert")).toBeNull();
  });

  test("a page left open reads it again every 5 minutes: gone once fixed, without a reload", async () => {
    jest.useFakeTimers();
    jest.spyOn(User, "isMasterAdmin").mockReturnValue(true);
    const fetch: FetchSpy = jest
      .spyOn(API, "fetch")
      .mockResolvedValueOnce(
        respond(
          answer({
            health: health({ fixCount: 1, worstTitle: "Certificate" }),
          }),
        ),
      )
      .mockResolvedValueOnce(respond(answer({ health: health({}) })));

    await act(async () => {
      draw(undefined, HEALTH);
    });

    expect(screen.getByTestId("server-sending-alert")).toBeInTheDocument();

    await act(async () => {
      jest.advanceTimersByTime(ServerSendingStatusLoader.READ_AGAIN_EVERY_MS);
    });

    expect(fetch).toHaveBeenCalledTimes(2);
    expect(screen.queryByTestId("server-sending-alert")).toBeNull();
  });
});
