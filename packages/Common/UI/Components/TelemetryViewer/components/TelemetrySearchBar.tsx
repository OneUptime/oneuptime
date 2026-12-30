import React, {
  ReactElement,
  useState,
  useCallback,
  useRef,
  useEffect,
  useId,
  useImperativeHandle,
  forwardRef,
  KeyboardEvent,
} from "react";
import Icon from "../../Icon/Icon";
import IconProp from "../../../../Types/Icon/IconProp";
import { Translator } from "../../../Utils/TranslateTemplate";
import useTranslator from "../../../Utils/UseTranslator";
import { TelemetryLoadError } from "../../../Utils/Telemetry/TelemetryLoadError";
import AttributeKeySentence, {
  LOADING_ATTRIBUTE_VALUES_SENTENCE,
} from "./AttributeKeySentence";
import TelemetrySearchSuggestions, {
  MAX_VISIBLE_SUGGESTIONS,
} from "./TelemetrySearchSuggestions";
import { filterAndScoreSuggestions } from "./TelemetrySearchScoring";
import TelemetrySearchHelp from "./TelemetrySearchHelp";
import { SearchHelpRow } from "../types";
import { readOwnValue } from "../../../../Utils/LookupTable";
import { isInsideComponent } from "../../../Types/UseComponentOutsideClick";

export interface TelemetrySearchBarProps {
  value: string;
  onChange: (value: string) => void;
  /*
   * Enter: search for what the bar holds, or for `search` when the bar does
   * not hold it yet, as when its last filter just became a chip.
   */
  onSubmit: (search?: string) => void;
  /*
   * Top-level field names like "service", "name" — used as `field:value`
   * (no @). Shown when the user types regular text.
   */
  suggestions?: Array<string> | undefined;
  /*
   * Telemetry attribute keys like "host.name", "container.id" — used as
   * `@attr:value`. Shown when the user types `@`. Pass plain keys, not
   * pre-prefixed with `@` — the bar adds it on submit.
   */
  attributeSuggestions?: Array<string> | undefined;
  // field → allowed value completions (resolved field keys).
  valueSuggestions?: Record<string, Array<string>> | undefined;
  /*
   * Called when the user picks a concrete field:value chip from the dropdown.
   * Return `false` when the field is NOT consumed as a chip (the parent
   * filters it through the raw search string instead, e.g. `name:` in the
   * metrics viewer) — the bar then keeps the token in the input and submits
   * the search as-is rather than clearing the token.
   */
  onFieldValueSelect?:
    | ((fieldKey: string, value: string) => boolean | void)
    | undefined;
  /*
   * Called when the user picks or submits a negated field:value term (e.g.
   * `-status:ok`, `-@http.method:GET`). Return `false` to keep the negated
   * token in the raw search string instead of consuming it as a chip. When
   * omitted, negated tokens stay in the search bar rather than flipping into
   * include filters.
   */
  onFieldValueExclude?:
    | ((fieldKey: string, value: string) => boolean | void)
    | undefined;
  // User-facing alias → backing field key (e.g. "service" -> "serviceId").
  fieldAliasMap?: Record<string, string> | undefined;
  placeholder?: string | undefined;
  // Rows rendered in the help popover when the bar is empty + focused.
  helpRows?: Array<SearchHelpRow> | undefined;
  helpCombinedExample?: string | undefined;
  // Loading state for `@attribute` autocomplete (initial fetch of keys).
  isAttributesLoading?: boolean | undefined;
  // Loading state for `@attribute:value` autocomplete (per-key value fetch).
  isValuesLoading?: boolean | undefined;
  /*
   * The values of the key being typed could not be loaded: the dropdown
   * says so, with Try again (onRetryValues), instead of showing nothing
   * (issue #4708).
   */
  valuesError?: TelemetryLoadError | undefined;
  onRetryValues?: (() => void) | undefined;
  /*
   * The lookup of the key being typed came back with no values: the
   * dropdown says so, instead of vanishing (issue #4708).
   */
  hasNoValues?: boolean | undefined;
  // Loading state for the telemetry results shown by the parent viewer.
  isLoading?: boolean | undefined;
}

export interface TelemetrySearchBarRef {
  focus: () => void;
}

const TelemetrySearchBar: React.ForwardRefExoticComponent<
  TelemetrySearchBarProps & React.RefAttributes<TelemetrySearchBarRef>
> = forwardRef<TelemetrySearchBarRef, TelemetrySearchBarProps>(
  (
    props: TelemetrySearchBarProps,
    ref: React.Ref<TelemetrySearchBarRef>,
  ): ReactElement => {
    const translator: Translator = useTranslator();
    const [isFocused, setIsFocused] = useState<boolean>(false);
    const [showSuggestions, setShowSuggestions] = useState<boolean>(false);
    const [showHelp, setShowHelp] = useState<boolean>(false);
    const [selectedSuggestionIndex, setSelectedSuggestionIndex] =
      useState<number>(-1);
    const [isRetrySelected, setIsRetrySelected] = useState<boolean>(false);
    const inputRef: React.RefObject<HTMLInputElement> =
      useRef<HTMLInputElement>(null!);
    const containerRef: React.RefObject<HTMLDivElement> =
      useRef<HTMLDivElement>(null!);
    // The popups' ids, for the search's aria-owns.
    const suggestionsId: string = useId();
    const helpId: string = useId();

    const fieldAliasMap: Record<string, string> = props.fieldAliasMap || {};

    useImperativeHandle(ref, () => {
      return {
        focus: (): void => {
          inputRef.current?.focus();
        },
      };
    }, []);

    const currentWord: string = extractCurrentWord(props.value);

    /*
     * A leading `-` negates the whole term. It is stripped before the `@`
     * check so `-@http.method:GET` still reads as an attribute for the
     * suggestion dropdown, and remembered so Enter can decline to build a
     * chip out of it — a chip's key would be the literal "-http.method".
     */
    const isNegatedWord: boolean = currentWord.startsWith("-");
    const unnegatedWord: string = isNegatedWord
      ? currentWord.substring(1)
      : currentWord;

    const hasAtPrefix: boolean = unnegatedWord.startsWith("@");
    const normalizedWord: string = hasAtPrefix
      ? unnegatedWord.substring(1)
      : unnegatedWord;

    const colonIndex: number = normalizedWord.indexOf(":");
    const isValueMode: boolean = colonIndex > 0;
    /*
     * Preserve user casing — telemetry attribute keys (e.g. `requestId`,
     * `http.method`) are case-sensitive in the data, so lowercasing here
     * would silently break searches against camelCase keys. Alias lookups
     * via `fieldAliasMap` handle their own case normalisation.
     */
    const fieldPrefix: string = isValueMode
      ? normalizedWord.substring(0, colonIndex)
      : "";
    const partialValue: string = isValueMode
      ? normalizedWord.substring(colonIndex + 1)
      : "";

    /*
     * Pick the suggestion list based on whether the user typed `@`.
     * `@` is the explicit trigger for attribute mode — only show attribute
     * keys there. Without `@`, only show top-level field names. Mixing the
     * two led to confusing dropdowns that rendered field names like "name"
     * as if they were attributes.
     */
    const activeSuggestions: Array<string> = hasAtPrefix
      ? props.attributeSuggestions || []
      : props.suggestions || [];

    const filteredSuggestions: Array<string> = isValueMode
      ? getValueSuggestions(
          fieldPrefix,
          partialValue,
          props.valueSuggestions || {},
          fieldAliasMap,
        )
      : !normalizedWord && !hasAtPrefix
        ? []
        : hasAtPrefix && normalizedWord.length === 0
          ? activeSuggestions
          : filterAndScoreSuggestions(activeSuggestions, normalizedWord);

    const visibleSuggestionCount: number = Math.min(
      filteredSuggestions.length,
      MAX_VISIBLE_SUGGESTIONS,
    );

    /*
     * Show a loader inside the dropdown while the parent is fetching:
     *   - attribute keys: `@` was just typed but the keys haven't arrived
     *   - attribute values: `@key:` was typed but values for that key
     *     haven't arrived yet
     */
    const isLoadingForCurrentMode: boolean = isValueMode
      ? Boolean(props.isValuesLoading)
      : hasAtPrefix
        ? Boolean(props.isAttributesLoading)
        : false;

    const hasValuesError: boolean =
      isValueMode && !isLoadingForCurrentMode && Boolean(props.valuesError);

    /*
     * The values' Try again is reached with the down arrow and pressed with
     * Enter, so a keyboard reader never has to leave the search box for it
     * (Tab would move the focus away, and the dropdown closes with it).
     */
    const canSelectRetry: boolean =
      hasValuesError &&
      Boolean(props.onRetryValues) &&
      filteredSuggestions.length === 0;
    const retrySelected: boolean = canSelectRetry && isRetrySelected;

    /*
     * The key's values came back empty: said until the reader types a value
     * of their own, which needs no comment.
     */
    const hasNoValues: boolean =
      isValueMode &&
      !isLoadingForCurrentMode &&
      !hasValuesError &&
      Boolean(props.hasNoValues) &&
      filteredSuggestions.length === 0 &&
      partialValue.length === 0;

    const shouldShowSuggestions: boolean =
      showSuggestions &&
      isFocused &&
      (filteredSuggestions.length > 0 ||
        isLoadingForCurrentMode ||
        hasValuesError ||
        hasNoValues) &&
      (isValueMode ? true : currentWord.length > 0);

    const shouldShowHelp: boolean =
      showHelp &&
      isFocused &&
      props.value.length === 0 &&
      !shouldShowSuggestions &&
      props.helpRows !== undefined &&
      props.helpRows.length > 0;

    useEffect(() => {
      setSelectedSuggestionIndex(-1);
      setIsRetrySelected(false);
    }, [currentWord]);

    const applySuggestion: (suggestion: string) => void = useCallback(
      (suggestion: string): void => {
        const negPrefix: string = isNegatedWord ? "-" : "";
        const atPrefix: string = hasAtPrefix ? "@" : "";

        if (isValueMode) {
          const parts: Array<string> = props.value.split(/\s+/);
          parts.pop();

          if (isNegatedWord) {
            let consumed: boolean | void = false;
            if (props.onFieldValueExclude) {
              consumed = props.onFieldValueExclude(fieldPrefix, suggestion);
            }

            if (consumed === false) {
              /*
               * Keep the negated token intact in the input so the raw query
               * parser applies the exclusion (and never silently flips it
               * into an include filter).
               */
              const completedToken: string = `${negPrefix}${atPrefix}${fieldPrefix}:${suggestion}`;
              props.onChange(
                parts.length > 0
                  ? `${parts.join(" ")} ${completedToken}`
                  : completedToken,
              );
              setShowSuggestions(false);
              setShowHelp(false);
              inputRef.current?.focus();
              return;
            }

            const remaining: string = parts.join(" ");
            props.onChange(remaining ? remaining + " " : "");
            setShowSuggestions(false);
            setShowHelp(false);
            inputRef.current?.focus();
            return;
          }

          let consumed: boolean | void = undefined;
          if (props.onFieldValueSelect) {
            consumed = props.onFieldValueSelect(fieldPrefix, suggestion);
          }

          if (consumed === false) {
            /*
             * Not consumed as a chip — the parent filters this field via
             * the raw search string, so complete the token in place
             * instead of clearing it.
             */
            const completedToken: string = `${atPrefix}${fieldPrefix}:${suggestion}`;
            props.onChange(
              parts.length > 0
                ? `${parts.join(" ")} ${completedToken}`
                : completedToken,
            );
            setShowSuggestions(false);
            setShowHelp(false);
            inputRef.current?.focus();
            return;
          }

          const remaining: string = parts.join(" ");
          props.onChange(remaining ? remaining + " " : "");
          setShowSuggestions(false);
          setShowHelp(false);
          inputRef.current?.focus();
          return;
        }

        const parts: Array<string> = props.value.split(/\s+/);

        if (parts.length > 0) {
          /*
           * Preserve any leading `-` negation and `@` attribute trigger so
           * picking a suggestion for `-@http` completes to `-@http.method:`.
           */
          parts[parts.length - 1] = `${negPrefix}${atPrefix}${suggestion}:`;
        }

        props.onChange(parts.join(" "));
        setShowSuggestions(false);
        setShowHelp(false);
        inputRef.current?.focus();
      },
      [props, isValueMode, isNegatedWord, fieldPrefix, hasAtPrefix],
    );

    const handleKeyDown: (e: KeyboardEvent<HTMLInputElement>) => void =
      useCallback(
        (e: KeyboardEvent<HTMLInputElement>): void => {
          if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
            e.preventDefault();
            props.onSubmit();
            setShowSuggestions(false);
            setShowHelp(false);
            return;
          }

          if (e.key === "Enter") {
            if (shouldShowSuggestions && retrySelected) {
              setIsRetrySelected(false);
              props.onRetryValues?.();
              e.preventDefault();
              return;
            }

            if (
              shouldShowSuggestions &&
              !isLoadingForCurrentMode &&
              selectedSuggestionIndex >= 0 &&
              selectedSuggestionIndex < visibleSuggestionCount
            ) {
              applySuggestion(filteredSuggestions[selectedSuggestionIndex]!);
              e.preventDefault();
              return;
            }

            const valueHandler:
              | ((fieldKey: string, value: string) => boolean | void)
              | undefined = isNegatedWord
              ? props.onFieldValueExclude
              : props.onFieldValueSelect;

            if (isValueMode && partialValue.length > 0 && valueHandler) {
              /*
               * Prefer a match from the suggestion list (so casing matches
               * what's actually in the data); otherwise accept the typed
               * value as-is so users aren't blocked when no suggestion exists.
               */
              const resolvedField: string = resolveTelemetrySearchField(
                fieldPrefix,
                fieldAliasMap,
              );
              const availableValues: Array<string> =
                readOwnValue(props.valueSuggestions, resolvedField) || [];
              const lowerPartial: string = partialValue.toLowerCase();
              const exactMatch: string | undefined = availableValues.find(
                (v: string): boolean => {
                  return v.toLowerCase() === lowerPartial;
                },
              );

              const resolvedMatch: string =
                exactMatch ||
                (filteredSuggestions.length === 1
                  ? filteredSuggestions[0]!
                  : partialValue);

              const consumed: boolean | void = valueHandler(
                fieldPrefix,
                resolvedMatch,
              );

              if (consumed === false) {
                /*
                 * The parent filters this field through the raw search
                 * string. Keep the token in the input and submit — clearing
                 * it here would erase the filter the user just typed.
                 */
                props.onSubmit();
                setShowSuggestions(false);
                setShowHelp(false);
                e.preventDefault();
                return;
              }

              const parts: Array<string> = props.value.split(/\s+/);
              parts.pop();
              const remaining: string = parts.join(" ");
              props.onChange(remaining ? remaining + " " : "");

              // Enter applies all that was typed: the filters before the chip too.
              if (remaining) {
                props.onSubmit(remaining);
              }

              setShowSuggestions(false);
              setShowHelp(false);
              e.preventDefault();
              return;
            }

            props.onSubmit();
            setShowSuggestions(false);
            setShowHelp(false);
            return;
          }

          if (e.key === "Escape") {
            setShowSuggestions(false);
            setShowHelp(false);
            return;
          }

          if (!shouldShowSuggestions || isLoadingForCurrentMode) {
            return;
          }

          if (e.key === "ArrowDown") {
            e.preventDefault();
            if (canSelectRetry) {
              setIsRetrySelected(true);
              return;
            }
            if (visibleSuggestionCount === 0) {
              return;
            }
            setSelectedSuggestionIndex((prev: number): number => {
              return Math.min(prev + 1, visibleSuggestionCount - 1);
            });
            return;
          }

          if (e.key === "ArrowUp") {
            e.preventDefault();
            if (canSelectRetry) {
              setIsRetrySelected(false);
              return;
            }
            if (visibleSuggestionCount === 0) {
              return;
            }
            setSelectedSuggestionIndex((prev: number): number => {
              return Math.max(prev - 1, 0);
            });
          }
        },
        [
          shouldShowSuggestions,
          selectedSuggestionIndex,
          visibleSuggestionCount,
          filteredSuggestions,
          applySuggestion,
          isValueMode,
          isNegatedWord,
          fieldPrefix,
          partialValue,
          props,
          fieldAliasMap,
          isLoadingForCurrentMode,
          canSelectRetry,
          retrySelected,
        ],
      );

    const handleExampleClick: (example: string) => void = useCallback(
      (example: string): void => {
        props.onChange(example);
        setShowHelp(false);
        inputRef.current?.focus();
      },
      [props],
    );

    /*
     * A press outside the search closes its suggestions and its help. They
     * are drawn on the tooltip layer, not inside the search's box, so a
     * press on them is told apart by isInsideComponent, which counts a
     * popup drawn there from the search as the search's own.
     */
    useEffect(() => {
      const handleClickOutside: (e: MouseEvent) => void = (
        e: MouseEvent,
      ): void => {
        if (
          containerRef.current &&
          !isInsideComponent(containerRef.current, e.target)
        ) {
          setShowSuggestions(false);
          setShowHelp(false);
        }
      };

      document.addEventListener("mousedown", handleClickOutside);
      return () => {
        document.removeEventListener("mousedown", handleClickOutside);
      };
    }, []);

    const loadingMessage: React.ReactNode = isValueMode ? (
      <AttributeKeySentence
        template={LOADING_ATTRIBUTE_VALUES_SENTENCE}
        attributeKey={fieldPrefix}
      />
    ) : (
      translator.translateText("Loading attributes...") ||
      "Loading attributes..."
    );

    const emptyMessage: string | undefined =
      isValueMode &&
      !isLoadingForCurrentMode &&
      filteredSuggestions.length === 0
        ? `No matching values — press Enter to filter by "${partialValue}"`
        : undefined;

    /*
     * The suggestions and the help are drawn on the tooltip layer, hung from
     * this box (LayeredPopover), so a drawer or a card the search sits in
     * never cuts them off (#9909). The box owns the one that is open, so a
     * screen reader still meets it right after the search, where it was
     * drawn before.
     */
    const ownedPopupId: string | undefined = shouldShowSuggestions
      ? suggestionsId
      : shouldShowHelp
        ? helpId
        : undefined;

    return (
      <div ref={containerRef} className="relative" aria-owns={ownedPopupId}>
        <div
          className={`flex items-center gap-2 rounded-lg border bg-white px-3 py-2 transition-colors ${
            isFocused
              ? "border-indigo-400 ring-2 ring-indigo-100"
              : "border-gray-200 hover:border-gray-300"
          }`}
          aria-busy={props.isLoading || false}
        >
          <Icon
            icon={IconProp.Search}
            className="h-4 w-4 flex-none text-gray-400"
          />
          <input
            data-unsaved-changes-ignore
            ref={inputRef}
            type="text"
            value={props.value}
            onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
              props.onChange(e.target.value);
              setShowSuggestions(true);
              setShowHelp(false);
            }}
            onFocus={() => {
              setIsFocused(true);
              setShowSuggestions(true);
              if (props.value.length === 0) {
                setShowHelp(true);
              }
            }}
            onBlur={() => {
              setIsFocused(false);
            }}
            onKeyDown={handleKeyDown}
            placeholder={translator.translateText(
              props.placeholder || "Search...",
            )}
            /*
             * min-w-0 below md: an input's default minimum is its intrinsic
             * ~20ch width, so in a narrow box on a phone it overflowed and its
             * placeholder painted over the toolbar buttons beside it. From md
             * up it keeps that minimum: there the box can be squeezed to a
             * sliver by a crowded toolbar, and an input shrunk to fit would
             * leave nothing to click.
             */
            className="min-w-0 flex-1 bg-transparent font-mono text-sm text-gray-900 placeholder-gray-400 outline-none md:min-w-[auto]"
            spellCheck={false}
            autoComplete="off"
          />
          {props.isLoading && (
            <div
              className="flex-none text-indigo-500"
              role="status"
              aria-label={translator.translateText("Loading results")}
              title={translator.translateText("Loading results...")}
            >
              <Icon icon={IconProp.Spinner} className="h-4 w-4 animate-spin" />
            </div>
          )}
          {!isFocused && props.value.length === 0 && !props.isLoading && (
            <kbd
              aria-hidden="true"
              className="pointer-events-none max-sm:hidden flex-none rounded border border-gray-200 bg-gray-50 px-1.5 py-0.5 font-mono text-[11px] leading-none text-gray-500 sm:inline-flex"
              title={translator.translateText("Press / to search")}
            >
              /
            </kbd>
          )}
          {props.value.length > 0 && (
            <button
              type="button"
              className="flex-none rounded-full p-1 text-gray-400 hover:bg-gray-100"
              onClick={() => {
                props.onChange("");
                setShowHelp(true);
                setShowSuggestions(false);
                inputRef.current?.focus();
              }}
              title={translator.translateText("Clear search")}
            >
              <Icon icon={IconProp.Close} className="h-3.5 w-3.5" />
            </button>
          )}
        </div>

        {shouldShowSuggestions && (
          <TelemetrySearchSuggestions
            anchorRef={containerRef}
            id={suggestionsId}
            suggestions={filteredSuggestions}
            selectedIndex={selectedSuggestionIndex}
            onSelect={applySuggestion}
            fieldContext={isValueMode ? fieldPrefix : undefined}
            isAttributeMode={hasAtPrefix}
            query={isValueMode ? partialValue : normalizedWord}
            isNegated={isNegatedWord}
            isLoading={isLoadingForCurrentMode}
            loadingMessage={loadingMessage}
            emptyMessage={emptyMessage}
            valuesError={hasValuesError ? props.valuesError : undefined}
            onRetryValues={props.onRetryValues}
            isRetrySelected={retrySelected}
            hasNoValues={hasNoValues}
          />
        )}

        {shouldShowHelp && props.helpRows && (
          <TelemetrySearchHelp
            anchorRef={containerRef}
            id={helpId}
            rows={props.helpRows}
            combinedExample={props.helpCombinedExample}
            onExampleClick={handleExampleClick}
          />
        )}
      </div>
    );
  },
);

function extractCurrentWord(value: string): string {
  const parts: Array<string> = (value || "").split(/\s+/);
  return parts[parts.length - 1] || "";
}

/*
 * The field a typed name filters: the page's alias for it, by any case, or
 * the name as typed (an attribute's, whose case is kept). Read among the
 * aliases' own names only - `constructor:` is a field of that name, never
 * Object's constructor (Common/Utils/LookupTable).
 */
export function resolveTelemetrySearchField(
  fieldName: string,
  aliasMap: Readonly<Record<string, string>>,
): string {
  return readOwnValue(aliasMap, fieldName.toLowerCase()) || fieldName;
}

function getValueSuggestions(
  fieldName: string,
  partialValue: string,
  valueSuggestions: Record<string, Array<string>>,
  aliasMap: Record<string, string>,
): Array<string> {
  // Case-insensitive alias lookup, preserve original case as fallback for attributes
  const resolvedField: string = resolveTelemetrySearchField(
    fieldName,
    aliasMap,
  );

  /*
   * The suggestions the field itself holds: a field named after something
   * every object inherits has none, where reading the plain object handed
   * its function on as the list.
   */
  const values: Array<string> | undefined = readOwnValue(
    valueSuggestions,
    resolvedField,
  );

  if (!values || values.length === 0) {
    return [];
  }

  if (!partialValue || partialValue.length === 0) {
    return values;
  }

  return filterAndScoreSuggestions(values, partialValue);
}

TelemetrySearchBar.displayName = "TelemetrySearchBar";

export default TelemetrySearchBar;
