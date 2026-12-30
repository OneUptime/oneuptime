import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
/*
 * The option and operator types live in a React-free module so plain
 * TypeScript consumers — FacetSelectionState, and the jest tests under
 * App/Tests that import it — don't drag React into App's own compile, where
 * React is not a dependency. They are re-exported below so existing
 * `from "./FilterChipDropdown"` imports keep working.
 */
import {
  FilterChipDropdownOption,
  FilterOperator,
  FILTER_OPERATOR_LABELS,
  getFilterChipOptionLabel,
} from "./FilterChipDropdownTypes";
import {
  FILTER_CHIP_PLACE_CLASSES,
  FILTER_CHIP_TEXT_CLASSES,
} from "./FilterChipStyles";
import { showFullValueWhenCutShort } from "Common/UI/Components/Table/FullValueTitle";
import { COULD_NOT_LOAD_THIS_LIST } from "Common/UI/Components/Table/EmptyTableMessage";
import PeopleAvatar from "Common/UI/Components/PeoplePicker/PeopleAvatar";
import { PeoplePickerKind } from "Common/UI/Components/PeoplePicker/PeoplePickerTypes";
import FilterChipButton from "./FilterChipButton";
import FilterChipOperatorPicker from "./FilterChipOperatorPicker";
import FilterChipPopover from "./FilterChipPopover";
import {
  translatableTerm,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  holdsSearchWords,
  searchForEveryWord,
} from "Common/UI/Utils/SearchWords";
import React, {
  FunctionComponent,
  ReactElement,
  RefObject,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import OptionName from "Common/UI/Components/Dropdown/OptionName";
import {
  SharedNameDetail,
  SharedNamePill,
} from "Common/UI/Components/Dropdown/SharedNameOptionLines";
import {
  SharedNameMark,
  getSharedNameMarks,
  getSharedNameOptionKey,
} from "Common/UI/Utils/SharedNameOptions";

export {
  FILTER_OPERATOR_LABELS,
  isValueOperator,
} from "./FilterChipDropdownTypes";
export type {
  FilterChipDropdownOption,
  FilterOperator,
} from "./FilterChipDropdownTypes";

export interface ComponentProps {
  label: string;
  /**
   * Static option list. Used directly when provided. Client-side searched
   * by the chip's built-in search input.
   *
   * For large/unbounded option sets (e.g. a Monitor picker that could
   * grow to thousands of entries) pass `loadOptions` instead.
   */
  options?: Array<FilterChipDropdownOption> | undefined;
  /**
   * Async loader invoked with the current search term whenever the user
   * opens the dropdown or types (debounced ~250ms). Server is responsible
   * for the actual matching + pagination; the chip just renders the
   * returned list. When supplied, `options` is ignored.
   */
  loadOptions?:
    | ((searchTerm: string) => Promise<Array<FilterChipDropdownOption>>)
    | undefined;
  /**
   * Resolve selected values into label-bearing options, for cases where a
   * selection isn't in the current `loadOptions` page (the user picked it
   * earlier or it's a saved view that pre-populates the chip). Called
   * lazily when needed. Optional but strongly recommended alongside
   * `loadOptions`.
   */
  resolveOptions?:
    | ((values: Array<string>) => Promise<Array<FilterChipDropdownOption>>)
    | undefined;
  /*
   * Options the chip knows without asking - the Owner chip's Me and My
   * teams: a pick of one, from a link or a saved view too, is named and
   * drawn at once, never by its key while the others are read, and is
   * never handed to `resolveOptions`.
   */
  knownOptions?: Array<FilterChipDropdownOption> | undefined;
  /**
   * Selected value. For single-select pass a string (or null). For
   * multi-select pass an array of strings.
   */
  value: string | Array<string> | null;
  onChange: (value: string | Array<string> | null) => void;
  isMultiSelect?: boolean | undefined;
  /**
   * Hint shown in the search input inside the popover. In English, looked
   * up here - or, said so, in the reader's words already (#7682).
   */
  searchPlaceholder?: string | undefined;
  isSearchPlaceholderTranslated?: boolean | undefined;
  /**
   * Width of the popover. Defaults to 16rem.
   */
  popoverWidthClassName?: string | undefined;
  /**
   * Optional icon shown to the left of the label when the chip has no
   * active selection (e.g. a filter or category icon).
   */
  emptyIcon?: IconProp | undefined;
  /**
   * Current operator (controlled). Defaults to "is".
   */
  operator?: FilterOperator | undefined;
  /**
   * Notified when the user picks a different operator. Required to make
   * the operator switcher usable.
   */
  onOperatorChange?: ((operator: FilterOperator) => void) | undefined;
  /** Clear values and operator together when the parent stores them together. */
  onClear?: (() => void) | undefined;
  /**
   * Which operators to expose in the dropdown. Defaults to ["is", "is_not"].
   * Add "is_empty" / "is_not_empty" for nullable / optional fields.
   */
  supportedOperators?: Array<FilterOperator> | undefined;
}

const AVATAR_PALETTE: Array<string> = [
  "bg-indigo-500",
  "bg-blue-500",
  "bg-violet-500",
  "bg-emerald-500",
  "bg-amber-500",
  "bg-rose-500",
  "bg-teal-500",
  "bg-cyan-500",
  "bg-fuchsia-500",
];

const getAvatarColorClass: (key: string) => string = (key: string): string => {
  let hash: number = 0;
  for (let i: number = 0; i < key.length; i++) {
    hash = (hash * 31 + key.charCodeAt(i)) >>> 0;
  }
  return AVATAR_PALETTE[hash % AVATAR_PALETTE.length]!;
};

type AvatarSize = "xs" | "sm";

const Avatar: FunctionComponent<{
  option: FilterChipDropdownOption;
  size?: AvatarSize;
}> = ({
  option,
  size = "sm",
}: {
  option: FilterChipDropdownOption;
  size?: AvatarSize;
}): ReactElement => {
  const sizeClass: string =
    size === "xs" ? "h-4 w-4 text-[9px]" : "h-6 w-6 text-[11px]";

  /*
   * Teams rather than one team (the Owner chip's My teams): a dark tile as
   * a team's, with a people icon where a team has its initials.
   */
  if (option.person?.isTeams) {
    return (
      <span
        className={`inline-flex shrink-0 items-center justify-center rounded-full bg-gradient-to-br from-slate-700 to-slate-900 text-white ${
          size === "xs" ? "h-4 w-4" : "h-6 w-6 shadow-sm ring-2 ring-white"
        }`}
        aria-hidden="true"
        data-testid="filter-chip-teams-avatar"
      >
        <Icon
          icon={IconProp.UserGroup}
          className={size === "xs" ? "h-2.5 w-2.5" : "h-3.5 w-3.5"}
        />
      </span>
    );
  }

  /*
   * A person or a team (the Owner chip): drawn as every owners list draws
   * them (PeopleAvatar) - the same colour for the same person as in the
   * Owners column under the chip, their profile picture where they have
   * one, and a team as a dark tile with a people badge, never a coloured
   * circle that reads as somebody. Me is drawn as the person signed in,
   * from their name rather than the word Me.
   */
  if (option.person) {
    return (
      <PeopleAvatar
        item={{
          kind:
            option.person.kind === "team"
              ? PeoplePickerKind.Team
              : PeoplePickerKind.User,
          name: option.person.name || option.label,
          userId: option.person.userId,
          hasProfilePicture: option.person.hasProfilePicture,
        }}
        size={size === "xs" ? "mini" : "chip"}
      />
    );
  }

  /*
   * Color-only swatch: a small solid dot. Used for labels / monitor status
   * / severity where the entity carries its own brand color.
   */
  if (option.color && !option.initials) {
    const dotSize: string = size === "xs" ? "h-2.5 w-2.5" : "h-3 w-3";
    return (
      <span
        className={`inline-flex shrink-0 items-center justify-center ${sizeClass}`}
        aria-hidden="true"
      >
        <span
          className={`${dotSize} rounded-full ring-1 ring-black/5`}
          style={{ backgroundColor: option.color }}
        />
      </span>
    );
  }

  if (option.initials) {
    const bgStyle: React.CSSProperties | undefined = option.color
      ? { backgroundColor: option.color }
      : undefined;
    const bgClass: string = option.color
      ? ""
      : getAvatarColorClass(option.value);
    return (
      <span
        className={`inline-flex shrink-0 items-center justify-center rounded-full font-semibold text-white ${sizeClass} ${bgClass}`}
        style={bgStyle}
        aria-hidden="true"
      >
        {option.initials.slice(0, 2).toUpperCase()}
      </span>
    );
  }

  if (option.icon) {
    return (
      <Icon
        icon={option.icon}
        className={`shrink-0 text-gray-400 ${size === "xs" ? "h-3.5 w-3.5" : "h-4 w-4"}`}
      />
    );
  }

  return <></>;
};

const FilterChipDropdown: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [isOpen, setIsOpen] = useState<boolean>(false);
  const chipRef: RefObject<HTMLButtonElement> = useRef<HTMLButtonElement>(null);
  const [searchText, setSearchText] = useState<string>("");
  const searchInputRef: React.MutableRefObject<HTMLInputElement | null> =
    useRef<HTMLInputElement | null>(null);

  const isMulti: boolean = Boolean(props.isMultiSelect);
  const isAsync: boolean = Boolean(props.loadOptions);
  const operator: FilterOperator = props.operator || "is";
  const supportedOperators: Array<FilterOperator> =
    props.supportedOperators || ["is", "is_not"];
  const isEmptyOperator: boolean =
    operator === "is_empty" || operator === "is_not_empty";

  /**
   * For async (loadOptions) mode, this holds the server's last response.
   * For static (options) mode, it mirrors props.options.
   */
  const [loadedOptions, setLoadedOptions] = useState<
    Array<FilterChipDropdownOption>
  >(props.options || []);
  const [isLoading, setIsLoading] = useState<boolean>(false);

  /*
   * The last read of the options failed (async mode). The popover says so,
   * with Try again, rather than "Nothing to show - No options available",
   * which read as though the project had no people, no teams or no labels.
   */
  const [hasLoadFailed, setHasLoadFailed] = useState<boolean>(false);
  // Bumped by Try again, to read the options once more.
  const [loadAttempt, setLoadAttempt] = useState<number>(0);

  /**
   * Cache of values → resolved option, populated lazily for selections
   * that aren't in `loadedOptions` (e.g. saved-view restoration before
   * the dropdown has ever opened).
   */
  const [resolvedSelections, setResolvedSelections] = useState<{
    [value: string]: FilterChipDropdownOption;
  }>({});

  /*
   * What the typed words are looked for in: an option as it is written and
   * as the list shows it, and the line under it (an email).
   */
  const getOptionTexts: (
    option: FilterChipDropdownOption,
  ) => Array<string | undefined> = (
    option: FilterChipDropdownOption,
  ): Array<string | undefined> => {
    return [
      option.label,
      getFilterChipOptionLabel(option, translator),
      option.sublabel,
    ];
  };

  // Mirror static options into loadedOptions when not in async mode.
  useEffect(() => {
    if (!isAsync) {
      setLoadedOptions(props.options || []);
    }
  }, [props.options, isAsync]);

  /*
   * Async: load on open + whenever the search term changes (debounced).
   *
   * Loading from the moment the popover opens or the search changes, not
   * from when the debounced read starts: in between, an Owner chip just
   * opened said "Nothing to show - No options available", as though the
   * project had no people and no teams. A layout effect, so the popover's
   * first frame already says it is loading: a passive effect runs after
   * the browser may have drawn the popover with nothing in it, and its
   * update waits for a later task.
   */
  useLayoutEffect(() => {
    if (!isAsync || !props.loadOptions) {
      return;
    }
    if (!isOpen) {
      return;
    }

    let cancelled: boolean = false;

    setIsLoading(true);

    const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
      searchForEveryWord({
        searchText: searchText,
        search: (text: string): Promise<Array<FilterChipDropdownOption>> => {
          return props.loadOptions!(text);
        },
        getTexts: getOptionTexts,
        getKey: (option: FilterChipDropdownOption): string => {
          return option.value;
        },
      })
        .then((opts: Array<FilterChipDropdownOption>) => {
          if (!cancelled) {
            setLoadedOptions(opts);
            setHasLoadFailed(false);
          }
        })
        .catch(() => {
          if (!cancelled) {
            setLoadedOptions([]);
            setHasLoadFailed(true);
          }
        })
        .finally(() => {
          if (!cancelled) {
            setIsLoading(false);
          }
        });
    }, 200);

    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [isAsync, isOpen, searchText, props.loadOptions, loadAttempt]);

  const selectedValues: Array<string> = useMemo((): Array<string> => {
    if (props.value === null) {
      return [];
    }
    if (Array.isArray(props.value)) {
      return props.value;
    }
    return [props.value];
  }, [props.value]);

  const hasValue: boolean = selectedValues.length > 0;
  /*
   * The chip should look "active" whenever it contributes to the query —
   * that includes empty / not_empty operators which carry no values but
   * still narrow the result set.
   */
  const isChipActive: boolean = hasValue || isEmptyOperator;

  /*
   * Resolve labels for selected values that aren't in loadedOptions or
   * already-resolved cache. Only relevant in async mode.
   */
  useEffect(() => {
    if (!isAsync || !props.resolveOptions || selectedValues.length === 0) {
      return;
    }

    const unresolved: Array<string> = selectedValues.filter((v: string) => {
      const inLoaded: boolean = loadedOptions.some(
        (o: FilterChipDropdownOption) => {
          return o.value === v;
        },
      );
      const isKnown: boolean = (props.knownOptions || []).some(
        (o: FilterChipDropdownOption) => {
          return o.value === v;
        },
      );
      return !inLoaded && !isKnown && !resolvedSelections[v];
    });

    if (unresolved.length === 0) {
      return;
    }

    let cancelled: boolean = false;
    props
      .resolveOptions(unresolved)
      .then((opts: Array<FilterChipDropdownOption>) => {
        if (cancelled) {
          return;
        }
        setResolvedSelections(
          (prev: { [v: string]: FilterChipDropdownOption }) => {
            const next: { [v: string]: FilterChipDropdownOption } = { ...prev };
            for (const o of opts) {
              next[o.value] = o;
            }
            return next;
          },
        );
      })
      .catch(() => {
        // leave unresolved; chip falls back to raw value as the label
      });

    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line @typescript-eslint/no-unused-vars
  }, [
    isAsync,
    props.resolveOptions,
    props.knownOptions,
    selectedValues,
    loadedOptions,
  ]);

  const selectedOptions: Array<FilterChipDropdownOption> =
    useMemo((): Array<FilterChipDropdownOption> => {
      return selectedValues.map((v: string) => {
        const fromLoaded: FilterChipDropdownOption | undefined =
          loadedOptions.find((o: FilterChipDropdownOption) => {
            return o.value === v;
          });
        if (fromLoaded) {
          return fromLoaded;
        }
        const known: FilterChipDropdownOption | undefined = (
          props.knownOptions || []
        ).find((o: FilterChipDropdownOption) => {
          return o.value === v;
        });
        if (known) {
          return known;
        }
        if (resolvedSelections[v]) {
          return resolvedSelections[v]!;
        }
        // Fallback so the chip still renders something usable.
        return { value: v, label: v };
      });
    }, [selectedValues, loadedOptions, props.knownOptions, resolvedSelections]);

  const displayValue: string = useMemo((): string => {
    if (selectedOptions.length === 0) {
      return "";
    }
    if (selectedOptions.length === 1) {
      return getFilterChipOptionLabel(selectedOptions[0]!, translator);
    }
    const visible: Array<string> = selectedOptions
      .slice(0, 2)
      .map((o: FilterChipDropdownOption) => {
        return getFilterChipOptionLabel(o, translator);
      });
    const extra: number = selectedOptions.length - visible.length;
    return `${visible.join(", ")}${extra > 0 ? ` +${extra}` : ""}`;
  }, [selectedOptions, translator.language]);

  // In async mode, the server already filtered — don't re-filter client-side.
  const filteredOptions: Array<FilterChipDropdownOption> =
    useMemo((): Array<FilterChipDropdownOption> => {
      if (isAsync) {
        return loadedOptions;
      }
      return loadedOptions.filter((o: FilterChipDropdownOption): boolean => {
        return holdsSearchWords(getOptionTexts(o), searchText);
      });
    }, [isAsync, searchText, loadedOptions, translator.language]);

  /*
   * Teams or labels of the list that share a name (#10064), each with the
   * pill its list draws and what sets it apart (SharedNameOptions).
   */
  const sharedNameMarks: Map<string, SharedNameMark> = useMemo(() => {
    return getSharedNameMarks(loadedOptions, translator);
  }, [loadedOptions, translator.language]);

  const groupedOptions: Array<{
    group: string | undefined;
    items: Array<FilterChipDropdownOption>;
  }> = useMemo((): Array<{
    group: string | undefined;
    items: Array<FilterChipDropdownOption>;
  }> => {
    const groups: Map<
      string | undefined,
      Array<FilterChipDropdownOption>
    > = new Map();
    for (const opt of filteredOptions) {
      const key: string | undefined = opt.group;
      if (!groups.has(key)) {
        groups.set(key, []);
      }
      groups.get(key)!.push(opt);
    }
    return Array.from(groups.entries()).map(
      ([group, items]: [
        string | undefined,
        Array<FilterChipDropdownOption>,
      ]) => {
        return { group, items };
      },
    );
  }, [filteredOptions]);

  const hasAnyGroup: boolean = groupedOptions.some(
    (g: {
      group: string | undefined;
      items: Array<FilterChipDropdownOption>;
    }) => {
      return Boolean(g.group);
    },
  );

  useEffect(() => {
    if (isOpen) {
      // Focus the search field on open for instant typing.
      setTimeout(() => {
        searchInputRef.current?.focus();
      }, 0);
    } else {
      setSearchText("");
    }
  }, [isOpen]);

  const togglePopover: () => void = (): void => {
    setIsOpen(!isOpen);
  };

  const selectOption: (optionValue: string) => void = (
    optionValue: string,
  ): void => {
    if (isMulti) {
      const next: Array<string> = selectedValues.includes(optionValue)
        ? selectedValues.filter((v: string) => {
            return v !== optionValue;
          })
        : [...selectedValues, optionValue];
      props.onChange(next);
      return;
    }

    if (selectedValues[0] === optionValue) {
      props.onChange(null);
    } else {
      props.onChange(optionValue);
    }

    // Pressed in the popover, which goes: the focus is the chip's again.
    chipRef.current?.focus({ preventScroll: true });
    setIsOpen(false);
  };

  /*
   * For the two buttons that go as they are pressed, "Clear" and "Try again".
   * The focus would go with them, and the popover is drawn at the end of the
   * page: the next Tab would leave it. The search has the focus again, as when
   * the popover opened. Not after a tap, which would bring a phone's keyboard
   * up over the list.
   */
  const focusSearchAfterKeyPress: (event: React.MouseEvent) => void = (
    event: React.MouseEvent,
  ): void => {
    if (event.detail === 0) {
      searchInputRef.current?.focus();
    }
  };

  const clearChipFully: () => void = (): void => {
    if (props.onClear) {
      props.onClear();
      return;
    }

    if (isMulti) {
      props.onChange([]);
    } else {
      props.onChange(null);
    }
    /*
     * Reset operator back to default so the chip fully resets — without
     * this, clearing an "is empty" chip would leave the operator dangling
     * and the chip would silently still be active.
     */
    if (props.onOperatorChange) {
      props.onOperatorChange("is");
    }
  };

  return (
    <div className={FILTER_CHIP_PLACE_CLASSES}>
      <FilterChipButton
        buttonRef={chipRef}
        isActive={isChipActive}
        isExpanded={isOpen}
        onToggle={togglePopover}
        clearLabel={translator.translateTemplate("Clear {{label}} filter", {
          label: translatableTerm(props.label),
        })}
        onClear={isChipActive ? clearChipFully : undefined}
      >
        {isChipActive ? (
          <>
            {hasValue && selectedOptions.length === 1 && selectedOptions[0] ? (
              // Single selection: show the entity's color dot / avatar.
              <Avatar option={selectedOptions[0]} size="xs" />
            ) : !hasValue && props.emptyIcon ? (
              // Empty-operator only: keep the category icon as a hint.
              <Icon
                icon={props.emptyIcon}
                className="h-3.5 w-3.5 shrink-0 text-indigo-500"
              />
            ) : null}
            <span
              className={FILTER_CHIP_TEXT_CLASSES}
              onMouseEnter={showFullValueWhenCutShort}
            >
              <span className="text-indigo-500/80">
                {translator.translateText(props.label)}
              </span>
              {/*
               * Spaces rather than margins around the dot, so the words
               * read "Monitor · ..." aloud and under the pointer too.
               */}
              <span className="text-indigo-300">
                <InlineSeparator />
              </span>
              {/*
               * What is picked, set apart from the chip's name: an account
               * id after a Persian name ("4109-2277-8841") kept its digit
               * groups in the wrong order, and a Latin name its words.
               */}
              <span className="font-semibold">
                {isEmptyOperator ? (
                  translator.translateText(FILTER_OPERATOR_LABELS[operator])
                ) : operator === "is_not" ? (
                  translator.translateTemplate(
                    "not {{value}}",
                    {
                      value: displayValue,
                    },
                    { setsValuesApart: true },
                  )
                ) : (
                  <bdi data-testid="filter-chip-value">{displayValue}</bdi>
                )}
              </span>
            </span>
          </>
        ) : (
          <>
            {props.emptyIcon && (
              <Icon
                icon={props.emptyIcon}
                className="h-3.5 w-3.5 shrink-0 text-gray-400"
              />
            )}
            <span
              className={FILTER_CHIP_TEXT_CLASSES}
              onMouseEnter={showFullValueWhenCutShort}
            >
              {translator.translateText(props.label)}
            </span>
            <Icon
              icon={IconProp.ChevronDown}
              className="h-3 w-3 shrink-0 text-gray-400 transition-transform group-aria-expanded:rotate-180"
            />
          </>
        )}
      </FilterChipButton>

      {isOpen && (
        <FilterChipPopover
          chipRef={chipRef}
          label={props.label}
          widthClassName={props.popoverWidthClassName || "w-72"}
          onClose={(): void => {
            setIsOpen(false);
          }}
        >
          {supportedOperators.length > 1 && (
            <FilterChipOperatorPicker
              label={props.label}
              operator={operator}
              operators={supportedOperators}
              onChange={(next: FilterOperator): void => {
                props.onOperatorChange?.(next);
              }}
            />
          )}
          {!isEmptyOperator && (
            <div className="border-b border-gray-100 p-2">
              <div className="group relative">
                <span
                  aria-hidden="true"
                  className="pointer-events-none absolute inset-y-0 start-0 flex items-center ps-2.5 text-gray-400 transition-colors duration-150 group-focus-within:text-indigo-500"
                >
                  <Icon icon={IconProp.Search} className="h-3.5 w-3.5" />
                </span>
                <input
                  data-unsaved-changes-ignore
                  ref={searchInputRef}
                  type="text"
                  value={searchText}
                  onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
                    setSearchText(e.target.value);
                  }}
                  placeholder={
                    (props.isSearchPlaceholderTranslated
                      ? props.searchPlaceholder
                      : translator.translateText(props.searchPlaceholder)) ||
                    translator.translateTemplate("Search {{label}}...", {
                      label: translatableTerm(props.label, {
                        inSentence: true,
                      }),
                    })
                  }
                  className="w-full rounded-md border border-gray-200 bg-gray-50 py-1.5 ps-8 pe-2.5 text-sm placeholder-gray-400 transition-colors focus:border-indigo-400 focus:bg-white focus:outline-none focus:ring-1 focus:ring-indigo-400"
                />
              </div>
            </div>
          )}
          {isEmptyOperator && (
            <div className="px-3 py-4 text-center text-xs text-gray-500">
              {translator.translateText("No additional selection needed.")}
            </div>
          )}
          <div
            className={`max-h-72 overflow-y-auto py-1 ${isEmptyOperator ? "hidden" : ""}`}
            role="listbox"
            aria-multiselectable={isMulti}
          >
            {isLoading && (
              <div className="flex items-center justify-center gap-2 px-3 py-3 text-xs text-gray-500">
                <span className="inline-block h-3 w-3 animate-spin rounded-full border-2 border-indigo-200 border-t-indigo-500" />
                {translator.translateText("Loading...")}
              </div>
            )}
            {!isLoading && hasLoadFailed && (
              <div
                className="flex flex-col items-center gap-2 px-3 py-6 text-center"
                data-testid="filter-chip-load-error"
              >
                <div className="flex h-9 w-9 items-center justify-center rounded-full bg-gray-100">
                  <Icon
                    icon={IconProp.Alert}
                    className="h-4 w-4 text-gray-400"
                  />
                </div>
                <p className="text-sm font-medium text-gray-700">
                  {translator.translateText(COULD_NOT_LOAD_THIS_LIST)}
                </p>
                <button
                  type="button"
                  data-testid="filter-chip-load-retry"
                  onClick={(event: React.MouseEvent) => {
                    focusSearchAfterKeyPress(event);
                    setLoadAttempt((attempt: number): number => {
                      return attempt + 1;
                    });
                  }}
                  className="rounded-md px-2 py-1 text-xs font-medium text-indigo-600 hover:bg-indigo-50 hover:text-indigo-800 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
                >
                  {translator.translateText("Try again")}
                </button>
              </div>
            )}
            {!isLoading && !hasLoadFailed && filteredOptions.length === 0 && (
              <div className="flex flex-col items-center gap-2 px-3 py-6 text-center">
                <div className="flex h-9 w-9 items-center justify-center rounded-full bg-gray-100">
                  <Icon
                    icon={IconProp.Search}
                    className="h-4 w-4 text-gray-400"
                  />
                </div>
                <div>
                  <p className="text-sm font-medium text-gray-700">
                    {translator.translateText(
                      searchText.trim() ? "No matches" : "Nothing to show",
                    )}
                  </p>
                  <p className="text-xs text-gray-500">
                    {translator.translateText(
                      searchText.trim()
                        ? "Try a different search term"
                        : "No options available",
                    )}
                  </p>
                </div>
              </div>
            )}
            {groupedOptions.map(
              (
                section: {
                  group: string | undefined;
                  items: Array<FilterChipDropdownOption>;
                },
                sectionIndex: number,
              ) => {
                return (
                  <div
                    key={section.group || `__ungrouped-${sectionIndex}`}
                    className={
                      sectionIndex > 0 && hasAnyGroup
                        ? "border-t border-gray-100 pt-1"
                        : ""
                    }
                  >
                    {/*
                     * A heading OneUptime writes ("People", "Teams",
                     * "Archived"), in the reader's language.
                     */}
                    {hasAnyGroup && section.group && (
                      <div
                        className="sticky top-0 bg-white px-3 pb-1 pt-2 text-xs font-semibold uppercase tracking-wider text-gray-500"
                        data-testid="filter-chip-group-heading"
                      >
                        {translator.translateText(section.group) ||
                          section.group}
                      </div>
                    )}
                    {section.items.map((option: FilterChipDropdownOption) => {
                      const optionValue: string = option.value;
                      const isSelected: boolean =
                        selectedValues.includes(optionValue);
                      const sharedNameMark: SharedNameMark | undefined =
                        option.sharedName
                          ? sharedNameMarks.get(
                              getSharedNameOptionKey(optionValue),
                            )
                          : undefined;
                      return (
                        <button
                          key={optionValue}
                          type="button"
                          role="option"
                          aria-selected={isSelected}
                          onClick={() => {
                            selectOption(optionValue);
                          }}
                          className={`flex w-full items-center justify-between gap-2 px-3 py-1.5 text-left text-sm transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500 ${
                            isSelected
                              ? "bg-indigo-50 text-indigo-900"
                              : "text-gray-700 hover:bg-gray-50"
                          }`}
                        >
                          <span className="flex min-w-0 items-center gap-2.5">
                            <Avatar option={option} />
                            <span className="min-w-0">
                              {sharedNameMark ? (
                                /*
                                 * One of records that share a name: the
                                 * pill its list draws, and under it what
                                 * sets this one apart (#10064).
                                 */
                                <>
                                  <span className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5">
                                    <OptionName
                                      text={getFilterChipOptionLabel(
                                        option,
                                        translator,
                                      )}
                                      className="font-medium"
                                    />
                                    <SharedNamePill mark={sharedNameMark} />
                                  </span>
                                  <SharedNameDetail
                                    mark={sharedNameMark}
                                    className="block truncate text-xs text-gray-500"
                                  />
                                </>
                              ) : (
                                <OptionName
                                  text={getFilterChipOptionLabel(
                                    option,
                                    translator,
                                  )}
                                  className="font-medium"
                                />
                              )}
                              {option.sublabel && (
                                <OptionName
                                  text={option.sublabel}
                                  className="text-xs text-gray-500"
                                />
                              )}
                            </span>
                          </span>
                          {isSelected && (
                            <Icon
                              icon={IconProp.Check}
                              className="h-4 w-4 shrink-0 text-indigo-600"
                            />
                          )}
                        </button>
                      );
                    })}
                  </div>
                );
              },
            )}
          </div>
          {isMulti && hasValue && (
            <div className="flex items-center justify-between border-t border-gray-100 bg-gray-50 px-3 py-2">
              <span className="text-xs text-gray-500">
                {translator.translateTemplate("{{count}} selected", {
                  count: translator.formatNumber(selectedValues.length),
                })}
              </span>
              <button
                type="button"
                onClick={(event: React.MouseEvent) => {
                  focusSearchAfterKeyPress(event);
                  props.onChange([]);
                }}
                className="rounded text-xs font-medium text-indigo-600 hover:text-indigo-800 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
              >
                {translator.translateText("Clear")}
              </button>
            </div>
          )}
        </FilterChipPopover>
      )}
    </div>
  );
};

export default FilterChipDropdown;
