import { describe, expect, test } from "@jest/globals";
import {
  ASSISTANTS,
  CLAUDE_CODE,
  CODEX,
  GEMINI_COPILOT,
} from "./AiObservabilityDocsPages";
import { DOCS_LANGUAGES, readPage } from "./DocsContentSupport";
import { drawnDashboardLabel } from "./DocsDashboardLabels";
import { escapeRegExp } from "./DocsTranslationChecks";

/*
 * Claude Code, Cursor, Codex and Gemini CLI send the text of prompts in log
 * events, which only the logs' scrub rules and drop filters read: a rule on
 * the traces does not touch them (#20445). Each guide that says how to turn
 * the text on names the logs' rules, by the Dashboard's words in every
 * language, and sends on to the page that explains them.
 */

const PAGES: Array<string> = [ASSISTANTS, CLAUDE_CODE, CODEX, GEMINI_COPILOT];

const RULES_PAGE: string = "(/docs/telemetry/drop-filters-and-scrub-rules#";

// "**Logs → Settings**"; the Persian pages put each step in bold of its own.
function settingsPath(language: string, product: string): RegExp {
  const steps: Array<string> = [product, "Settings"].map(
    (label: string): string => {
      return escapeRegExp(drawnDashboardLabel(language, label));
    },
  );

  return new RegExp(`\\*\\*${steps.join("(?: → |\\*\\* > \\*\\*)")}\\*\\*`);
}

// The paragraph that says how to mask what was turned on.
function maskingParagraph(language: string, page: string): string {
  const paragraphs: Array<string> = readPage(language, page)
    .split("\n")
    .filter((line: string): boolean => {
      return line.includes(RULES_PAGE);
    });

  expect(paragraphs).toHaveLength(1);

  return paragraphs[0]!;
}

describe.each(DOCS_LANGUAGES)(
  "Prompt text that is turned on, in %s",
  (language: string) => {
    test.each(PAGES)(
      "is masked by the logs' rules where it is sent in log events: %s",
      (page: string) => {
        expect(maskingParagraph(language, page)).toMatch(
          settingsPath(language, "Logs"),
        );
      },
    );

    test.each([ASSISTANTS, CLAUDE_CODE, GEMINI_COPILOT])(
      "and by the traces' own where it is on spans: %s",
      (page: string) => {
        expect(maskingParagraph(language, page)).toMatch(
          settingsPath(language, "Traces"),
        );
      },
    );
  },
);
