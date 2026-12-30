import React, {
  FunctionComponent,
  ReactElement,
  useId,
  useState,
  useMemo,
} from "react";
import { FacetValue } from "../types";
import TelemetryFacetValueRow from "./TelemetryFacetValueRow";
import IconProp from "../../../../Types/Icon/IconProp";
import FacetSectionHeader from "./FacetSectionHeader";
import GlossaryTerm from "../../../../Types/Docs/GlossaryTerm";
import FacetSearchInput from "./FacetSearchInput";
import FacetShowMoreButton from "./FacetShowMoreButton";
import useFacetSectionSearch, {
  FacetSectionSearch,
} from "../useFacetSectionSearch";
import { getFacetEmptyStateText } from "../FacetVisibility";
import {
  FacetHelp,
  buildFacetHelp,
  getFacetValueDescription,
} from "../FacetHelp";
import {
  DisplayedFacetValues,
  FacetValueState,
  getDisplayedFacetValues,
} from "../FacetSelection";
import { Translator } from "../../../Utils/TranslateTemplate";
import useTranslator from "../../../Utils/UseTranslator";

export interface TelemetryFacetSectionProps {
  title: string;
  values: Array<FacetValue>;
  initialVisibleCount?: number;
  // A value that is not filtering was clicked: keep only its rows.
  onIncludeValue: (key: string, value: string) => void;
  /*
   * A checked or excluded value was clicked: take its filter off. The
   * sidebar knows which chips put it there.
   */
  onClearValue: (key: string, value: string) => void;
  /*
   * Leave a value's rows out. Absent where the explorer cannot exclude: the
   * rows then carry no exclude button at all.
   */
  onExcludeValue?: ((key: string, value: string) => void) | undefined;
  facetKey: string;
  valueDisplayMap?: Record<string, string> | undefined;
  valueColorMap?: Record<string, string> | undefined;
  // Values that keep only their rows: drawn checked.
  activeValues?: Set<string> | undefined;
  // Values whose rows are left out: drawn as excluded.
  excludedValues?: Set<string> | undefined;
  // Values the page itself filters on: drawn set, not changeable here.
  lockedValues?: Set<string> | undefined;
  /*
   * The facet is a choice of one (FacetConfig.chosenValue): its rows are
   * radio buttons, this one chosen.
   */
  chosenValue?: string | undefined;
  /*
   * What the facet is about, and what each value is (English):
   * FacetConfig.description and valueDescriptionMap. Said by an (i) beside
   * the title and by each described value's row, never under the title.
   */
  description?: string | undefined;
  valueDescriptionMap?: Record<string, string> | undefined;
  // FacetConfig.titleGlossaryTerm: the title drawn as a defined term.
  titleGlossaryTerm?: GlossaryTerm | undefined;
  defaultExpanded?: boolean;
  /*
   * When set, the search box also emits typed text to the parent (debounced)
   * so it can refetch values from the backend. Client-side filtering still
   * runs as defense-in-depth — the server response replaces props.values
   * which then flows through the local filter.
   */
  onSearchChange?: ((text: string) => void) | undefined;
  // Force the search input to render even when below the local item threshold.
  alwaysShowSearch?: boolean;
  // Optional icon shown before the title.
  icon?: IconProp | undefined;
  /*
   * Controlled search text. The sidebar owns it so it can keep a section
   * that is being searched on screen, and so the box survives a remount.
   * Leave undefined for the section to keep its own.
   */
  searchText?: string | undefined;
  onSearchTextChange?: ((text: string) => void) | undefined;
  /*
   * Shown when there are no values and no search. Defaults to "No values in
   * this time range".
   */
  emptyStateText?: string | undefined;
  /*
   * The server did not count this facet: it stopped at the query time limit
   * (issue #4707) or failed. The section says so, and its values (a resource
   * facet still lists its resources) are shown without counts.
   */
  isCountStopped?: boolean | undefined;
  /*
   * The counts are of the newest spans of the range alone, this many: the
   * section says so, or its numbers would read as those of the whole range.
   */
  countedInNewest?: number | undefined;
}

const DEFAULT_VISIBLE_COUNT: number = 5;
const SEARCH_THRESHOLD: number = 6;

const TelemetryFacetSection: FunctionComponent<TelemetryFacetSectionProps> = (
  props: TelemetryFacetSectionProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [isExpanded, setIsExpanded] = useState<boolean>(
    props.defaultExpanded !== false,
  );
  const [showAll, setShowAll] = useState<boolean>(false);
  const bodyId: string = useId();

  const showSearch: boolean =
    props.alwaysShowSearch === true ||
    props.onSearchChange !== undefined ||
    props.values.length >= SEARCH_THRESHOLD;

  /*
   * Debounce the upward search emit so each keystroke doesn't fire a
   * round-trip. Local filter still applies immediately for fast feedback
   * against the currently loaded set.
   */
  const search: FacetSectionSearch = useFacetSectionSearch({
    searchText: props.searchText,
    onSearchTextChange: props.onSearchTextChange,
    onSearchChange: props.onSearchChange,
    isSearchVisible: showSearch,
  });

  const searchText: string = search.activeSearchText;
  const isSearching: boolean = searchText.trim() !== "";

  const filteredValues: Array<FacetValue> = useMemo(() => {
    if (!searchText.trim()) {
      return props.values;
    }
    const query: string = searchText.toLowerCase().trim();
    return props.values.filter((facet: FacetValue) => {
      const displayName: string =
        facet.displayName ??
        props.valueDisplayMap?.[facet.value] ??
        facet.value;
      return displayName.toLowerCase().includes(query);
    });
  }, [props.values, props.valueDisplayMap, searchText]);

  const visibleCount: number =
    props.initialVisibleCount ?? DEFAULT_VISIBLE_COUNT;

  /*
   * Every value that is filtering stays on screen, so a checked or excluded
   * value is never folded behind "Show N more" where it cannot be cleared.
   */
  const pinnedValues: Set<string> = useMemo(() => {
    return new Set<string>([
      ...Array.from(props.activeValues || []),
      ...Array.from(props.excludedValues || []),
    ]);
  }, [props.activeValues, props.excludedValues]);

  const collapsed: DisplayedFacetValues = getDisplayedFacetValues({
    values: filteredValues,
    visibleCount: visibleCount,
    showAll: false,
    pinnedValues: pinnedValues,
  });

  const displayedValues: Array<FacetValue> =
    isSearching || showAll ? filteredValues : collapsed.displayed;

  const hasMore: boolean = !isSearching && collapsed.hiddenCount > 0;

  const maxCount: number =
    props.values.length > 0
      ? Math.max(
          ...props.values.map((v: FacetValue) => {
            return v.count;
          }),
        )
      : 0;

  // Checked and excluded values alike: every value this facet filters on.
  const activeCount: number = pinnedValues.size;

  const isSingleChoice: boolean = props.chosenValue !== undefined;

  /*
   * What the facet and its values mean, for the (i) beside the title: every
   * value the facet has, not only the ones a search leaves on screen.
   */
  const help: FacetHelp | undefined = useMemo(() => {
    return buildFacetHelp({
      description: props.description,
      valueDescriptionMap: props.valueDescriptionMap,
      values: props.values,
      valueDisplayMap: props.valueDisplayMap,
    });
  }, [
    props.description,
    props.valueDescriptionMap,
    props.values,
    props.valueDisplayMap,
  ]);

  const stateOf: (value: string) => FacetValueState = (
    value: string,
  ): FacetValueState => {
    if (isSingleChoice) {
      return value === props.chosenValue
        ? FacetValueState.Included
        : FacetValueState.None;
    }

    return props.activeValues?.has(value)
      ? FacetValueState.Included
      : props.excludedValues?.has(value)
        ? FacetValueState.Excluded
        : FacetValueState.None;
  };

  return (
    <div className="border-b border-gray-100 py-2">
      <FacetSectionHeader
        title={props.title}
        icon={props.icon}
        activeCount={activeCount}
        isExpanded={isExpanded}
        controlsId={bodyId}
        onToggle={() => {
          setIsExpanded(!isExpanded);
        }}
        help={help}
        titleGlossaryTerm={props.titleGlossaryTerm}
      />

      {isExpanded && (
        <div
          id={bodyId}
          className="mt-1 px-1"
          role={isSingleChoice ? "radiogroup" : undefined}
          aria-label={
            isSingleChoice
              ? translator.translateText(props.title) || props.title
              : undefined
          }
        >
          {/*
           * No paragraph goes between the title and the values: what the
           * facet means is behind the (i) beside the title, and each value
           * says what it is on its own row.
           *
           * Two words, not a sentence: why it was not counted is said once,
           * by the note at the top of the sidebar or by the message where
           * the rows go, rather than again in every facet it stopped.
           */}
          {props.isCountStopped && (
            <p
              className="px-1.5 pb-1 text-xs text-gray-500"
              data-testid="facet-count-stopped"
            >
              {translator.translateText("Not counted")}
            </p>
          )}

          {props.countedInNewest !== undefined && !props.isCountStopped && (
            <p
              className="px-1.5 pb-1 text-xs text-gray-500"
              data-testid="facet-count-sampled"
            >
              {translator.translateTemplate(
                "Counted in the newest {{count}} spans",
                { count: translator.formatNumber(props.countedInNewest) },
              )}
            </p>
          )}

          {showSearch && (
            <div className="mb-1 px-1">
              <FacetSearchInput
                title={props.title}
                value={search.searchText}
                onChange={search.setSearchText}
              />
            </div>
          )}

          {displayedValues.map((facet: FacetValue) => {
            return (
              <TelemetryFacetValueRow
                key={facet.value}
                value={facet.value}
                displayValue={
                  facet.displayName ?? props.valueDisplayMap?.[facet.value]
                }
                description={getFacetValueDescription(
                  props.valueDescriptionMap,
                  facet.value,
                )}
                count={facet.count}
                maxCount={maxCount}
                isCountUnknown={props.isCountStopped}
                color={props.valueColorMap?.[facet.value]}
                state={stateOf(facet.value)}
                isRadio={isSingleChoice}
                isLocked={
                  !isSingleChoice &&
                  (props.lockedValues?.has(facet.value) || false)
                }
                onInclude={(value: string) => {
                  props.onIncludeValue(props.facetKey, value);
                }}
                onClear={(value: string) => {
                  props.onClearValue(props.facetKey, value);
                }}
                onExclude={
                  props.onExcludeValue
                    ? (value: string) => {
                        props.onExcludeValue?.(props.facetKey, value);
                      }
                    : undefined
                }
              />
            );
          })}

          {displayedValues.length === 0 && !props.isCountStopped && (
            <p className="px-1.5 py-2 text-xs text-gray-500">
              {getFacetEmptyStateText({
                searchText: searchText,
                emptyStateText: props.emptyStateText,
              })}
            </p>
          )}

          <FacetShowMoreButton
            hasMore={hasMore}
            isShowingAll={showAll}
            hiddenCount={collapsed.hiddenCount}
            onToggle={() => {
              setShowAll(!showAll);
            }}
          />
        </div>
      )}
    </div>
  );
};

export default TelemetryFacetSection;
