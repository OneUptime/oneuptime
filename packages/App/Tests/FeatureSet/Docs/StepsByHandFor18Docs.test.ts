import { readPage } from "./DocsContentSupport";
import { sectionAtEnglishPlace } from "./UpgradingDocsNotes";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import { describe, expect, test } from "@jest/globals";

/*
 * Two steps for 18 that somebody has to do by hand (#18852), in every
 * language, each held to the page it sends people to:
 *
 *   - the metrics that only Node.js has are gone, so an alert on one never
 *     fires again: none of them is in the tables of Monitor OneUptime, which
 *     list what OneUptime records, and the one to watch instead is;
 *   - a Twilio number from before 18.8.0 gets the address for its call status
 *     changes that Incoming Call Policy gives.
 */

const NUMBERED_STEP: RegExp = /\n(?=\d+\. )/;
const PROCESS_METRIC: RegExp =
  /`((?:process\.runtime\.nodejs|oneuptime\.process)\.[a-z_.]+)`/g;
const RECORDED_METRIC: RegExp = /^\| `([a-z_.]+)` \|/gm;
const CALL_ENDED_ADDRESS: RegExp =
  /`(https:[^`]*\/notification\/incoming-call\/ended)`/;

const named: (text: string, pattern: RegExp) => Array<string> = (
  text: string,
  pattern: RegExp,
): Array<string> => {
  return Array.from(text.matchAll(pattern)).map(
    (match: RegExpMatchArray): string => {
      return match[1]!;
    },
  );
};

// The one step for 18 that sends people to this page.
const stepThatLinks: (language: string, page: string) => string = (
  language: string,
  page: string,
): string => {
  const steps: Array<string> = sectionAtEnglishPlace(
    language,
    "What you need to do for 18",
  )
    .split(NUMBERED_STEP)
    .filter((step: string): boolean => {
      return step.includes(`(/docs/${page})`);
    });

  expect(steps).toHaveLength(1);

  return steps[0]!;
};

describe("the steps for 18 that are done by hand", () => {
  test.each([...SUPPORTED_DOCS_LANGUAGE_CODES])(
    "%s: name the metrics that are gone, and one that is recorded",
    (language: string) => {
      const page: string = "self-hosted/monitor-oneuptime";
      const recorded: Array<string> = named(
        readPage("en", page),
        RECORDED_METRIC,
      );
      const metrics: Array<string> = named(
        stepThatLinks(language, page),
        PROCESS_METRIC,
      );

      expect(metrics).toHaveLength(11);
      expect(
        metrics.filter((metric: string): boolean => {
          return recorded.includes(metric);
        }),
      ).toEqual(["process.runtime.nodejs.memory.rss"]);
    },
  );

  test.each([...SUPPORTED_DOCS_LANGUAGE_CODES])(
    "%s: give the address that a Twilio number needs",
    (language: string) => {
      const page: string = "on-call/incoming-call-policy";
      const address: string | undefined = CALL_ENDED_ADDRESS.exec(
        stepThatLinks(language, page),
      )?.[1];

      expect(address).toBeDefined();
      expect(readPage(language, page)).toContain(address!);
    },
  );
});
