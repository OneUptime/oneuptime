import SuggestionMenuStore, {
  SuggestionCaretRect,
  SuggestionMenuState,
} from "./SuggestionMenuStore";
import LayeredPopover from "../Tooltip/LayeredPopover";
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
 * (SuggestionMenuStore). A press on an item picks it without taking the
 * focus from the editor.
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

const SuggestionMenu: <T>(props: ComponentProps<T>) => ReactElement = <T,>(
  props: ComponentProps<T>,
): ReactElement => {
  const translator: Translator = useTranslator();
  const state: SuggestionMenuState<T> = useSuggestionState(props.store);
  const anchorRef: RefObject<HTMLSpanElement> = useRef<HTMLSpanElement>(null);
  const listRef: RefObject<HTMLDivElement> = useRef<HTMLDivElement>(null);

  // The item picked stays in view as the arrows move through a long list.
  useEffect(() => {
    const selected: Element | null | undefined = listRef.current?.querySelector(
      "[aria-selected='true']",
    );

    if (
      selected &&
      typeof (selected as HTMLElement).scrollIntoView === "function"
    ) {
      (selected as HTMLElement).scrollIntoView({ block: "nearest" });
    }
  }, [state.selectedIndex, state.items]);

  if (!state.isOpen || !state.caret) {
    return <></>;
  }

  return (
    <>
      <span
        ref={anchorRef}
        aria-hidden="true"
        style={caretStyle(state.caret)}
      />
      <LayeredPopover
        anchorRef={anchorRef}
        isFieldPopup={true}
        gap={6}
        dataTestId={props.dataTestId}
      >
        <div
          ref={listRef}
          role="listbox"
          aria-label={translator.translateText(props.label)}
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
                  // Keeps the editor's focus and its caret where the menu opened.
                  onMouseDown={(event: React.MouseEvent): void => {
                    event.preventDefault();
                  }}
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
