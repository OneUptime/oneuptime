import { TRANSLATED_LANGUAGES, readPage } from "./DocsContentSupport";
import { drawnDashboardLabel } from "./DocsDashboardLabels";
import { describe, expect, test } from "@jest/globals";

/*
 * THE MATRIX PAGE, WHOLE IN EVERY LANGUAGE (#13474).
 *
 * The sixteen translations of the Matrix page (#13453) were abridged. The
 * bot commands row dropped where the Appservice settings must match, the
 * E2EE item the strict Tchap and BwMessenger example and its last step
 * (point OneUptime's Homeserver URL at Pantalaimon), the verification link
 * the sentence that nobody can link another person's account, and other
 * lines a code span. Persian and Hindi named Incidents otherwise than their
 * menus, and every translation left the roles in English. These hold each
 * translation to what its English line names, as its Dashboard draws it.
 */

const PAGE: string = "workspace-connections/matrix";
const ENGLISH: Array<string> = readPage("en", PAGE).split("\n");
const CODE_SPAN: RegExp = /`([^`]+)`/g;

// The index of the English line that starts so.
function englishLineStarting(start: string): number {
  const index: number = ENGLISH.findIndex((line: string): boolean => {
    return line.startsWith(start);
  });

  expect({ start, found: index >= 0 }).toEqual({ start, found: true });

  return index;
}

function translatedLine(language: string, index: number): string {
  return readPage(language, PAGE).split("\n")[index] || "";
}

// A label in bold, as the language's Dashboard draws it.
function bold(language: string, english: string): string {
  return `**${drawnDashboardLabel(language, english)}**`;
}

// A path through the Dashboard's menus, as the language draws each step.
function menuPath(language: string, steps: Array<string>): string {
  return steps
    .map((step: string): string => {
      return bold(language, step);
    })
    .join(" > ");
}

function codeSpans(line: string): Array<string> {
  return Array.from(line.matchAll(CODE_SPAN))
    .map((match: RegExpMatchArray): string => {
      return match[1] as string;
    })
    .sort();
}

describe("the Matrix page, in each translation", () => {
  test.each(TRANSLATED_LANGUAGES)(
    "%s keeps the English lines and every code span on them",
    (language: string) => {
      const lines: Array<string> = readPage(language, PAGE).split("\n");
      const differing: Array<number> = [];

      ENGLISH.forEach((english: string, index: number): void => {
        if (
          JSON.stringify(codeSpans(english)) !==
          JSON.stringify(codeSpans(lines[index] || ""))
        ) {
          differing.push(index + 1);
        }
      });

      expect(lines.length).toBe(ENGLISH.length);
      expect({ language, differing }).toEqual({ language, differing: [] });
    },
  );

  test.each(TRANSLATED_LANGUAGES)(
    "%s says where the Appservice settings must match, and where a responder links their Matrix user ID",
    (language: string) => {
      const line: string = translatedLine(
        language,
        englishLineStarting("| Bot commands (`!ack`, `!resolve`, `!note`)"),
      );

      expect(line).toContain(
        menuPath(language, ["Project Settings", "Workspace", "Matrix"]),
      );
      expect(line).toContain(
        menuPath(language, ["User Settings", "Workspace", "Matrix"]),
      );
    },
  );

  test.each(TRANSLATED_LANGUAGES)(
    "%s keeps the E2EE item's Tchap and BwMessenger example and its last step",
    (language: string) => {
      const line: string = translatedLine(
        language,
        englishLineStarting("- **End-to-End Encryption (E2EE)**:"),
      );

      expect(line).toContain("Tchap");
      expect(line).toContain("BwMessenger");
      expect(line).toContain("(https://github.com/matrix-org/pantalaimon)");
      // Put between OneUptime and the homeserver, and named by the Homeserver URL.
      expect(line).toContain(bold(language, "Homeserver URL"));
      expect(line.split("Pantalaimon").length - 1).toBeGreaterThanOrEqual(2);
    },
  );

  test.each(TRANSLATED_LANGUAGES)(
    "%s says nobody can link another person's Matrix account without the OneUptime session too",
    (language: string) => {
      const line: string = translatedLine(
        language,
        englishLineStarting("Each verification link is single-use"),
      );

      // Its second sentence names the OneUptime session and the Matrix account.
      expect(line).toContain("OneUptime");
      expect(line).toContain("Matrix");
    },
  );

  test.each(TRANSLATED_LANGUAGES)(
    "%s opens the rule step at Incidents, as its menu names it",
    (language: string) => {
      const line: string = translatedLine(
        language,
        englishLineStarting("Go to **Incidents** > **Workspace** > **Matrix**"),
      );

      expect(line).toContain(
        menuPath(language, ["Incidents", "Workspace", "Matrix"]),
      );
    },
  );

  test.each(TRANSLATED_LANGUAGES)(
    "%s names the roles that connect and disconnect Matrix as its Dashboard draws them",
    (language: string) => {
      const line: string = translatedLine(
        language,
        englishLineStarting("- **A role that may connect the project:**"),
      );

      for (const role of ["Project Owner", "Project Admin", "Project Member"]) {
        expect({
          language,
          line,
          role: line.includes(bold(language, role)),
        }).toEqual({ language, line, role: true });
      }
    },
  );
});
