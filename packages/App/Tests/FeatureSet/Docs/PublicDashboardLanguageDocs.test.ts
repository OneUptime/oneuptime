import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * What the sharing guide says of a public dashboard's language (#22102): it
 * is the visitor's, for the widgets too, and what the dashboard's owner
 * typed is nobody's to translate. The page is translated line for line, so
 * each language says it where the English page does. What it says is held to
 * the product by Common/Tests/App/PublicDashboard/
 * PublicDashboardWidgetWords.test.ts and the browser tests of
 * E2E/PublicDashboardTheme.
 */

const CONTENT_DIR: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Docs/Content",
);

const ENGLISH: string =
  "- Speaks each visitor's language: their browser's, or the one they pick with the globe button in its toolbar, which their browser remembers. From 19.1.0, the widgets speak it too, their dates and numbers included. What you typed, such as titles, texts and units of your own, reads as you wrote it.";

function linesOf(language: string): Array<string> {
  return fs
    .readFileSync(
      path.join(CONTENT_DIR, language, "dashboards/sharing.md"),
      "utf8",
    )
    .split("\n");
}

describe("the language a public dashboard speaks, in the sharing guide", () => {
  const place: number = linesOf("en").indexOf(ENGLISH);

  it("is said under Public dashboards", () => {
    const before: Array<string> = linesOf("en").slice(0, place);

    expect(place).toBeGreaterThan(0);
    expect(
      before.reverse().find((line: string): boolean => {
        return line.startsWith("## ");
      }),
    ).toBe("## Public dashboards");
  });

  it.each(
    SUPPORTED_DOCS_LANGUAGE_CODES.filter((language: string): boolean => {
      return language !== "en";
    }),
  )("is said at the same place in %s", (language: string) => {
    const line: string = linesOf(language)[place] as string;

    expect(linesOf(language)).toHaveLength(linesOf("en").length);
    expect(line).toMatch(/^- \S/);
    expect(line).toContain("19.1.0");
    expect(line).not.toBe(ENGLISH);
  });
});
