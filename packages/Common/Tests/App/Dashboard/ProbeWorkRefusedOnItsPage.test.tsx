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
import type { SpyInstance } from "jest-mock";
import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import ProbeChecksElement, {
  PROBE_BEHIND_GUIDE_PATH,
  PROBE_CHECKS_COPY,
  PROBE_DEVICE_POLL_CONCURRENCY_SETTING,
  PROBE_WORK_REFUSED_FIX,
  PROBE_WORKERS_SETTING,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Probe/ProbeChecks";
import {
  PROBE_WORK_STATUS_ROUTE,
  forgetProbeWorkStatus,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Probe/ProbeWorkStatus";
import API from "../../../UI/Utils/API/API";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import { ProbeBehindWork } from "../../../Types/Probe/ProbeBehind";
import { ProbeWorkStatus } from "../../../Types/Probe/ProbeWorkRefusals";
import { ClockFormat } from "../../../Types/UserClock";
import Probe, {
  ProbeConnectionStatus,
} from "../../../Models/DatabaseModels/Probe";
import {
  DASHBOARD_LANGUAGES,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";
import { getTemplatePlaceholders } from "../../../Types/Translator";

/*
 * A BEHIND PROBE'S PAGE TELLS ONEUPTIME NOT HANDING IT WORK FROM IT NOT
 * KEEPING UP (OneUptime issue #11322).
 *
 * On 27 November 2026 every App replica of OneUptime Cloud answered every
 * probe's request for work busy for twelve hours. Every probe was behind,
 * and every probe's page said "Update the probe, or let it check more
 * monitors at once: raise PROBE_MONITORING_WORKERS on the probe and restart
 * it" - and people resized probes that were fine. Now the page asks the
 * server whether OneUptime hands the probes their work (GET
 * /probe/work-status, which reads every replica's refusal episode):
 *
 *   - while OneUptime's replicas refuse most probe requests, the page says
 *     OneUptime is not handing this probe its work, since when - on the
 *     reader's clock - and that nothing on the probe needs to change, and
 *     names no setting; the same for network device polls;
 *   - a probe that cannot keep up while OneUptime hands out the work is
 *     still told to update or resize it, as before; and so is one whose
 *     page could not learn either way;
 *   - only a behind probe's page asks, once for both its cards;
 *   - in every language the Dashboard speaks.
 */

const MINUTE: number = 60 * 1000;

// The outage began 04:09:46 UTC on 27 November 2026.
const REFUSED_SINCE: string = "2026-11-27T04:09:46.000Z";

const REFUSING: ProbeWorkStatus = {
  isKnown: true,
  refusedSince: REFUSED_SINCE,
};

const HANDING_OUT: ProbeWorkStatus = { isKnown: true, refusedSince: null };

const NOT_KNOWN: ProbeWorkStatus = { isKnown: false, refusedSince: null };

// A connected probe behind on its monitors, and on its devices when asked.
function behindProbe(data: { devices?: boolean } = {}): Probe {
  const probe: Probe = new Probe();
  const now: number = Date.now();

  probe.connectionStatus = ProbeConnectionStatus.Connected;
  probe.checksLateSince = new Date(now - 11 * 60 * MINUTE);
  probe.checksLastLateAt = new Date(now);
  probe.checksLastLateDueAt = new Date(now - 11 * 60 * MINUTE - MINUTE);

  if (data.devices) {
    probe.devicePollsLateSince = new Date(now - 11 * 60 * MINUTE);
    probe.devicePollsLastLateAt = new Date(now);
    probe.devicePollsLastLateDueAt = new Date(now - 11 * 60 * MINUTE);
  }

  return probe;
}

function onTimeProbe(): Probe {
  const probe: Probe = new Probe();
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
});

afterEach(async () => {
  cleanup();
  jest.restoreAllMocks();
  OneUptimeDate.setUserClock(null);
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

const text: (testId: string) => string = (testId: string): string => {
  return withoutIsolateMarks(screen.getByTestId(testId).textContent || "");
};

describe("a behind probe while OneUptime does not hand out its work", () => {
  test("the page says OneUptime is not handing it its work, since when, and that nothing on the probe needs to change - and names no setting", async () => {
    await draw(
      <ProbeChecksElement probe={behindProbe()} workStatus={REFUSING} />,
    );

    const words: string = text("probe-checks-behind-work-refused");

    expect(words).toContain("OneUptime is not handing this probe its work");
    expect(words).toContain("Nothing on the probe needs to change");
    expect(words).toContain(
      OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
        OneUptimeDate.fromString(REFUSED_SINCE),
      ),
    );

    const card: string = text("probe-checks-behind");

    expect(card).not.toContain(PROBE_WORKERS_SETTING);
    expect(card).not.toContain("Update the probe");
    // How far behind, and since when it fell behind, stay.
    expect(card).toMatch(/Behind by 11\shours/);
    expect(screen.getByText("Read the guide").closest("a")).toHaveAttribute(
      "href",
      PROBE_BEHIND_GUIDE_PATH,
    );
  });

  test("its network device polls say the same, and name no setting", async () => {
    await draw(
      <ProbeChecksElement
        probe={behindProbe({ devices: true })}
        work={ProbeBehindWork.DevicePolls}
        workStatus={REFUSING}
      />,
    );

    expect(text("probe-device-polls-behind-work-refused")).toContain(
      "OneUptime is not handing this probe its work",
    );
    expect(text("probe-device-polls-behind")).not.toContain(
      PROBE_DEVICE_POLL_CONCURRENCY_SETTING,
    );
  });

  test("since when is on the reader's clock: 24-hour for one who chose it, 12-hour for another", async () => {
    OneUptimeDate.setUserClock(ClockFormat.TwentyFourHour);
    await draw(
      <ProbeChecksElement probe={behindProbe()} workStatus={REFUSING} />,
    );
    const twentyFour: string = text("probe-checks-behind-work-refused");
    cleanup();

    OneUptimeDate.setUserClock(ClockFormat.TwelveHour);
    await draw(
      <ProbeChecksElement probe={behindProbe()} workStatus={REFUSING} />,
    );
    const twelve: string = text("probe-checks-behind-work-refused");

    expect(twentyFour).not.toMatch(/\b(AM|PM)\b/);
    expect(twelve).toMatch(/\b(AM|PM)\b/);
  });
});

describe("a behind probe while OneUptime hands out its work", () => {
  test("a probe that cannot keep up is still told to update it or let it check more at once", async () => {
    await draw(
      <ProbeChecksElement probe={behindProbe()} workStatus={HANDING_OUT} />,
    );

    expect(screen.queryByTestId("probe-checks-behind-work-refused")).toBeNull();
    expect(text("probe-checks-behind")).toContain(
      `raise ${PROBE_WORKERS_SETTING} on the probe and restart it`,
    );
  });

  test("and so is one whose page could not learn either way: it says what it always did", async () => {
    await draw(
      <ProbeChecksElement probe={behindProbe()} workStatus={NOT_KNOWN} />,
    );

    expect(screen.queryByTestId("probe-checks-behind-work-refused")).toBeNull();
    expect(text("probe-checks-behind")).toContain(PROBE_WORKERS_SETTING);
  });
});

describe("what the page asks the server", () => {
  const answer: (status: JSONObject) => HTTPResponse<JSONObject> = (
    status: JSONObject,
  ): HTTPResponse<JSONObject> => {
    return new HTTPResponse<JSONObject>(200, status, {});
  };

  test("a behind probe's page asks once for both its cards, and says what the answer says", async () => {
    const get: SpyInstance<typeof API.get> = jest
      .spyOn(API, "get")
      .mockResolvedValue(
        answer({ isKnown: true, refusedSince: REFUSED_SINCE }) as never,
      );

    await draw(
      <>
        <ProbeChecksElement probe={behindProbe({ devices: true })} />
        <ProbeChecksElement
          probe={behindProbe({ devices: true })}
          work={ProbeBehindWork.DevicePolls}
        />
      </>,
    );

    expect(get).toHaveBeenCalledTimes(1);
    expect(
      String((get.mock.calls[0]![0] as { url: unknown }).url),
    ).toContain(`/api${PROBE_WORK_STATUS_ROUTE}`);
    expect(
      screen.getByTestId("probe-checks-behind-work-refused"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("probe-device-polls-behind-work-refused"),
    ).toBeInTheDocument();
  });

  test("a failed answer is read as not known: the page says what it always did", async () => {
    jest.spyOn(API, "get").mockRejectedValue(new Error("offline") as never);

    await draw(<ProbeChecksElement probe={behindProbe()} />);

    expect(screen.queryByTestId("probe-checks-behind-work-refused")).toBeNull();
    expect(text("probe-checks-behind")).toContain(PROBE_WORKERS_SETTING);
  });

  test("an On Time probe's page asks nothing", async () => {
    const get: SpyInstance<typeof API.get> = jest.spyOn(API, "get");

    await draw(<ProbeChecksElement probe={onTimeProbe()} />);

    expect(screen.getByText(PROBE_CHECKS_COPY.onTime)).toBeInTheDocument();
    expect(get).not.toHaveBeenCalled();
  });
});

describe("in every language the Dashboard speaks", () => {
  test("every language words the sentence, keeping {{time}}", () => {
    for (const language of DASHBOARD_LANGUAGES) {
      const translated: string | undefined =
        readDashboardLocale(language)[PROBE_WORK_REFUSED_FIX];

      expect({ language, translated }).not.toEqual({
        language,
        translated: PROBE_WORK_REFUSED_FIX,
      });
      expect(getTemplatePlaceholders(translated || "")).toEqual(["time"]);
    }
  });

  test.each([
    ["de", "OneUptime übergibt dieser Sonde ihre Arbeit nicht"],
    ["fa", "OneUptime کار این پراب را به آن نمی‌دهد"],
    ["ja", "OneUptime がこのプローブに作業を渡していません"],
  ])("in %s the page says it in that language", async (language: string, words: string) => {
    await act(async () => {
      await i18next.changeLanguage(language);
    });

    await draw(
      <ProbeChecksElement probe={behindProbe()} workStatus={REFUSING} />,
    );

    expect(text("probe-checks-behind-work-refused")).toContain(words);
  });
});
