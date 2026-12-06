import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * ONEUPTIME HEALTH > FLEET (#12966).
 *
 * Every global probe and global Runner on one page, on every edition: its
 * status as the pages it came from show it, its release against the
 * server's, when it was last seen, how many replicas of a probe report and
 * how busy they are, and the findings of OneUptime Health that name it,
 * each opening the overview. Above the table, how many of each report.
 * The fleet and the findings are what the server answers, stood in for.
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

// A self-hosted server, whatever config.env says.
jest.mock("../../../UI/Config", () => {
  const actualConfig: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;

  const mockedConfig: Record<string, unknown> = { ...actualConfig };

  Object.defineProperty(mockedConfig, "BILLING_ENABLED", {
    get: (): boolean => {
      return false;
    },
  });

  return mockedConfig;
});

import HealthFleet, {
  FLEET_API_ROUTE,
  FleetCard,
  getFleetSummary,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/Fleet";
import { INSTALLATION_HEALTH_API_ROUTE } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/InstallationHealthSummary";
import HealthSideMenu from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/SideMenu";
import PageMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/RouteMap";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import { InstallationFleet } from "../../../Types/InstallationHealth/InstallationFleet";
import { JSONObject } from "../../../Types/JSON";
import { ProbeAutoscaler } from "../../../Types/Probe/ProbeDeployment";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

async function englishInstance(): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: {
        translation: JSON.parse(
          fs.readFileSync(path.join(LOCALES_DIR, "en.json"), "utf8"),
        ) as Record<string, unknown>,
      },
    },
    interpolation: { escapeValue: false },
  });

  return instance;
}

const FRANKFURT: string = "aaaaaaaa-0000-4000-8000-0000000000aa";
const TOKYO: string = "cccccccc-0000-4000-8000-0000000000cc";
const RUNNER: string = "bbbbbbbb-0000-4000-8000-0000000000bb";

const minutesAgo: (minutes: number) => string = (minutes: number): string => {
  return new Date(Date.now() - minutes * 60 * 1000).toISOString();
};

/*
 * A Kubernetes install on 18.4.0: Frankfurt reports, on the last release,
 * from three replicas KEDA scales, one of them dropping results; Tokyo
 * stopped reporting an hour ago; the global Runner heartbeats.
 */
function fleet(): InstallationFleet {
  return {
    checkedAt: new Date().toISOString(),
    installKind: "kubernetes",
    serverVersion: "18.4.0",
    globalProbes: [
      {
        id: FRANKFURT,
        name: "Frankfurt",
        lastAlive: minutesAgo(0),
        checksLateSince: null,
        checksLastLateAt: null,
        checksLastLateDueAt: null,
        devicePollsLateSince: null,
        devicePollsLastLateAt: null,
        devicePollsLastLateDueAt: null,
        version: "18.3.0",
        replicaCount: 3,
        unhealthyReplicaCount: 1,
        load: {
          monitorSlotsUsed: 50,
          monitorSlotsTotal: 80,
          syntheticSlotsUsed: 4,
          syntheticSlotsTotal: 4,
          devicePollSlotsUsed: 0,
          devicePollSlotsTotal: 0,
          resultsQueued: 7,
          resultsDropped: 340,
        },
        autoscaler: ProbeAutoscaler.Keda,
        maxReplicas: 10,
        replicas: [],
      },
      {
        id: TOKYO,
        name: "Tokyo",
        lastAlive: minutesAgo(60),
        checksLateSince: null,
        checksLastLateAt: null,
        checksLastLateDueAt: null,
        devicePollsLateSince: null,
        devicePollsLastLateAt: null,
        devicePollsLastLateDueAt: null,
        version: "18.4.0",
        replicaCount: 0,
        unhealthyReplicaCount: 0,
        load: null,
        autoscaler: null,
        maxReplicas: null,
        replicas: [],
      },
    ],
    globalRunners: [
      {
        id: RUNNER,
        name: "Runner",
        lastAlive: minutesAgo(0),
        version: "18.4.0",
      },
    ],
  };
}

// What the overview's findings would say: two name Frankfurt, one Tokyo, one nothing here.
function findings(): JSONObject {
  const finding: (id: string, title: string) => JSONObject = (
    id: string,
    title: string,
  ): JSONObject => {
    return {
      id: id,
      level: "warn",
      title: title,
      words: title,
      fix: null,
      values: {},
      adminPath: null,
      guidePath: null,
      sentence: title,
      fixSentence: null,
    };
  };

  return {
    findings: [
      finding(`global-probe-release-${FRANKFURT}`, "Global probe release"),
      finding(`probe-replica-degraded-${FRANKFURT}`, "Probe replica health"),
      finding(`global-probe-disconnected-${TOKYO}`, "Global probe stopped"),
      finding("postgres-unreachable", "PostgreSQL"),
    ],
    checked: [],
    version: { version: "18.4.0" },
    products: null,
  };
}

function answerWith(data: {
  fleet?: InstallationFleet | HTTPErrorResponse;
  findings?: JSONObject | HTTPErrorResponse;
}): void {
  mockGet.mockImplementation(async (options: unknown): Promise<unknown> => {
    const url: string = (options as { url: URL }).url.toString();
    const answer: InstallationFleet | JSONObject | HTTPErrorResponse =
      url.includes(FLEET_API_ROUTE)
        ? data.fleet || fleet()
        : data.findings || findings();

    return answer instanceof HTTPErrorResponse
      ? answer
      : new HTTPResponse<JSONObject>(
          200,
          JSON.parse(JSON.stringify(answer)) as JSONObject,
          {},
        );
  });
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 10; i++) {
      await Promise.resolve();
    }
  });
}

async function open(
  element: React.ReactElement = <FleetCard />,
): Promise<void> {
  const instance: i18n = await englishInstance();

  render(
    <I18nextProvider i18n={instance}>
      <MemoryRouter>{element}</MemoryRouter>
    </I18nextProvider>,
  );

  await flush();
}

const text: (element: HTMLElement) => string = (
  element: HTMLElement,
): string => {
  return withoutIsolateMarks(element.textContent || "").replace(/\s+/g, " ");
};

beforeEach(() => {
  mockGet.mockReset();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the fleet", () => {
  test("is read from its route, and the findings as the overview reads them", async () => {
    answerWith({});

    await open();

    const paths: Array<string> = mockGet.mock.calls.map(
      (call: Array<unknown>): string => {
        return new globalThis.URL((call[0] as { url: URL }).url.toString())
          .pathname;
      },
    );

    expect(
      paths.some((pathname: string): boolean => {
        return pathname.endsWith(FLEET_API_ROUTE);
      }),
    ).toBe(true);
    expect(
      paths.some((pathname: string): boolean => {
        return pathname.endsWith(INSTALLATION_HEALTH_API_ROUTE);
      }),
    ).toBe(true);
  });

  test("lists every global probe and global Runner, with its kind, status, release and last seen", async () => {
    answerWith({});

    await open();

    const frankfurt: HTMLElement = screen.getByTestId(`fleet-row-${FRANKFURT}`);
    const tokyo: HTMLElement = screen.getByTestId(`fleet-row-${TOKYO}`);
    const runner: HTMLElement = screen.getByTestId(`fleet-row-${RUNNER}`);

    expect(text(frankfurt)).toContain("Frankfurt");
    expect(text(frankfurt)).toContain("Global probe");
    expect(text(frankfurt)).toContain("Connected");
    // An older release than the server's is marked, with how to update it.
    expect(
      within(frankfurt).getByTestId("fleet-release").dataset["release"],
    ).toBe("older");

    expect(text(tokyo)).toContain("Disconnected");
    expect(within(tokyo).getByTestId("fleet-release").dataset["release"]).toBe(
      "same",
    );

    expect(text(runner)).toContain("Global Runner");
    expect(text(runner)).toContain("Connected");
    expect(within(runner).getByTestId("fleet-last-seen")).toBeVisible();
  });

  test("says how many of a probe's replicas report, how many are in trouble, what scales them and how busy they are", async () => {
    answerWith({});

    await open();

    const frankfurt: HTMLElement = screen.getByTestId(`fleet-row-${FRANKFURT}`);

    expect(text(within(frankfurt).getByTestId("fleet-replicas"))).toBe(
      "3 replicas reporting1 in troubleScaled by KEDA, up to 10",
    );
    expect(text(within(frankfurt).getByTestId("fleet-load"))).toBe(
      "Checks: 50 of 80Browser checks: 4 of 4340 results dropped",
    );
  });

  test("marks each row a finding names, opening the overview, where its fix is", async () => {
    answerWith({});

    await open();

    const frankfurt: HTMLElement = screen.getByTestId(`fleet-row-${FRANKFURT}`);
    const links: Array<HTMLElement> = within(
      within(frankfurt).getByTestId("fleet-findings"),
    ).getAllByRole("link");

    expect(
      links.map((link: HTMLElement): string => {
        return text(link);
      }),
    ).toEqual(["Global probe release", "Probe replica health"]);
    expect(links[0]!.getAttribute("href")).toBe(
      (RouteMap[PageMap.HEALTH] as Route).toString(),
    );

    expect(
      text(
        within(screen.getByTestId(`fleet-row-${TOKYO}`)).getByTestId(
          "fleet-findings",
        ),
      ),
    ).toBe("Global probe stopped");
    expect(
      within(screen.getByTestId(`fleet-row-${RUNNER}`)).queryByTestId(
        "fleet-findings",
      ),
    ).toBeNull();
  });

  test("still lists the fleet when the findings cannot be read", async () => {
    answerWith({
      findings: new HTTPErrorResponse(500, { message: "Busy" }, {}),
    });

    await open();

    expect(screen.getByTestId(`fleet-row-${FRANKFURT}`)).toBeVisible();
    expect(screen.queryByTestId("fleet-findings")).toBeNull();
  });

  test("says what could not be read", async () => {
    // A gateway's own failure: the server could not be reached, which no message explains.
    answerWith({
      fleet: new HTTPErrorResponse(502, {}, {}),
    });

    await open();

    expect(text(screen.getByTestId("fleet"))).toContain(
      "The fleet could not be read.",
    );
  });

  test("says why, in the server's words, when the server explains", async () => {
    answerWith({
      fleet: new HTTPErrorResponse(500, { message: "Busy" }, {}),
    });

    await open();

    expect(text(screen.getByTestId("fleet"))).toContain("Busy");
  });

  test("with PostgreSQL unread, says so rather than an empty fleet", async () => {
    answerWith({
      fleet: { ...fleet(), globalProbes: null, globalRunners: null },
    });

    await open();

    expect(screen.getByTestId("fleet-not-read")).toBeVisible();
  });

  test("a list that could not be read is said, beside the other, never left out as if empty", async () => {
    answerWith({
      fleet: { ...fleet(), globalRunners: null },
    });

    await open();

    expect(text(screen.getByTestId("fleet-part-not-read"))).toBe(
      "The global Runners could not be read.",
    );
    expect(screen.getByTestId(`fleet-row-${FRANKFURT}`)).toBeVisible();
    expect(screen.queryByTestId("fleet-summary-runners")).toBeNull();

    cleanup();
    answerWith({
      fleet: { ...fleet(), globalProbes: null, globalRunners: [] },
    });

    await open();

    expect(text(screen.getByTestId("fleet-part-not-read"))).toBe(
      "The global probes could not be read.",
    );
    expect(screen.queryByTestId("fleet-none")).toBeNull();
  });

  test("with nothing to list, says so, and counts nothing", async () => {
    answerWith({
      fleet: { ...fleet(), globalProbes: [], globalRunners: [] },
    });

    await open();

    expect(text(screen.getByTestId("fleet-none"))).toBe(
      "No global probe or global Runner yet.",
    );
    expect(screen.queryByTestId("fleet-summary")).toBeNull();
  });

  // While Runbooks and Code are off, no Runner is listed: never "0 of 0".
  test("a kind with none is not counted above the table", async () => {
    answerWith({
      fleet: { ...fleet(), globalRunners: [] },
    });

    await open();

    expect(text(screen.getByTestId("fleet-summary-probes"))).toBe(
      "1 of 2 global probes connected",
    );
    expect(screen.queryByTestId("fleet-summary-runners")).toBeNull();
    expect(screen.queryByTestId("fleet-part-not-read")).toBeNull();
  });
});

describe("the line above the table", () => {
  test("counts what is connected, what is behind and what runs another release", async () => {
    answerWith({});

    await open();

    expect(text(screen.getByTestId("fleet-summary-probes"))).toBe(
      "1 of 2 global probes connected",
    );
    expect(text(screen.getByTestId("fleet-summary-runners"))).toBe(
      "1 of 1 global Runner connected",
    );
    expect(text(screen.getByTestId("fleet-summary-releases"))).toBe(
      "1 on another release than this server",
    );
    expect(screen.queryByTestId("fleet-summary-behind")).toBeNull();
  });

  test("counts a probe behind as connected, and behind", () => {
    const behind: InstallationFleet = fleet();
    const now: Date = new Date();

    behind.globalProbes![0] = {
      ...behind.globalProbes![0]!,
      checksLateSince: minutesAgo(20),
      checksLastLateAt: minutesAgo(0),
      checksLastLateDueAt: minutesAgo(15),
    };

    expect(getFleetSummary(behind, now)).toEqual({
      probes: 2,
      probesConnected: 1,
      probesBehind: 1,
      runners: 1,
      runnersConnected: 1,
      onAnotherRelease: 1,
    });
  });
});

describe("the page", () => {
  test("is OneUptime Health > Fleet, and the Health menu opens it", async () => {
    answerWith({});

    await open(<HealthFleet />);

    expect(screen.getByTestId("fleet")).toBeVisible();
    expect((RouteMap[PageMap.HEALTH_FLEET] as Route).toString()).toBe(
      "/admin/health/fleet",
    );

    cleanup();
    await open(<HealthSideMenu />);

    expect(screen.getByText("Fleet").closest("a")).toHaveAttribute(
      "href",
      "/admin/health/fleet",
    );
  });

  // Beside the global probes, in the Overview the menu opens on.
  test("is in the Health menu, after Global Probes", async () => {
    await open(<HealthSideMenu />);

    const probes: HTMLElement = screen
      .getByText("Global Probes")
      .closest("a") as HTMLElement;
    const fleetLink: HTMLElement = screen
      .getByText("Fleet")
      .closest("a") as HTMLElement;

    expect(
      probes.compareDocumentPosition(fleetLink) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });
});
