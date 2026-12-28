import { isCaretInSight } from "./InSight";
import SuggestionMenuStore, {
  SuggestionCaretRect,
  SuggestionMenuState,
} from "./SuggestionMenuStore";
import LayeredPopover from "../Tooltip/LayeredPopover";
import { isInFrontmostEscapeLayer } from "../Tooltip/TooltipEscape";
import useTranslator from "../../Utils/UseTranslator";
import { Translator } from "../../Utils/TranslateTemplate";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  RefObject,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * A SUGGESTION MENU OF THE COLLABORATIVE EDITOR (#12072): the people "@"
 * mentions, the blocks "/" inserts. Drawn on the tooltip layer as every
 * popup is (LayeredPopover), hanging from the caret - a point the menu is
 * placed against, which nothing draws - as a field's popup: the keys stay
 * the editor's, which hands the arrows, Enter, Tab and Escape to the store
 * (SuggestionMenuStore). A press in the menu picks an item, or does
 * nothing, without taking the focus from the editor.
 *
 * It hangs from where the caret is now (#13584): read again as the page or
 * a box around the editor scrolls, as the window is resized and as the
 * editor's words reflow. It hung from where the caret had been when the
 * menu last changed, and stayed there as the page moved under it.
 *
 * And it is the editor's, as a field's popup is its field's (#13598): a
 * press outside the editor and the menu, or the focus going from the
 * editor to anything else, puts it away as Escape does; and nothing in
 * front of the editor - a dialog, a menu - has it drawn over it. It stayed
 * up over the Version History dialog a press on the page had opened.
 *
 * And it is drawn while its "/" or "@" can be seen (#13602; InSight): once
 * the page, or the box the editor scrolls in, has taken them out of sight -
 * past the window's edge, under the full-screen view's bar, under the
 * page's sticky header - it is hidden, and it comes back with them, its
 * pick as it was. It stayed up over words it had nothing to do with. An
 * Escape while it is hidden is the page's, and puts it away on its way.
 */

export interface ComponentProps<T> {
  store: SuggestionMenuStore<T>;
  // What the menu is, for a screen reader: "People to mention", "Blocks".
  label: string;
  // What it says while nothing matches what was typed.
  emptyMessage: string;
  getKey: (item: T) => string;
  renderItem: (item: T, isSelected: boolean) => ReactNode;
  dataTestId: string;
}

const useSuggestionState: <T>(
  store: SuggestionMenuStore<T>,
) => SuggestionMenuState<T> = <T,>(
  store: SuggestionMenuStore<T>,
): SuggestionMenuState<T> => {
  const [state, setState] = useState<SuggestionMenuState<T>>(store.getState());

  useEffect(() => {
    setState(store.getState());
    return store.subscribe(setState);
  }, [store]);

  return state;
};

// The caret's place on the window, for the menu to hang from.
const caretStyle: (caret: SuggestionCaretRect) => React.CSSProperties = (
  caret: SuggestionCaretRect,
): React.CSSProperties => {
  return {
    position: "fixed",
    left: caret.left,
    top: caret.top,
    width: 1,
    height: Math.max(caret.height, 16),
    pointerEvents: "none",
  };
};

/*
 * A press in the menu - on an item, between them, on its scrollbar - keeps
 * the editor's focus, and its caret where the menu opened.
 */
const keepEditorFocus: (event: React.MouseEvent) => void = (
  event: React.MouseEvent,
): void => {
  event.preventDefault();
};

const SuggestionMenu: <T>(props: ComponentProps<T>) => ReactElement = <T,>(
  props: ComponentProps<T>,
): ReactElement => {
  const translator: Translator = useTranslator();
  const state: SuggestionMenuState<T> = useSuggestionState(props.store);
  const anchorRef: RefObject<HTMLSpanElement> = useRef<HTMLSpanElement>(null);
  const listRef: RefObject<HTMLDivElement> = useRef<HTMLDivElement>(null);
  const [, setRevision] = useState<number>(0);
  const owner: HTMLElement | null = state.owner;
  const caret: SuggestionCaretRect | null = state.isOpen
    ? state.getCaret?.() || state.caret
    : null;
  const isCaretSeen: boolean = Boolean(
    caret && (!owner || isCaretInSight(caret, owner)),
  );

  /*
   * The item picked stays in view as the arrows move through a long list:
   * once the list can be seen, so a hidden one scrolls nothing.
   */
  useEffect(() => {
    if (!isCaretSeen) {
      return;
    }

    const selected: Element | null | undefined = listRef.current?.querySelector(
      "[aria-selected='true']",
    );

    if (
      selected &&
      typeof (selected as HTMLElement).scrollIntoView === "function"
    ) {
      (selected as HTMLElement).scrollIntoView({ block: "nearest" });
    }
  }, [state.selectedIndex, state.items, isCaretSeen]);

  /*
   * Drawn again where the caret may have moved without the editor saying
   * so - the page or a box around the editor scrolled, the window resized,
   * the editor's words reflowed - and as the focus moves, which a dialog
   * opening in front of the editor does.
   */
  useEffect(() => {
    if (!state.isOpen) {
      return undefined;
    }

    const drawAgain: () => void = (): void => {
      setRevision((revision: number): number => {
        return revision + 1;
      });
    };

    window.addEventListener("scroll", drawAgain, true);
    window.addEventListener("resize", drawAgain);
    document.addEventListener("focusin", drawAgain);

    let observer: ResizeObserver | null = null;

    if (owner && typeof ResizeObserver !== "undefined") {
      observer = new ResizeObserver(drawAgain);
      observer.observe(owner);
    }

    return (): void => {
      window.removeEventListener("scroll", drawAgain, true);
      window.removeEventListener("resize", drawAgain);
      document.removeEventListener("focusin", drawAgain);
      observer?.disconnect();
    };
  }, [state.isOpen, owner]);

  // Put away by a press outside the editor and the menu, or by the focus leaving the editor.
  useEffect(() => {
    if (!state.isOpen || !owner) {
      return undefined;
    }

    const isInEditorOrMenu: (target: EventTarget | null) => boolean = (
      target: EventTarget | null,
    ): boolean => {
      if (!(target instanceof Node)) {
        return false;
      }

      // The menu as drawn on the layer: the list, and the box around it.
      const menu: Element | null =
        listRef.current?.closest("[data-tippy-root]") || listRef.current;

      return owner.contains(target) || Boolean(menu?.contains(target));
    };

    const onPress: (event: Event) => void = (event: Event): void => {
      if (!isInEditorOrMenu(event.target)) {
        props.store.dismiss();
      }
    };

    const onFocusOut: (event: FocusEvent) => void = (
      event: FocusEvent,
    ): void => {
      /*
       * The focus going nowhere is the window losing it - another window
       * in front - and the menu is still there on coming back; a press on
       * the page that takes no focus is heard as a press.
       */
      if (event.relatedTarget && !isInEditorOrMenu(event.relatedTarget)) {
        props.store.dismiss();
      }
    };

    document.addEventListener("pointerdown", onPress, true);
    document.addEventListener("mousedown", onPress, true);
    owner.addEventListener("focusout", onFocusOut);

    return (): void => {
      document.removeEventListener("pointerdown", onPress, true);
      document.removeEventListener("mousedown", onPress, true);
      owner.removeEventListener("focusout", onFocusOut);
    };
  }, [state.isOpen, owner, props.store]);

  /*
   * Escape pressed while its "/" or "@" is out of sight (#13602): nothing of
   * it can be seen, so the Escape is the page's, as with nothing open - a
   * postmortem written full screen leaves on it, not on the next one - and
   * the list is put away on its way, as a press outside puts it away. Heard
   * before the editor, which would spend the Escape on the list.
   */
  useEffect(() => {
    if (!state.isOpen || !owner) {
      return undefined;
    }

    const onKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      if (
        (event.key !== "Escape" && event.key !== "Esc") ||
        event.isComposing ||
        event.defaultPrevented ||
        event.metaKey ||
        event.ctrlKey ||
        event.altKey ||
        event.shiftKey ||
        !(event.target instanceof Node) ||
        !owner.contains(event.target)
      ) {
        return;
      }

      const shown: SuggestionMenuState<T> = props.store.getState();
      const where: SuggestionCaretRect | null = shown.isOpen
        ? shown.getCaret?.() || shown.caret
        : null;

      if (where && !isCaretInSight(where, owner)) {
        props.store.dismiss();
      }
    };

    window.addEventListener("keydown", onKeyDown, true);

    return (): void => {
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [state.isOpen, owner, props.store]);

  if (!state.isOpen) {
    return <></>;
  }

  /*
   * Its first items still being found: drawn once they come, not saying
   * nothing matches before anything was looked for.
   */
  if (state.isLoading && state.itemsQuery === null) {
    return <></>;
  }

  // Something in front of the editor - a dialog, a menu: not drawn over it.
  if (owner && !isInFrontmostEscapeLayer(owner)) {
    return <></>;
  }

  if (!caret) {
    return <></>;
  }

  return (
    <>
      <span
        ref={anchorRef}
        aria-hidden="true"
        style={caretStyle(caret)}
        data-testid={`${props.dataTestId}-caret`}
      />
      {/*
       * Its "/" or "@" out of sight: hidden where it is, open and placed as
       * ever, so it comes back with them as it was - its pick, and where its
       * list was scrolled to. Nothing hidden is pressed, nor read out.
       */}
      <LayeredPopover
        anchorRef={anchorRef}
        isFieldPopup={true}
        gap={6}
        isHidden={!isCaretSeen}
        dataTestId={props.dataTestId}
      >
        <div
          ref={listRef}
          role="listbox"
          aria-label={translator.translateText(props.label)}
          aria-busy={state.isLoading ? true : undefined}
          onMouseDown={keepEditorFocus}
          className="max-h-72 w-72 max-w-[calc(100vw-1rem)] overflow-y-auto rounded-lg border border-gray-200 bg-white p-1 shadow-lg"
        >
          {state.items.length === 0 ? (
            <p className="px-3 py-2 text-sm text-gray-500">
              {translator.translateText(props.emptyMessage)}
            </p>
          ) : (
            state.items.map((item: T, index: number): ReactElement => {
              const isSelected: boolean = index === state.selectedIndex;

              return (
                <button
                  key={props.getKey(item)}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  tabIndex={-1}
                  onMouseDown={keepEditorFocus}
                  onMouseEnter={(): void => {
                    props.store.select(index);
                  }}
                  onClick={(): void => {
                    props.store.choose(index);
                  }}
                  className={`flex w-full items-center gap-3 rounded-md px-3 py-2 text-left text-sm [@media(pointer:coarse)]:min-h-11 ${
                    isSelected
                      ? "bg-indigo-50 text-indigo-900"
                      : "text-gray-700 hover:bg-gray-50"
                  }`}
                >
                  {props.renderItem(item, isSelected)}
                </button>
              );
            })
          )}
        </div>
      </LayeredPopover>
    </>
  );
};

export default SuggestionMenu as <T>(props: ComponentProps<T>) => ReactElement;

export type SuggestionMenuComponent = FunctionComponent<
  ComponentProps<unknown>
>;
