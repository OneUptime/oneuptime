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
  within,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Probe replicas, on the Global Probes page of every edition (#12791).
 *
 * A probe's findings name its copies by hostname. The card lists each
 * copy of each connected probe (GET /admin/health/probe-replicas): its
 * hostname, the version it runs, when it last reported, and what is wrong
 * with it, in words. It says so when PostgreSQL or Valkey does not answer,
 * when no probe is connected, and when the answer could not be read.
 *
 * The admin API is a stand-in; the English locale is the real one.
 */

const mockGet: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockGet(...args);
      },
      // The message the error states, as the real one reads it.
      getFriendlyMessage: (err: unknown): string => {
        const message: unknown = (err as { message?: unknown } | null)?.message;

        return typeof message === "string" ? message : String(err);
      },
    },
  };
});

import ProbeReplicas, {
  PROBE_REPLICAS_API_ROUTE,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/ProbeReplicas";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { ONEUPTIME_HEALTH_GUIDES } from "../../../Types/InstallationHealth/InstallationHealthGuides";
import { JSONObject } from "../../../Types/JSON";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

const EN_LOCALE: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales/en.json",
);

async function english(): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: {
        translation: JSON.parse(fs.readFileSync(EN_LOCALE, "utf8")) as Record<
          string,
          unknown
        >,
      },
    },
    interpolation: { escapeValue: false },
  });

  return instance;
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 8; i++) {
      await Promise.resolve();
    }
  });
}

const answer: (data: JSONObject) => HTTPResponse<JSONObject> = (
  data: JSONObject,
): HTTPResponse<JSONObject> => {
  return new HTTPResponse<JSONObject>(200, data, {});
};

const FLEET: JSONObject = {
  checked: true,
  probes: [
    {
      probeId: "p-1",
      probeName: "US-East",
      replicas: [
        {
          instanceId: "a",
          hostname: "probe-one-aaaa",
          version: "18.4.0",
          reportedAt: "2026-12-04T10:00:00.000Z",
          issues: [],
        },
        {
          instanceId: "b",
          hostname: "probe-one-bbbb",
          version: null,
          reportedAt: "2026-12-04T10:00:00.000Z",
          issues: ["batcher_drops", "high_event_loop_drift"],
        },
      ],
    },
    { probeId: "p-2", probeName: "US-West", replicas: [] },
  ],
};

async function renderCard(): Promise<void> {
  const instance: i18n = await english();

  render(
    <I18nextProvider i18n={instance}>
      <ProbeReplicas />
    </I18nextProvider>,
  );

  await flush();
}

beforeEach(() => {
  mockGet.mockReset();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("Probe replicas", () => {
  test("asks the probe replicas route, and draws the card's lines while it waits", async () => {
    mockGet.mockReturnValue(new Promise<never>((): void => {}));

    const instance: i18n = await english();

    render(
      <I18nextProvider i18n={instance}>
        <ProbeReplicas />
      </I18nextProvider>,
    );

    expect(screen.getByText("Probe replicas")).toBeInTheDocument();
    expect(screen.getByTestId("probe-replicas-skeleton")).toBeInTheDocument();

    const url: URL = (mockGet.mock.calls[0]?.[0] as { url: URL }).url;
    const pathname: string = new globalThis.URL(url.toString()).pathname;

    expect(pathname.slice(pathname.indexOf("/admin/health/"))).toBe(
      PROBE_REPLICAS_API_ROUTE,
    );
  });

  test("lists each copy of each probe with its hostname, version, last report and what is wrong with it", async () => {
    mockGet.mockResolvedValue(answer(FLEET));

    await renderCard();

    const probes: Array<HTMLElement> = screen.getAllByTestId(
      "probe-replicas-probe",
    );

    expect(probes).toHaveLength(2);
    expect(probes[0]).toHaveTextContent("US-East");

    const copies: Array<HTMLElement> = within(
      probes[0] as HTMLElement,
    ).getAllByTestId("probe-replica");

    expect(copies).toHaveLength(2);

    const healthy: HTMLElement = copies[0] as HTMLElement;

    expect(healthy).toHaveTextContent("probe-one-aaaa");
    expect(healthy).toHaveTextContent("Version 18.4.0");
    expect(healthy).toHaveTextContent(/Last report .+/);
    expect(
      within(healthy).getByTestId("probe-replica-issues"),
    ).toHaveTextContent("Nothing wrong");

    const troubled: HTMLElement = copies[1] as HTMLElement;
    const issues: HTMLElement = within(troubled).getByTestId(
      "probe-replica-issues",
    );

    expect(troubled).toHaveTextContent("probe-one-bbbb");
    expect(issues).toHaveTextContent("Dropped results");
    expect(issues).toHaveTextContent("Short of CPU");
    expect(issues).not.toHaveTextContent("Nothing wrong");
    // A version it did not report is the empty mark, not "Version".
    expect(
      within(troubled).getByTestId("probe-replica-version"),
    ).not.toHaveTextContent("Version");

    // A connected probe none of whose copies reported says so.
    expect(probes[1]).toHaveTextContent("US-West");
    expect(probes[1]).toHaveTextContent(
      "No copy of it reported in the last 5 minutes.",
    );
  });

  test("says when no probe is connected", async () => {
    mockGet.mockResolvedValue(answer({ checked: true, probes: [] }));

    await renderCard();

    expect(screen.getByTestId("probe-replicas-none")).toHaveTextContent(
      "No probe is connected.",
    );
  });

  test("says when PostgreSQL or Valkey does not answer", async () => {
    mockGet.mockResolvedValue(answer({ checked: false, probes: [] }));

    await renderCard();

    expect(screen.getByTestId("probe-replicas-not-checked")).toHaveTextContent(
      "PostgreSQL or Valkey does not answer, so the probes' copies could not be read.",
    );
  });

  test("an error says why, and Refresh reads them again", async () => {
    mockGet.mockResolvedValueOnce(
      new HTTPErrorResponse(
        500,
        { error: "The server did not answer in 30 seconds." },
        {},
      ),
    );
    mockGet.mockResolvedValueOnce(answer(FLEET));

    await renderCard();

    expect(
      screen.getByText("The server did not answer in 30 seconds.", {
        exact: false,
      }),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("refresh-button"));
    await flush();

    expect(mockGet).toHaveBeenCalledTimes(2);
    expect(screen.getAllByTestId("probe-replica")).toHaveLength(2);
  });

  test("a copy the answer says nothing more of draws no facts", async () => {
    mockGet.mockResolvedValue(answer(FLEET));

    await renderCard();

    expect(screen.queryByTestId("global-probe-replica-facts")).toBeNull();
  });

  test("links the probe replica health guide", async () => {
    mockGet.mockResolvedValue(answer(FLEET));

    await renderCard();

    expect(screen.getByText("Read the guide").closest("a")).toHaveAttribute(
      "href",
      expect.stringContaining(ONEUPTIME_HEALTH_GUIDES.probeReplicaHealth),
    );
  });
});

/*
 * Under each copy, what it reported (#12956): its checks, browser checks
 * and device polls of how many it may run at once, the results waiting and
 * dropped, its longest stall, memory, ping and browser - the number a
 * finding is about marked, red where results or checks were lost, amber
 * otherwise. Its version and last report are the row's own, said once.
 */
describe("what each copy reported", () => {
  // A copy that runs well: nothing waits, nothing dropped, it pings and runs a browser.
  function facts(instanceId: string, data: JSONObject = {}): JSONObject {
    return {
      instanceId: instanceId,
      hostname: instanceId,
      version: "18.4.0",
      reportedAt: "2026-12-04T10:00:00.000Z",
      startedAt: "2026-12-04T08:00:00.000Z",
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
      ping: "native",
      pingError: null,
      browserReady: true,
      browserError: null,
      devShmFreeBytes: 512 * 1000 * 1000,
      issues: [],
      ...data,
    };
  }

  function copy(instanceId: string, data: JSONObject = {}): JSONObject {
    const reported: JSONObject = facts(instanceId, data);

    return {
      instanceId: instanceId,
      hostname: instanceId,
      version: "18.4.0",
      reportedAt: "2026-12-04T10:00:00.000Z",
      issues: reported["issues"] as Array<string>,
      facts: reported,
    };
  }

  /*
   * One copy runs well, one dropped 340 results and stalled for 4.2
   * seconds, one has 12 synthetic checks waiting for a browser and pings
   * over TCP port 80, one has no browser.
   */
  const REPORTED: JSONObject = {
    checked: true,
    probes: [
      {
        probeId: "p-1",
        probeName: "US-East",
        replicas: [
          copy("probe-one-0"),
          copy("probe-one-1", {
            resultsQueued: 7,
            resultsDropped: 340,
            longestStallMs: 4200,
            issues: ["batcher_drops", "high_event_loop_drift"],
          }),
          copy("probe-one-2", {
            syntheticSlotsUsed: 4,
            syntheticWaiting: 12,
            ping: "fallback",
            pingError: "socket: Operation not permitted",
            issues: ["synthetic_saturated", "icmp_unavailable"],
          }),
          copy("probe-one-3", {
            browserReady: false,
            browserError: "Chromium is not installed",
            devShmFreeBytes: 64 * 1000 * 1000,
            issues: ["playwright_not_ready", "low_dev_shm"],
          }),
        ],
      },
    ],
  };

  // Each run of spaces as one plain space: a value keeps its unit with a no-break space.
  const text: (element: HTMLElement) => string = (
    element: HTMLElement,
  ): string => {
    return withoutIsolateMarks(element.textContent || "").replace(/\s+/g, " ");
  };

  // A fact of a copy, found by its hostname: its value, and how it is marked.
  function factOf(
    hostname: string,
    fact: string,
  ): { value: string; mark: string | undefined } {
    const row: HTMLElement | undefined = screen
      .getAllByTestId("probe-replica")
      .find((element: HTMLElement): boolean => {
        return text(element).startsWith(hostname);
      });
    const element: HTMLElement = within(row as HTMLElement).getByTestId(
      `global-probe-replica-${fact}`,
    );

    return { value: text(element), mark: element.dataset["mark"] };
  }

  test("each copy says what it runs of how many it may, and what it holds", async () => {
    mockGet.mockResolvedValue(answer(REPORTED));

    await renderCard();

    expect(screen.getAllByTestId("global-probe-replica-facts")).toHaveLength(4);
    expect(factOf("probe-one-0", "checks")).toEqual({
      value: "Checks12 of 40",
      mark: "none",
    });
    expect(factOf("probe-one-0", "results-dropped")).toEqual({
      value: "Results dropped0",
      mark: "none",
    });
    expect(factOf("probe-one-1", "results-waiting")).toEqual({
      value: "Results waiting to be sent7",
      mark: "none",
    });
    expect(factOf("probe-one-0", "running-since").value).toContain(
      "Running since",
    );

    // The row says its version and last report: the facts do not say them again.
    const row: HTMLElement = screen.getAllByTestId("probe-replica")[0]!;

    expect(within(row).getByTestId("probe-replica-version")).toHaveTextContent(
      "Version 18.4.0",
    );
    expect(
      within(row).queryByTestId("global-probe-replica-version"),
    ).toBeNull();
    expect(
      within(row).queryByTestId("global-probe-replica-last-seen"),
    ).toBeNull();
  });

  test("marks the number a finding is about: results dropped in red, a stall, checks waiting, ping and browser in amber", async () => {
    mockGet.mockResolvedValue(answer(REPORTED));

    await renderCard();

    expect(factOf("probe-one-1", "results-dropped")).toEqual({
      value: "Results dropped340Needs attention",
      mark: "lost",
    });
    expect(factOf("probe-one-1", "longest-stall")).toEqual({
      value: "Longest stall4.2 sNeeds attention",
      mark: "trouble",
    });
    expect(factOf("probe-one-2", "browser-checks")).toEqual({
      value: "Browser checks4 of 412 waitingNeeds attention",
      mark: "trouble",
    });
    expect(factOf("probe-one-2", "ping")).toEqual({
      value:
        "PingOver TCP port 80 insteadsocket: Operation not permittedNeeds attention",
      mark: "trouble",
    });
    expect(factOf("probe-one-3", "browser")).toEqual({
      value:
        "BrowserNot readyChromium is not installed64 MB free in /dev/shmNeeds attention",
      mark: "trouble",
    });

    // What runs well is not marked.
    expect(factOf("probe-one-2", "results-dropped").mark).toBe("none");
    expect(factOf("probe-one-0", "longest-stall")).toEqual({
      value: "Longest stall0.1 s",
      mark: "none",
    });
    expect(factOf("probe-one-0", "ping")).toEqual({
      value: "PingPings with ICMP",
      mark: "none",
    });
  });
});
