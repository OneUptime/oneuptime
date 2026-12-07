import { readPage, TRANSLATED_LANGUAGES } from "./DocsContentSupport";
import { toLatinDigits } from "./DocsTranslationChecks";
import { CustomDomainCopy } from "../../../FeatureSet/Dashboard/src/Components/CustomDomain/CustomDomainCopy";
import {
  CNAME_CHECK_DAILY_AFTER_IN_MS,
  CNAME_CHECK_HOURLY_AFTER_IN_MS,
  CNAME_CHECK_RUN_INTERVAL_IN_MINUTES,
  CNAME_CHECK_WEEKLY_AFTER_IN_MS,
} from "Common/Server/Utils/CustomDomain/CnameCheckSchedule";
import {
  DASHBOARD_LANGUAGES,
  readDashboardLocale,
} from "Common/Tests/Helpers/DashboardLocales";
import { describe, expect, it } from "@jest/globals";

/*
 * HOW OFTEN A MISSING CNAME RECORD IS LOOKED FOR, AS DNS SETUP AND THE DOCS
 * SAY IT (#12687).
 *
 * Since #12165 the status page, dashboard and form domain sweeps look for a
 * missing CNAME record less often the longer it is missing
 * (CnameCheckSchedule): on every run, every 15 minutes, for the first hour,
 * hourly for the first day, daily until 30 days, then weekly. DNS Setup and
 * four docs pages still said "every 15 minutes", in every language, so
 * someone who opened DNS Setup a week later read that the record was
 * looked for every 15 minutes when it was looked for once a day.
 *
 * The English here is built from the schedule's own constants, so a change
 * to the schedule fails until DNS Setup and the docs say the new one; and
 * every language says the schedule's figures where its English does.
 */

const HOUR_IN_MS: number = 60 * 60 * 1000;
const DAY_IN_MS: number = 24 * HOUR_IN_MS;

// "the first 30 days": how long a domain is looked for once a day.
const DAILY_FOR_DAYS: number = CNAME_CHECK_WEEKLY_AFTER_IN_MS / DAY_IN_MS;

const SCHEDULE: string = `every ${CNAME_CHECK_RUN_INTERVAL_IN_MINUTES} minutes for the first hour, hourly for the first day, daily for the first ${DAILY_FOR_DAYS} days and weekly after that`;

// The docs say from when: the schedule starts again on an edit or a failed Check now.
const SCHEDULE_FROM_ADDING: string = `every ${CNAME_CHECK_RUN_INTERVAL_IN_MINUTES} minutes for the first hour after the domain is added, hourly for the first day, daily for the first ${DAILY_FOR_DAYS} days and weekly after that`;

const STARTS_OVER: string =
  "Editing the domain, or a **Check now** that finds no record, starts this over.";

// DNS Setup's four sentences: each says the schedule.
const DNS_SETUP: Array<[string, string, string]> = [
  [
    "dnsSetupWhatHappensNext",
    CustomDomainCopy.dnsSetupWhatHappensNext,
    `We check for this record ${SCHEDULE}. Once it is live, we issue a free SSL certificate for this domain.`,
  ],
  [
    "dnsSetupWhatHappensNextUploaded",
    CustomDomainCopy.dnsSetupWhatHappensNextUploaded,
    `We check for this record ${SCHEDULE}. Once it is live, we serve this domain with the certificate you uploaded.`,
  ],
  [
    "dnsSetupWhatHappensNextWithoutFreeCertificate",
    CustomDomainCopy.dnsSetupWhatHappensNextWithoutFreeCertificate,
    `We check for this record ${SCHEDULE}. Added it already? Click Check now.`,
  ],
  [
    "dnsSetupWhatHappensNextTwoRecords",
    CustomDomainCopy.dnsSetupWhatHappensNextTwoRecords,
    `we add this domain and check its CNAME record. After that we keep checking it ${SCHEDULE}.`,
  ],
];

// The docs pages that give the whole schedule, and the English each gives it in.
const DOCS: Array<[string, string]> = [
  [
    "status-pages/branding-and-domains",
    `verifies yours as soon as it is live, whether or not you come back: ${SCHEDULE_FROM_ADDING}. ${STARTS_OVER}`,
  ],
  [
    "dashboards/sharing",
    `whether or not you come back. It checks ${SCHEDULE_FROM_ADDING}. ${STARTS_OVER}`,
  ],
  [
    "forms/sharing-and-security",
    `in the same check. It checks ${SCHEDULE_FROM_ADDING}. ${STARTS_OVER}`,
  ],
];

/*
 * The guide is read in one sitting (GuidesDocs' word limit): it says the
 * first hour's checks and that they slow down.
 */
const GUIDE: [string, string] = [
  "guides/status-page",
  `OneUptime checks its CNAME record every ${CNAME_CHECK_RUN_INTERVAL_IN_MINUTES} minutes, then less often, and verifies it when the record is live`,
];

// What the pages said before: every 15 minutes, with no end.
const OLD_WORDING: RegExp =
  /every unverified domain every 15 minutes|record every 15 minutes, and verifies/;

// The figures a text writes, in Latin digits (Persian writes its own).
function figuresIn(text: string): Array<string> {
  return (toLatinDigits(text).match(/\d+/g) || []).sort();
}

describe("how often a missing CNAME record is looked for, as DNS Setup and the docs say it", () => {
  it("the schedule's steps are the first hour and the first day its words name", () => {
    expect(CNAME_CHECK_HOURLY_AFTER_IN_MS).toBe(HOUR_IN_MS);
    expect(CNAME_CHECK_DAILY_AFTER_IN_MS).toBe(DAY_IN_MS);
    expect(Number.isInteger(DAILY_FOR_DAYS)).toBe(true);
  });

  it("DNS Setup says the schedule in each of its four sentences", () => {
    for (const [property, sentence, words] of DNS_SETUP) {
      expect({ property, says: sentence.includes(words) }).toEqual({
        property,
        says: true,
      });
      // "every 15 minutes" only as the first hour's.
      expect({
        property,
        says: sentence.replace(SCHEDULE, "").includes("every 15 minutes"),
      }).toEqual({ property, says: false });
    }
  });

  it("every Dashboard language words the four sentences, with the schedule's figures", () => {
    const figures: Array<string> = [
      `${CNAME_CHECK_RUN_INTERVAL_IN_MINUTES}`,
      `${DAILY_FOR_DAYS}`,
    ].sort();
    const found: Array<string> = [];

    for (const language of DASHBOARD_LANGUAGES) {
      const words: Record<string, string> = readDashboardLocale(language);

      for (const [property, sentence] of DNS_SETUP) {
        const wording: string | undefined = words[sentence];

        if (!wording || wording === sentence) {
          found.push(`${language} ${property}: not worded`);
          continue;
        }

        if (figuresIn(wording).join(" ") !== figures.join(" ")) {
          found.push(
            `${language} ${property}: figures ${figuresIn(wording).join(" ")}`,
          );
        }
      }
    }

    expect(DASHBOARD_LANGUAGES.length).toBeGreaterThan(15);
    expect(found).toEqual([]);
  });

  it("the docs say the schedule on each of the four pages, and no 15-minute check", () => {
    for (const [page, words] of [...DOCS, GUIDE]) {
      const english: string = readPage("en", page);

      expect({ page, says: english.includes(words) }).toEqual({
        page,
        says: true,
      });
      expect({ page, says: english.includes("15-minute check") }).toEqual({
        page,
        says: false,
      });
      expect({ page, says: OLD_WORDING.test(english) }).toEqual({
        page,
        says: false,
      });
    }
  });

  it("every docs language gives the daily checks' days on the line its English does", () => {
    const found: Array<string> = [];

    for (const [page, words] of DOCS) {
      const englishLines: Array<string> = readPage("en", page).split("\n");
      const at: number = englishLines.findIndex((line: string): boolean => {
        return line.includes(words.split(". ")[0] as string);
      });

      expect({ page, at: at >= 0 }).toEqual({ page, at: true });

      for (const language of TRANSLATED_LANGUAGES) {
        const line: string = readPage(language, page).split("\n")[at] || "";

        if (!figuresIn(line).includes(`${DAILY_FOR_DAYS}`)) {
          found.push(`${language} ${page}:${at + 1}`);
        }
      }
    }

    expect(TRANSLATED_LANGUAGES.length).toBeGreaterThan(15);
    expect(found).toEqual([]);
  });
});
