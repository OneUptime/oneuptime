import { readPage } from "./DocsContentSupport";
import { sectionAtEnglishPlace } from "./UpgradingDocsNotes";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import { describe, expect, test } from "@jest/globals";

/*
 * Ingestion budgets count what is stored from 18.8.0 on, no longer what
 * arrives (#18806), so a budget from before is used up sooner. Every
 * language's upgrade guide says so among the steps for 18, before the
 * upgrade, and names where the right number stands: Telemetry Usage has
 * counted what is stored all along. The page on budgets does so too.
 */

const USAGE_LINK: string = "(/docs/telemetry/usage)";
const NUMBERED_STEP: RegExp = /\n(?=\d+\. )/;

describe("ingestion budgets count what is stored", () => {
  test.each([...SUPPORTED_DOCS_LANGUAGE_CODES])(
    "%s: the steps for 18 say it, and where the right number stands",
    (language: string) => {
      const steps: Array<string> = sectionAtEnglishPlace(
        language,
        "What you need to do for 18",
      )
        .split(NUMBERED_STEP)
        .filter((step: string): boolean => {
          return step.includes(USAGE_LINK);
        });

      expect(steps).toHaveLength(1);
      expect(steps[0]).toContain("18.8.0");
      expect(steps[0]).toContain("18.7");
    },
  );

  test.each([...SUPPORTED_DOCS_LANGUAGE_CODES])(
    "%s: the page on budgets names Telemetry Usage where it says what counts",
    (language: string) => {
      // The bullet that says how big a GB is.
      const bullets: Array<string> = readPage(
        language,
        "telemetry/ingestion-budgets",
      )
        .split("\n")
        .filter((line: string): boolean => {
          return line.includes("1024³");
        });

      expect(bullets).toHaveLength(1);
      expect(bullets[0]).toContain(USAGE_LINK);
    },
  );
});
