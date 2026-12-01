import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import { FindingRow } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/InstallationHealthSummary";
import OneUptimeDate from "../../../Types/Date";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_BEHIND_BY,
  INSTALLATION_HEALTH_PROBE_BEHIND_BY_WORDS,
  INSTALLATION_HEALTH_PROBE_WORK_REFUSED_FIX,
  INSTALLATION_HEALTH_PROBES,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthProbeBehind,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { ProbeBehindWork } from "../../../Types/Probe/ProbeBehind";
import { ProbeWorkRefusals } from "../../../Types/Probe/ProbeWorkRefusals";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import { ClockFormat } from "../../../Types/UserClock";
import { readAdminDashboardLocale } from "../../Helpers/AdminDashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";
import { ADMIN_DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

/*
 * ONEUPTIME HEALTH'S PROBE FINDINGS, AS A MASTER ADMIN READS THEM
 * (OneUptime issues #11543, #11323).
 *
 * The server fills a finding's values in English. A count in one - how far
 * behind a global probe is, how many probes the App replicas refused - and
 * a time - since when - now go over the wire as what they are, and the
 * Admin Dashboard writes them its reader's way: the count in their
 * language's plural ("um 11 Stunden"), the time in their zone and on the
 * clock they chose (#10304). On 27 November 2026 a global probe handed
 * nothing for twelve hours read here the same as one a minute late, and
 * the replicas that handed nothing out were not here at all.
 */

const HOUR: number = 60 * 60 * 1000;
const SINCE: string = "2026-11-27T04:10:00.000Z";
const REFUSED_SINCE: string = "2026-11-27T04:09:46.000Z";

const PROBE: InstallationHealthProbeBehind = {
  id: "11111111-1111-4111-8111-111111111111",
  name: "Probe-1",
  since: SINCE,
  work: ProbeBehindWork.MonitorChecks,
  behindByMs: 11 * HOUR + 50 * 60 * 1000,
};

function refusals(probes: number = 57): ProbeWorkRefusals {
  return {
    replicas: [
      {
        replica: "oneuptime-app-7f9c5d8b4-x2kqp:1",
        since: REFUSED_SINCE,
        lastRefusingAt: "2026-11-27T16:00:00.000Z",
        isRefusingNow: true,
        asked: 90000,
        refused: 89990,
        probes: probes,
      },
    ],
    replicasReporting: 2,
  };
}

// The findings as the Admin Dashboard reads the server's answer.
function findingsOf(data: {
  behind?: Array<InstallationHealthProbeBehind>;
  refusals?: ProbeWorkRefusals | null;
}): Array<InstallationHealthFinding> {
  const facts: InstallationHealthFacts = {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    globalProbesBehind: data.behind || [],
    probeWorkRefusals: data.refusals,
    version: {
      current: "18.1.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
  };

  const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
    facts: facts,
    addressProof: null,
    checkedAt: "2026-11-27T16:01:00.000Z",
  });

  return InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer)))!
    .findings;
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

// What a finding's row reads, in `locale`.
async function rowIn(
  locale: string,
  finding: InstallationHealthFinding,
): Promise<{ words: string; fix: string; title: string }> {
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
  const words: string = withoutIsolateMarks(
    screen.getByTestId("installation-health-finding-words").textContent || "",
  );
  const title: string = withoutIsolateMarks(
    screen.getByTestId("installation-health-finding-title").textContent || "",
  );

  return {
    words: words,
    title: title,
    fix: withoutIsolateMarks(row.textContent || "")
      .replace(title, "")
      .replace(words, ""),
  };
}

function find(
  findings: Array<InstallationHealthFinding>,
  id: string,
): InstallationHealthFinding {
  return findings.find((finding: InstallationHealthFinding): boolean => {
    return finding.id === id;
  })!;
}

afterEach(() => {
  cleanup();
  OneUptimeDate.setUserClock(null);
});

describe("a global probe behind, on OneUptime Health (#11543)", () => {
  const behindId: string = `${InstallationHealthFindingId.GlobalProbeBehind}-${PROBE.id}`;

  test("says how far behind it is, and since when in the reader's zone - not the server's UTC", async () => {
    const row: { words: string } = await rowIn(
      "en",
      find(findingsOf({ behind: [PROBE] }), behindId),
    );

    expect(row.words).toMatch(/^Probe-1 is behind by 11\shours: since /);
    expect(row.words).toContain(
      OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
        OneUptimeDate.fromString(SINCE),
      ),
    );
    expect(row.words).not.toContain("2026-11-27 04:10 UTC");
  });

  test.each([
    [
      "de",
      11 * HOUR + 50 * 60 * 1000,
      "Probe-1 ist um 11 Stunden im Rückstand",
    ],
    ["de", HOUR + 5 * 60 * 1000, "Probe-1 ist um 1 Stunde im Rückstand"],
    ["fr", 3 * 24 * HOUR, "Probe-1 a 3 jours de retard"],
    ["ru", 11 * HOUR, "Probe-1 отстаёт на 11 ч."],
    ["ja", 11 * HOUR, "Probe-1 は 11 時間遅れています"],
  ])(
    "in %s, %i ms behind reads in that language's plural",
    async (locale: string, behindByMs: number, words: string) => {
      const row: { words: string } = await rowIn(
        locale,
        find(findingsOf({ behind: [{ ...PROBE, behindByMs }] }), behindId),
      );

      expect(row.words.replace(/\s/g, " ")).toContain(words);
    },
  );

  test("since when is on the reader's clock: 24-hour for one who chose it, 12-hour for another", async () => {
    const finding: InstallationHealthFinding = find(
      findingsOf({ behind: [PROBE] }),
      behindId,
    );

    OneUptimeDate.setUserClock(ClockFormat.TwentyFourHour);
    const twentyFour: string = (await rowIn("en", finding)).words;
    cleanup();

    OneUptimeDate.setUserClock(ClockFormat.TwelveHour);
    const twelve: string = (await rowIn("en", finding)).words;

    expect(twentyFour).not.toMatch(/\b(AM|PM)\b/);
    expect(twelve).toMatch(/\b(AM|PM)\b/);
  });
});

describe("App replicas that refuse the probes their work, on OneUptime Health (#11323)", () => {
  test("which, since when, how many probes - and the behind probe is not told to be resized", async () => {
    const findings: Array<InstallationHealthFinding> = findingsOf({
      behind: [PROBE],
      refusals: refusals(),
    });

    const work: { words: string; title: string } = await rowIn(
      "en",
      find(findings, InstallationHealthFindingId.ProbeWorkRefused),
    );

    expect(work.title).toBe("Probe scheduling");
    expect(work.words).toMatch(
      /^Since .+, most of the probes' requests for work have been answered busy by oneuptime-app-7f9c5d8b4-x2kqp:1, which refused 57\sprobes their work/,
    );
    cleanup();

    const probe: { fix: string } = await rowIn(
      "en",
      find(
        findings,
        `${InstallationHealthFindingId.GlobalProbeBehind}-${PROBE.id}`,
      ),
    );

    expect(probe.fix).toContain("Nothing on the probe needs to change");
    expect(probe.fix).not.toContain("GLOBAL_PROBE_1_MONITORING_WORKERS");
  });

  test.each([
    ["de", 57, "Ohne Arbeit: 57 Sonden", "Arbeitsverteilung an Sonden"],
    ["de", 1, "Ohne Arbeit: 1 Sonde", "Arbeitsverteilung an Sonden"],
    ["ru", 57, "затронуто зондов: 57", "Раздача работы зондам"],
    ["ar", 57, "57 من المسابير", "توزيع العمل على المسابير"],
  ])(
    "in %s, %i probes read in that language",
    async (locale: string, probes: number, words: string, title: string) => {
      const row: { words: string; title: string } = await rowIn(
        locale,
        find(
          findingsOf({ refusals: refusals(probes) }),
          InstallationHealthFindingId.ProbeWorkRefused,
        ),
      );

      expect(row.title).toBe(title);
      expect(row.words.replace(/\s/g, " ")).toContain(words);
    },
  );
});

describe("in every language the Admin Dashboard speaks", () => {
  const sentences: Array<string> = [
    INSTALLATION_HEALTH_PROBE_BEHIND_BY_WORDS[ProbeBehindWork.MonitorChecks],
    INSTALLATION_HEALTH_PROBE_BEHIND_BY_WORDS[ProbeBehindWork.DevicePolls],
    INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ProbeWorkRefused]
      .title,
    INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ProbeWorkRefused]
      .words,
    INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ProbeWorkRefused].fix,
    INSTALLATION_HEALTH_PROBE_WORK_REFUSED_FIX,
  ];
  const plurals: Array<{ one: string; other: string }> = [
    INSTALLATION_HEALTH_BEHIND_BY.minute,
    INSTALLATION_HEALTH_BEHIND_BY.hour,
    INSTALLATION_HEALTH_BEHIND_BY.day,
    INSTALLATION_HEALTH_PROBES,
  ];

  test("English holds every sentence, and each plural's one form", () => {
    const english: Record<string, unknown> = readAdminDashboardLocale("en");

    for (const sentence of sentences) {
      expect(english[sentence]).toBe(sentence);
    }

    for (const plural of plurals) {
      expect(english[plural.other]).toBe(plural.other);
      expect(english[`${plural.other}_one`]).toBe(plural.one);
    }
  });

  test.each(
    ADMIN_DASHBOARD_LANGUAGES.map((language: string) => {
      return [language];
    }),
  )("%s words them all, keeping their placeholders", (language: string) => {
    const locale: Record<string, unknown> = readAdminDashboardLocale(language);

    for (const sentence of sentences) {
      const translated: unknown = locale[sentence];

      expect({ language, sentence, translated }).not.toEqual({
        language,
        sentence,
        translated: sentence,
      });
      expect(getTemplatePlaceholders(String(translated)).sort()).toEqual(
        getTemplatePlaceholders(sentence).sort(),
      );
    }

    for (const plural of plurals) {
      for (const key of [plural.other, `${plural.other}_one`]) {
        expect(getTemplatePlaceholders(String(locale[key]))).toEqual(["count"]);
      }
    }
  });
});
