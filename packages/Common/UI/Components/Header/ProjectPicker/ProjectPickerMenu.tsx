import ProjectPickerFilterBox from "./ProjectPickerFilterBox";
import { ProjectPickerMenuPlacement } from "./ProjectPickerMenuPlacement";
import { LAYERED_POPOVER_AS_WIDE_AS_ANCHOR_CLASS_NAME } from "../../Tooltip/LayeredPopover";
import {
  PluralTemplate,
  translationKey,
  Translator,
} from "../../../Utils/TranslateTemplate";
import useTranslator from "../../../Utils/UseTranslator";
import React, {
  CSSProperties,
  FunctionComponent,
  ReactElement,
  RefObject,
} from "react";

/*
 * The list under the search box scrolls past six and a half rows (16rem of
 * 40px rows): the half row at its foot says there are more, where a list
 * cut on a row's edge reads as the whole list.
 */
export const PROJECT_PICKER_LIST_CLASS_NAME: string =
  "max-h-64 overflow-auto py-1 overscroll-contain";

/*
 * A search that found no project, said in the rows' place: lined up with
 * the rows' own start (their mx-2 and px-3), in a gray that reads on white
 * (gray-500, 4.8:1) and that the dark theme remaps (Theme.css), and a long
 * search wraps rather than running out of the list.
 */
export const PROJECT_PICKER_NO_MATCHES_CLASS_NAME: string =
  "px-5 pb-4 pt-1 text-sm text-gray-500 break-words";

// What the list says its search found: nothing, or how many projects.
export const PROJECT_PICKER_NO_MATCHES_TEMPLATE: string = translationKey(
  "No matches for “{{search}}”",
);

export const PROJECT_PICKER_FOUND_COUNT: PluralTemplate = {
  one: "{{count}} project",
  other: "{{count}} projects",
};

export interface ComponentProps {
  children: ReactElement | Array<ReactElement>;
  onFilter: (value: string) => void;
  /*
   * 20rem wide when the picker is narrower, and kept inside the window
   * (getProjectPickerMenuPlacement); as wide as the picker without it.
   */
  placement?: ProjectPickerMenuPlacement | null | undefined;
  // The ids that tie the search box, its label and the list together.
  searchInputId: string;
  listboxId: string;
  // The row the arrow keys are on (aria-activedescendant).
  activeOptionId?: string | undefined;
  onSearchKeyDown?:
    | ((event: React.KeyboardEvent<HTMLInputElement>) => void)
    | undefined;
  // Whether to show the filter input above the project list (shown when > 4 projects).
  showFilterBox?: boolean | undefined;
  // Focus the search box when opened via keyboard or on desktop pointer-fine devices.
  focusSearch?: boolean | undefined;
  onSearchFocusChange?: ((isFocused: boolean) => void) | undefined;
  // Keyboard navigation directly on the listbox when the filter input is omitted.
  listboxRef?: RefObject<HTMLUListElement> | undefined;
  onListboxKeyDown?:
    | ((event: React.KeyboardEvent<HTMLUListElement>) => void)
    | undefined;
  onListboxFocus?: (() => void) | undefined;
  onListboxBlur?: (() => void) | undefined;
  // Non-scrolling footer pinned beneath the scrollable project list (Create New Project).
  footer?: ReactElement | undefined;
  /*
   * What is typed in the search box, and how many projects it lists: a
   * search that lists none says so where the rows were, and a screen reader
   * hears what each search found as it changes.
   */
  searchText?: string | undefined;
  listedProjectCount?: number | undefined;
}

/*
 * The project picker's list (#7487): an optional search box (when more than
 * four projects exist), then the scrollable listbox of projects named
 * "Projects" in the reader's language, and a non-scrolling footer pinned
 * underneath for Create New Project.
 */
const ProjectPickerMenu: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const showFilterBox: boolean = props.showFilterBox !== false;

  /*
   * Placed on the shared tooltip layer by ProjectPicker's LayeredPopover,
   * which aligns the start edge and keeps it inside the window in both LTR
   * and RTL. When the trigger is narrower than 20rem (phones, tablets, tight
   * headers), `placement.widthInPx` widens the panel to 20rem (or the window
   * less its gutters); otherwise it matches the trigger's own width.
   */
  const placementStyle: CSSProperties | undefined = props.placement
    ? {
        width: `${props.placement.widthInPx}px`,
      }
    : undefined;

  const search: string = (props.searchText || "").trim();
  const listedProjectCount: number = props.listedProjectCount || 0;
  const foundNothing: boolean = search.length > 0 && listedProjectCount === 0;

  const noMatches: string = translator.translateTemplate(
    PROJECT_PICKER_NO_MATCHES_TEMPLATE,
    { search: search },
  );

  /*
   * What a screen reader hears as a search changes the list: how many
   * projects it found, or that it found none. Nothing while the box is
   * empty: the whole list is what was opened.
   */
  let searchStatus: string = "";

  if (foundNothing) {
    searchStatus = noMatches;
  } else if (search) {
    searchStatus = translator.translatePlural(
      PROJECT_PICKER_FOUND_COUNT,
      listedProjectCount,
    );
  }

  return (
    <div
      className={`${LAYERED_POPOVER_AS_WIDE_AS_ANCHOR_CLASS_NAME} max-w-[calc(100vw-2rem)] origin-top rounded-xl bg-white pt-2 text-base shadow-lg ring-1 ring-gray-200 focus:outline-none sm:text-sm ou-animate-menu-in`}
      style={placementStyle}
      data-testid="project-picker-menu"
    >
      {showFilterBox && (
        <ProjectPickerFilterBox
          inputId={props.searchInputId}
          listboxId={props.listboxId}
          value={props.searchText || ""}
          activeOptionId={props.activeOptionId}
          onKeyDown={props.onSearchKeyDown}
          autoFocus={props.focusSearch}
          onFocus={() => {
            props.onSearchFocusChange?.(true);
          }}
          onBlur={() => {
            props.onSearchFocusChange?.(false);
          }}
          onChange={(value: string) => {
            props.onFilter(value);
          }}
        />
      )}
      <ul
        ref={props.listboxRef}
        id={props.listboxId}
        role="listbox"
        tabIndex={showFilterBox ? undefined : -1}
        aria-label={translator.translateText("Projects")}
        aria-activedescendant={showFilterBox ? undefined : props.activeOptionId}
        onKeyDown={showFilterBox ? undefined : props.onListboxKeyDown}
        onFocus={showFilterBox ? undefined : props.onListboxFocus}
        onBlur={showFilterBox ? undefined : props.onListboxBlur}
        className={`${PROJECT_PICKER_LIST_CLASS_NAME} focus:outline-none`}
        data-testid="project-picker-list"
      >
        {props.children}
      </ul>
      {/*
       * Outside the listbox, which holds rows and nothing else; the empty
       * listbox stays, as the search box's aria-controls names it.
       */}
      {foundNothing && (
        <p
          className={PROJECT_PICKER_NO_MATCHES_CLASS_NAME}
          data-testid="project-picker-no-matches"
        >
          {noMatches}
        </p>
      )}
      {props.footer && (
        <div
          className="border-t border-gray-100 p-2"
          data-testid="project-picker-footer"
        >
          {props.footer}
        </div>
      )}
      <p
        className="sr-only"
        aria-live="polite"
        data-testid="project-picker-search-status"
      >
        {searchStatus}
      </p>
    </div>
  );
};

export default ProjectPickerMenu;
