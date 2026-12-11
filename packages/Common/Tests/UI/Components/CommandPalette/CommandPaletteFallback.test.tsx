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
 * can be looked at for as long as needed. Each dispatch appends to `queries`
 * and keeps its own resolver so tests can answer one query and hold the next.
 */
interface HeldSearch {
  provider: PaletteSearchProvider;
  queries: Array<string>;
  answer: (results: Array<PaletteSearchResult>) => Promise<void>;
  answerAt: (
    index: number,
    results: Array<PaletteSearchResult>,
  ) => Promise<void>;
}

function heldSearch(): HeldSearch {
  const resolvers: Array<(results: Array<PaletteSearchResult>) => void> = [];
  const queries: Array<string> = [];

  return {
    provider: {
      id: "things",
      title: "Things",
      search: (searchText: string): Promise<Array<PaletteSearchResult>> => {
        queries.push(searchText);
        return new Promise<Array<PaletteSearchResult>>(
          (resolve: (results: Array<PaletteSearchResult>) => void) => {
            resolvers.push(resolve);
          },
        );
      },
    },
    queries,
    answer: async (results: Array<PaletteSearchResult>): Promise<void> => {
      const latest:
        | ((results: Array<PaletteSearchResult>) => void)
        | undefined = resolvers[resolvers.length - 1];
      await act(async () => {
        latest?.(results);
      });
    },
    answerAt: async (
      index: number,
      results: Array<PaletteSearchResult>,
    ): Promise<void> => {
      await act(async () => {
        resolvers[index]?.(results);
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

  test("typing more words after records were found drops the stale rows at once, offers the fallback, and Enter runs the fallback while the new search is held (#13537)", async () => {
    const openedStaleRow: Mock<() => void> = jest.fn<() => void>();
    const asked: Mock<() => void> = jest.fn<() => void>();
    const closed: Mock<() => void> = jest.fn<() => void>();
    const foundNothing: Mock<(query: string) => void> =
      jest.fn<(query: string) => void>();
    const held: HeldSearch = heldSearch();

    render(
      <CommandPalette
        commands={COMMANDS}
        searchProviders={[held.provider]}
        isOpen={true}
        onClose={closed}
        onSearchFoundNothing={foundNothing}
        getFallbackCommands={askCommand(asked)}
      />,
    );

    // 1. First query finds records and selects the first row.
    typeQuery("zzzz");
    await advance(PROVIDER_SEARCH_DEBOUNCE_MS + 10);
    await held.answer([
      { id: "one", title: "The zzzz thing", onSelect: openedStaleRow },
      { id: "two", title: "Another zzzz thing", onSelect: (): void => {} },
    ]);

    expect(
      screen.getByTestId("command-palette-option-things-one"),
    ).toHaveAttribute("aria-selected", "true");
    expect(offer()).toBeNull();

    /*
     * 2. User keeps typing (extending the previous query with a question).
     * Even during the debounce window, stale rows disappear immediately and
     * the fallback is listed and selected while Searching… is indicated.
     */
    typeQuery("zzzz how do I fix this?");

    expect(
      screen.queryByTestId("command-palette-option-things-one"),
    ).toBeNull();
    expect(
      screen.queryByTestId("command-palette-option-things-two"),
    ).toBeNull();
    expect(screen.getByTestId("command-palette-searching")).toBeInTheDocument();
    const offeredDuringDebounce: HTMLElement | null = offer();
    expect(offeredDuringDebounce).toHaveTextContent(
      "Ask: zzzz how do I fix this?",
    );
    expect(offeredDuringDebounce).toHaveAttribute("aria-selected", "true");
    expect(resultCount()).toBe("1 result");
    expect(screen.getByRole("combobox")).toHaveAttribute(
      "aria-activedescendant",
      "command-palette-option-fallback-ask",
    );
    expect(foundNothing).not.toHaveBeenCalled();

    // 3. Debounce fires and the new record search is held in flight.
    await advance(PROVIDER_SEARCH_DEBOUNCE_MS + 10);

    expect(held.queries).toEqual(["zzzz", "zzzz how do I fix this?"]);
    expect(
      screen.queryByTestId("command-palette-option-things-one"),
    ).toBeNull();
    expect(screen.getByTestId("command-palette-searching")).toBeInTheDocument();
    expect(offer()).toBe(offeredDuringDebounce);
    expect(offer()).toHaveAttribute("aria-selected", "true");

    // 4. Enter runs the fallback, NEVER the stale row from "zzzz".
    expect(
      fireEvent.keyDown(screen.getByTestId("command-palette-input"), {
        key: "Enter",
      }),
    ).toBe(false);

    expect(openedStaleRow).not.toHaveBeenCalled();
    expect(asked).toHaveBeenCalledTimes(1);
    expect(closed).toHaveBeenCalledTimes(1);
    expect(foundNothing.mock.calls).toEqual([["zzzz how do I fix this?"]]);
  });

  test("Enter pressed during the debounce right after typing more words runs the fallback, never the previous query's row (#13537)", async () => {
    const openedStaleRow: Mock<() => void> = jest.fn<() => void>();
    const asked: Mock<() => void> = jest.fn<() => void>();
    const closed: Mock<() => void> = jest.fn<() => void>();
    const foundNothing: Mock<(query: string) => void> =
      jest.fn<(query: string) => void>();
    const held: HeldSearch = heldSearch();

    render(
      <CommandPalette
        commands={COMMANDS}
        searchProviders={[held.provider]}
        isOpen={true}
        onClose={closed}
        onSearchFoundNothing={foundNothing}
        getFallbackCommands={askCommand(asked)}
      />,
    );

    typeQuery("zzzz");
    await advance(PROVIDER_SEARCH_DEBOUNCE_MS + 10);
    await held.answer([
      { id: "one", title: "The zzzz thing", onSelect: openedStaleRow },
    ]);

    // Type new words and hit Enter immediately, before debounce fires.
    typeQuery("zzzz why did it fail?");
    fireEvent.keyDown(screen.getByTestId("command-palette-input"), {
      key: "Enter",
    });

    expect(openedStaleRow).not.toHaveBeenCalled();
    expect(asked).toHaveBeenCalledTimes(1);
    expect(closed).toHaveBeenCalledTimes(1);
    expect(foundNothing.mock.calls).toEqual([["zzzz why did it fail?"]]);
  });

  test("typing more words with no fallback drops the stale rows, shows Searching…, and ignores Enter until the new search answers (#13537)", async () => {
    const openedStaleRow: Mock<() => void> = jest.fn<() => void>();
    const openedFreshRow: Mock<() => void> = jest.fn<() => void>();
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
    await held.answer([
      { id: "old", title: "Old zzzz thing", onSelect: openedStaleRow },
    ]);
    expect(
      screen.getByTestId("command-palette-option-things-old"),
    ).toBeInTheDocument();

    // Keep typing with no fallback offer: stale row gone, Searching… shown immediately.
    typeQuery("zzzz second");
    expect(
      screen.queryByTestId("command-palette-option-things-old"),
    ).toBeNull();
    expect(
      screen.getByTestId("command-palette-searching-empty"),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("command-palette-empty")).toBeNull();
    expect(resultCount()).toBe("0 results");
    expect(screen.getByRole("combobox")).not.toHaveAttribute(
      "aria-activedescendant",
    );

    // Enter during debounce does not open the stale row.
    expect(
      fireEvent.keyDown(screen.getByTestId("command-palette-input"), {
        key: "Enter",
      }),
    ).toBe(true);
    expect(openedStaleRow).not.toHaveBeenCalled();
    expect(closed).not.toHaveBeenCalled();

    // Debounce fires; new search is held in flight. Still Searching…, Enter still ignored.
    await advance(PROVIDER_SEARCH_DEBOUNCE_MS + 10);
    expect(
      screen.queryByTestId("command-palette-option-things-old"),
    ).toBeNull();
    expect(
      screen.getByTestId("command-palette-searching-empty"),
    ).toBeInTheDocument();
    expect(
      fireEvent.keyDown(screen.getByTestId("command-palette-input"), {
        key: "Enter",
      }),
    ).toBe(true);
    expect(openedStaleRow).not.toHaveBeenCalled();
    expect(closed).not.toHaveBeenCalled();

    // New search answers with fresh rows: now Enter opens the fresh row.
    await held.answer([
      { id: "fresh", title: "Fresh second thing", onSelect: openedFreshRow },
    ]);
    expect(
      screen.getByTestId("command-palette-option-things-fresh"),
    ).toHaveAttribute("aria-selected", "true");
    fireEvent.keyDown(screen.getByTestId("command-palette-input"), {
      key: "Enter",
    });

    expect(openedStaleRow).not.toHaveBeenCalled();
    expect(openedFreshRow).toHaveBeenCalledTimes(1);
    expect(closed).toHaveBeenCalledTimes(1);
  });

  test("when the new search answers with rows after stale rows were dropped, the fresh rows replace the fallback and Enter opens them (#13537)", async () => {
    const openedStaleRow: Mock<() => void> = jest.fn<() => void>();
    const openedFreshRow: Mock<() => void> = jest.fn<() => void>();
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
    await held.answer([
      { id: "old", title: "Old zzzz thing", onSelect: openedStaleRow },
    ]);

    typeQuery("zzzz fresh");
    expect(
      screen.queryByTestId("command-palette-option-things-old"),
    ).toBeNull();
    expect(offer()).toHaveTextContent("Ask: zzzz fresh");

    await advance(PROVIDER_SEARCH_DEBOUNCE_MS + 10);
    await held.answer([
      { id: "fresh", title: "Fresh zzzz result", onSelect: openedFreshRow },
    ]);

    expect(offer()).toBeNull();
    expect(
      screen.getByTestId("command-palette-option-things-fresh"),
    ).toHaveAttribute("aria-selected", "true");

    fireEvent.keyDown(screen.getByTestId("command-palette-input"), {
      key: "Enter",
    });

    expect(openedStaleRow).not.toHaveBeenCalled();
    expect(asked).not.toHaveBeenCalled();
    expect(openedFreshRow).toHaveBeenCalledTimes(1);
    expect(closed).toHaveBeenCalledTimes(1);
  });
});
