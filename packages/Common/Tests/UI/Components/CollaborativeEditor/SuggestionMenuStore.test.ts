import { describe, expect, test } from "@jest/globals";
import SuggestionMenuStore, {
  SuggestionCaretRect,
  SuggestionMenuShowData,
  SuggestionMenuState,
} from "../../../../UI/Components/CollaborativeEditor/SuggestionMenuStore";

/*
 * What the "/" and "@" menus of the collaborative editor show (#12072),
 * as TipTap's Suggestion tells it: the items, the one picked, the caret.
 *
 * TipTap finds the items again whenever what was typed, or where it sits,
 * changes - someone else writing above it moves it - and says so twice:
 * first that they are being found, with no items, then with them. The
 * menu emptied for a moment and its pick went back to the top each time
 * anyone wrote above the caret (#13584): the items shown, and the one
 * picked, now stay until the new ones come.
 *
 * And it is put away from the page as Escape puts it away (#13598): through
 * the editor, which then does not open it again on the same words.
 */

const BLOCKS: Array<string> = [
  "Incident Timeline",
  "Heading 1",
  "Heading 2",
  "Bulleted List",
];

const CARET: SuggestionCaretRect = { left: 100, top: 200, height: 18 };

interface Harness {
  store: SuggestionMenuStore<string>;
  picked: Array<string>;
  // What TipTap says: opened or changed, with the items or while finding them.
  show: (data: Partial<SuggestionMenuShowData<string>>) => void;
}

function harness(): Harness {
  const store: SuggestionMenuStore<string> = new SuggestionMenuStore<string>();
  const picked: Array<string> = [];
  const result: Harness = {
    store: store,
    picked: picked,
    show: (data: Partial<SuggestionMenuShowData<string>>): void => {
      store.show({
        items: [],
        query: "",
        caret: CARET,
        pick: (item: string): void => {
          picked.push(item);
        },
        ...data,
      });
    },
  };

  return result;
}

describe("the items and the one picked", () => {
  test("opens with the items found for what was typed, the first picked", () => {
    const menu: Harness = harness();

    menu.show({ items: BLOCKS, query: "" });

    const state: SuggestionMenuState<string> = menu.store.getState();

    expect(state.isOpen).toBe(true);
    expect(state.items).toEqual(BLOCKS);
    expect(state.selectedIndex).toBe(0);
    expect(state.isLoading).toBe(false);
    expect(state.itemsQuery).toBe("");
    expect(state.caret).toEqual(CARET);
  });

  test("opening while the first items are found: open, nothing found yet", () => {
    const menu: Harness = harness();

    menu.show({ items: [], query: "", isLoading: true });

    const state: SuggestionMenuState<string> = menu.store.getState();

    expect(state.isOpen).toBe(true);
    expect(state.isLoading).toBe(true);
    expect(state.items).toEqual([]);
    // Nothing was looked for yet: the menu does not say nothing matches.
    expect(state.itemsQuery).toBeNull();

    menu.show({ items: BLOCKS, query: "" });

    expect(menu.store.getState().items).toEqual(BLOCKS);
    expect(menu.store.getState().itemsQuery).toBe("");
    expect(menu.store.getState().isLoading).toBe(false);
  });

  test("someone writing above the caret: the items and the one picked stay while they are found again (#13584)", () => {
    const menu: Harness = harness();

    menu.show({ items: BLOCKS, query: "" });
    menu.store.handleKey("ArrowDown");
    menu.store.handleKey("ArrowDown");

    expect(menu.store.getState().selectedIndex).toBe(2);

    // The words moved: found again, the same query.
    menu.show({ items: [], query: "", isLoading: true });

    expect(menu.store.getState().items).toEqual(BLOCKS);
    expect(menu.store.getState().selectedIndex).toBe(2);
    expect(menu.store.getState().isLoading).toBe(true);

    menu.show({ items: BLOCKS, query: "" });

    expect(menu.store.getState().selectedIndex).toBe(2);
    expect(menu.store.getState().isLoading).toBe(false);

    // Enter picks Heading 2, not the first block.
    expect(menu.store.handleKey("Enter")).toBe(true);
    expect(menu.picked).toEqual(["Heading 2"]);
  });

  test("the same query with fewer items keeps the pick within them", () => {
    const menu: Harness = harness();

    menu.show({ items: BLOCKS, query: "" });
    menu.store.select(3);
    menu.show({ items: BLOCKS.slice(0, 2), query: "" });

    expect(menu.store.getState().selectedIndex).toBe(1);
  });

  test("a new query starts at the top, the earlier items shown until its own come", () => {
    const menu: Harness = harness();

    menu.show({ items: BLOCKS, query: "" });
    menu.store.select(2);

    menu.show({ items: [], query: "h", isLoading: true });

    const state: SuggestionMenuState<string> = menu.store.getState();

    expect(state.items).toEqual(BLOCKS);
    expect(state.itemsQuery).toBe("");
    expect(state.query).toBe("h");
    expect(state.selectedIndex).toBe(0);
    expect(menu.store.isShowingEarlierItems()).toBe(true);

    menu.show({ items: ["Heading 1", "Heading 2"], query: "h" });

    expect(menu.store.getState().items).toEqual(["Heading 1", "Heading 2"]);
    expect(menu.store.getState().selectedIndex).toBe(0);
    expect(menu.store.isShowingEarlierItems()).toBe(false);
  });

  test("Enter waits for the items of what is typed now: it neither picks an earlier one nor goes on as a new line", () => {
    const menu: Harness = harness();

    menu.show({ items: BLOCKS, query: "" });
    menu.show({ items: [], query: "head", isLoading: true });

    expect(menu.store.handleKey("Enter")).toBe(true);
    expect(menu.store.handleKey("Tab")).toBe(true);
    expect(menu.picked).toEqual([]);

    menu.show({ items: ["Heading 1"], query: "head" });

    expect(menu.store.handleKey("Enter")).toBe(true);
    expect(menu.picked).toEqual(["Heading 1"]);
  });

  test("the items of the same query, being found again, are still picked from at once", () => {
    const menu: Harness = harness();

    menu.show({ items: BLOCKS, query: "" });
    menu.show({ items: [], query: "", isLoading: true });

    expect(menu.store.isShowingEarlierItems()).toBe(false);
    expect(menu.store.handleKey("Enter")).toBe(true);
    expect(menu.picked).toEqual(["Incident Timeline"]);
  });

  test("nothing matched, and the next query is being looked for: still nothing, not an empty flash", () => {
    const menu: Harness = harness();

    menu.show({ items: [], query: "zz" });
    menu.show({ items: [], query: "zzz", isLoading: true });

    const state: SuggestionMenuState<string> = menu.store.getState();

    expect(state.items).toEqual([]);
    // Found for "zz": the menu keeps saying nothing matches.
    expect(state.itemsQuery).toBe("zz");
  });

  test("Enter with nothing to pick is left to the editor", () => {
    const menu: Harness = harness();

    menu.show({ items: [], query: "zz" });

    expect(menu.store.handleKey("Enter")).toBe(false);
  });

  test("the arrows go round the list, Escape closes it, other keys are the editor's", () => {
    const menu: Harness = harness();

    menu.show({ items: BLOCKS, query: "" });

    menu.store.handleKey("ArrowUp");
    expect(menu.store.getState().selectedIndex).toBe(3);

    menu.store.handleKey("ArrowDown");
    expect(menu.store.getState().selectedIndex).toBe(0);

    expect(menu.store.handleKey("a")).toBe(false);
    expect(menu.store.handleKey("Escape")).toBe(true);
    expect(menu.store.getState().isOpen).toBe(false);
    // Closed, it answers nothing.
    expect(menu.store.handleKey("ArrowDown")).toBe(false);
  });

  test("a press on an item picks that one", () => {
    const menu: Harness = harness();

    menu.show({ items: BLOCKS, query: "" });

    expect(menu.store.choose(3)).toBe(true);
    expect(menu.picked).toEqual(["Bulleted List"]);
    expect(menu.store.choose(9)).toBe(false);
  });

  test("closing forgets everything it showed", () => {
    const menu: Harness = harness();

    menu.show({ items: BLOCKS, query: "h", isLoading: false });
    menu.store.close();

    const state: SuggestionMenuState<string> = menu.store.getState();

    expect(state).toEqual({
      isOpen: false,
      items: [],
      selectedIndex: 0,
      query: "",
      caret: null,
      isLoading: false,
      itemsQuery: null,
      getCaret: null,
      owner: null,
    });
    expect(menu.store.choose(0)).toBe(false);
  });

  test("keeps where the caret is now, and the editor it belongs to", () => {
    const menu: Harness = harness();
    const owner: HTMLElement = document.createElement("div");
    const live: SuggestionCaretRect = { left: 5, top: 6, height: 7 };

    menu.show({
      items: BLOCKS,
      owner: owner,
      getCaret: (): SuggestionCaretRect => {
        return live;
      },
    });

    expect(menu.store.getState().owner).toBe(owner);
    expect(menu.store.getState().getCaret?.()).toEqual(live);
  });

  test("tells every listener as it changes, until it is told to stop", () => {
    const menu: Harness = harness();
    const heard: Array<boolean> = [];
    const stop: () => void = menu.store.subscribe(
      (state: SuggestionMenuState<string>): void => {
        heard.push(state.isOpen);
      },
    );

    menu.show({ items: BLOCKS });
    menu.store.close();
    stop();
    menu.show({ items: BLOCKS });

    expect(heard).toEqual([true, false]);
  });
});

describe("put away by the page (#13598)", () => {
  test("through the editor, which closes it as it does on Escape", () => {
    const menu: Harness = harness();
    let dismissed: number = 0;

    menu.show({
      items: BLOCKS,
      dismiss: (): void => {
        dismissed++;
        // The editor hears it and ends the suggestion, which closes the menu.
        menu.store.close();
      },
    });

    menu.store.dismiss();

    expect(dismissed).toBe(1);
    expect(menu.store.getState().isOpen).toBe(false);
  });

  test("closed here when there is no editor to tell", () => {
    const menu: Harness = harness();

    menu.show({ items: BLOCKS });
    menu.store.dismiss();

    expect(menu.store.getState().isOpen).toBe(false);
  });

  test("closed here too if the editor did not close it", () => {
    const menu: Harness = harness();
    let dismissed: number = 0;

    menu.show({
      items: BLOCKS,
      dismiss: (): void => {
        dismissed++;
      },
    });

    menu.store.dismiss();

    expect(dismissed).toBe(1);
    expect(menu.store.getState().isOpen).toBe(false);
  });

  test("a closed menu has nothing to put away", () => {
    const menu: Harness = harness();
    let dismissed: number = 0;

    menu.show({
      items: BLOCKS,
      dismiss: (): void => {
        dismissed++;
      },
    });
    menu.store.close();
    menu.store.dismiss();

    expect(dismissed).toBe(0);
  });
});
