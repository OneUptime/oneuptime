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
import { MemoryRouter } from "react-router-dom";
import ProbeChecksElement, {
  PROBE_BEHIND_GUIDE_PATH,
  PROBE_DEVICE_POLL_CONCURRENCY_SETTING,
  PROBE_DEVICE_POLL_FIX,
  PROBE_DEVICE_POLL_RATE_BEHIND,
  PROBE_DEVICE_POLL_RATE_CATCHING_UP,
  PROBE_WORKERS_SETTING,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Probe/ProbeChecks";
import {
  forgetProbeDevicePollCapacity,
  getProbeDevicePollCapacityRoute,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Probe/ProbeDevicePollCapacity";
import {
  PROBE_WORK_STATUS_ROUTE,
  forgetProbeWorkStatus,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Probe/ProbeWorkStatus";
import API from "../../../UI/Utils/API/API";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { ProbeBehindWork } from "../../../Types/Probe/ProbeBehind";
import ProbeDevicePollCapacityUtil, {
  ProbeDevicePollCapacity,
  ProbeDevicePollCapacityVerdict,
  UNKNOWN_DEVICE_POLL_CAPACITY,
} from "../../../Types/Probe/ProbeDevicePollCapacity";
import { ProbeWorkStatus } from "../../../Types/Probe/ProbeWorkRefusals";
import {
  PluralTemplate,
  getTemplatePlaceholders,
} from "../../../Types/Translator";
import Probe, {
  ProbeConnectionStatus,
} from "../../../Models/DatabaseModels/Probe";
import {
  DASHBOARD_LANGUAGES,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

/*
 * A PROBE BEHIND ON ITS NETWORK DEVICES SAYS WHAT TO SET (OneUptime issue
 * #11880).
 *
 * Five copies of one probe polled 25 devices at once each while their
 * devices needed six times as many, and the probe's page said only "raise
 * PROBE_NETWORK_DEVICE_POLL_CONCURRENCY on the probe and restart it". Its
 * owner asked how to tell whether the probes hit that limit, and whether to
 * raise it. Now, under Network Device Polls, the page says:
 *
 *   - how many devices the probe polls a minute, and how many it needs to
 *     poll to poll each as often as set;
 *   - what to set the setting to, on the probe or on each of how many
 *     copies, the setting and its value drawn as code to type;
 *   - that a probe polling faster than its devices come due is catching up,
 *     and so needs nothing;
 *   - what it always said, when the server cannot tell - and, while
 *     OneUptime is not handing the probes their work, only that;
 *   - in every language the Dashboard speaks, figures in its digits.
 */

const MINUTE: number = 60 * 1000;
const PROBE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");

const HANDING_OUT: ProbeWorkStatus = { isKnown: true, refusedSince: null };
const REFUSING: ProbeWorkStatus = {
  isKnown: true,
  refusedSince: "2026-11-27T04:09:46.000Z",
};

// Six thousand 5-minute devices, each waiting 26 minutes: polled every 31.
const NEEDS_MORE: ProbeDevicePollCapacity = {
  verdict: ProbeDevicePollCapacityVerdict.NeedsMore,
  deviceCount: 6000,
  pollsDuePerMinute: 1200,
  pollsPerMinute: 6000 / 31,
  suggestedCopies: 5,
  suggestedPollsAtOnceEach: 195,
};

const ONE_COPY: ProbeDevicePollCapacity = {
  ...NEEDS_MORE,
  pollsDuePerMinute: 180,
  pollsPerMinute: 60,
  suggestedCopies: 1,
  suggestedPollsAtOnceEach: 95,
};

const CATCHING_UP: ProbeDevicePollCapacity = {
  ...NEEDS_MORE,
  verdict: ProbeDevicePollCapacityVerdict.CatchingUp,
  pollsPerMinute: 1517,
  suggestedCopies: null,
  suggestedPollsAtOnceEach: null,
};

// Its copies did not say how many they may poll at once (before 18.3.0).
const NO_SUGGESTION: ProbeDevicePollCapacity = {
  ...NEEDS_MORE,
  pollsPerMinute: 250,
  suggestedCopies: null,
  suggestedPollsAtOnceEach: null,
};

// A connected probe behind on its monitors and its devices, 26 minutes late.
function behindProbe(data: { withId?: boolean } = {}): Probe {
  const probe: Probe =
    data.withId === false ? new Probe() : new Probe(PROBE_ID);
  const now: number = Date.now();

  probe.connectionStatus = ProbeConnectionStatus.Connected;
  probe.checksLateSince = new Date(now - 40 * MINUTE);
  probe.checksLastLateAt = new Date(now);
  probe.checksLastLateDueAt = new Date(now - 26 * MINUTE);
  probe.devicePollsLateSince = new Date(now - 40 * MINUTE);
  probe.devicePollsLastLateAt = new Date(now);
  probe.devicePollsLastLateDueAt = new Date(now - 26 * MINUTE);

  return probe;
}

function onTimeProbe(): Probe {
  const probe: Probe = new Probe(PROBE_ID);
  probe.connectionStatus = ProbeConnectionStatus.Connected;
  return probe;
}

beforeAll(async () => {
  const resources: Record<string, { translation: Record<string, string> }> = {};

  for (const language of ["en", ...DASHBOARD_LANGUAGES]) {
    resources[language] = { translation: readDashboardLocale(language) };
  }

  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: resources,
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
});

beforeEach(() => {
  forgetProbeWorkStatus();
  forgetProbeDevicePollCapacity();
});

afterEach(async () => {
  cleanup();
  jest.restoreAllMocks();
  await act(async () => {
    await i18next.changeLanguage("en");
  });
});

async function draw(element: React.ReactElement): Promise<void> {
  render(<MemoryRouter>{element}</MemoryRouter>);

  for (let turn: number = 0; turn < 5; turn++) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

function devicePolls(capacity: ProbeDevicePollCapacity): React.ReactElement {
  return (
    <ProbeChecksElement
      probe={behindProbe()}
      work={ProbeBehindWork.DevicePolls}
      workStatus={HANDING_OUT}
      capacity={capacity}
    />
  );
}

const text: (testId: string) => string = (testId: string): string => {
  return withoutIsolateMarks(screen.getByTestId(testId).textContent || "");
};

describe("a probe behind on its devices, which the server can size", () => {
  test("says how many it polls a minute, how many it needs to, and what to set on each of its copies", async () => {
    await draw(devicePolls(NEEDS_MORE));

    expect(text("probe-device-polls-behind-rate")).toBe(
      "It polls about 190 devices a minute; to poll each as often as set, it needs to poll about 1,200.",
    );
    expect(text("probe-device-polls-behind-fix")).toBe(
      "To keep up, run 5 copies of the probe with PROBE_NETWORK_DEVICE_POLL_CONCURRENCY set to 195 on each.",
    );

    // The setting and its value are drawn as code, to type as written.
    const code: Array<string> = Array.from(
      screen
        .getByTestId("probe-device-polls-behind-fix")
        .querySelectorAll("code"),
    ).map((element: Element) => {
      return withoutIsolateMarks(element.textContent || "");
    });
    expect(code).toEqual([PROBE_DEVICE_POLL_CONCURRENCY_SETTING, "195"]);

    // In place of the fix that named no figure.
    const card: string = text("probe-device-polls-behind");
    expect(card).not.toContain("Update the probe");
    expect(card).toMatch(/Behind by 26\sminutes/);
    expect(screen.getByText("Read the guide").closest("a")).toHaveAttribute(
      "href",
      PROBE_BEHIND_GUIDE_PATH,
    );
  });

  test("a probe of one copy is told to set it on the probe and restart it", async () => {
    await draw(devicePolls(ONE_COPY));

    expect(text("probe-device-polls-behind-rate")).toBe(
      "It polls about 60 devices a minute; to poll each as often as set, it needs to poll about 180.",
    );
    expect(text("probe-device-polls-behind-fix")).toBe(
      "To keep up, set PROBE_NETWORK_DEVICE_POLL_CONCURRENCY to 95 on the probe and restart it.",
    );
  });

  test("a probe polling faster than its devices come due is catching up, and is told to change nothing", async () => {
    await draw(devicePolls(CATCHING_UP));

    expect(text("probe-device-polls-behind-rate")).toBe(
      "It polls about 1,500 devices a minute, more than the 1,200 it needs to poll each as often as set, so it is catching up.",
    );
    expect(screen.queryByTestId("probe-device-polls-behind-fix")).toBeNull();
    expect(text("probe-device-polls-behind")).not.toContain(
      PROBE_DEVICE_POLL_CONCURRENCY_SETTING,
    );
  });

  test("a probe whose copies did not say how many they may poll at once is told how far it falls short, then what it always was", async () => {
    await draw(devicePolls(NO_SUGGESTION));

    expect(text("probe-device-polls-behind-rate")).toBe(
      "It polls about 250 devices a minute; to poll each as often as set, it needs to poll about 1,200.",
    );
    expect(screen.queryByTestId("probe-device-polls-behind-fix")).toBeNull();
    expect(text("probe-device-polls-behind")).toContain(
      `Update the probe, or let it poll more devices at once: raise ${PROBE_DEVICE_POLL_CONCURRENCY_SETTING} on the probe and restart it.`,
    );
  });
});

describe("when the server cannot size it", () => {
  test("the page says what it always did", async () => {
    await draw(devicePolls({ ...UNKNOWN_DEVICE_POLL_CAPACITY }));

    expect(screen.queryByTestId("probe-device-polls-behind-rate")).toBeNull();
    expect(screen.queryByTestId("probe-device-polls-behind-fix")).toBeNull();
    expect(text("probe-device-polls-behind")).toContain(
      `raise ${PROBE_DEVICE_POLL_CONCURRENCY_SETTING} on the probe and restart it`,
    );
  });

  test("while OneUptime is not handing the probes their work, only that is said", async () => {
    await draw(
      <ProbeChecksElement
        probe={behindProbe()}
        work={ProbeBehindWork.DevicePolls}
        workStatus={REFUSING}
        capacity={NEEDS_MORE}
      />,
    );

    expect(
      screen.getByTestId("probe-device-polls-behind-work-refused"),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("probe-device-polls-behind-rate")).toBeNull();
    expect(screen.queryByTestId("probe-device-polls-behind-fix")).toBeNull();
  });

  test("its monitor checks are never sized by its devices", async () => {
    await draw(
      <ProbeChecksElement
        probe={behindProbe()}
        workStatus={HANDING_OUT}
        capacity={NEEDS_MORE}
      />,
    );

    expect(screen.queryByTestId("probe-checks-behind-rate")).toBeNull();
    expect(text("probe-checks-behind")).toContain(
      `raise ${PROBE_WORKERS_SETTING} on the probe and restart it`,
    );
  });
});

describe("what the page asks the server", () => {
  const answer: (json: JSONObject) => HTTPResponse<JSONObject> = (
    json: JSONObject,
  ): HTTPResponse<JSONObject> => {
    return new HTTPResponse<JSONObject>(200, json, {});
  };

  function answerAll(capacity: JSONObject): ReturnType<typeof jest.spyOn> {
    return jest.spyOn(API, "get").mockImplementation((async (request: {
      url: unknown;
    }) => {
      return String(request.url).includes(PROBE_WORK_STATUS_ROUTE)
        ? answer({ isKnown: true, refusedSince: null })
        : answer(capacity);
    }) as never);
  }

  function capacityAsks(get: ReturnType<typeof jest.spyOn>): Array<string> {
    return get.mock.calls
      .map((call: Array<unknown>) => {
        return String((call[0] as { url: unknown }).url);
      })
      .filter((url: string) => {
        return url.includes("/device-poll-capacity");
      });
  }

  test("a behind probe's device polls ask, for this probe, and say what the answer says", async () => {
    const get: ReturnType<typeof jest.spyOn> = answerAll(
      ProbeDevicePollCapacityUtil.toJSON(NEEDS_MORE),
    );

    await draw(
      <ProbeChecksElement
        probe={behindProbe()}
        work={ProbeBehindWork.DevicePolls}
      />,
    );

    expect(capacityAsks(get)).toHaveLength(1);
    expect(capacityAsks(get)[0]).toContain(
      `/api${getProbeDevicePollCapacityRoute(PROBE_ID.toString())}`,
    );
    expect(getProbeDevicePollCapacityRoute(PROBE_ID.toString())).toBe(
      `/probe/${PROBE_ID.toString()}/device-poll-capacity`,
    );
    expect(text("probe-device-polls-behind-fix")).toContain(
      "set to 195 on each",
    );
  });

  test("its monitor checks, an on-time probe, and a probe the page read no id for ask nothing", async () => {
    const get: ReturnType<typeof jest.spyOn> = answerAll(
      ProbeDevicePollCapacityUtil.toJSON(NEEDS_MORE),
    );

    await draw(
      <>
        <ProbeChecksElement probe={behindProbe()} />
        <ProbeChecksElement
          probe={onTimeProbe()}
          work={ProbeBehindWork.DevicePolls}
        />
        <ProbeChecksElement
          probe={behindProbe({ withId: false })}
          work={ProbeBehindWork.DevicePolls}
        />
      </>,
    );

    expect(capacityAsks(get)).toEqual([]);
  });

  test("a failed answer, or one it cannot read, is not known: the page says what it always did", async () => {
    jest.spyOn(API, "get").mockRejectedValue(new Error("offline") as never);

    await draw(
      <ProbeChecksElement
        probe={behindProbe()}
        work={ProbeBehindWork.DevicePolls}
        workStatus={HANDING_OUT}
      />,
    );

    expect(screen.queryByTestId("probe-device-polls-behind-rate")).toBeNull();
    expect(text("probe-device-polls-behind")).toContain(
      PROBE_DEVICE_POLL_CONCURRENCY_SETTING,
    );
    cleanup();
    forgetProbeDevicePollCapacity();
    jest.restoreAllMocks();

    answerAll({ verdict: "NeedsMore", pollsDuePerMinute: "lots" });

    await draw(
      <ProbeChecksElement
        probe={behindProbe()}
        work={ProbeBehindWork.DevicePolls}
        workStatus={HANDING_OUT}
      />,
    );

    expect(screen.queryByTestId("probe-device-polls-behind-rate")).toBeNull();
  });
});

describe("in every language the Dashboard speaks", () => {
  const TEMPLATES: Array<
    [string, PluralTemplate, Array<string>, Array<string>]
  > = [
    [
      "what it polls",
      PROBE_DEVICE_POLL_RATE_BEHIND,
      ["count", "due"],
      ["count", "due"],
    ],
    [
      "that it is catching up",
      PROBE_DEVICE_POLL_RATE_CATCHING_UP,
      ["count", "due"],
      ["count", "due"],
    ],
    // The one form is for one copy only: it names no count.
    [
      "what to set",
      PROBE_DEVICE_POLL_FIX,
      ["count", "setting", "value"],
      ["setting", "value"],
    ],
  ];

  test.each(TEMPLATES)(
    "every language words %s, in both its forms, keeping its placeholders",
    (
      _what: string,
      template: PluralTemplate,
      other: Array<string>,
      one: Array<string>,
    ) => {
      for (const language of DASHBOARD_LANGUAGES) {
        const locale: Record<string, string> = readDashboardLocale(language);
        const general: string | undefined = locale[template.other];
        const single: string | undefined = locale[`${template.other}_one`];

        expect({ language, general }).not.toEqual({
          language,
          general: template.other,
        });
        expect({ language, single }).not.toEqual({
          language,
          single: template.one,
        });
        expect({
          language,
          placeholders: getTemplatePlaceholders(general || "").sort(),
        }).toEqual({ language, placeholders: [...other].sort() });

        // A one form that names no count is said for one copy only.
        const singlePlaceholders: Array<string> = getTemplatePlaceholders(
          single || "",
        ).sort();
        expect({
          language,
          has: one.every((name: string) => {
            return singlePlaceholders.includes(name);
          }),
        }).toEqual({ language, has: true });
      }
    },
  );

  test.each([
    [
      "de",
      "Die Sonde fragt etwa 190 Geräte pro Minute ab; um jedes so oft wie eingestellt abzufragen, müsste sie etwa 1.200 abfragen.",
      "Um Schritt zu halten, betreiben Sie 5 Kopien der Sonde, jede mit PROBE_NETWORK_DEVICE_POLL_CONCURRENCY auf 195 gesetzt.",
    ],
    [
      "ja",
      "1 分あたり約 190 台のデバイスをポーリングしています。各デバイスを設定どおりの頻度でポーリングするには、1 分あたり約 1,200 台をポーリングする必要があります。",
      "遅れずにポーリングするには、PROBE_NETWORK_DEVICE_POLL_CONCURRENCY を 195 に設定したプローブのコピーを 5 個実行してください。",
    ],
  ])(
    "in %s the page says it in that language, its figures written the language's way",
    async (language: string, rate: string, fix: string) => {
      await act(async () => {
        await i18next.changeLanguage(language);
      });

      await draw(devicePolls(NEEDS_MORE));

      expect(text("probe-device-polls-behind-rate")).toBe(rate);
      expect(text("probe-device-polls-behind-fix")).toBe(fix);
    },
  );

  test("in Persian its counts are in Persian digits, and the value to type stays as written", async () => {
    await act(async () => {
      await i18next.changeLanguage("fa");
    });

    await draw(devicePolls(NEEDS_MORE));

    const rate: string = text("probe-device-polls-behind-rate");
    expect(rate).toContain("۱۹۰");
    expect(rate).toContain("۱٬۲۰۰");
    expect(rate).not.toMatch(/[0-9]/);

    const fix: string = text("probe-device-polls-behind-fix");
    expect(fix).toContain("۵ نسخه");
    expect(fix).toContain("195");
    expect(fix).toContain(PROBE_DEVICE_POLL_CONCURRENCY_SETTING);
  });

  test("in Russian, 21 copies read the general form, and one copy the probe's own", async () => {
    await act(async () => {
      await i18next.changeLanguage("ru");
    });

    await draw(devicePolls({ ...NEEDS_MORE, suggestedCopies: 21 }));
    expect(text("probe-device-polls-behind-fix")).toContain("число копий: 21");
    cleanup();

    await draw(devicePolls(ONE_COPY));
    expect(text("probe-device-polls-behind-fix")).toBe(
      "Чтобы успевать, установите для PROBE_NETWORK_DEVICE_POLL_CONCURRENCY значение 95 на зонде и перезапустите его.",
    );
  });
});
