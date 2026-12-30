import "@testing-library/jest-dom";
import { afterEach, beforeAll, describe, expect, test } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import React, { ReactElement } from "react";
import { I18nextProvider } from "react-i18next";
import {
  HUNT_DESCRIPTION_CLASS_NAME,
  HUNT_SEARCH_ONE_LINE_CLASS_NAME,
  HuntNameCell,
  HuntSearchLine,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/Hunts/HuntCells";
import SecurityHunt from "../../../Models/DatabaseModels/SecurityHunt";
import { SecurityHuntSchedule } from "../../../Types/SecurityEvent/SecurityHunt";
import { CLAMPED_LINES_ALIGNED_AS_THE_PAGE_CLASS_NAME } from "../../../UI/Utils/LineDirection";

/*
 * A HUNT'S DESCRIPTION AND SEARCH, ON A PAGE THAT READS THE OTHER WAY (#22154).
 *
 * Both are cut to a few lines, and both lined their text up at the right on a
 * Persian or an Arabic page. Chrome draws the "..." of a line cut that way
 * past the box's edge, where it is not seen: at 20 of 39 widths the words
 * ended with nothing to say that there are more. The description's box is as
 * wide as its words now and stands at the page's start; the search keeps its
 * lines under its label, and its box has room for the "...".
 */

const ENGLISH_DESCRIPTION: string =
  "PowerShell started with an encoded command on a host that never ran one.";
const PERSIAN_DESCRIPTION: string =
  "یک فرمان رمزگذاری‌شده روی میزبانی که هرگز چنین فرمانی اجرا نکرده بود.";
const SEARCH: string = "processname:powershell.exe commandline:-enc";

const instances: Record<string, i18n> = {};

beforeAll(async () => {
  for (const language of ["en", "ar", "fa"]) {
    const instance: i18n = createInstance();

    await instance.init({
      lng: language,
      fallbackLng: "en",
      resources: { [language]: { translation: {} } },
      interpolation: { escapeValue: false },
    });

    instances[language] = instance;
  }
});

afterEach(() => {
  cleanup();
});

const drawOn: (language: string, element: ReactElement) => void = (
  language: string,
  element: ReactElement,
): void => {
  render(
    <I18nextProvider i18n={instances[language]!}>{element}</I18nextProvider>,
  );
};

const hunt: (description: string) => SecurityHunt = (
  description: string,
): SecurityHunt => {
  const created: SecurityHunt = new SecurityHunt();
  created.name = "Encoded PowerShell";
  created.description = description;
  created.searchQuery = SEARCH;
  created.schedule = SecurityHuntSchedule.NotScheduled;

  return created;
};

describe("a hunt's description under its name", () => {
  test.each(["ar", "fa"])(
    "an English one on a page in %s reads its own way, from the page's start",
    (language: string) => {
      drawOn(language, <HuntNameCell hunt={hunt(ENGLISH_DESCRIPTION)} />);

      const description: HTMLElement = screen.getByText(ENGLISH_DESCRIPTION);

      expect(description.tagName).toBe("P");
      expect(description).toHaveAttribute("dir", "ltr");
      expect(description).toHaveClass(
        "line-clamp-2",
        ...CLAMPED_LINES_ALIGNED_AS_THE_PAGE_CLASS_NAME.split(" "),
      );
    },
  );

  test("one in the page's own language is a plain paragraph of the page", () => {
    drawOn("fa", <HuntNameCell hunt={hunt(PERSIAN_DESCRIPTION)} />);

    const persian: HTMLElement = screen.getByText(PERSIAN_DESCRIPTION);

    expect(persian).not.toHaveAttribute("dir");
    expect(persian.className).toBe(HUNT_DESCRIPTION_CLASS_NAME);
    cleanup();

    drawOn("en", <HuntNameCell hunt={hunt(ENGLISH_DESCRIPTION)} />);

    const english: HTMLElement = screen.getByText(ENGLISH_DESCRIPTION);

    expect(english).not.toHaveAttribute("dir");
    expect(english.className).toBe(HUNT_DESCRIPTION_CLASS_NAME);
  });

  test("a Persian one on an English page reads its own way too", () => {
    drawOn("en", <HuntNameCell hunt={hunt(PERSIAN_DESCRIPTION)} />);

    expect(screen.getByText(PERSIAN_DESCRIPTION)).toHaveAttribute("dir", "rtl");
  });
});

describe("a hunt's search", () => {
  test.each(["en", "ar", "fa"])(
    'wrapped, on a page in %s: left to right, from the page\'s start, with room for its "..."',
    (language: string) => {
      drawOn(
        language,
        <HuntSearchLine searchQuery={SEARCH} filters={null} isWrapped />,
      );

      const search: HTMLElement = screen.getByTitle(SEARCH);

      expect(search).toHaveAttribute("dir", "ltr");
      expect(search).toHaveClass(
        "line-clamp-3",
        "[text-align:left]",
        "rtl:[text-align:right]",
        // The room, and its end past the page's start: the words keep it.
        "rtl:pe-[1ch]",
        "rtl:-me-[1ch]",
      );
    },
  );

  test("on one line in the list: cut at its own end, as before", () => {
    drawOn("fa", <HuntSearchLine searchQuery={SEARCH} filters={null} />);

    const search: HTMLElement = screen.getByTitle(SEARCH);

    expect(search).toHaveAttribute("dir", "ltr");
    expect(search.className).toBe(HUNT_SEARCH_ONE_LINE_CLASS_NAME);
  });
});

// Aligned to its end without room for it, a clamped line loses its "...".
test("the description is lined up at no side of its own", () => {
  expect(HUNT_DESCRIPTION_CLASS_NAME).toMatch(/\bline-clamp-\d\b/);
  expect(HUNT_DESCRIPTION_CLASS_NAME).not.toMatch(
    /text-align|text-(?:right|end)/,
  );
});
