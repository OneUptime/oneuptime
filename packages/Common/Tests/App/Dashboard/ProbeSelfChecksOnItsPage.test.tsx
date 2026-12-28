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
import ProbeSelfChecksElement, {
  PROBE_SELF_CHECKS_COPY,
  PROBE_SELF_CHECKS_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Probe/ProbeSelfChecks";
import PingFallbackFacts, {
  PING_FALLBACK_COPY,
  PING_FALLBACK_FACTS_TEST_ID,
  PING_FALLBACK_REASON_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/SummaryView/PingFallbackFacts";
import PingMonitorView from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/SummaryView/PingMonitorView";
import API from "../../../UI/Utils/API/API";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { PingFallbackCause } from "../../../Types/Probe/PingFallback";
import ProbeMonitorResponse from "../../../Types/Probe/ProbeMonitorResponse";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

/*
 * WHAT A CUSTOM PROBE'S SELF-CHECKS FOUND, ON ITS PAGE, AND A PING CHECKED
 * OVER TCP PORT 80, ON THE MONITOR'S LATEST RESULT (#12955).
 *
 * The probe's page asks the server for its own probe's self-checks
 * (GET /probe/:id/self-checks) and says: ICMP Ping, Native or Failing with
 * the probe's own reason, what it means for ping monitors and the fix;
 * Synthetic Browser, Ready or Not Ready with the probe's reason, and the
 * /dev/shm figure it reported; on how many replicas when only some fail;
 * Not reported when none reported. A ping monitor's latest result checked
 * over TCP port 80 says so, why, and what to do. A global probe's says so
 * too, but not the probe's self-check, which is for the server's admins,
 * and what a project's member can do instead of its operator's fix
 * (#13049).
 */

const PROBE_ID: ObjectID = new ObjectID("1f7e3c2a-9b4d-4e6f-8a0c-2d4b6f8a0c11");
const MIB: number = 1024 * 1024;

const NO_CAP_NET_RAW: string =
  "ICMP ping lacks CAP_NET_RAW / raw socket privileges";

function replica(overrides: JSONObject = {}): JSONObject {
  return {
    icmpCapable: true,
    icmpFallbackActive: false,
    icmpError: null,
    playwrightReady: true,
    playwrightError: null,
    devShmFreeBytes: 512 * MIB,
    ...overrides,
  };
}

// What the page asked the server for: API.get is generic, so its calls are kept here.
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

async function drawSelfChecks(): Promise<string> {
  render(<ProbeSelfChecksElement probeId={PROBE_ID} />);

  await act(async () => {
    for (let i: number = 0; i < 5; i++) {
      await Promise.resolve();
    }
  });

  return withoutIsolateMarks(
    screen.getByTestId(PROBE_SELF_CHECKS_TEST_ID).textContent || "",
  );
}

describe("Self-Checks on a custom probe's page", () => {
  test("asks for this probe's self-checks", async () => {
    await drawSelfChecks();

    expect(requested).toHaveLength(1);
    expect(requested[0]!.toString()).toContain(
      `/probe/${PROBE_ID.toString()}/self-checks`,
    );
  });

  test("a probe that can ping, with a ready browser, says so", async () => {
    const text: string = await drawSelfChecks();

    expect(text).toContain("ICMP Ping");
    expect(text).toContain("Native");
    expect(text).toContain("Synthetic Browser");
    expect(text).toContain("Ready");
    expect(text).toContain("/dev/shm: 512\u00A0MiB free.");
    expect(text).not.toContain("Failing");
  });

  test("a probe without CAP_NET_RAW shows its ICMP self-check failing, with its own reason, what it means and the fix", async () => {
    answer = new HTTPResponse<JSONObject>(
      200,
      {
        replicas: [
          replica({
            icmpCapable: false,
            icmpError: NO_CAP_NET_RAW,
            icmpFallbackActive: true,
          }),
        ],
      },
      {},
    );

    const text: string = await drawSelfChecks();

    expect(text).toContain("Failing");
    expect(
      screen.getByTestId(`${PROBE_SELF_CHECKS_TEST_ID}-icmp-reason`),
    ).toHaveTextContent(NO_CAP_NET_RAW);
    expect(text).toContain(PROBE_SELF_CHECKS_COPY.icmpFallback);
    expect(text).toContain(PROBE_SELF_CHECKS_COPY.icmpFix);
  });

  test("a probe whose browser is not ready shows it, with its reason and the /dev/shm figure it reported", async () => {
    answer = new HTTPResponse<JSONObject>(
      200,
      {
        replicas: [
          replica({
            playwrightReady: false,
            playwrightError:
              "/dev/shm has 64 MiB free; Chromium needs at least 128 MiB.",
            devShmFreeBytes: 64 * MIB,
          }),
        ],
      },
      {},
    );

    const text: string = await drawSelfChecks();

    expect(text).toContain("Not Ready");
    expect(
      screen.getByTestId(`${PROBE_SELF_CHECKS_TEST_ID}-browser-reason`),
    ).toHaveTextContent(
      "/dev/shm has 64 MiB free; Chromium needs at least 128 MiB.",
    );
    expect(
      withoutIsolateMarks(
        screen.getByTestId(`${PROBE_SELF_CHECKS_TEST_ID}-dev-shm`)
          .textContent || "",
      ),
    ).toBe("/dev/shm: 64\u00A0MiB free.");
    expect(text).toContain(PROBE_SELF_CHECKS_COPY.browserFix);
  });

  test("when only some replicas fail, says on how many", async () => {
    answer = new HTTPResponse<JSONObject>(
      200,
      {
        replicas: [
          replica(),
          replica({ icmpCapable: false, icmpError: NO_CAP_NET_RAW }),
          replica(),
        ],
      },
      {},
    );

    const text: string = await drawSelfChecks();

    expect(text).toContain("On 1 of its 3 replicas.");
    expect(text).toContain(PROBE_SELF_CHECKS_COPY.icmpNoFallback);
  });

  test("a probe whose clock is 2 minutes behind OneUptime's says how far, what that breaks and the fix (#12967)", async () => {
    answer = new HTTPResponse<JSONObject>(
      200,
      { replicas: [replica({ clockSkewMs: 2 * 60 * 1000 })] },
      {},
    );

    await drawSelfChecks();

    const clock: string = withoutIsolateMarks(
      screen.getByTestId(`${PROBE_SELF_CHECKS_TEST_ID}-clock`).textContent ||
        "",
    );

    expect(clock).toContain("Clock");
    expect(clock).toMatch(/Behind by 2\sminutes/);
    expect(clock).toContain(PROBE_SELF_CHECKS_COPY.clockFailingWords);
    expect(clock).toContain(PROBE_SELF_CHECKS_COPY.clockFix);
  });

  test("a clock ahead says so, and one that agrees reads In Sync", async () => {
    const clockText: () => string = (): string => {
      return withoutIsolateMarks(
        screen.getByTestId(`${PROBE_SELF_CHECKS_TEST_ID}-clock`).textContent ||
          "",
      );
    };

    answer = new HTTPResponse<JSONObject>(
      200,
      { replicas: [replica({ clockSkewMs: -45 * 1000 })] },
      {},
    );
    await drawSelfChecks();
    expect(clockText()).toMatch(/Ahead by 45\sseconds/);
    cleanup();

    answer = new HTTPResponse<JSONObject>(
      200,
      { replicas: [replica({ clockSkewMs: 1200 })] },
      {},
    );
    await drawSelfChecks();
    expect(clockText()).toContain(PROBE_SELF_CHECKS_COPY.clockPassing);
    expect(clockText()).not.toContain(PROBE_SELF_CHECKS_COPY.clockFix);
  });

  test("a clock not compared yet is left out", async () => {
    await drawSelfChecks();

    expect(
      screen.queryByTestId(`${PROBE_SELF_CHECKS_TEST_ID}-clock`),
    ).toBeNull();
  });

  test("with no replica reported, or no answer, says it was not reported", async () => {
    answer = new HTTPResponse<JSONObject>(200, { replicas: [] }, {});
    expect(await drawSelfChecks()).toBe(PROBE_SELF_CHECKS_COPY.notReported);
    cleanup();

    answer = new HTTPErrorResponse(403, { message: "Forbidden" }, {});
    expect(await drawSelfChecks()).toBe(PROBE_SELF_CHECKS_COPY.notReported);
  });
});

function pingResult(pingFallback?: JSONObject): ProbeMonitorResponse {
  return {
    projectId: ObjectID.generate(),
    monitorId: ObjectID.generate(),
    monitorStepId: ObjectID.generate(),
    probeId: PROBE_ID,
    isOnline: false,
    failureCause: "connect ECONNREFUSED 10.0.0.1:80",
    monitoredAt: new Date(),
    ...(pingFallback
      ? {
          pingFallback:
            pingFallback as unknown as ProbeMonitorResponse["pingFallback"],
        }
      : {}),
  };
}

describe("a ping monitor's latest result, checked over TCP port 80", () => {
  test("says it was a TCP connection to port 80, why, and what to do", () => {
    render(
      <PingFallbackFacts
        probeMonitorResponse={pingResult({
          port: 80,
          cause: PingFallbackCause.NoIcmpOnProbe,
          reason: NO_CAP_NET_RAW,
        })}
      />,
    );

    const text: string = withoutIsolateMarks(
      screen.getByTestId(PING_FALLBACK_FACTS_TEST_ID).textContent || "",
    );

    expect(text).toContain("Checked With");
    expect(text).toContain(
      "A TCP connection to port 80, not a ping: this probe cannot send ICMP pings. A host that accepts or refuses it is online. Silence counts as offline only for a host that answered there before.",
    );
    expect(screen.getByTestId(PING_FALLBACK_REASON_TEST_ID)).toHaveTextContent(
      NO_CAP_NET_RAW,
    );
    expect(text).toContain(
      PING_FALLBACK_COPY.fix[PingFallbackCause.NoIcmpOnProbe],
    );
  });

  test("reads Unknown when OneUptime took out that the host is offline (#17751)", () => {
    for (const [isOnline, status] of [
      [undefined, "Unknown"],
      [false, "Offline"],
      [true, "Online"],
    ] as Array<[boolean | undefined, string]>) {
      render(
        <PingMonitorView
          probeMonitorResponse={{
            ...pingResult({
              port: 80,
              cause: PingFallbackCause.NoIcmpOnProbe,
              reason: NO_CAP_NET_RAW,
            }),
            isOnline: isOnline,
          }}
        />,
      );

      expect(screen.getByText(status)).toBeInTheDocument();
      cleanup();
    }
  });

  test("ICMP blocked on the probe's network says that instead", () => {
    render(
      <PingFallbackFacts
        probeMonitorResponse={pingResult({
          port: 80,
          cause: PingFallbackCause.IcmpBlockedOutbound,
          reason: "Outbound ICMP checks are blocked by the network.",
        })}
      />,
    );

    expect(
      screen.getByTestId(PING_FALLBACK_FACTS_TEST_ID).textContent,
    ).toContain(PING_FALLBACK_COPY.fix[PingFallbackCause.IcmpBlockedOutbound]);
  });

  test("a global probe's says it was a TCP connection, and what a project's member can do, but no self-check or fix for the probe (#13049)", () => {
    render(
      <PingFallbackFacts
        probeMonitorResponse={pingResult({
          port: 80,
          cause: PingFallbackCause.NoIcmpOnProbe,
          reason: "",
          isGlobalProbe: true,
        })}
      />,
    );

    const text: string = withoutIsolateMarks(
      screen.getByTestId(PING_FALLBACK_FACTS_TEST_ID).textContent || "",
    );

    expect(text).toContain("Checked With");
    expect(text).toContain(
      "A TCP connection to port 80, not a ping: this probe cannot send ICMP pings. A host that accepts or refuses it is online. Silence counts as offline only for a host that answered there before.",
    );
    expect(text).toContain(
      "This is a global probe, run by the operator of this OneUptime server, not by your project: only they can give it back its pings. For a host that answers only pings, pick another probe under Probes & Interval, such as a custom probe of your own that can send pings.",
    );
    expect(screen.queryByTestId(PING_FALLBACK_REASON_TEST_ID)).toBeNull();

    for (const probeFix of Object.values(PING_FALLBACK_COPY.fix)) {
      expect(text).not.toContain(probeFix);
    }
  });

  test("a global probe's shows no self-check, whatever the result carries", () => {
    render(
      <PingFallbackFacts
        probeMonitorResponse={pingResult({
          port: 80,
          cause: PingFallbackCause.IcmpBlockedOutbound,
          reason: NO_CAP_NET_RAW,
          isGlobalProbe: true,
        })}
      />,
    );

    const text: string = withoutIsolateMarks(
      screen.getByTestId(PING_FALLBACK_FACTS_TEST_ID).textContent || "",
    );

    expect(screen.queryByTestId(PING_FALLBACK_REASON_TEST_ID)).toBeNull();
    expect(text).not.toContain(NO_CAP_NET_RAW);
    expect(text).toContain(PING_FALLBACK_COPY.globalProbeFix);
  });

  test("a real ping, or a result from a probe that did not say, shows nothing of it", () => {
    render(<PingFallbackFacts probeMonitorResponse={pingResult()} />);
    expect(screen.queryByTestId(PING_FALLBACK_FACTS_TEST_ID)).toBeNull();
    cleanup();

    render(
      <PingFallbackFacts
        probeMonitorResponse={pingResult({ port: 80, cause: "unknown" })}
      />,
    );
    expect(screen.queryByTestId(PING_FALLBACK_FACTS_TEST_ID)).toBeNull();
  });
});
