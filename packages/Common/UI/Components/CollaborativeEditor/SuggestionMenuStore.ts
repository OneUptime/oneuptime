/*
 * WHAT A SUGGESTION MENU OF THE COLLABORATIVE EDITOR SHOWS (#12072).
 *
 * Typing "@" in the editor suggests people to mention, and "/" the blocks to
 * insert. TipTap's Suggestion utility finds the trigger and what was typed
 * after it, and tells a renderer as it opens, changes and closes; this keeps
 * what it said - the items, the one picked, where the caret is - for the
 * React menu (SuggestionMenu), which draws it on the tooltip layer as every
 * popup is drawn, and hands the keys the menu answers (arrows, Enter, Tab,
 * Escape) back to it. Free of React and of the editor: a test drives it.
 *
 * TipTap finds the items again whenever what was typed, or where it sits,
 * changes - someone else writing above it moves it - and says so twice:
 * first that they are being found, with no items, then with them. The
 * items shown, and the one picked, stay through the first (#13584): the
 * menu emptied for a moment, said "No block matches that.", and its pick
 * went back to the top each time anyone wrote above the caret.
 */

export interface SuggestionCaretRect {
  left: number;
  top: number;
  height: number;
}

export interface SuggestionMenuState<T> {
  isOpen: boolean;
  items: Array<T>;
  selectedIndex: number;
  query: string;
  caret: SuggestionCaretRect | null;
  // The items for what was typed are being found: those shown are the last found.
  isLoading: boolean;
  // What had been typed when the items shown were found; null before any were.
  itemsQuery: string | null;
  // Where the caret is now, read again as the page scrolls or moves under it.
  getCaret: (() => SuggestionCaretRect | null) | null;
  /*
   * The editor the menu belongs to: a press outside it and the menu, or the
   * focus leaving it, puts the menu away; a dialog in front of it hides it.
   */
  owner: HTMLElement | null;
}

const CLOSED: SuggestionMenuState<never> = {
  isOpen: false,
  items: [],
  selectedIndex: 0,
  query: "",
  caret: null,
  isLoading: false,
  itemsQuery: null,
  getCaret: null,
  owner: null,
};

export interface SuggestionMenuShowData<T> {
  items: Array<T>;
  query: string;
  caret: SuggestionCaretRect | null;
  pick: (item: T) => void;
  // The items are still being found for this query (TipTap's loading).
  isLoading?: boolean | undefined;
  getCaret?: (() => SuggestionCaretRect | null) | undefined;
  owner?: HTMLElement | null | undefined;
  /*
   * Puts the menu away as the editor's own Escape does, so the editor knows
   * it was put away and does not open it again on the same words.
   */
  dismiss?: (() => void) | undefined;
}

export default class SuggestionMenuStore<T> {
  private state: SuggestionMenuState<T> = CLOSED;
  private listeners: Set<(state: SuggestionMenuState<T>) => void> = new Set();
  private pick: ((item: T) => void) | null = null;
  private onDismiss: (() => void) | null = null;

  public getState(): SuggestionMenuState<T> {
    return this.state;
  }

  public subscribe(
    listener: (state: SuggestionMenuState<T>) => void,
  ): () => void {
    this.listeners.add(listener);

    return (): void => {
      this.listeners.delete(listener);
    };
  }

  // Opened or changed: what to show, and what picking an item does.
  public show(data: SuggestionMenuShowData<T>): void {
    this.pick = data.pick;
    this.onDismiss = data.dismiss || null;

    const wasOpen: boolean = this.state.isOpen;
    const isSameQuery: boolean = wasOpen && this.state.query === data.query;
    const isLoading: boolean = Boolean(data.isLoading);
    // Items on their way: the ones shown stay until they come.
    const keepsItems: boolean = isLoading && wasOpen;
    const items: Array<T> = keepsItems ? this.state.items : data.items;
    let itemsQuery: string | null = data.query;

    if (keepsItems) {
      itemsQuery = this.state.itemsQuery;
    } else if (isLoading) {
      itemsQuery = null;
    }

    /*
     * The same query keeps the item picked, in the list as it is now; a new
     * one starts at the top. With nothing to show, the pick waits as it was.
     */
    let selectedIndex: number = 0;

    if (isSameQuery) {
      selectedIndex =
        items.length > 0
          ? Math.min(this.state.selectedIndex, items.length - 1)
          : this.state.selectedIndex;
    }

    this.setState({
      isOpen: true,
      items: items,
      query: data.query,
      caret: data.caret,
      selectedIndex: selectedIndex,
      isLoading: isLoading,
      itemsQuery: itemsQuery,
      getCaret: data.getCaret || null,
      owner: data.owner || null,
    });
  }

  public close(): void {
    this.pick = null;
    this.onDismiss = null;
    this.setState(CLOSED);
  }

  /*
   * Put away by the page - a press outside the editor, the focus leaving
   * it - as Escape puts it away: through the editor, so it does not open
   * again on the words it was put away from.
   */
  public dismiss(): void {
    if (!this.state.isOpen) {
      return;
    }

    const dismiss: (() => void) | null = this.onDismiss;

    if (dismiss) {
      dismiss();
    }

    // Closed by the editor as it heard it; here, when there was no editor to.
    if (this.state.isOpen) {
      this.close();
    }
  }

  // Whether the items shown were found for something typed before, and the new ones are on their way.
  public isShowingEarlierItems(): boolean {
    return (
      this.state.isOpen &&
      this.state.isLoading &&
      this.state.items.length > 0 &&
      this.state.itemsQuery !== this.state.query
    );
  }

  public select(index: number): void {
    if (!this.state.isOpen || this.state.items.length === 0) {
      return;
    }

    const count: number = this.state.items.length;
    this.setState({
      ...this.state,
      selectedIndex: ((index % count) + count) % count,
    });
  }

  public choose(index?: number | undefined): boolean {
    const item: T | undefined =
      this.state.items[index === undefined ? this.state.selectedIndex : index];

    if (!this.state.isOpen || item === undefined || !this.pick) {
      return false;
    }

    this.pick(item);
    return true;
  }

  /*
   * A key pressed in the editor while the menu is open: true when the menu
   * answered it, so the editor does nothing more with it.
   */
  public handleKey(key: string): boolean {
    if (!this.state.isOpen) {
      return false;
    }

    switch (key) {
      case "ArrowDown":
        this.select(this.state.selectedIndex + 1);
        return true;
      case "ArrowUp":
        this.select(this.state.selectedIndex - 1);
        return true;
      case "Enter":
      case "Tab":
        /*
         * Items shown for what was typed a moment ago, those for what is
         * typed now on their way: the key waits for them. It neither picks
         * someone the words no longer match nor goes on as a new line.
         */
        if (this.isShowingEarlierItems()) {
          return true;
        }

        return this.choose();
      case "Escape":
        this.close();
        return true;
      default:
        return false;
    }
  }

  private setState(state: SuggestionMenuState<T>): void {
    this.state = state;

    for (const listener of Array.from(this.listeners)) {
      listener(state);
    }
  }
}
