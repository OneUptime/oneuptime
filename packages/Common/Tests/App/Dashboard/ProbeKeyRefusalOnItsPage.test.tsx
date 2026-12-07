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
import ProbeKeyRefusalElement, {
  PROBE_KEY_REFUSAL_COPY,
  PROBE_KEY_REFUSAL_REFRESH_MS,
  PROBE_KEY_REFUSAL_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Probe/ProbeKeyRefusal";
import API from "../../../UI/Utils/API/API";
import { DEFAULT_POLL_JITTER_RATIO } from "../../../UI/Hooks/useVisibilityAwareInterval";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { ProbeKeyRefusalReason } from "../../../Types/Probe/ProbeKeyRefusal";
import Probe, {
  ProbeConnectionStatus,
} from "../../../Models/DatabaseModels/Probe";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

/*
 * WHY A CUSTOM PROBE IS REFUSED, UNDER ITS CONNECTION STATUS (#12958).
 *
 * The probe's page asks the server for its own probe's last refusal
 * (GET /probe/:id/key-refusal) and says when it was refused and from which
 * address, that the key it sent is not the probe's - or that the probe's
 * key was reset and the probe still sends the one it had - with the
 * release it said it runs and what to do. Shown while the probe is not
 * connected, or when it was refused after it last checked in; nothing when
 * it was not refused, or the server could not say.
 */

const PROBE_ID: ObjectID = new ObjectID("1f7e3c2a-9b4d-4e6f-8a0c-2d4b6f8a0c11");
const ADDRESS: string = "203.0.113.7";
const REFUSED_AT: string = "2026-12-04T09:15:00.000Z";

function refusal(overrides: JSONObject = {}): JSONObject {
  return {
    refusedAt: REFUSED_AT,
    reason: ProbeKeyRefusalReason.WrongKey,
    clientAddress: ADDRESS,
    sentVersion: "10.0.1",
    keyResetAt: null,
    ...overrides,
  };
}

function probe(data: {
  connectionStatus: ProbeConnectionStatus;
  lastAlive?: string;
}): Probe {
  const item: Probe = new Probe(PROBE_ID);
  item.connectionStatus = data.connectionStatus;

  if (data.lastAlive) {
    item.lastAlive = new Date(data.lastAlive);
  }

  return item;
}

const DISCONNECTED: Probe = probe({
  connectionStatus: ProbeConnectionStatus.Disconnected,
  lastAlive: "2026-12-03T09:00:00.000Z",
});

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
  answer = new HTTPResponse<JSONObject>(200, { refusal: refusal() }, {});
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

async function draw(item: Probe = DISCONNECTED): Promise<string | null> {
  render(<ProbeKeyRefusalElement probeId={PROBE_ID} probe={item} />);

  await act(async () => {
    for (let i: number = 0; i < 5; i++) {
      await Promise.resolve();
    }
  });

  const element: HTMLElement | null = screen.queryByTestId(
    PROBE_KEY_REFUSAL_TEST_ID,
  );

  return element ? withoutIsolateMarks(element.textContent || "") : null;
}

describe("a custom probe refused for its key, on its page", () => {
  test("asks for this probe's last refusal", async () => {
    await draw();

    expect(requested).toHaveLength(1);
    expect(requested[0]!.toString()).toContain(
      `/probe/${PROBE_ID.toString()}/key-refusal`,
    );
  });

  test("a mistyped key: when, from which address, the release it runs, and what to do", async () => {
    const text: string | null = await draw();

    expect(text).toMatch(
      /^Refused at .+ from 203\.0\.113\.7: the key it sent is not this probe's key\./,
    );
    expect(text).toContain("The probe said it runs 10.0.1.");
    expect(text).toContain(PROBE_KEY_REFUSAL_COPY.fix);
    expect(
      screen.queryByTestId(`${PROBE_KEY_REFUSAL_TEST_ID}-key-reset`),
    ).toBeNull();
  });

  test("after Reset Probe Key, says the key was reset and the probe still sends the one it had", async () => {
    answer = new HTTPResponse<JSONObject>(
      200,
      {
        refusal: refusal({
          reason: ProbeKeyRefusalReason.KeyReset,
          keyResetAt: "2026-12-04T09:00:00.000Z",
        }),
      },
      {},
    );

    await draw();

    expect(
      withoutIsolateMarks(
        screen.getByTestId(`${PROBE_KEY_REFUSAL_TEST_ID}-key-reset`)
          .textContent || "",
      ),
    ).toMatch(
      /^This probe's key was reset at .+, and the probe still sends the key it had before\.$/,
    );
  });

  test("with no address, says when without it", async () => {
    answer = new HTTPResponse<JSONObject>(
      200,
      { refusal: refusal({ clientAddress: null, sentVersion: null }) },
      {},
    );

    const text: string | null = await draw();

    expect(text).toMatch(
      /^Refused at .+: the key it sent is not this probe's key\./,
    );
    expect(text).not.toContain(" from ");
    expect(text).not.toContain("The probe said it runs");
  });

  test("a connected probe shows a refusal only from after it last checked in", async () => {
    expect(
      await draw(
        probe({
          connectionStatus: ProbeConnectionStatus.Connected,
          lastAlive: "2026-12-04T09:20:00.000Z",
        }),
      ),
    ).toBeNull();
    cleanup();

    // A copy of it still sends the old key, after it checked in.
    expect(
      await draw(
        probe({
          connectionStatus: ProbeConnectionStatus.Connected,
          lastAlive: "2026-12-04T09:10:00.000Z",
        }),
      ),
    ).not.toBeNull();
  });

  test("an open page asks again every half minute, so a refusal shows within one", async () => {
    answer = new HTTPResponse<JSONObject>(200, { refusal: null }, {});
    jest.useFakeTimers();

    try {
      expect(await draw()).toBeNull();
      expect(requested).toHaveLength(1);

      // The probe is refused; the page has not been reloaded.
      answer = new HTTPResponse<JSONObject>(200, { refusal: refusal() }, {});

      await act(async () => {
        /*
         * One interval, and the most its jitter adds: the page asks through
         * useVisibilityAwareInterval, which spreads open tabs' reads apart.
         */
        jest.advanceTimersByTime(
          Math.ceil(
            PROBE_KEY_REFUSAL_REFRESH_MS * (1 + DEFAULT_POLL_JITTER_RATIO),
          ),
        );

        for (let i: number = 0; i < 5; i++) {
          await Promise.resolve();
        }
      });

      expect(requested).toHaveLength(2);
      expect(
        screen.getByTestId(PROBE_KEY_REFUSAL_TEST_ID).textContent,
      ).toContain("203.0.113.7");
      expect(PROBE_KEY_REFUSAL_REFRESH_MS).toBeLessThanOrEqual(60 * 1000);
    } finally {
      jest.useRealTimers();
    }
  });

  test("not refused, or no answer, shows nothing", async () => {
    answer = new HTTPResponse<JSONObject>(200, { refusal: null }, {});
    expect(await draw()).toBeNull();
    cleanup();

    answer = new HTTPErrorResponse(403, { message: "Forbidden" }, {});
    expect(await draw()).toBeNull();
  });
});
