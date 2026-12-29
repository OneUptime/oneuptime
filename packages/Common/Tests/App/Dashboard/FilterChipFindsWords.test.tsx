import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import React from "react";
import FilterChipDropdown from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDropdown";
import { FilterChipDropdownOption } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDropdownTypes";
import IconProp from "../../../Types/Icon/IconProp";

/*
 * A filter chip's list finds an option by the words of its name, in any
 * order (#14304): "alpha primary" for "Alpha Service - Team X - Primary".
 * That goes for the lists a chip holds and for those it reads from the
 * server, whose own search looks for one text at a time.
 */

// "My teams" is OneUptime's own: its reader sees it in their language.
const GERMAN: Record<string, string> = { "My teams": "Meine Gruppen" };

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, opts?: { defaultValue?: string }): string => {
          return GERMAN[key] ?? opts?.defaultValue ?? key;
        },
        i18n: { language: "de", resolvedLanguage: "de" },
      };
    },
  };
});

const PRIMARY: string = "Alpha Service - Team X - Primary";
const SECONDARY: string = "Alpha Service - Team X - Secondary";

const RULES: Array<FilterChipDropdownOption> = [
  { value: "r1", label: PRIMARY },
  { value: "r2", label: SECONDARY },
  { value: "p1", label: "Dana Kim", sublabel: "dk@acme.example" },
  { value: "mine", label: "My teams", translatesLabel: true },
];

const DEBOUNCE_MS: number = 250;

beforeEach(() => {
  jest.useFakeTimers();
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
});

function names(): Array<string> {
  return screen.queryAllByRole("option").map((option: HTMLElement): string => {
    return option.textContent || "";
  });
}

async function open(): Promise<void> {
  fireEvent.click(screen.getByRole("button", { name: /^Rule/ }));
  await act(async () => {
    jest.advanceTimersByTime(DEBOUNCE_MS);
  });
}

async function type(text: string): Promise<void> {
  fireEvent.change(screen.getByPlaceholderText("Search rules..."), {
    target: { value: text },
  });
  await act(async () => {
    jest.advanceTimersByTime(DEBOUNCE_MS);
  });
}

describe("a chip that holds its options", () => {
  beforeEach(async () => {
    render(
      <FilterChipDropdown
        label="Rule"
        emptyIcon={IconProp.Filter}
        options={RULES}
        isMultiSelect={true}
        value={[]}
        searchPlaceholder="Search rules..."
        onChange={(): void => {}}
      />,
    );
    await open();
  });

  test.each([
    ["alpha primary", [PRIMARY]],
    ["primary  ALPHA", [PRIMARY]],
    ["team alpha", [PRIMARY, SECONDARY]],
    ["alpha beta", []],
    // A word of the name, and one of the email under it.
    ["acme dana", ["Dana Kimdk@acme.example"]],
  ])("finds by '%s'", async (typed: string, found: Array<string>) => {
    await type(typed);

    expect(names()).toEqual(found);
  });

  test("finds an option OneUptime names as its reader sees it, and by its English", async () => {
    await type("gruppen meine");
    expect(names()).toEqual(["Meine Gruppen"]);

    await type("my teams");
    expect(names()).toEqual(["Meine Gruppen"]);
  });
});

describe("a chip that reads its options from the server", () => {
  let searches: Array<Array<unknown>> = [];

  // Like the server: a name or an email that holds the text, as one piece.
  const loadOptions: (
    ...args: Array<unknown>
  ) => Promise<Array<FilterChipDropdownOption>> = async (
    ...args: Array<unknown>
  ): Promise<Array<FilterChipDropdownOption>> => {
    searches.push(args);

    const text: string = String(args[0]).toLowerCase();

    return RULES.filter((option: FilterChipDropdownOption): boolean => {
      return `${option.label}\n${option.sublabel || ""}`
        .toLowerCase()
        .includes(text);
    });
  };

  beforeEach(async () => {
    searches = [];
    render(
      <FilterChipDropdown
        label="Rule"
        emptyIcon={IconProp.Filter}
        loadOptions={loadOptions}
        isMultiSelect={true}
        value={[]}
        searchPlaceholder="Search rules..."
        onChange={(): void => {}}
      />,
    );
    await open();
    searches = [];
  });

  test("asks for one word as it is typed", async () => {
    await type(" primary ");

    expect(names()).toEqual([PRIMARY]);
    // The text, and nothing a loader could take for a limit of its own.
    expect(searches).toEqual([["primary"]]);
  });

  test("finds several words in any order", async () => {
    await type("primary alpha");

    expect(names()).toEqual([PRIMARY]);
    expect(searches).toEqual([["primary"], ["primary alpha"]]);
  });

  test("says that nothing matches when no option holds them all", async () => {
    await type("alpha beta");

    expect(names()).toEqual([]);
    expect(screen.getByText("No matches")).toBeInTheDocument();
  });
});
