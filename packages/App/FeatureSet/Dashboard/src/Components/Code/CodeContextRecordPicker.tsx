import {
  CODE_CONTEXT_RECORD_PICKER_LIMIT,
  CodeContextRecordItem,
  CodeContextRecordKind,
  CodeContextRecordListResult,
  CodeContextRecordPill,
  ExceptionStatusFilter,
  fetchCodeContextRecords,
} from "./CodeContextRecordPickerApi";
import { CODE_TASK_CONTEXT_KINDS } from "./CodeTaskCopy";
import { CodeTaskContextType } from "Common/Types/AI/CodeTask";
import IconProp from "Common/Types/Icon/IconProp";
import { getTextReadingDirectionByMostLetters } from "Common/Types/ReadingDirection";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import {
  BUTTON_DISABLED_CURSOR_CLASS_NAME,
  BUTTON_DISABLED_FADE_CLASS_NAME,
} from "Common/UI/Components/Button/ButtonStates";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import { PHONE_SHEET_FILLED_ATTRIBUTE } from "Common/UI/Components/Modal/Modal";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import API from "Common/UI/Utils/API/API";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { isRecordNameAsWritten } from "Common/Utils/DefaultRecordNames";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import RelativeTime from "../EpisodeView/RelativeTime";

/*
 * IN-MODAL RECORD PICKER FOR CODE "ADD CONTEXT" (EXCEPTIONS, INCIDENTS,
 * ALERTS, MONITORS).
 *
 * Replaces a single floating dropdown inside a tiny dialog with a roomy,
 * scannable search-and-pick list right inside the modal:
 *
 *  - Opens straight on the most relevant records (recent unresolved
 *    exceptions, newest incidents/alerts, monitors by name) — never raw UUIDs.
 *  - Supports selecting one or multiple records in one visit (up to the
 *    remaining context budget), with already-attached items marked Added.
 *  - Full keyboard flow from the search field: ArrowDown / ArrowUp highlight,
 *    Enter toggles selection, Escape clears search before closing the dialog,
 *    and double-clicking a row adds it right away.
 */

export const CODE_CONTEXT_SEARCH_DEBOUNCE_MS: number = 220;

interface RecordKindCopy {
  searchPlaceholder: string;
  emptyTitle: string;
  emptyUnresolvedTitle?: string | undefined;
  noMatchTemplate: string;
  addPluralTemplate: { one: string; other: string };
}

export const RECORD_KIND_COPY: Record<CodeContextRecordKind, RecordKindCopy> = {
  [CodeTaskContextType.Exception]: {
    searchPlaceholder: translationKey("Search exceptions by type or message"),
    emptyTitle: translationKey("No exceptions yet"),
    emptyUnresolvedTitle: translationKey("No unresolved exceptions yet."),
    noMatchTemplate: translationKey("No exceptions match “{{search}}”."),
    addPluralTemplate: {
      one: translationKey("Add {{count}} exception"),
      other: translationKey("Add {{count}} exceptions"),
    },
  },
  [CodeTaskContextType.Incident]: {
    searchPlaceholder: translationKey("Search incidents by title or number"),
    emptyTitle: translationKey("No incidents yet."),
    noMatchTemplate: translationKey("No incidents match “{{search}}”."),
    addPluralTemplate: {
      one: translationKey("Add {{count}} incident"),
      other: translationKey("Add {{count}} incidents"),
    },
  },
  [CodeTaskContextType.Alert]: {
    searchPlaceholder: translationKey("Search alerts by title or number"),
    emptyTitle: translationKey("No alerts yet."),
    noMatchTemplate: translationKey("No alerts match “{{search}}”."),
    addPluralTemplate: {
      one: translationKey("Add {{count}} alert"),
      other: translationKey("Add {{count}} alerts"),
    },
  },
  [CodeTaskContextType.Monitor]: {
    searchPlaceholder: translationKey("Search monitors by name"),
    emptyTitle: translationKey("No monitors yet."),
    noMatchTemplate: translationKey("No monitors match “{{search}}”."),
    addPluralTemplate: {
      one: translationKey("Add {{count}} monitor"),
      other: translationKey("Add {{count}} monitors"),
    },
  },
};

export interface ComponentProps {
  kind: CodeContextRecordKind;
  selectedItems: Array<CodeContextRecordItem>;
  onSelectedItemsChange: (items: Array<CodeContextRecordItem>) => void;
  // Double-clicking a row picks and adds it immediately.
  onQuickAdd?: ((item: CodeContextRecordItem) => void) | undefined;
  // Record IDs already attached to the composer, shown as Added and locked.
  alreadyAddedIds?: ReadonlySet<string> | undefined;
  // Remaining context slots the user can select in this dialog.
  maxSelectable?: number | undefined;
}

const ID_COLONS: RegExp = /:/g;

const RecordPill: FunctionComponent<{
  pill: CodeContextRecordPill;
  dataTestId: string;
}> = (props: {
  pill: CodeContextRecordPill;
  dataTestId: string;
}): ReactElement => {
  const { pill } = props;
  const isUserContent: boolean = pill.list
    ? isRecordNameAsWritten(pill.list, pill.text)
    : Boolean(pill.isUserContent);

  return (
    <Pill
      dataTestId={props.dataTestId}
      text={pill.text}
      isUserContent={isUserContent}
      color={pill.color}
      tone={pill.tone}
      icon={pill.icon}
      isDotHidden={pill.isDotHidden}
      size={PillSize.Small}
    />
  );
};

const CodeContextRecordPicker: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const baseId: string = useId().replace(ID_COLONS, "");
  const listId: string = `code-context-record-list-${baseId}`;
  const searchInputRef: MutableRefObject<HTMLInputElement | null> =
    useRef<HTMLInputElement | null>(null);
  const requestIdRef: MutableRefObject<number> = useRef<number>(0);

  const copy: RecordKindCopy = RECORD_KIND_COPY[props.kind];
  const isException: boolean = props.kind === CodeTaskContextType.Exception;

  const [searchText, setSearchText] = useState<string>("");
  const [debouncedSearch, setDebouncedSearch] = useState<string>("");
  const [exceptionFilter, setExceptionFilter] =
    useState<ExceptionStatusFilter>("unresolved");
  const [items, setItems] = useState<Array<CodeContextRecordItem>>([]);
  const [hasMore, setHasMore] = useState<boolean>(false);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  const [reloadToken, setReloadToken] = useState<number>(0);
  const [activeIndex, setActiveIndex] = useState<number>(-1);

  const selectedIdSet: Set<string> = useMemo(() => {
    return new Set(
      props.selectedItems.map((item: CodeContextRecordItem): string => {
        return item.id;
      }),
    );
  }, [props.selectedItems]);

  const maxSelectable: number =
    typeof props.maxSelectable === "number"
      ? Math.max(1, props.maxSelectable)
      : Number.POSITIVE_INFINITY;

  // Debounce typing while loading initial list immediately.
  useEffect(() => {
    if (!searchText.trim()) {
      setDebouncedSearch("");
      return;
    }

    const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
      setDebouncedSearch(searchText);
    }, CODE_CONTEXT_SEARCH_DEBOUNCE_MS);

    return () => {
      clearTimeout(timer);
    };
  }, [searchText]);

  // Reset picker state if the kind prop changes.
  useEffect(() => {
    setSearchText("");
    setDebouncedSearch("");
    setExceptionFilter("unresolved");
    setItems([]);
    setHasMore(false);
    setActiveIndex(-1);
  }, [props.kind]);

  // Focus the search field as the dialog opens.
  useEffect(() => {
    searchInputRef.current?.focus();
  }, [props.kind]);

  // Fetch matching records whenever kind, debounced search, filter, or retry changes.
  useEffect(() => {
    const requestId: number = requestIdRef.current + 1;
    requestIdRef.current = requestId;

    setIsLoading(true);
    setError("");

    fetchCodeContextRecords({
      kind: props.kind,
      searchText: debouncedSearch,
      exceptionFilter: isException ? exceptionFilter : undefined,
      limit: CODE_CONTEXT_RECORD_PICKER_LIMIT,
    })
      .then((result: CodeContextRecordListResult) => {
        if (requestId !== requestIdRef.current) {
          return;
        }

        setItems(result.items);
        setHasMore(result.hasMore);
        setActiveIndex(result.items.length > 0 ? 0 : -1);
        setIsLoading(false);
      })
      .catch((err: unknown) => {
        if (requestId !== requestIdRef.current) {
          return;
        }

        setError(API.getFriendlyMessage(err));
        setIsLoading(false);
      });

    return () => {
      requestIdRef.current += 1;
    };
  }, [props.kind, debouncedSearch, exceptionFilter, reloadToken, isException]);

  // Keep the active keyboard-highlighted row visible inside the scroll container.
  useEffect(() => {
    if (activeIndex < 0) {
      return;
    }

    const activeElement: HTMLElement | null = document.getElementById(
      `${listId}-option-${activeIndex}`,
    );

    activeElement?.scrollIntoView?.({ block: "nearest" });
  }, [activeIndex, listId]);

  const isAlreadyAdded: (id: string) => boolean = useCallback(
    (id: string): boolean => {
      return Boolean(props.alreadyAddedIds?.has(id));
    },
    [props.alreadyAddedIds],
  );

  const isLimitReached: boolean = props.selectedItems.length >= maxSelectable;

  const isRowDisabled: (item: CodeContextRecordItem) => boolean = useCallback(
    (item: CodeContextRecordItem): boolean => {
      if (isAlreadyAdded(item.id)) {
        return true;
      }

      return !selectedIdSet.has(item.id) && isLimitReached;
    },
    [isAlreadyAdded, isLimitReached, selectedIdSet],
  );

  const toggleItem: (item: CodeContextRecordItem) => void = useCallback(
    (item: CodeContextRecordItem): void => {
      if (isAlreadyAdded(item.id)) {
        return;
      }

      if (selectedIdSet.has(item.id)) {
        props.onSelectedItemsChange(
          props.selectedItems.filter(
            (existing: CodeContextRecordItem): boolean => {
              return existing.id !== item.id;
            },
          ),
        );
        return;
      }

      if (isLimitReached) {
        return;
      }

      props.onSelectedItemsChange([...props.selectedItems, item]);
    },
    [
      isAlreadyAdded,
      isLimitReached,
      props.onSelectedItemsChange,
      props.selectedItems,
      selectedIdSet,
    ],
  );

  const handleSearchKeyDown: (
    event: React.KeyboardEvent<HTMLInputElement>,
  ) => void = (event: React.KeyboardEvent<HTMLInputElement>): void => {
    if (event.key === "Escape" && searchText.length > 0) {
      event.preventDefault();
      event.stopPropagation();
      setSearchText("");
      setDebouncedSearch("");
      return;
    }

    if (items.length === 0) {
      return;
    }

    if (event.key === "ArrowDown") {
      event.preventDefault();
      setActiveIndex((current: number): number => {
        return current < items.length - 1 ? current + 1 : 0;
      });
      return;
    }

    if (event.key === "ArrowUp") {
      event.preventDefault();
      setActiveIndex((current: number): number => {
        return current > 0 ? current - 1 : items.length - 1;
      });
      return;
    }

    if (
      event.key === "Enter" &&
      activeIndex >= 0 &&
      activeIndex < items.length
    ) {
      const target: CodeContextRecordItem | undefined = items[activeIndex];

      if (target && !isRowDisabled(target)) {
        event.preventDefault();
        toggleItem(target);
      }
    }
  };

  const hasSearch: boolean = searchText.trim().length > 0;
  const searchPlaceholder: string =
    translator.translateText(copy.searchPlaceholder) || copy.searchPlaceholder;
  const kindLabel: string =
    translator.translateText(CODE_TASK_CONTEXT_KINDS[props.kind].label) ||
    CODE_TASK_CONTEXT_KINDS[props.kind].label;
  const kindIcon: IconProp = CODE_TASK_CONTEXT_KINDS[props.kind].icon;

  const renderRow: (
    item: CodeContextRecordItem,
    index: number,
  ) => ReactElement = (
    item: CodeContextRecordItem,
    index: number,
  ): ReactElement => {
    const isSelected: boolean = selectedIdSet.has(item.id);
    const alreadyAdded: boolean = isAlreadyAdded(item.id);
    const isDisabled: boolean = isRowDisabled(item);
    const isActive: boolean = index === activeIndex;

    const displayTitle: string = item.isTitleTranslatable
      ? translator.translateText(item.title) || item.title
      : item.title;

    const codeDirection: "ltr" | "rtl" | undefined = item.isCodeTitle
      ? getTextReadingDirectionByMostLetters(
          `${displayTitle} ${item.subtitle || ""}`,
        ) || undefined
      : undefined;

    const hasMetadata: boolean = Boolean(
      item.statusPill ||
        item.secondaryPill ||
        item.extraPill ||
        item.occurrenceCount !== undefined ||
        item.date ||
        alreadyAdded,
    );

    const rowStateClassName: string = isSelected
      ? "bg-indigo-50/70"
      : isDisabled
        ? BUTTON_DISABLED_CURSOR_CLASS_NAME
        : isActive
          ? "bg-gray-50"
          : "hover:bg-gray-50";

    const fadedClassName: string =
      isDisabled && !alreadyAdded ? ` ${BUTTON_DISABLED_FADE_CLASS_NAME}` : "";

    return (
      <li key={item.id} role="presentation">
        <button
          id={`${listId}-option-${index}`}
          type="button"
          role="option"
          aria-selected={isSelected}
          aria-disabled={isDisabled || undefined}
          disabled={isDisabled}
          data-testid="code-context-record-option"
          data-record-id={item.id}
          data-selected={isSelected ? "true" : "false"}
          data-active={isActive ? "true" : undefined}
          onMouseEnter={() => {
            if (!isDisabled) {
              setActiveIndex(index);
            }
          }}
          onClick={() => {
            if (!isDisabled) {
              setActiveIndex(index);
              toggleItem(item);
            }
          }}
          onDoubleClick={() => {
            if (!isDisabled && props.onQuickAdd) {
              props.onQuickAdd(item);
            }
          }}
          className={`flex w-full items-start gap-3 px-3.5 py-3 text-start transition-colors duration-100 focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500 ${rowStateClassName}`}
        >
          <span
            aria-hidden="true"
            className={`mt-0.5 flex h-4 w-4 flex-shrink-0 items-center justify-center rounded border transition-colors ${
              alreadyAdded
                ? "border-emerald-300 bg-emerald-50 text-emerald-700"
                : isSelected
                  ? "border-indigo-600 bg-indigo-600 text-white"
                  : "border-gray-300 bg-white"
            }${fadedClassName}`}
          >
            {isSelected || alreadyAdded ? (
              <Icon icon={IconProp.Check} className="h-3 w-3" />
            ) : (
              <></>
            )}
          </span>

          <span className={`min-w-0 flex-1${fadedClassName}`}>
            {item.isCodeTitle ? (
              <span
                data-testid="code-context-record-heading"
                title={item.tooltip || displayTitle}
                className="block min-w-0"
              >
                <bdi
                  dir={codeDirection}
                  className="line-clamp-2 break-words text-sm leading-5"
                >
                  <span className="font-mono font-semibold text-gray-900">
                    {displayTitle}
                  </span>
                  {item.subtitle ? (
                    <span className="text-gray-700">
                      <span className="text-gray-400">: </span>
                      <span className="font-mono">{item.subtitle}</span>
                    </span>
                  ) : (
                    <></>
                  )}
                </bdi>
              </span>
            ) : (
              <span
                data-testid="code-context-record-heading"
                className="flex min-w-0 items-start gap-2"
              >
                {item.number ? (
                  <span className="inline-flex flex-shrink-0 items-center tabular-nums">
                    <Pill
                      dataTestId="code-context-record-number"
                      text={item.number}
                      isUserContent={true}
                      tone={PillTone.Neutral}
                      isDotHidden={true}
                      size={PillSize.Small}
                    />
                  </span>
                ) : (
                  <></>
                )}
                <span
                  title={item.tooltip || displayTitle}
                  className="line-clamp-2 min-w-0 break-words text-sm font-medium leading-5 text-gray-900"
                >
                  {displayTitle}
                </span>
              </span>
            )}

            {!item.isCodeTitle && item.subtitle ? (
              <span
                data-testid="code-context-record-subtitle"
                className="mt-0.5 block truncate text-xs leading-5 text-gray-500"
              >
                {item.subtitle}
              </span>
            ) : (
              <></>
            )}

            {hasMetadata ? (
              <span
                data-testid="code-context-record-meta"
                className="mt-1.5 flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-gray-500"
              >
                {item.statusPill ? (
                  <RecordPill
                    pill={item.statusPill}
                    dataTestId="code-context-record-status"
                  />
                ) : (
                  <></>
                )}
                {item.secondaryPill ? (
                  <RecordPill
                    pill={item.secondaryPill}
                    dataTestId="code-context-record-secondary"
                  />
                ) : (
                  <></>
                )}
                {item.extraPill ? (
                  <RecordPill
                    pill={item.extraPill}
                    dataTestId="code-context-record-extra"
                  />
                ) : (
                  <></>
                )}
                {alreadyAdded ? (
                  <Pill
                    dataTestId="code-context-record-added"
                    text="Added"
                    tone={PillTone.Success}
                    icon={IconProp.Check}
                    size={PillSize.Small}
                  />
                ) : (
                  <></>
                )}
                {item.occurrenceCount !== undefined || item.date ? (
                  <span className="inline-flex flex-wrap items-center gap-x-1.5 text-xs text-gray-500">
                    {item.occurrenceCount !== undefined ? (
                      <span
                        data-testid="code-context-record-occurrences"
                        className="tabular-nums"
                      >
                        {translator.translatePlural(
                          {
                            one: "{{count}} occurrence",
                            other: "{{count}} occurrences",
                          },
                          item.occurrenceCount,
                        )}
                      </span>
                    ) : (
                      <></>
                    )}
                    {item.occurrenceCount !== undefined && item.date ? (
                      <span aria-hidden="true" className="text-gray-400">
                        <InlineSeparator markOnly />
                      </span>
                    ) : (
                      <></>
                    )}
                    {item.date ? (
                      <RelativeTime
                        date={item.date}
                        className="whitespace-nowrap tabular-nums"
                      />
                    ) : (
                      <></>
                    )}
                  </span>
                ) : (
                  <></>
                )}
              </span>
            ) : (
              <></>
            )}
          </span>
        </button>
      </li>
    );
  };

  const renderListBody: () => ReactElement = (): ReactElement => {
    if (error && items.length === 0) {
      return (
        <div className="px-4 py-6" data-testid="code-context-record-error">
          <ErrorMessage
            message={error}
            onRefreshClick={() => {
              setReloadToken((token: number): number => {
                return token + 1;
              });
            }}
          />
        </div>
      );
    }

    if (isLoading && items.length === 0) {
      return (
        <div role="status" aria-live="polite">
          <span className="sr-only">{translator.translateText("Loading")}</span>
          <ul
            aria-hidden="true"
            data-testid="code-context-record-skeleton"
            className="divide-y divide-gray-100 motion-safe:animate-pulse"
          >
            {[0, 1, 2, 3].map((row: number): ReactElement => {
              return (
                <li key={row} className="flex items-start gap-3 px-3.5 py-3">
                  <div className="mt-0.5 h-4 w-4 flex-shrink-0 rounded bg-gray-100" />
                  <div className="min-w-0 flex-1 space-y-2">
                    <div className="h-4 w-3/4 rounded bg-gray-200" />
                    <div className="flex items-center gap-2">
                      <div className="h-4 w-16 rounded-full bg-gray-100" />
                      <div className="h-4 w-24 rounded-full bg-gray-100" />
                    </div>
                  </div>
                </li>
              );
            })}
          </ul>
        </div>
      );
    }

    if (items.length === 0) {
      if (hasSearch) {
        return (
          <div
            data-testid="code-context-record-no-match"
            className="flex flex-col items-center justify-center gap-2 px-4 py-10 text-center"
          >
            <Icon icon={IconProp.Search} className="h-6 w-6 text-gray-400" />
            <p className="text-sm text-gray-600">
              {translator.translateTemplate(copy.noMatchTemplate, {
                search: searchText.trim(),
              })}
            </p>
            <Button
              title="Clear search"
              buttonStyle={ButtonStyleType.LINK}
              buttonSize={ButtonSize.Small}
              dataTestId="code-context-record-clear-search"
              onClick={() => {
                setSearchText("");
                setDebouncedSearch("");
                searchInputRef.current?.focus();
              }}
            />
          </div>
        );
      }

      if (isException && exceptionFilter === "unresolved") {
        return (
          <div
            data-testid="code-context-record-empty"
            className="flex flex-col items-center justify-center gap-2 px-4 py-10 text-center"
          >
            <Icon icon={kindIcon} className="h-6 w-6 text-gray-400" />
            <p className="text-sm text-gray-600">
              {translator.translateText(
                copy.emptyUnresolvedTitle || copy.emptyTitle,
              )}
            </p>
            <Button
              title="Show all exceptions"
              buttonStyle={ButtonStyleType.OUTLINE}
              buttonSize={ButtonSize.Small}
              dataTestId="code-context-record-show-all-exceptions"
              onClick={() => {
                setExceptionFilter("all");
              }}
            />
          </div>
        );
      }

      return (
        <div
          data-testid="code-context-record-empty"
          className="flex flex-col items-center justify-center gap-2 px-4 py-10 text-center"
        >
          <Icon icon={kindIcon} className="h-6 w-6 text-gray-400" />
          <p className="text-sm text-gray-600">
            {translator.translateText(copy.emptyTitle)}
          </p>
        </div>
      );
    }

    return (
      <ul
        id={listId}
        role="listbox"
        aria-label={kindLabel}
        aria-multiselectable="true"
        className="divide-y divide-gray-100"
      >
        {items.map(renderRow)}
      </ul>
    );
  };

  return (
    <div
      data-testid="code-context-record-picker"
      {...{ [PHONE_SHEET_FILLED_ATTRIBUTE]: "true" }}
      className="space-y-3"
    >
      <div className="flex flex-col gap-2 sm:flex-row sm:items-center">
        <div className="relative min-w-0 flex-1">
          <div className="pointer-events-none absolute inset-y-0 start-0 flex items-center ps-3">
            {isLoading && items.length > 0 ? (
              <Icon
                icon={IconProp.Spinner}
                className="h-4 w-4 animate-spin text-gray-400"
              />
            ) : (
              <Icon icon={IconProp.Search} className="h-4 w-4 text-gray-400" />
            )}
          </div>
          <input
            ref={searchInputRef}
            data-unsaved-changes-ignore
            type="text"
            role="combobox"
            aria-autocomplete="list"
            aria-expanded={items.length > 0}
            aria-controls={items.length > 0 ? listId : undefined}
            aria-activedescendant={
              activeIndex >= 0 && activeIndex < items.length
                ? `${listId}-option-${activeIndex}`
                : undefined
            }
            aria-label={kindLabel}
            data-testid="code-context-record"
            placeholder={searchPlaceholder}
            value={searchText}
            onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
              setSearchText(event.target.value);
            }}
            onKeyDown={handleSearchKeyDown}
            className="block w-full rounded-lg border border-gray-300 bg-white py-2 pe-9 ps-9 text-sm text-gray-900 placeholder-gray-400 shadow-sm transition-colors focus:border-indigo-500 focus:outline-none focus:ring-2 focus:ring-indigo-500/20"
          />
          {hasSearch ? (
            <button
              type="button"
              aria-label={translator.translateText("Clear search")}
              data-testid="code-context-record-search-clear"
              onClick={() => {
                setSearchText("");
                setDebouncedSearch("");
                searchInputRef.current?.focus();
              }}
              className="absolute inset-y-0 end-2 my-auto flex h-6 w-6 items-center justify-center rounded text-gray-400 transition-colors hover:bg-gray-100 hover:text-gray-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
            >
              <Icon icon={IconProp.Close} className="h-3.5 w-3.5" />
            </button>
          ) : (
            <></>
          )}
        </div>

        {isException ? (
          <div
            role="group"
            aria-label={translator.translateText("Exception status")}
            data-testid="code-context-exception-filter"
            className="inline-flex self-start rounded-lg border border-gray-200 bg-gray-100 p-0.5 sm:self-auto"
          >
            {(
              [
                ["unresolved", translationKey("Unresolved")],
                ["all", translationKey("All")],
              ] as Array<[ExceptionStatusFilter, string]>
            ).map(
              ([value, labelKey]: [
                ExceptionStatusFilter,
                string,
              ]): ReactElement => {
                const isPicked: boolean = exceptionFilter === value;

                return (
                  <button
                    key={value}
                    type="button"
                    aria-pressed={isPicked}
                    data-testid={`code-context-exception-filter-${value}`}
                    onClick={() => {
                      setExceptionFilter(value);
                    }}
                    className={`rounded-md px-3 py-1.5 text-xs font-medium transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                      isPicked
                        ? "bg-white text-gray-900 shadow-sm"
                        : "text-gray-600 hover:text-gray-900"
                    }`}
                  >
                    {translator.translateText(labelKey)}
                  </button>
                );
              },
            )}
          </div>
        ) : (
          <></>
        )}
      </div>

      <div
        data-testid="code-context-record-list"
        className="max-h-[54vh] overflow-y-auto overscroll-contain rounded-lg border border-gray-200 bg-white sm:max-h-96"
      >
        {renderListBody()}
      </div>

      {props.selectedItems.length > 0 || hasMore ? (
        <div
          data-testid="code-context-record-footer"
          className="flex flex-wrap items-center justify-between gap-2 text-xs text-gray-500"
        >
          <div className="flex items-center gap-2">
            {props.selectedItems.length > 0 ? (
              <>
                <span
                  data-testid="code-context-record-selected-count"
                  className="font-medium text-gray-700"
                >
                  {translator.translateTemplate("{{count}} selected", {
                    count: translator.formatNumber(props.selectedItems.length),
                  })}
                </span>
                <Button
                  title="Clear"
                  buttonStyle={ButtonStyleType.SECONDARY_LINK}
                  buttonSize={ButtonSize.Small}
                  dataTestId="code-context-record-clear-selection"
                  onClick={() => {
                    props.onSelectedItemsChange([]);
                  }}
                />
              </>
            ) : (
              <></>
            )}
          </div>

          {hasMore && !isLoading ? (
            <span data-testid="code-context-record-more-hint">
              {translator.translateTemplate(
                "Showing the latest {{count}}. Type to narrow the list.",
                {
                  count: translator.formatNumber(items.length),
                },
              )}
            </span>
          ) : (
            <></>
          )}
        </div>
      ) : (
        <></>
      )}
    </div>
  );
};

export default CodeContextRecordPicker;
