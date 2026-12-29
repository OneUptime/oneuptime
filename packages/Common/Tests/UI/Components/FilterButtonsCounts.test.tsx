import "@testing-library/jest-dom";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, test } from "@jest/globals";
import { createInstance, i18n } from "i18next";
import React from "react";
import { I18nextProvider } from "react-i18next";
import FilterButtons from "../../../UI/Components/FilterButtons/FilterButtons";

/*
 * THE NUMBER ON A FILTER'S BUTTON.
 *
 * Active Incidents offers Waiting for you and Waiting for others with how
 * many each holds (#16262). The number was printed as JavaScript writes it,
 * "1240" beside a Persian page's words, and in a grey too light to read. And
 * the buttons were 28px tall, on the page a phone opens from the bell.
 */

const OPTIONS: Array<{ label: string; value: string; badge?: number }> = [
  { label: "All", value: "all", badge: 1240 },
  { label: "Waiting for you", value: "waiting-for-you", badge: 3 },
  { label: "Waiting for others", value: "waiting-for-others", badge: 0 },
  { label: "Not acknowledged", value: "not-acknowledged" },
];

const instances: Record<string, i18n> = {};

beforeAll(async () => {
  for (const language of ["en", "de", "fa"]) {
    const instance: i18n = createInstance();

    await instance.init({
      lng: language,
      fallbackLng: "en",
      resources: { [language]: { translation: {} } },
      interpolation: { escapeValue: false },
      keySeparator: false,
      nsSeparator: false,
    });

    instances[language] = instance;
  }
});

afterEach(() => {
  cleanup();
});

const draw: (language: string) => void = (language: string): void => {
  render(
    <I18nextProvider i18n={instances[language]!}>
      <FilterButtons
        options={OPTIONS}
        selectedValue="all"
        onSelect={() => {
          // not chosen here
        }}
        dataTestId="view"
      />
    </I18nextProvider>,
  );
};

describe("FilterButtons' counts", () => {
  test.each([
    ["en", "1,240"],
    ["de", "1.240"],
    ["fa", (1240).toLocaleString("fa")],
  ])("in %s a count reads %s", (language: string, written: string) => {
    draw(language);

    expect(screen.getByTestId("view-all").textContent).toBe(`All${written}`);
  });

  test("nothing, or nothing known, is no number", () => {
    draw("en");

    expect(screen.getByTestId("view-waiting-for-others").textContent).toBe(
      "Waiting for others",
    );
    expect(screen.getByTestId("view-not-acknowledged").textContent).toBe(
      "Not acknowledged",
    );
  });

  test("the number on a button not chosen is dark enough to read on its grey", () => {
    draw("en");

    const number: Element = screen.getByTestId(
      "view-waiting-for-you",
    ).lastElementChild!;

    // gray-500 on gray-100 is 4.4:1; gray-600 is 6.9:1.
    expect(number).toHaveClass("bg-gray-100", "text-gray-600");
  });

  test("a finger can press each one", () => {
    draw("en");

    for (const button of screen.getAllByRole("radio")) {
      expect(button).toHaveClass("[@media(pointer:coarse)]:min-h-11");
    }
  });
});
