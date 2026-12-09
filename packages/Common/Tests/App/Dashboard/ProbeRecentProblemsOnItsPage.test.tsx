import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import React from "react";
import ProbeRecentProblemsElement from "../../../../App/FeatureSet/Dashboard/src/Components/Probe/ProbeRecentProblems";
import API from "../../../UI/Utils/API/API";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import {
  PROBE_RECENT_PROBLEMS_COPY,
  PROBE_RECENT_PROBLEMS_TEST_ID,
  PROBE_STALL_PHASE_WORDS,
  PROBE_STARTUP_SETTINGS_TEST_ID,
} from "../../../UI/Components/Probe/ProbeRecentProblemsCards";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { ProbeStallPhase } from "../../../Types/Probe/ProbeRecentProblems";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

/*
 * WHAT WENT WRONG ON A CUSTOM PROBE, ON ITS PAGE (#12964).
 *
 * The probe's page asks the server what its replicas sent with their
 * check-ins in the last 24 hours (GET /probe/:id/recent-problems): under
 * Recent Problems, each time it could not reach OneUptime, from when to
 * when, how many requests failed, where they stalled and what that means,
 * its self-test's stages, then the warnings and errors it logged; under
 * Startup Settings, the block it prints at startup, keys and passwords
 * hidden. Only a project's owners and admins read them: for anyone else
 * the page draws neither card.
 */

const PROBE_ID: ObjectID = new ObjectID("1f7e3c2a-9b4d-4e6f-8a0c-2d4b6f8a0c11");

const STARTUP_SETTINGS: string = JSON.stringify(
  {
    probeIngestUrl: "https://oneuptime.example.com/probe-ingest",
    proxy: {
      configured: true,
      httpsProxyUrl: "http://***:***@proxy.internal:3128",
    },
  },
  null,
  2,
);

function replica(overrides: JSONObject = {}): JSONObject {
  return {
    instanceId: "office-probe-0",
    hostname: "office-probe-0",
    receivedAt: "2026-12-04T10:13:00.000Z",
    startupSettings: STARTUP_SETTINGS,
    lines: [
      {
        time: "2026-12-04T10:02:45.000Z",
        level: "ERROR",
        message:
          "Request to the OneUptime server FAILED: POST https://oneuptime.example.com/probe-ingest/alive after 45000ms",
      },
      {
        time: "2026-12-04T10:13:10.000Z",
        level: "WARN",
        message: "Probe event loop was blocked for 2400ms.",
      },
    ],
    disconnections: [
      {
        from: "2026-12-04T10:02:00.000Z",
        to: "2026-12-04T10:12:00.000Z",
        failedRequestCount: 20,
        stalledAt: "TcpConnect",
        error: "timeout of 45000ms exceeded",
        selfTest: {
          testedAt: "2026-12-04T10:08:45.000Z",
          throughProxy: false,
          stages: [
            { stage: "dns", outcome: "passed", elapsedInMs: 4, error: null },
            {
              stage: "tcp",
              outcome: "failed",
              elapsedInMs: 10002,
              error: "No TCP handshake within 10000ms",
            },
            {
              stage: "tls",
              outcome: "skipped",
              elapsedInMs: null,
              error: null,
            },
            {
              stage: "http",
              outcome: "failed",
              elapsedInMs: 10001,
              error: "timeout of 10000ms exceeded",
            },
          ],
        },
      },
    ],
    ...overrides,
  };
}

let requested: Array<URL>;
let answer: HTTPResponse<JSONObject> | HTTPErrorResponse;

beforeAll(async () => {
  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: { en: { translation: readDashboardLocale("en") } },
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
});

beforeEach(() => {
  answer = new HTTPResponse<JSONObject>(200, { replicas: [replica()] }, {});
  requested = [];
  jest.spyOn(API, "get").mockImplementation((async (request: { url: URL }) => {
    requested.push(request.url);
    return answer;
  }) as never);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

async function draw(): Promise<void> {
  render(<ProbeRecentProblemsElement probeId={PROBE_ID} />);

  await act(async () => {
    for (let i: number = 0; i < 5; i++) {
      await Promise.resolve();
    }
  });
}

// A number is kept with its word by a no-break space on the page: read as a space.
function textOf(testId: string): string {
  return withoutIsolateMarks(
    screen.getByTestId(testId).textContent || "",
  ).replace(/\u00a0/g, " ");
}

describe("a custom probe's recent problems, on its page", () => {
  test("asks for this probe's", async () => {
    await draw();

    expect(requested).toHaveLength(1);
    expect(requested[0]!.toString()).toContain(
      `/probe/${PROBE_ID.toString()}/recent-problems`,
    );
  });

  test("after 10 minutes cut off: from when to when, how many requests failed, where they stalled and what that means", async () => {
    await draw();

    const text: string = textOf("probe-disconnection");

    expect(text).toMatch(/^Could not reach OneUptime from .+ to .+\./);
    expect(text).toContain("20 requests failed.");
    expect(text).toContain(PROBE_STALL_PHASE_WORDS[ProbeStallPhase.TcpConnect]);
    expect(textOf("probe-disconnection-stalled-at")).toBe("TcpConnect");
  });

  test("the self-test's stages, and the probe's own words folded under Details", async () => {
    await draw();

    expect(textOf("probe-self-test")).toMatch(/^Self-test at .+:/);
    expect(textOf("probe-self-test-dns")).toBe("DNS passed");
    expect(textOf("probe-self-test-tcp")).toBe("TCP failed");
    expect(textOf("probe-self-test-tls")).toBe("TLS not attempted");
    expect(textOf("probe-self-test-http")).toBe("HTTP failed");
    expect(
      screen.getByTestId("probe-disconnection-details-toggle"),
    ).toBeInTheDocument();
  });

  test("the warnings and errors it logged, as its log has them", async () => {
    await draw();

    const lines: string = textOf("probe-recent-log-lines");

    expect(lines).toContain(
      "2026-12-04T10:02:45.000Z ERROR Request to the OneUptime server FAILED",
    );
    expect(lines).toContain(
      "2026-12-04T10:13:10.000Z WARN Probe event loop was blocked for 2400ms.",
    );
  });

  test("the settings it started with, under Startup Settings", async () => {
    await draw();

    const settings: string = textOf(PROBE_STARTUP_SETTINGS_TEST_ID);

    expect(settings).toContain('"probeIngestUrl"');
    expect(settings).toContain("http://***:***@proxy.internal:3128");
  });

  test("names each replica by its host when there are several", async () => {
    answer = new HTTPResponse<JSONObject>(
      200,
      {
        replicas: [
          replica(),
          replica({ instanceId: "office-probe-1", hostname: "office-probe-1" }),
        ],
      },
      {},
    );

    await draw();

    expect(textOf(PROBE_RECENT_PROBLEMS_TEST_ID)).toContain(
      "Replica office-probe-0",
    );
    expect(textOf(PROBE_RECENT_PROBLEMS_TEST_ID)).toContain(
      "Replica office-probe-1",
    );
  });

  test("nothing sent: says so in both cards", async () => {
    answer = new HTTPResponse<JSONObject>(200, { replicas: [] }, {});

    await draw();

    expect(textOf("probe-recent-problems-none")).toContain(
      PROBE_RECENT_PROBLEMS_COPY.noProblems,
    );
    expect(textOf("probe-startup-settings-none")).toBe(
      PROBE_RECENT_PROBLEMS_COPY.noSettings,
    );
  });

  test("a member the server refuses sees neither card", async () => {
    answer = new HTTPErrorResponse(
      422,
      {
        message:
          "A probe's recent problems and startup settings take a Project Owner or Project Admin.",
      },
      {},
    );

    await draw();

    expect(screen.queryByTestId(PROBE_RECENT_PROBLEMS_TEST_ID)).toBeNull();
    expect(screen.queryByTestId(PROBE_STARTUP_SETTINGS_TEST_ID)).toBeNull();
  });

  test("a member who is neither an owner nor an admin is not even asked for them", async () => {
    jest.spyOn(PermissionGate, "hasPermissionSnapshot").mockReturnValue(true);
    jest.spyOn(PermissionGate, "holdsAnyOf").mockReturnValue(false);

    await draw();

    expect(requested).toHaveLength(0);
    expect(screen.queryByTestId(PROBE_RECENT_PROBLEMS_TEST_ID)).toBeNull();
    expect(screen.queryByTestId(PROBE_STARTUP_SETTINGS_TEST_ID)).toBeNull();
  });
});
