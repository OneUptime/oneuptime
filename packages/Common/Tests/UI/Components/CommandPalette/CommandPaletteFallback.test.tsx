import CommandPalette, {
  SEARCH_FOUND_NOTHING_SETTLE_MS,
} from "../../../../UI/Components/CommandPalette/CommandPalette";
import {
  PaletteCommand,
  PaletteSearchProvider,
  PaletteSearchResult,
} from "../../../../UI/Components/CommandPalette/Types";
import { PROVIDER_SEARCH_DEBOUNCE_MS } from "../../../../UI/Components/CommandPalette/UseProviderSearch";
import { resetPageScrollLockForTesting } from "../../../../UI/Utils/PageScrollLock";
import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import type { Mock } from "jest-mock";
import React from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * What a search that found nothing offers (getFallbackCommands, #6816): the
 * Dashboard's "Ask AI: ..." for a question. It is listed in place of "No
 * results found." as soon as nothing matches, and stays while the records
 * and docs are still searched (#13528): the offer the person sees is the
 * one Enter runs, and the rows those searches find take its place. The
 * search still counts as one that found nothing, once it has settled or as
 * soon as the offer is taken; and the offer is never remembered as recent,
 * since it is made of the words typed.
 */

const COMMANDS: Array<PaletteCommand> = [
  {
    id: "go-monitors",
    title: "Monitors",
    category: "Pages",
    onSelect: (): void => {},
  },
];

const RECENTS_KEY: string = "fallback-test-recents";

async function advance(milliseconds: number): Promise<void> {
  await act(async () => {
    jest.advanceTimersByTime(milliseconds);
  });
}

const typeQuery: (value: string) => void = (value: string): void => {
  fireEvent.change(screen.getByTestId("command-palette-input"), {
    target: { value },
  });
};

function askCommand(
  onSelect: () => void,
): (query: string) => Array<PaletteCommand> {
  return (query: string): Array<PaletteCommand> => {
    return [
      {
        id: "ask",
        title: `Ask: ${query}`,
        category: "Ask AI",
        onSelect: onSelect,
      },
    ];
  };
}

/*
 * A record search that has not answered yet: it answers when the test says
 * so, as a slow server would, so what the palette shows while it searches
 * can be looked at for as long as needed.
 */
interface HeldSearch {
  provider: PaletteSearchProvider;
  answer: (results: Array<PaletteSearchResult>) => Promise<void>;
}

function heldSearch(): HeldSearch {
  let answerSearch: (
    results: Array<PaletteSearchResult>,
  ) => void = (): void => {};

  return {
    provider: {
      id: "things",
      title: "Things",
      search: (): Promise<Array<PaletteSearchResult>> => {
        return new Promise<Array<PaletteSearchResult>>(
          (resolve: (results: Array<PaletteSearchResult>) => void) => {
            answerSearch = resolve;
          },
        );
      },
    },
    answer: async (results: Array<PaletteSearchResult>): Promise<void> => {
      await act(async () => {
        answerSearch(results);
      });
    },
  };
}

const THINGS: Array<PaletteSearchResult> = [
  { id: "one", title: "The zzzz thing", onSelect: (): void => {} },
  { id: "two", title: "Another zzzz thing", onSelect: (): void => {} },
];

function offer(): HTMLElement | null {
  return screen.queryByTestId("command-palette-option-fallback-ask");
}

function resultCount(): string {
  return screen.getByTestId("command-palette-result-count").textContent || "";
}

describe("CommandPalette: what a search that found nothing offers", () => {
  beforeEach(() => {
    jest.useFakeTimers();
    resetPageScrollLockForTesting();
    window.localStorage.clear();
  });

  afterEach(() => {
    cleanup();
    jest.useRealTimers();
    resetPageScrollLockForTesting();
  });

  test("is listed in place of No results found, under its own heading", async () => {
    render(
      <CommandPalette
        commands={COMMANDS}
        isOpen={true}
        onClose={(): void => {}}
        getFallbackCommands={askCommand((): void => {})}
      />,
    );

    typeQuery("zzzz");

    expect(screen.queryByTestId("command-palette-empty")).toBeNull();
    expect(offer()).toHaveTextContent("Ask: zzzz");
    expect(
      screen.getByTestId("command-palette-section-fallback"),
    ).toHaveTextContent("Ask AI");
  });

  test("is not asked for while something matches", () => {
    const fallback: Mock<(query: string) => Array<PaletteCommand>> = jest.fn(
      askCommand((): void => {}),
    );

    render(
      <CommandPalette
        commands={COMMANDS}
        isOpen={true}
        onClose={(): void => {}}
        getFallbackCommands={fallback}
      />,
    );

    typeQuery("monitors");

    expect(
      screen.getByTestId("command-palette-option-go-monitors"),
    ).toBeInTheDocument();
    expect(fallback).not.toHaveBeenCalled();
    expect(offer()).toBeNull();
  });

  test("stays listed while the records are searched, and gives way to the rows they find (#13528)", async () => {
    const held: HeldSearch = heldSearch();

    render(
      <CommandPalette
        commands={COMMANDS}
        searchProviders={[held.provider]}
        isOpen={true}
        onClose={(): void => {}}
        getFallbackCommands={askCommand((): void => {})}
      />,
    );

    typeQuery("zzzz");
    // Before the record search starts, nothing matched: offered.
    const offered: HTMLElement | null = offer();
    expect(offered).toBeInTheDocument();

    await advance(PROVIDER_SEARCH_DEBOUNCE_MS + 10);

    /*
     * The records are being searched, and the input says so. The offer is
     * the same row it was, still the one the keyboard is on: no
     * "Searching…" in its place.
     */
    expect(screen.getByTestId("command-palette-searching")).toBeInTheDocument();
    expect(offer()).toBe(offered);
    expect(offer()).toHaveAttribute("aria-selected", "true");
    expect(screen.queryByTestId("command-palette-searching-empty")).toBeNull();

    await held.answer(THINGS);

    expect(
      screen.getByTestId("command-palette-option-things-one"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("command-palette-option-things-two"),
    ).toBeInTheDocument();
    expect(offer()).toBeNull();
    expect(screen.queryByTestId("command-palette-searching")).toBeNull();
  });

  test("stays where it was when the records answer nothing (#13528)", async () => {
    const held: HeldSearch = heldSearch();

    render(
      <CommandPalette
        commands={COMMANDS}
        searchProviders={[held.provider]}
        isOpen={true}
        onClose={(): void => {}}
        getFallbackCommands={askCommand((): void => {})}
      />,
    );

    typeQuery("zzzz");
    const offered: HTMLElement | null = offer();
    await advance(PROVIDER_SEARCH_DEBOUNCE_MS + 10);
    await held.answer([]);

    expect(offer()).toBe(offered);
    expect(screen.queryByTestId("command-palette-searching")).toBeNull();
    expect(screen.queryByTestId("command-palette-empty")).toBeNull();
  });

  test("an Enter while the records are searched runs it, and closes the palette (#13528)", async () => {
    const asked: Mock<() => void> = jest.fn<() => void>();
    const closed: Mock<() => void> = jest.fn<() => void>();
    const held: HeldSearch = heldSearch();

    render(
      <CommandPalette
        commands={COMMANDS}
        searchProviders={[held.provider]}
        isOpen={true}
        onClose={closed}
        getFallbackCommands={askCommand(asked)}
      />,
    );

    typeQuery("zzzz");
    await advance(PROVIDER_SEARCH_DEBOUNCE_MS + 10);
    expect(screen.getByTestId("command-palette-searching")).toBeInTheDocument();

    // fireEvent answers false when the palette took the key (preventDefault).
    expect(
      fireEvent.keyDown(screen.getByTestId("command-palette-input"), {
        key: "Enter",
      }),
    ).toBe(false);

    expect(asked).toHaveBeenCalledTimes(1);
    expect(closed).toHaveBeenCalledTimes(1);
  });

  test("a screen reader hears it counted while the records are searched, then the rows found (#13528)", async () => {
    const held: HeldSearch = heldSearch();

    render(
      <CommandPalette
        commands={COMMANDS}
        searchProviders={[held.provider]}
        isOpen={true}
        onClose={(): void => {}}
        getFallbackCommands={askCommand((): void => {})}
      />,
    );

    typeQuery("zzzz");
    expect(resultCount()).toBe("1 result");

    await advance(PROVIDER_SEARCH_DEBOUNCE_MS + 10);

    // That Search is searching, and still the one row: never "0 results".
    expect(
      screen.getByRole("status", { name: "Searching…" }),
    ).toBeInTheDocument();
    expect(resultCount()).toBe("1 result");
    expect(screen.getByRole("combobox")).toHaveAttribute(
      "aria-activedescendant",
      "command-palette-option-fallback-ask",
    );

    await held.answer(THINGS);

    expect(screen.queryByRole("status", { name: "Searching…" })).toBeNull();
    expect(resultCount()).toBe("2 results");
    expect(screen.getByRole("combobox")).toHaveAttribute(
      "aria-activedescendant",
      "command-palette-option-things-one",
    );
  });

  test("is the first in the keyboard's order: Enter runs it", () => {
    const asked: Mock<() => void> = jest.fn<() => void>();

    render(
      <CommandPalette
        commands={COMMANDS}
        isOpen={true}
        onClose={(): void => {}}
        getFallbackCommands={askCommand(asked)}
      />,
    );

    typeQuery("zzzz");
    fireEvent.keyDown(screen.getByTestId("command-palette-input"), {
      key: "Enter",
    });

    expect(asked).toHaveBeenCalledTimes(1);
  });

  test("the search still counts as one that found nothing", async () => {
    const foundNothing: Mock<(query: string) => void> =
      jest.fn<(query: string) => void>();

    render(
      <CommandPalette
        commands={COMMANDS}
        isOpen={true}
        onClose={(): void => {}}
        onSearchFoundNothing={foundNothing}
        getFallbackCommands={askCommand((): void => {})}
      />,
    );

    typeQuery("zzzz");
    await advance(SEARCH_FOUND_NOTHING_SETTLE_MS + 100);

    expect(foundNothing).toHaveBeenCalledTimes(1);
    expect(foundNothing).toHaveBeenCalledWith("zzzz");
  });

  test("listed while the records are searched, the search is not one that found nothing until they answer nothing (#13528)", async () => {
    const foundNothing: Mock<(query: string) => void> =
      jest.fn<(query: string) => void>();
    const held: HeldSearch = heldSearch();

    render(
      <CommandPalette
        commands={COMMANDS}
        searchProviders={[held.provider]}
        isOpen={true}
        onClose={(): void => {}}
        onSearchFoundNothing={foundNothing}
        getFallbackCommands={askCommand((): void => {})}
      />,
    );

    typeQuery("zzzz");
    await advance(PROVIDER_SEARCH_DEBOUNCE_MS + 10);
    await advance(SEARCH_FOUND_NOTHING_SETTLE_MS * 3);

    expect(offer()).toBeInTheDocument();
    expect(foundNothing).not.toHaveBeenCalled();

    await held.answer([]);
    await advance(SEARCH_FOUND_NOTHING_SETTLE_MS + 100);

    expect(foundNothing.mock.calls).toEqual([["zzzz"]]);
  });

  test("taken while the records are searched, its search counts as one that found nothing, once (#13528)", async () => {
    const foundNothing: Mock<(query: string) => void> =
      jest.fn<(query: string) => void>();
    const held: HeldSearch = heldSearch();
    const palette: (isOpen: boolean) => React.ReactElement = (
      isOpen: boolean,
    ): React.ReactElement => {
      return (
        <CommandPalette
          commands={COMMANDS}
          searchProviders={[held.provider]}
          isOpen={isOpen}
          onClose={(): void => {}}
          onSearchFoundNothing={foundNothing}
          getFallbackCommands={askCommand((): void => {})}
        />
      );
    };

    const view: ReturnType<typeof render> = render(palette(true));

    typeQuery("zzzz");
    await advance(PROVIDER_SEARCH_DEBOUNCE_MS + 10);
    expect(foundNothing).not.toHaveBeenCalled();

    fireEvent.keyDown(screen.getByTestId("command-palette-input"), {
      key: "Enter",
    });

    expect(foundNothing.mock.calls).toEqual([["zzzz"]]);

    // Closed on it, with the records still out: no second report.
    view.rerender(palette(false));
    await held.answer([]);
    await advance(SEARCH_FOUND_NOTHING_SETTLE_MS * 2);

    expect(foundNothing.mock.calls).toEqual([["zzzz"]]);
  });

  test("an offer that is empty leaves No results found as it was", () => {
    render(
      <CommandPalette
        commands={COMMANDS}
        isOpen={true}
        onClose={(): void => {}}
        getFallbackCommands={(): Array<PaletteCommand> => {
          return [];
        }}
      />,
    );

    typeQuery("zzzz");

    expect(screen.getByTestId("command-palette-empty")).toBeInTheDocument();
  });

  test("with no offer, the records being searched still say Searching, and nothing is selectable", async () => {
    const closed: Mock<() => void> = jest.fn<() => void>();
    const held: HeldSearch = heldSearch();

    render(
      <CommandPalette
        commands={COMMANDS}
        searchProviders={[held.provider]}
        isOpen={true}
        onClose={closed}
        getFallbackCommands={(): Array<PaletteCommand> => {
          return [];
        }}
      />,
    );

    typeQuery("zzzz");
    await advance(PROVIDER_SEARCH_DEBOUNCE_MS + 10);

    expect(
      screen.getByTestId("command-palette-searching-empty"),
    ).toBeInTheDocument();
    expect(resultCount()).toBe("0 results");

    // No row to run: the key is left to the page, as on any empty list.
    expect(
      fireEvent.keyDown(screen.getByTestId("command-palette-input"), {
        key: "Enter",
      }),
    ).toBe(true);

    await held.answer([]);

    expect(screen.getByTestId("command-palette-empty")).toBeInTheDocument();
    expect(closed).not.toHaveBeenCalled();
  });

  test("an offer that throws leaves No results found, and the palette up", () => {
    render(
      <CommandPalette
        commands={COMMANDS}
        isOpen={true}
        onClose={(): void => {}}
        getFallbackCommands={(): Array<PaletteCommand> => {
          throw new Error("broken");
        }}
      />,
    );

    typeQuery("zzzz");

    expect(screen.getByTestId("command-palette-empty")).toBeInTheDocument();
    expect(screen.getByTestId("command-palette")).toBeInTheDocument();
  });

  test("is never remembered as a recent command", () => {
    render(
      <CommandPalette
        commands={COMMANDS}
        isOpen={true}
        onClose={(): void => {}}
        recentStorageKey={RECENTS_KEY}
        getFallbackCommands={askCommand((): void => {})}
      />,
    );

    typeQuery("zzzz");
    fireEvent.click(offer()!);

    expect(window.localStorage.getItem(RECENTS_KEY) || "").not.toContain("ask");
  });

  test("browsing, with nothing typed, never asks for it", () => {
    const fallback: Mock<(query: string) => Array<PaletteCommand>> = jest.fn(
      askCommand((): void => {}),
    );

    render(
      <CommandPalette
        commands={COMMANDS}
        isOpen={true}
        onClose={(): void => {}}
        getFallbackCommands={fallback}
      />,
    );

    expect(fallback).not.toHaveBeenCalled();
  });
});
