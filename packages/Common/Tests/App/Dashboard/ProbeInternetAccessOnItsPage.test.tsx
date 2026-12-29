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
import { act, cleanup, render, screen, within } from "@testing-library/react";
import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import React from "react";
import ProbeSelfChecksElement, {
  PROBE_SELF_CHECKS_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Probe/ProbeSelfChecks";
import API from "../../../UI/Utils/API/API";
import { Gray500 } from "../../../Types/BrandColors";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import ProbeSelfChecksUtil, {
  ProbeSelfChecks,
} from "../../../Types/Probe/ProbeSelfChecks";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

/*
 * A CUSTOM PROBE'S INTERNET ACCESS, AND A PROBE THAT FAILS WHAT THE OTHERS
 * PASS, ON ITS PAGE (#12957).
 *
 * Its Self-Checks card says Internet Access: Connected; Lost, with when and
 * why, what it holds meanwhile and the fix; Not Reached, for a probe that
 * has not reached the internet since it started; or Check Turned Off, for
 * one told not to check (#16655). Other Probes shows only when it failed
 * most of its checks of monitors other probes saw up.
 */

const PROBE_ID: ObjectID = new ObjectID("1f7e3c2a-9b4d-4e6f-8a0c-2d4b6f8a0c11");

const LOST: JSONObject = {
  reachable: false,
  hasReached: true,
  lostAt: "2026-12-05T10:32:00.000Z",
  error: "google.com: getaddrinfo EAI_AGAIN google.com",
  holdsResults: true,
  heldMonitorCount: 41,
  checkedAt: "2026-12-05T10:39:30.000Z",
};

function replica(egress?: JSONObject | undefined): JSONObject {
  return {
    icmpCapable: true,
    icmpFallbackActive: false,
    icmpError: null,
    playwrightReady: true,
    playwrightError: null,
    devShmFreeBytes: 512 * 1024 * 1024,
    ...(egress ? { egress: egress } : {}),
  };
}

let answer: HTTPResponse<JSONObject> | HTTPErrorResponse;

beforeAll(async () => {
  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: { translation: readDashboardLocale("en") },
      de: { translation: readDashboardLocale("de") },
    },
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
});

beforeEach(() => {
  answer = new HTTPResponse<JSONObject>(200, { replicas: [replica()] }, {});
  jest.spyOn(API, "get").mockImplementation((async () => {
    return answer;
  }) as never);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

function answering(json: JSONObject): void {
  answer = new HTTPResponse<JSONObject>(200, json, {});
}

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

describe("Internet Access on a custom probe's page", () => {
  test("is left out for a probe that has not said", async () => {
    const text: string = await drawSelfChecks();

    expect(text).not.toContain("Internet Access");
    expect(text).not.toContain("Other Probes");
  });

  test("says Connected for a probe that reaches the internet", async () => {
    answering({
      replicas: [
        replica({ ...LOST, reachable: true, lostAt: null, error: null }),
      ],
    });

    const text: string = await drawSelfChecks();

    expect(text).toContain("Internet Access");
    expect(text).toContain("Connected");
    expect(text).not.toContain("Lost");
  });

  test("says when and why a probe lost it, the monitors it holds meanwhile, and the fix", async () => {
    answering({ replicas: [replica(LOST)] });

    const text: string = await drawSelfChecks();

    expect(text).toContain("Lost");
    expect(
      screen.getByTestId(`${PROBE_SELF_CHECKS_TEST_ID}-internet-lost`)
        .textContent,
    ).toContain("google.com: getaddrinfo EAI_AGAIN google.com");
    expect(text).toContain(
      "Until it is back, it holds the results of failed checks of public addresses, so their monitors keep their status: 41 monitors so far. Its checks of private addresses are still judged.",
    );
    expect(text).toContain(
      "Restore the probe's way out to the internet: its firewall rules, proxy (HTTP_PROXY, HTTPS_PROXY), DNS resolver and NAT gateway.",
    );
  });

  test("says its checks fail when it does not hold their results", async () => {
    answering({ replicas: [replica({ ...LOST, holdsResults: false })] });

    expect(await drawSelfChecks()).toContain(
      "Its checks of public addresses fail until it is back, and their monitors read as down (PROBE_HOLD_RESULTS_WHEN_OFFLINE=false).",
    );
  });

  test("says Not Reached for a probe that has not reached the internet since it started", async () => {
    answering({
      replicas: [
        replica({
          ...LOST,
          hasReached: false,
          lostAt: null,
          heldMonitorCount: 0,
        }),
      ],
    });

    const text: string = await drawSelfChecks();

    expect(text).toContain("Not Reached");
    expect(text).toContain(
      "This probe has not reached the internet since it started, so it reports every failed check as it is, as an air-gapped probe should.",
    );
    expect(text).not.toContain("Lost");
  });
});

describe("A probe told not to check its internet access (#16655)", () => {
  const TURNED_OFF: JSONObject = {
    ...replica(),
    internetAccessCheckEnabled: false,
  };

  afterEach(async () => {
    // Off the page first, so that nothing on it is drawn again.
    cleanup();
    await i18next.changeLanguage("en");
  });

  test("says that the check is turned off and by which setting, not that it failed or is unknown", async () => {
    answering({ replicas: [TURNED_OFF, TURNED_OFF] });

    const text: string = await drawSelfChecks();

    expect(text).toContain("Internet Access");
    expect(text).toContain("Check Turned Off");
    expect(text).toContain(
      "This probe asks no site on the internet whether it is online (PROBE_INTERNET_ACCESS_CHECK_ENABLED=false), so it reports every failed check as it is.",
    );
    expect(text).not.toContain("Lost");
    expect(text).not.toContain("Not Reached");
    expect(text).not.toContain("Not reported");
    expect(text).not.toContain("replicas");
  });

  test("draws it in grey: somebody chose it, and nothing is wrong", async () => {
    answering({ replicas: [TURNED_OFF] });
    await drawSelfChecks();

    const dot: HTMLElement = within(
      screen.getByTestId(`${PROBE_SELF_CHECKS_TEST_ID}-internet`),
    ).getByTestId("status-bubble-dot");

    for (const part of Array.from(dot.children)) {
      expect(part).toHaveStyle({ backgroundColor: Gray500.toString() });
    }
  });

  test("says it in the reader's language", async () => {
    await i18next.changeLanguage("de");
    answering({ replicas: [TURNED_OFF] });

    const text: string = await drawSelfChecks();

    expect(text).toContain("Prüfung ausgeschaltet");
    expect(text).not.toContain("Check Turned Off");
    expect(text).not.toContain("This probe asks no site");
  });
});

describe("Other Probes on a custom probe's page", () => {
  test("names a probe that failed most of its checks of monitors other probes saw up", async () => {
    answering({
      replicas: [replica()],
      disagreement: {
        checkCount: 200,
        failedCheckCount: 190,
        monitorCount: 20,
        failedPercent: 95,
      },
    });

    const text: string = await drawSelfChecks();

    expect(text).toContain("Other Probes");
    // "10 minutes" is kept on one line, with a no-break space.
    expect(text).toContain(
      "This probe failed 95% of its checks of 20 monitors in the last 10 minutes while other probes saw the same monitors up.",
    );
  });

  test("keeps the disagreement and the internet access through the server's answer", () => {
    const selfChecks: ProbeSelfChecks = ProbeSelfChecksUtil.fromJSON(
      ProbeSelfChecksUtil.toJSON(
        ProbeSelfChecksUtil.fromJSON({
          replicas: [replica(LOST)],
          disagreement: {
            checkCount: 200,
            failedCheckCount: 190,
            monitorCount: 20,
          },
        }),
      ),
    );

    expect(selfChecks.disagreement?.failedPercent).toBe(95);
    expect(selfChecks.replicas[0]!.egress?.heldMonitorCount).toBe(41);
    expect(ProbeSelfChecksUtil.getInternetAccess(selfChecks).loss?.lostAt).toBe(
      "2026-12-05T10:32:00.000Z",
    );
  });

  test("ignores a disagreement under the thresholds", () => {
    expect(
      ProbeSelfChecksUtil.fromJSON({
        replicas: [replica()],
        disagreement: {
          checkCount: 200,
          failedCheckCount: 150,
          monitorCount: 20,
        },
      }).disagreement,
    ).toBeUndefined();
    expect(
      ProbeSelfChecksUtil.fromJSON({
        replicas: [replica()],
        disagreement: { checkCount: 20, failedCheckCount: 19, monitorCount: 9 },
      }).disagreement,
    ).toBeUndefined();
  });
});
