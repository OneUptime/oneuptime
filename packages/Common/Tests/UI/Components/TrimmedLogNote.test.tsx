import "@testing-library/jest-dom";
import { cleanup, render, screen } from "@testing-library/react";
import React from "react";
import fs from "fs";
import path from "path";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * What View Logs says above a state or status change's check that is not
 * whole: one cut to its size limit as it was stored (#9189), or one trimmed
 * to its summary once it was kept in full long enough (#12203) - a reader
 * who finds no response body there learns why, and that nothing is wrong.
 *
 * The translation hook answers in German here, so every test also proves
 * the words are looked up rather than written in.
 */

const mockGerman: Record<string, string> = {
  "This check was too large to keep in full, so it was trimmed.":
    "Diese Prüfung war zu groß, um sie vollständig zu behalten, daher wurde sie gekürzt.",
  "Only this check's summary is kept, as checks are kept in full for a limited time.":
    "Von dieser Prüfung ist nur die Zusammenfassung gespeichert, da Prüfungen nur für begrenzte Zeit vollständig gespeichert werden.",
};

jest.mock("../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined): string | undefined => {
          return value ? mockGerman[value] ?? value : value;
        },
        translateValue: (value: unknown): unknown => {
          return value;
        },
      };
    },
  };
});

import TrimmedLogNote, {
  TRIMMED_FOR_AGE_TEXT,
  TRIMMED_TO_FIT_TEXT,
} from "../../../UI/Components/SimpleLogViewer/TrimmedLogNote";

const DASHBOARD_LOCALES: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
  "Dashboard",
  "src",
  "Locales",
);

afterEach(() => {
  cleanup();
});

describe("TrimmedLogNote", () => {
  test("says nothing above a check kept whole", () => {
    render(<TrimmedLogNote isTrimmed={false} />);

    expect(screen.queryByTestId("trimmed-log-note")).toBeNull();
  });

  test("a check cut to fit: it was too large, so it was trimmed", () => {
    render(<TrimmedLogNote isTrimmed={true} />);

    expect(screen.getByTestId("trimmed-log-note")).toHaveTextContent(
      mockGerman[TRIMMED_TO_FIT_TEXT]!,
    );
  });

  test("a check trimmed for its age: only its summary is kept, as checks are kept in full for a limited time", () => {
    render(<TrimmedLogNote isTrimmed={true} isTrimmedForAge={true} />);

    const note: HTMLElement = screen.getByTestId("trimmed-log-note");

    expect(note).toHaveTextContent(mockGerman[TRIMMED_FOR_AGE_TEXT]!);
    expect(note).not.toHaveTextContent(mockGerman[TRIMMED_TO_FIT_TEXT]!);
  });

  test("whatever it was trimmed for, a check kept whole says nothing", () => {
    render(<TrimmedLogNote isTrimmed={false} isTrimmedForAge={true} />);

    expect(screen.queryByTestId("trimmed-log-note")).toBeNull();
  });

  test("its words are whole sentences", () => {
    expect(TRIMMED_TO_FIT_TEXT).toBe(
      "This check was too large to keep in full, so it was trimmed.",
    );
    expect(TRIMMED_FOR_AGE_TEXT).toBe(
      "Only this check's summary is kept, as checks are kept in full for a limited time.",
    );
  });

  test("every language the Dashboard speaks words both", () => {
    const files: Array<string> = fs
      .readdirSync(DASHBOARD_LOCALES)
      .filter((file: string): boolean => {
        return file.endsWith(".json");
      });

    expect(files.length).toBeGreaterThan(10);

    for (const file of files) {
      const locale: Record<string, unknown> = JSON.parse(
        fs.readFileSync(path.join(DASHBOARD_LOCALES, file), "utf8"),
      ) as Record<string, unknown>;

      for (const text of [TRIMMED_TO_FIT_TEXT, TRIMMED_FOR_AGE_TEXT]) {
        expect({ file, text, has: typeof locale[text] === "string" }).toEqual({
          file,
          text,
          has: true,
        });

        if (file === "en.json") {
          expect(locale[text]).toBe(text);
        } else {
          expect(locale[text]).not.toBe(text);
        }
      }
    }
  });
});
