import FilterButtons from "../../../UI/Components/FilterButtons/FilterButtons";
import * as TranslatorModule from "../../../UI/Utils/UseTranslator";
import "@testing-library/jest-dom";
import { cleanup, render, screen, within } from "@testing-library/react";
import React from "react";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * FilterButtons is a radio group. Two of them on one screen - the discovery
 * import's "Responded" and "Name" facets - were both "Filter options" to a
 * screen reader, so nobody could tell which group a radio belonged to. The
 * group takes the name of what it filters by when it is given one, and
 * keeps the generic name everywhere else.
 */

const OPTIONS: Array<{ label: string; value: string }> = [
  { label: "All (5)", value: "all" },
  { label: "Named (3)", value: "named" },
];

describe("FilterButtons' name", () => {
  afterEach(() => {
    cleanup();
  });

  test("is what it filters by, when it is given that", () => {
    render(
      <>
        <FilterButtons
          ariaLabel="Responded"
          options={OPTIONS}
          selectedValue="all"
          onSelect={() => {}}
        />
        <FilterButtons
          ariaLabel="Name"
          options={OPTIONS}
          selectedValue="named"
          onSelect={() => {}}
        />
      </>,
    );

    const responded: HTMLElement = screen.getByRole("radiogroup", {
      name: "Responded",
    });
    const name: HTMLElement = screen.getByRole("radiogroup", { name: "Name" });

    expect(
      within(responded).getByRole("radio", { name: "All (5)" }),
    ).toHaveAttribute("aria-checked", "true");
    expect(
      within(name).getByRole("radio", { name: "Named (3)" }),
    ).toHaveAttribute("aria-checked", "true");
    expect(
      screen.queryByRole("radiogroup", { name: "Filter options" }),
    ).not.toBeInTheDocument();
  });

  test("stays the generic one everywhere nothing else is given", () => {
    render(
      <FilterButtons
        options={OPTIONS}
        selectedValue="all"
        onSelect={() => {}}
      />,
    );

    expect(
      screen.getByRole("radiogroup", { name: "Filter options" }),
    ).toBeInTheDocument();
  });
});

/*
 * A filter whose options are names people wrote - each on-call policy that
 * uses a schedule - draws them as written, as a Dropdown's options do: a
 * policy named "Active" is not one of the page's own words.
 */
describe("FilterButtons' options", () => {
  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("are looked up in the reader's language, a name someone wrote excepted", () => {
    jest.spyOn(TranslatorModule, "default").mockReturnValue({
      translateText: (text: string | undefined): string | undefined => {
        return text && `«${text}»`;
      },
      formatNumber: (value: number): string => {
        return `‹${value}›`;
      },
    } as ReturnType<typeof TranslatorModule.default>);

    render(
      <FilterButtons
        options={[
          { label: "All", value: "all" },
          { label: "Active", value: "policy", isUserContent: true, badge: 2 },
        ]}
        selectedValue="policy"
        onSelect={() => {}}
      />,
    );

    const [all, policy] = screen.getAllByRole("radio") as [
      HTMLElement,
      HTMLElement,
    ];

    expect(all).toHaveTextContent("«All»");
    // Its count is written as the reader's language writes numbers.
    expect(policy).toHaveTextContent(/^Active‹2›$/);
    expect(policy).toHaveAttribute("aria-checked", "true");
  });
});
