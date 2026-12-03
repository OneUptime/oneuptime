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
}

const CLOSED: SuggestionMenuState<never> = {
  isOpen: false,
  items: [],
  selectedIndex: 0,
  query: "",
  caret: null,
};

export default class SuggestionMenuStore<T> {
  private state: SuggestionMenuState<T> = CLOSED;
  private listeners: Set<(state: SuggestionMenuState<T>) => void> = new Set();
  private pick: ((item: T) => void) | null = null;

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
  public show(data: {
    items: Array<T>;
    query: string;
    caret: SuggestionCaretRect | null;
    pick: (item: T) => void;
  }): void {
    this.pick = data.pick;

    const isSameQuery: boolean =
      this.state.isOpen && this.state.query === data.query;

    this.setState({
      isOpen: true,
      items: data.items,
      query: data.query,
      caret: data.caret,
      // The same query keeps the item picked; a new one starts at the top.
      selectedIndex: isSameQuery
        ? Math.min(this.state.selectedIndex, Math.max(0, data.items.length - 1))
        : 0,
    });
  }

  public close(): void {
    this.pick = null;
    this.setState(CLOSED);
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
