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
import ServerImpactBanner, {
  getServerImpactAreaOfPath,
  SERVER_IMPACT_COPY,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ServerImpact/ServerImpactBanner";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import {
  PROJECT_SERVER_IMPACT_API_PATH,
  SERVER_IMPACT_READ_AGAIN_SHOWN_MS,
  ServerImpactArea,
} from "../../../Types/ServerSending/ProjectServerImpact";
import API from "../../../UI/Utils/API/API";
import Navigation from "../../../UI/Utils/Navigation";

/*
 * WHEN THIS SERVER IS BEHIND ON WHAT A PAGE SHOWS (#12798).
 *
 * A project's members debugged their own collector while ClickHouse
 * refused telemetry, and read monitors checked late as checked on time.
 * Now the pages it is about say so, quietly, since when and that the
 * server's admin has been told - only while it lasts, and gone within
 * seconds without a reload once it is over. Never anywhere else, and never
 * on OneUptime Cloud.
 */

interface MutableConfig {
  billingEnabled: boolean;
}

const config: MutableConfig = { billingEnabled: false };

(
  globalThis as unknown as { __serverImpactBannerConfig: MutableConfig }
).__serverImpactBannerConfig = config;

/*
 * The banner is a self-hosted server's: on OneUptime Cloud (BILLING_ENABLED)
 * it asks nothing and draws nothing (useServerImpact). The suite is a
 * self-hosted server whatever config.env it runs with - CI's turns billing
 * on - and BILLING_ENABLED is read when the module loads, so it is a getter
 * here, switchable per test, for the test that is the Cloud.
 */
jest.mock("../../../UI/Config", () => {
  const mocked: Record<string, unknown> = {
    ...(jest.requireActual("../../../UI/Config") as Record<string, unknown>),
  };

  Object.defineProperty(mocked, "BILLING_ENABLED", {
    get: (): boolean => {
      return Boolean(
        (
          globalThis as unknown as {
            __serverImpactBannerConfig: MutableConfig | undefined;
          }
        ).__serverImpactBannerConfig?.billingEnabled,
      );
    },
  });

  return mocked;
});

type FetchSpy = SpyInstance<
  (...args: Parameters<typeof API.fetch>) => ReturnType<typeof API.fetch>
>;

const PROJECT_ID: string = "12798000-4444-4444-8444-444444444444";
const SINCE: string = "2026-12-06T14:05:00.000Z";

const at: (path: string) => void = (path: string): void => {
  jest
    .spyOn(Navigation, "getCurrentPath")
    .mockReturnValue(new Route(`/dashboard/${PROJECT_ID}${path}`));
};

const answer: (value: JSONObject | "refused") => never = (
  value: JSONObject | "refused",
): never => {
  return (
    value === "refused"
      ? new HTTPErrorResponse(404, { error: "Not found" }, {})
      : new HTTPResponse<JSONObject>(200, value, {})
  ) as never;
};

const behind: (area: ServerImpactArea) => JSONObject = (
  area: ServerImpactArea,
): JSONObject => {
  return {
    telemetryDelayed: null,
    notificationsDelayed: null,
    monitorsCheckedLate: null,
    [area]: { since: SINCE },
  };
};

const NOT_BEHIND: JSONObject = {
  telemetryDelayed: null,
  notificationsDelayed: null,
  monitorsCheckedLate: null,
};

// Lets the read's answer reach the page.
const settle: () => Promise<void> = async (): Promise<void> => {
  await act(async (): Promise<void> => {
    for (let i: number = 0; i < 5; i++) {
      await Promise.resolve();
    }
  });
};

beforeEach(() => {
  config.billingEnabled = false;
  sessionStorage.setItem("current_project_id", PROJECT_ID);
});

afterEach(() => {
  cleanup();
  sessionStorage.clear();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("which pages are told", () => {
  test.each([
    ["/logs", ServerImpactArea.Telemetry],
    ["/traces/view/abc", ServerImpactArea.Telemetry],
    ["/metrics", ServerImpactArea.Telemetry],
    ["/exceptions", ServerImpactArea.Telemetry],
    ["/profiles", ServerImpactArea.Telemetry],
    ["/incidents", ServerImpactArea.Notifications],
    ["/alerts", ServerImpactArea.Notifications],
    ["/on-call-duty/policies", ServerImpactArea.Notifications],
    ["/monitors", ServerImpactArea.Monitors],
  ])("%s", (path: string, area: ServerImpactArea) => {
    expect(getServerImpactAreaOfPath(`/dashboard/${PROJECT_ID}${path}`)).toBe(
      area,
    );
  });

  test.each(["/home", "/settings/members", "/status-pages", "/workflows"])(
    "not %s",
    (path: string) => {
      expect(
        getServerImpactAreaOfPath(`/dashboard/${PROJECT_ID}${path}`),
      ).toBeNull();
    },
  );
});

describe("the banner", () => {
  test("Logs while telemetry is stored late: since when, and that the admin has been told", async () => {
    at("/logs");

    const fetch: FetchSpy = jest
      .spyOn(API, "fetch")
      .mockResolvedValue(answer(behind(ServerImpactArea.Telemetry)));

    render(<ServerImpactBanner />);
    await settle();

    const banner: HTMLElement = screen.getByTestId("server-impact-alert");

    expect(banner).toHaveAttribute("data-area", ServerImpactArea.Telemetry);
    expect(banner).toHaveTextContent(
      "OneUptime is behind on storing telemetry since",
    );
    expect(banner).toHaveTextContent(
      "New logs, traces and metrics may appear late. Your server's admin has been told.",
    );
    expect(banner.textContent).not.toContain("{{time}}");
    expect(banner.textContent).not.toContain("ClickHouse");

    // Asked for the project the member is in.
    const request: Parameters<typeof API.fetch>[0] = fetch.mock
      .calls[0]![0] as Parameters<typeof API.fetch>[0];

    expect(request.url.toString()).toContain(PROJECT_SERVER_IMPACT_API_PATH);
    expect(request.headers).toEqual({ tenantid: PROJECT_ID });
  });

  test("Incidents and Monitors say their own", async () => {
    at("/incidents");
    jest
      .spyOn(API, "fetch")
      .mockResolvedValue(answer(behind(ServerImpactArea.Notifications)));

    render(<ServerImpactBanner />);
    await settle();

    expect(screen.getByTestId("server-impact-alert")).toHaveTextContent(
      "Pages and notifications may arrive late.",
    );

    cleanup();
    jest.restoreAllMocks();
    at("/monitors");
    jest
      .spyOn(API, "fetch")
      .mockResolvedValue(answer(behind(ServerImpactArea.Monitors)));

    render(<ServerImpactBanner />);
    await settle();

    expect(screen.getByTestId("server-impact-alert")).toHaveTextContent(
      "OneUptime is checking monitors late since",
    );
  });

  test("a page another delay is not about, or a page no delay is about: nothing", async () => {
    at("/logs");
    jest
      .spyOn(API, "fetch")
      .mockResolvedValue(answer(behind(ServerImpactArea.Monitors)));

    render(<ServerImpactBanner />);
    await settle();

    expect(screen.queryByTestId("server-impact-alert")).toBeNull();

    cleanup();
    jest.restoreAllMocks();
    at("/home");

    const fetch: FetchSpy = jest
      .spyOn(API, "fetch")
      .mockResolvedValue(answer(behind(ServerImpactArea.Telemetry)));

    render(<ServerImpactBanner />);
    await settle();

    expect(screen.queryByTestId("server-impact-alert")).toBeNull();
    // Home is told nothing, so nothing is asked.
    expect(fetch).not.toHaveBeenCalled();
  });

  test("an older server's 404, or a server that is not behind: nothing", async () => {
    at("/logs");
    jest.spyOn(API, "fetch").mockResolvedValue(answer("refused"));

    render(<ServerImpactBanner />);
    await settle();

    expect(screen.queryByTestId("server-impact-alert")).toBeNull();

    cleanup();
    jest.restoreAllMocks();
    at("/logs");
    jest.spyOn(API, "fetch").mockResolvedValue(answer(NOT_BEHIND));

    render(<ServerImpactBanner />);
    await settle();

    expect(screen.queryByTestId("server-impact-alert")).toBeNull();
  });

  test("gone within seconds once it is over, without a reload", async () => {
    jest.useFakeTimers();
    at("/logs");

    const fetch: FetchSpy = jest
      .spyOn(API, "fetch")
      .mockResolvedValue(answer(behind(ServerImpactArea.Telemetry)));

    render(<ServerImpactBanner />);
    await settle();

    expect(screen.getByTestId("server-impact-alert")).toBeInTheDocument();

    fetch.mockResolvedValue(answer(NOT_BEHIND));

    await act(async (): Promise<void> => {
      jest.advanceTimersByTime(SERVER_IMPACT_READ_AGAIN_SHOWN_MS);
    });
    await settle();

    expect(fetch).toHaveBeenCalledTimes(2);
    expect(screen.queryByTestId("server-impact-alert")).toBeNull();
  });

  test.each([
    ["/logs", ServerImpactArea.Telemetry],
    ["/incidents", ServerImpactArea.Notifications],
    ["/monitors", ServerImpactArea.Monitors],
  ])(
    "never on OneUptime Cloud: %s asks nothing and draws nothing while the server is behind",
    async (path: string, area: ServerImpactArea) => {
      config.billingEnabled = true;
      at(path);

      const fetch: FetchSpy = jest
        .spyOn(API, "fetch")
        .mockResolvedValue(answer(behind(area)));

      render(<ServerImpactBanner />);
      await settle();

      expect(screen.queryByTestId("server-impact-alert")).toBeNull();
      expect(fetch).not.toHaveBeenCalled();
    },
  );

  test("every sentence says since when and that the admin has been told", () => {
    for (const sentence of Object.values(SERVER_IMPACT_COPY)) {
      expect(sentence).toContain("since {{time}}");
      expect(sentence).toContain("Your server's admin has been told.");
    }
  });
});
