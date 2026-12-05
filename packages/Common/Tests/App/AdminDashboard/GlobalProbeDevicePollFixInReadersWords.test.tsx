import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import { FindingRow } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/InstallationHealthSummary";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ABOUT_DEVICES,
  INSTALLATION_HEALTH_COMPOSE_PROBE_FIX,
  INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX,
  InstallationHealthAnswer,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthProbeBehind,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { ProbeBehindWork } from "../../../Types/Probe/ProbeBehind";
import {
  ProbeDevicePollCapacity,
  ProbeDevicePollCapacityVerdict,
} from "../../../Types/Probe/ProbeDevicePollCapacity";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import { readAdminDashboardLocale } from "../../Helpers/AdminDashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";
import { ADMIN_DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

/*
 * WHAT A GLOBAL PROBE BEHIND ON ITS NETWORK DEVICES NEEDS, AS A MASTER ADMIN
 * READS IT ON ONEUPTIME HEALTH (OneUptime issue #11880).
 *
 * A self-hosted server's own probes are global, and OneUptime Health is
 * their page. When OneUptime can tell, a global probe behind on its
 * devices says how many it polls a minute, how many it needs to, and what
 * to set - in the reader's language, the counts in its plural and digits,
 * the values to type as they are typed. A Docker Compose probe that says
 * whose settings it is set by is told its own: probe-2's, not probe-1's.
 */

const PROBE: InstallationHealthProbeBehind = {
  id: "33333333-3333-4333-8333-333333333333",
  name: "Probe-1",
  since: "2026-12-03T11:20:00.000Z",
  work: ProbeBehindWork.DevicePolls,
  behindByMs: 26 * 60 * 1000,
};

const FINDING_ID: string = `${InstallationHealthFindingId.GlobalProbeDevicesBehind}-${PROBE.id}`;

// Five copies at 25 each, polling about 190 of 1,200 devices due a minute.
const FIVE_COPIES: ProbeDevicePollCapacity = {
  verdict: ProbeDevicePollCapacityVerdict.NeedsMore,
  deviceCount: 6000,
  pollsDuePerMinute: 1200,
  pollsPerMinute: 6000 / 31,
  suggestedCopies: 5,
  suggestedPollsAtOnceEach: 195,
};

const ONE_COPY: ProbeDevicePollCapacity = {
  verdict: ProbeDevicePollCapacityVerdict.NeedsMore,
  deviceCount: 400,
  pollsDuePerMinute: 80,
  pollsPerMinute: 21,
  suggestedCopies: 1,
  suggestedPollsAtOnceEach: 120,
};

const CATCHING_UP: ProbeDevicePollCapacity = {
  verdict: ProbeDevicePollCapacityVerdict.CatchingUp,
  deviceCount: 6000,
  pollsDuePerMinute: 1200,
  pollsPerMinute: 1317,
  suggestedCopies: null,
  suggestedPollsAtOnceEach: null,
};

// The finding as the Admin Dashboard reads the server's answer.
function findingFor(
  capacity: ProbeDevicePollCapacity,
  configEnvPrefix?: string | undefined,
): InstallationHealthFinding {
  const facts: InstallationHealthFacts = {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    globalProbesBehind: [
      {
        ...PROBE,
        capacity: capacity,
        ...(configEnvPrefix ? { configEnvPrefix: configEnvPrefix } : {}),
      },
    ],
    probeWorkRefusals: null,
    version: {
      current: "18.3.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
  };

  const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
    facts: facts,
    addressProof: null,
    checkedAt: "2026-12-03T12:00:00.000Z",
  });

  return InstallationHealthUtil.parseAnswer(
    JSON.parse(JSON.stringify(answer)),
  )!.findings.find((finding: InstallationHealthFinding): boolean => {
    return finding.id === FINDING_ID;
  })!;
}

async function instanceFor(locale: string): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: locale,
    fallbackLng: "en",
    resources: {
      en: { translation: readAdminDashboardLocale("en") },
      [locale]: { translation: readAdminDashboardLocale(locale) },
    },
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });

  return instance;
}

// The fix its row reads, in `locale`, every space a plain one.
async function fixIn(
  locale: string,
  finding: InstallationHealthFinding,
): Promise<string> {
  const instance: i18n = await instanceFor(locale);

  render(
    <I18nextProvider i18n={instance}>
      <MemoryRouter>
        <FindingRow finding={finding} />
      </MemoryRouter>
    </I18nextProvider>,
  );

  await act(async () => {
    await Promise.resolve();
  });

  const row: HTMLElement = screen.getByTestId(
    `installation-health-${finding.id}`,
  );
  const title: string = withoutIsolateMarks(
    screen.getByTestId("installation-health-finding-title").textContent || "",
  );
  const words: string = withoutIsolateMarks(
    screen.getByTestId("installation-health-finding-words").textContent || "",
  );

  return withoutIsolateMarks(row.textContent || "")
    .replace(title, "")
    .replace(words, "")
    .replace(/\s/g, " ");
}

afterEach(() => {
  cleanup();
});

describe("a global probe behind on its network devices, on OneUptime Health", () => {
  test("in English: how many it polls, how many it needs to, and the replicaCount and concurrency to set", async () => {
    expect(await fixIn("en", findingFor(FIVE_COPIES))).toContain(
      "It polls about 190 devices a minute, and needs to poll about 1,200 devices a minute to poll each as often as set. To keep up, set the probe's replicaCount to 5 and its networkDevicePollConcurrency to 195 in the Helm values, and give it the CPU to match.",
    );
  });

  test("in English, on one copy: the setting by the Helm values, or by the config.env of whichever Docker Compose probe it is", async () => {
    expect(await fixIn("en", findingFor(ONE_COPY))).toContain(
      "It polls about 21 devices a minute, and needs to poll about 80 devices a minute to poll each as often as set. To keep up, set the probe's networkDevicePollConcurrency in the Helm values to 120, and give it the CPU to match. On Docker Compose, set GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY in config.env to 120 if GLOBAL_PROBE_1_NAME is the probe's name, or GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY if GLOBAL_PROBE_2_NAME is.",
    );
  });

  test("in English, on probe-2's one copy: its own setting in config.env", async () => {
    expect(await fixIn("en", findingFor(ONE_COPY, "GLOBAL_PROBE_2"))).toContain(
      "It polls about 21 devices a minute, and needs to poll about 80 devices a minute to poll each as often as set. To keep up, set GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY in config.env to 120, and give it the CPU to match.",
    );
  });

  test("in English, catching up: nothing needs to change", async () => {
    expect(await fixIn("en", findingFor(CATCHING_UP))).toContain(
      "It polls about 1,300 devices a minute and needs to poll only about 1,200 devices a minute to poll each as often as set, so it is catching up: nothing on it needs to change.",
    );
  });

  test.each([
    [
      "de",
      FIVE_COPIES,
      "Die Sonde fragt etwa 190 Geräte pro Minute ab und müsste etwa 1.200 Geräte pro Minute abfragen, um jedes so oft abzufragen wie eingestellt. Um Schritt zu halten, setzen Sie in den Helm-Werten replicaCount der Sonde auf 5 und ihr networkDevicePollConcurrency auf 195, und geben Sie ihr die passende CPU.",
    ],
    ["ja", FIVE_COPIES, "1 分あたり約 190 台のデバイスをポーリング"],
    ["ja", FIVE_COPIES, "Helm の値でプローブの replicaCount を 5 に、"],
    // Russian: 21 in its one form, after около.
    ["ru", ONE_COPY, "Зонд опрашивает около 21 устройства в минуту"],
    ["ru", ONE_COPY, "если GLOBAL_PROBE_1_NAME — имя зонда"],
    ["ru", FIVE_COPIES, "Зонд опрашивает около 190 устройств в минуту"],
    ["fr", CATCHING_UP, "elle rattrape donc son retard"],
  ])(
    "in %s it reads in that language",
    async (
      locale: string,
      capacity: ProbeDevicePollCapacity,
      expected: string,
    ) => {
      expect(await fixIn(locale, findingFor(capacity))).toContain(expected);
    },
  );

  test.each([
    [
      "de",
      "setzen Sie GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY in config.env auf 120",
    ],
    [
      "ja",
      "config.env の GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY を 120 に設定し",
    ],
    [
      "fr",
      "réglez GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY dans config.env sur 120",
    ],
  ])(
    "in %s, probe-2 is told its own setting",
    async (locale: string, expected: string) => {
      const fix: string = await fixIn(
        locale,
        findingFor(ONE_COPY, "GLOBAL_PROBE_2"),
      );

      expect(fix).toContain(expected);
      expect(fix).not.toContain("GLOBAL_PROBE_1_");
    },
  );

  test("in Persian, the counts in its digits, and the values to type as they are typed", async () => {
    const fix: string = await fixIn("fa", findingFor(FIVE_COPIES));

    expect(fix).toContain("حدود ۱۹۰ دستگاه");
    expect(fix).toContain("روی 5 و");
    expect(fix).toContain("روی 195 بگذارید");
    expect(fix).not.toContain("190");
  });
});

describe("in every language the Admin Dashboard speaks", () => {
  const sentences: Array<string> = [
    INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.oneCopy,
    INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.copies,
    INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.catchingUp,
    INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.monitorChecks,
    INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.devicePolls,
    INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.devicePollsOneCopy,
  ];

  test("English holds every sentence, and the count's one form", () => {
    const english: Record<string, unknown> = readAdminDashboardLocale("en");

    for (const sentence of sentences) {
      expect(english[sentence]).toBe(sentence);
    }

    expect(english[INSTALLATION_HEALTH_ABOUT_DEVICES.other]).toBe(
      INSTALLATION_HEALTH_ABOUT_DEVICES.other,
    );
    expect(english[`${INSTALLATION_HEALTH_ABOUT_DEVICES.other}_one`]).toBe(
      INSTALLATION_HEALTH_ABOUT_DEVICES.one,
    );
  });

  test.each(
    ADMIN_DASHBOARD_LANGUAGES.map((language: string) => {
      return [language];
    }),
  )("%s words them all, keeping their placeholders", (language: string) => {
    const locale: Record<string, unknown> = readAdminDashboardLocale(language);

    for (const sentence of sentences) {
      const translated: unknown = locale[sentence];

      expect(typeof translated).toBe("string");
      expect({ language, sentence, translated }).not.toEqual({
        language,
        sentence,
        translated: sentence,
      });
      expect(getTemplatePlaceholders(String(translated)).sort()).toEqual(
        getTemplatePlaceholders(sentence).sort(),
      );
      // The settings are named as they are typed.
      for (const name of [
        "networkDevicePollConcurrency",
        "GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY",
        "GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY",
        "GLOBAL_PROBE_1_NAME",
        "GLOBAL_PROBE_2_NAME",
        "config.env",
        "replicaCount",
      ]) {
        expect(String(translated).includes(name)).toBe(sentence.includes(name));
      }
    }

    for (const key of [
      INSTALLATION_HEALTH_ABOUT_DEVICES.other,
      `${INSTALLATION_HEALTH_ABOUT_DEVICES.other}_one`,
    ]) {
      expect(getTemplatePlaceholders(String(locale[key]))).toEqual(["count"]);
    }
  });
});
