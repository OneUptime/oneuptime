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
 * THE REPLICAS OF EACH GLOBAL PROBE, ON HEALTH > GLOBAL PROBES (#12956).
 *
 * OneUptime Health's findings about a probe's replicas send the master
 * admin to Health > Global Probes, which showed each probe's name, status
 * and version only. Its Replicas card lists each replica of each global
 * probe that reported in the last 5 minutes, with what it reported - its
 * release, when it last reported and since when it runs, its checks,
 * browser checks and device polls running of how many it may, the results
 * waiting and dropped, its longest stall, its memory, ping and browser -
 * and marks the number a finding is about. The fleet is what the server
 * answers, stood in for.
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

import { FLEET_API_ROUTE } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/Fleet";
import GlobalProbeReplicas from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/GlobalProbeReplicas";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import {
  FleetGlobalProbe,
  InstallationFleet,
} from "../../../Types/InstallationHealth/InstallationFleet";
import { JSONObject } from "../../../Types/JSON";
import { ProbeReplicaIssueKind } from "../../../Types/Probe/ProbeReplicaDiagnostics";
import {
  ProbeReplicaFacts,
  ProbeReplicaPing,
} from "../../../Types/Probe/ProbeReplicaFacts";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

const ADMIN: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src",
);

async function englishInstance(): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: {
        translation: JSON.parse(
          fs.readFileSync(path.join(ADMIN, "Locales/en.json"), "utf8"),
        ) as Record<string, unknown>,
      },
    },
    interpolation: { escapeValue: false },
  });

  return instance;
}

const FRANKFURT: string = "aaaaaaaa-0000-4000-8000-0000000000aa";
const TOKYO: string = "cccccccc-0000-4000-8000-0000000000cc";

// A replica that runs well: nothing waits, nothing dropped, it pings and runs a browser.
function replica(
  instanceId: string,
  data: Partial<ProbeReplicaFacts> = {},
): ProbeReplicaFacts {
  return {
    instanceId: instanceId,
    hostname: instanceId,
    version: "18.4.0",
    reportedAt: new Date(Date.now() - 30 * 1000).toISOString(),
    startedAt: new Date(Date.now() - 2 * 60 * 60 * 1000).toISOString(),
    monitoringWorkers: 4,
    monitorFetchLimit: 50,
    monitorSlotsUsed: 12,
    monitorSlotsTotal: 40,
    syntheticSlotsUsed: 1,
    syntheticSlotsTotal: 4,
    syntheticWaiting: 0,
    syntheticRefused: 0,
    devicePollSlotsUsed: 0,
    devicePollSlotsTotal: 0,
    resultsQueued: 2,
    resultsDropped: 0,
    longestStallMs: 120,
    rssBytes: 800 * 1000 * 1000,
    heapUsedBytes: 250 * 1000 * 1000,
    ping: ProbeReplicaPing.Native,
    pingError: null,
    browserReady: true,
    browserError: null,
    devShmFreeBytes: 512 * 1000 * 1000,
    issues: [],
    ...data,
  };
}

function probe(
  id: string,
  name: string,
  replicas: Array<ProbeReplicaFacts>,
): FleetGlobalProbe {
  return {
    id: id,
    name: name,
    lastAlive: new Date().toISOString(),
    checksLateSince: null,
    checksLastLateAt: null,
    checksLastLateDueAt: null,
    devicePollsLateSince: null,
    devicePollsLastLateAt: null,
    devicePollsLastLateDueAt: null,
    version: "18.4.0",
    replicaCount: replicas.length,
    unhealthyReplicaCount: 0,
    load: null,
    autoscaler: null,
    maxReplicas: null,
    replicas: replicas,
  };
}

/*
 * Frankfurt runs three replicas: one runs well, one dropped 340 results
 * and stalled for 4.2 seconds, one has 12 synthetic checks waiting for a
 * browser. Tokyo has none that reported.
 */
function fleet(): InstallationFleet {
  return {
    checkedAt: new Date().toISOString(),
    installKind: "kubernetes",
    serverVersion: "18.4.0",
    globalProbes: [
      probe(FRANKFURT, "Frankfurt", [
        replica("probe-frankfurt-0"),
        replica("probe-frankfurt-1", {
          resultsQueued: 7,
          resultsDropped: 340,
          longestStallMs: 4200,
          issues: [
            ProbeReplicaIssueKind.BatcherDrops,
            ProbeReplicaIssueKind.HighEventLoopDrift,
          ],
        }),
        replica("probe-frankfurt-2", {
          syntheticSlotsUsed: 4,
          syntheticWaiting: 12,
          issues: [ProbeReplicaIssueKind.SyntheticSaturated],
        }),
      ]),
      probe(TOKYO, "Tokyo", []),
    ],
    globalRunners: [],
  };
}

function answerWith(answer: InstallationFleet | HTTPErrorResponse): void {
  mockGet.mockImplementation(async (): Promise<unknown> => {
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

async function open(): Promise<void> {
  const instance: i18n = await englishInstance();

  render(
    <I18nextProvider i18n={instance}>
      <MemoryRouter>
        <GlobalProbeReplicas />
      </MemoryRouter>
    </I18nextProvider>,
  );

  await flush();
}

// Each run of spaces as one plain space: a value keeps its unit with a no-break space.
const text: (element: HTMLElement) => string = (
  element: HTMLElement,
): string => {
  return withoutIsolateMarks(element.textContent || "").replace(/\s+/g, " ");
};

// A fact of a replica: its value, and how it is marked.
function factOf(
  instanceId: string,
  fact: string,
): { value: string; mark: string | undefined } {
  const element: HTMLElement = within(
    screen.getByTestId(`global-probe-replica-${instanceId}`),
  ).getByTestId(`global-probe-replica-${fact}`);

  return {
    value: text(element),
    mark: element.dataset["mark"],
  };
}

beforeEach(() => {
  mockGet.mockReset();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the replicas of each global probe", () => {
  test("are read from the fleet's route", async () => {
    answerWith(fleet());

    await open();

    expect(mockGet).toHaveBeenCalledTimes(1);
    expect(
      new globalThis.URL(
        (mockGet.mock.calls[0]![0] as { url: URL }).url.toString(),
      ).pathname.endsWith(FLEET_API_ROUTE),
    ).toBe(true);
  });

  test("for a global probe with three replicas, each is listed with its hostname, version, slots and dropped results", async () => {
    answerWith(fleet());

    await open();

    const frankfurt: HTMLElement = screen.getByTestId(
      `global-probe-replicas-${FRANKFURT}`,
    );

    expect(text(frankfurt)).toContain("Frankfurt");
    expect(
      text(within(frankfurt).getByTestId("global-probe-replica-count")),
    ).toBe("3 replicas");
    expect(
      text(within(frankfurt).getByTestId("global-probe-replicas-in-trouble")),
    ).toBe("2 in trouble");

    expect(
      within(frankfurt)
        .getAllByTestId("global-probe-replica-host")
        .map((host: HTMLElement): string => {
          return text(host);
        }),
    ).toEqual(["probe-frankfurt-0", "probe-frankfurt-1", "probe-frankfurt-2"]);

    for (const instanceId of [
      "probe-frankfurt-0",
      "probe-frankfurt-1",
      "probe-frankfurt-2",
    ]) {
      expect(factOf(instanceId, "version").value).toBe("Version18.4.0");
      expect(factOf(instanceId, "last-seen").value).toContain("Last seen");
      expect(factOf(instanceId, "running-since").value).toContain(
        "Running since",
      );
    }

    expect(factOf("probe-frankfurt-0", "checks")).toEqual({
      value: "Checks12 of 40",
      mark: "none",
    });
    expect(factOf("probe-frankfurt-0", "results-dropped")).toEqual({
      value: "Results dropped0",
      mark: "none",
    });
    expect(factOf("probe-frankfurt-1", "results-waiting")).toEqual({
      value: "Results waiting to be sent7",
      mark: "none",
    });
  });

  test("marks the number a finding is about: results dropped in red, a stall and checks waiting in amber", async () => {
    answerWith(fleet());

    await open();

    expect(factOf("probe-frankfurt-1", "results-dropped")).toEqual({
      value: "Results dropped340Needs attention",
      mark: "lost",
    });
    expect(factOf("probe-frankfurt-1", "longest-stall")).toEqual({
      value: "Longest stall4.2 sNeeds attention",
      mark: "trouble",
    });
    expect(factOf("probe-frankfurt-2", "browser-checks")).toEqual({
      value: "Browser checks4 of 412 waitingNeeds attention",
      mark: "trouble",
    });
    // What runs well is not marked.
    expect(factOf("probe-frankfurt-2", "results-dropped").mark).toBe("none");
    expect(factOf("probe-frankfurt-0", "longest-stall")).toEqual({
      value: "Longest stall0.1 s",
      mark: "none",
    });
  });

  test("says a replica cannot ping, or runs Ping monitors over TCP port 80 instead, and why", async () => {
    const answer: InstallationFleet = fleet();

    answer.globalProbes![0]!.replicas = [
      replica("probe-frankfurt-0", {
        ping: ProbeReplicaPing.Fallback,
        pingError: "socket: Operation not permitted",
        issues: [ProbeReplicaIssueKind.IcmpUnavailable],
      }),
      replica("probe-frankfurt-1", {
        browserReady: false,
        browserError: "Chromium is not installed",
        devShmFreeBytes: 64 * 1000 * 1000,
        issues: [
          ProbeReplicaIssueKind.PlaywrightNotReady,
          ProbeReplicaIssueKind.LowDevShm,
        ],
      }),
    ];
    answerWith(answer);

    await open();

    expect(factOf("probe-frankfurt-0", "ping")).toEqual({
      value:
        "PingOver TCP port 80 insteadsocket: Operation not permittedNeeds attention",
      mark: "trouble",
    });
    expect(factOf("probe-frankfurt-1", "ping")).toEqual({
      value: "PingPings with ICMP",
      mark: "none",
    });
    expect(factOf("probe-frankfurt-1", "browser")).toEqual({
      value:
        "BrowserNot readyChromium is not installed64 MB free in /dev/shmNeeds attention",
      mark: "trouble",
    });
  });

  test("a probe none of whose replicas reported says so", async () => {
    answerWith(fleet());

    await open();

    const tokyo: HTMLElement = screen.getByTestId(
      `global-probe-replicas-${TOKYO}`,
    );

    expect(text(tokyo)).toBe(
      "TokyoNo replica of it reported in the last 5 minutes.",
    );
  });

  test("says when the global probes could not be read", async () => {
    const answer: InstallationFleet = fleet();

    answer.globalProbes = null;
    answerWith(answer);

    await open();

    expect(
      screen.getByTestId("global-probe-replicas-not-read"),
    ).toHaveTextContent("The global probes could not be read.");
  });

  test("with no global probe, draws nothing: the table above says so", async () => {
    const answer: InstallationFleet = fleet();

    answer.globalProbes = [];
    answerWith(answer);

    await open();

    expect(screen.queryByText("Replicas")).toBeNull();
    expect(screen.queryByTestId("global-probe-replicas")).toBeNull();
  });

  test("says what failed when the server cannot be reached, and reads it again", async () => {
    // A gateway's own failure, which no message explains.
    answerWith(new HTTPErrorResponse(502, {}, {}));

    await open();

    expect(
      screen.getByText("The replicas could not be read."),
    ).toBeInTheDocument();

    answerWith(fleet());

    await act(async () => {
      screen.getByTestId("refresh-button").click();
    });
    await flush();

    expect(
      screen.getByTestId(`global-probe-replicas-${FRANKFURT}`),
    ).toBeVisible();
  });

  test("says why, in the server's words, when the server explains", async () => {
    answerWith(new HTTPErrorResponse(500, { message: "Busy" }, {}));

    await open();

    expect(screen.getByText("Busy")).toBeInTheDocument();
  });
});

describe("Health > Global Probes", () => {
  test("draws the Replicas card below its table", () => {
    const source: string = fs.readFileSync(
      path.join(ADMIN, "Pages/Health/Probes.tsx"),
      "utf8",
    );

    expect(source).toContain(
      'import GlobalProbeReplicas from "./GlobalProbeReplicas";',
    );
    expect(source.indexOf("<GlobalProbeReplicas />")).toBeGreaterThan(
      source.indexOf("</ModelTable>") === -1
        ? source.indexOf("userPreferencesKey=")
        : source.indexOf("</ModelTable>"),
    );
  });
});
