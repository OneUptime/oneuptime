import Icon from "../Icon/Icon";
import KeyboardShortcut, {
  KeyboardShortcutSize,
  KeyboardShortcutVariant,
} from "../KeyboardShortcut/KeyboardShortcut";
import KeyboardKey, {
  KeyboardShortcutKey,
} from "../KeyboardShortcut/KeyboardKey";
import IconProp from "../../../Types/Icon/IconProp";
import { wasPressConsumedByAnAnchoredPopup } from "../../Types/LayeredDismissal";
import useTranslateValue from "../../Utils/Translation";
import useTranslator from "../../Utils/UseTranslator";
import { PluralTemplate, Translator } from "../../Utils/TranslateTemplate";
import { usePageScrollLock } from "../../Utils/PageScrollLock";
import {
  PaletteCommand,
  PaletteSearchProvider,
  PaletteSearchResult,
} from "./Types";
import {
  filterPaletteCommands,
  getPaletteSectionId,
  PaletteCommandMatch,
} from "./PaletteFilter";
import {
  readRecentCommandIds,
  RECENT_COMMANDS_LIMIT,
  writeRecentCommandId,
} from "./RecentCommands";
import useProviderSearch, {
  PROVIDER_SEARCH_MIN_QUERY_LENGTH,
  ProviderSearchSection,
} from "./UseProviderSearch";
import PaletteRow from "./PaletteRow";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";

/*
 * What a screen reader hears after every keystroke: how many rows the query
 * found, worded by the reader's language's own plural rule (#7485). Built as
 * English builds it - one form for 1, another for every other count - it read
 * "5 результаты" in Russian, which counts 1, 21 and 31 in one form and every
 * other count in another, and Arabic in six.
 */
export const COMMAND_PALETTE_RESULT_COUNT: PluralTemplate = {
  one: "{{count}} result",
  other: "{{count}} results",
};

export interface ComponentProps {
  commands: Array<PaletteCommand>;
  searchProviders?: Array<PaletteSearchProvider> | undefined;
  isOpen: boolean;
  onClose: () => void;
  /** When set, selected command ids are persisted here and surface as "Recent". */
  recentStorageKey?: string | undefined;
  /** Initial text to prefill the search input with when the palette opens. */
  initialQuery?: string | undefined;
  /** Concise hint shown under the browse list while the query is empty. */
  browseHint?: string | undefined;
  /*
   * A search that found nothing (issue #6830): called with the words once
   * the list has stayed empty, with nothing still searching, for
   * SEARCH_FOUND_NOTHING_SETTLE_MS - or when the palette closes on it, or
   * when what getFallbackCommands offered in its place is taken. Once per
   * search: the words typed on the way to it are not searches.
   */
  onSearchFoundNothing?: ((query: string) => void) | undefined;
  /*
   * What to offer when a search finds nothing: called with the words once
   * nothing matches them, and its commands are listed in place of "No
   * results found." - the Dashboard's "Ask AI: ..." for a question (#6816).
   * The offer stays while the records and docs are still searched, so the
   * one the person sees is the one Enter runs (#13528), and gives way to the
   * rows those searches find. The search still counts as one that found
   * nothing (onSearchFoundNothing), and these are never remembered as
   * recent: they are made of the words typed.
   */
  getFallbackCommands?: ((query: string) => Array<PaletteCommand>) | undefined;
}

/** One selectable row in the flattened keyboard order. */
interface FlatEntry {
  /** Unique across the whole open palette (recents/provider results are prefixed). */
  id: string;
  title: string;
  description?: string | undefined;
  icon?: IconProp | undefined;
  iconColor?: string | undefined;
  breadcrumb?: Array<string> | undefined;
  shortcut?: Array<KeyboardShortcutKey> | undefined;
  /** The id recorded into recents — static commands and opt-in provider results carry one. */
  recentCommandId: string | null;
  /** Offered in place of a match (getFallbackCommands), not found by the search. */
  isFallback?: boolean | undefined;
  onSelect: () => void;
  onOpenInNewTab?: (() => void) | undefined;
  flatIndex: number;
}

interface PaletteSectionView {
  /** Slug used in `command-palette-section-<id>` test ids. */
  id: string;
  title: string;
  /** True while this (provider) section's search is still in flight. */
  isPending: boolean;
  entries: Array<FlatEntry>;
}

const EMPTY_PROVIDERS: Array<PaletteSearchProvider> = [];

/*
 * The most commands a search lists, best first. A letter or two can match
 * hundreds of pages; the best fifty are plenty to choose from, and typing on
 * narrows them.
 */
export const PALETTE_SEARCH_RESULT_LIMIT: number = 50;

/*
 * The palette's footer of keyboard hints: a row that wraps between hints,
 * and hints that never break inside (their key and their words stay one
 * piece). Every language words them its own way, some at twice the
 * English length.
 */
export const COMMAND_PALETTE_FOOTER_CLASS_NAME: string =
  "flex flex-wrap items-center gap-x-4 gap-y-1 border-t border-gray-100 px-4 py-2";

export const COMMAND_PALETTE_HINT_CLASS_NAME: string =
  "flex items-center gap-1.5 whitespace-nowrap text-xs text-gray-500";

type HasPendingSectionFunction = (
  sections: Array<PaletteSectionView>,
) => boolean;

const hasPendingSection: HasPendingSectionFunction = (
  sections: Array<PaletteSectionView>,
): boolean => {
  return sections.some((section: PaletteSectionView) => {
    return section.isPending;
  });
};

type CommandToEntryFunction = (
  command: PaletteCommand,
  idPrefix: string,
) => Omit<FlatEntry, "flatIndex">;

const commandToEntry: CommandToEntryFunction = (
  command: PaletteCommand,
  idPrefix: string,
): Omit<FlatEntry, "flatIndex"> => {
  return {
    id: `${idPrefix}${command.id}`,
    title: command.title,
    description: command.description,
    icon: command.icon,
    iconColor: command.iconColor,
    breadcrumb: command.breadcrumb,
    shortcut: command.shortcut,
    recentCommandId: command.id,
    onSelect: command.onSelect,
    onOpenInNewTab: command.onOpenInNewTab,
  };
};

/*
 * The open palette lives in its own component so that every open is a fresh
 * mount: the enter animation, the autofocus, the scroll lock, and the
 * read-once recents snapshot all run per open instead of once per page.
 */
interface PanelProps {
  commands: Array<PaletteCommand>;
  searchProviders: Array<PaletteSearchProvider>;
  onClose: () => void;
  recentStorageKey?: string | undefined;
  initialQuery?: string | undefined;
  browseHint?: string | undefined;
  onSearchFoundNothing?: ((query: string) => void) | undefined;
  getFallbackCommands?: ((query: string) => Array<PaletteCommand>) | undefined;
}

// How long an empty list stays empty before its search counts as one that found nothing.
export const SEARCH_FOUND_NOTHING_SETTLE_MS: number = 1000;

const CommandPalettePanel: FunctionComponent<PanelProps> = (
  props: PanelProps,
): ReactElement => {
  const [query, setQuery] = useState<string>(props.initialQuery || "");
  const [activeIndex, setActiveIndex] = useState<number>(0);

  useEffect(() => {
    if (props.initialQuery) {
      setQuery(props.initialQuery);
    }
  }, [props.initialQuery]);

  /*
   * The panel mounts in its closed state and is flipped open one frame later
   * so the browser has something to transition from (Modal's pattern).
   */
  const [hasEntered, setHasEntered] = useState<boolean>(false);

  const inputRef: React.RefObject<HTMLInputElement> =
    useRef<HTMLInputElement>(null);
  const panelRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  const backdropPressStartedInsideRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);
  const backdropPressEndedInsideRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);
  const rowRefs: React.MutableRefObject<Array<HTMLDivElement | null>> = useRef<
    Array<HTMLDivElement | null>
  >([]);

  /*
   * Whatever had focus when the palette opened gets it back on close —
   * captured at first render, before the autofocus effect moves focus into
   * the input (Modal's pattern).
   */
  const previouslyFocusedElementRef: React.MutableRefObject<HTMLElement | null> =
    useRef<HTMLElement | null>(
      typeof document !== "undefined" &&
        document.activeElement instanceof HTMLElement
        ? document.activeElement
        : null,
    );

  // Kept fresh so the mount-once document listener never calls a stale close.
  const onCloseRef: React.MutableRefObject<() => void> = useRef<() => void>(
    props.onClose,
  );

  useEffect(() => {
    onCloseRef.current = props.onClose;
  }, [props.onClose]);

  // Recently run command ids, read once when the palette opens.
  const [recentCommandIds] = useState<Array<string>>(() => {
    return props.recentStorageKey
      ? readRecentCommandIds(props.recentStorageKey)
      : [];
  });

  /*
   * Callers hand us plain English literals. Run every user-facing string
   * through the same flat-key lookup the navbar uses so localised deployments
   * render localised chrome.
   */
  const { translateString } = useTranslateValue();
  const tx: (value: string) => string = (value: string): string => {
    return translateString(value) ?? value;
  };
  const translator: Translator = useTranslator();

  useEffect(() => {
    const open: () => void = (): void => {
      setHasEntered(true);
    };

    const frame: number = requestAnimationFrame(open);

    /*
     * A hidden or throttled tab never runs an animation frame; the timer is
     * the safety net that skips the transition rather than the palette.
     */
    const fallbackTimer: ReturnType<typeof setTimeout> = setTimeout(open, 80);

    return () => {
      cancelAnimationFrame(frame);
      clearTimeout(fallbackTimer);
    };
  }, []);

  // The page behind the palette must not scroll while it is open.
  usePageScrollLock(true);

  useEffect(() => {
    inputRef.current?.focus();
  }, []);

  /*
   * Escape must dismiss the palette even after focus has escaped the dialog
   * subtree (a click on the backdrop scrollbar, a programmatic blur): the
   * React onKeyDown on the dialog root only hears keys fired inside it, so a
   * document-level listener backs it up while the panel is mounted (Modal's
   * pattern). No double-fire: the React handler preventDefaults AND stops
   * propagation, so an Escape it consumed either never reaches document or
   * arrives flagged defaultPrevented — which is also the flag any other
   * dialog above us would set.
   */
  useEffect(() => {
    const handleDocumentKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      if (event.defaultPrevented || event.key !== "Escape") {
        return;
      }

      // Flag the key consumed for listeners after us (window-level ones too).
      event.preventDefault();
      onCloseRef.current();
    };

    document.addEventListener("keydown", handleDocumentKeyDown);

    return () => {
      document.removeEventListener("keydown", handleDocumentKeyDown);
    };
  }, []);

  // Return focus to where it was before the palette opened (Modal's pattern).
  useEffect(() => {
    return () => {
      if (previouslyFocusedElementRef.current?.isConnected) {
        previouslyFocusedElementRef.current.focus();
      }
    };
  }, []);

  const providerSections: Array<ProviderSearchSection> = useProviderSearch(
    props.searchProviders,
    query,
  );

  /*
   * Browsing while the box is empty, searching once anything is typed: a
   * query of only punctuation ("?") is a search that finds nothing.
   */
  const trimmedQuery: string = query.trim();

  const matchedSections: Array<PaletteSectionView> = useMemo(() => {
    const built: Array<PaletteSectionView> = [];

    type PushSectionFunction = (
      id: string,
      title: string,
      isPending: boolean,
      entries: Array<Omit<FlatEntry, "flatIndex">>,
    ) => void;

    const pushSection: PushSectionFunction = (
      id: string,
      title: string,
      isPending: boolean,
      entries: Array<Omit<FlatEntry, "flatIndex">>,
    ): void => {
      built.push({
        id,
        title,
        isPending,
        // flatIndex is stamped in a single pass after all sections exist.
        entries: entries as Array<FlatEntry>,
      });
    };

    type GroupByCategoryFunction = (
      commands: Array<PaletteCommand>,
    ) => Array<{ category: string; commands: Array<PaletteCommand> }>;

    // Group commands by category, preserving first-seen order.
    const groupByCategory: GroupByCategoryFunction = (
      commands: Array<PaletteCommand>,
    ): Array<{ category: string; commands: Array<PaletteCommand> }> => {
      const order: Array<string> = [];
      const byCategory: Map<string, Array<PaletteCommand>> = new Map();
      commands.forEach((command: PaletteCommand) => {
        const category: string = command.category || "Other";
        if (!byCategory.has(category)) {
          byCategory.set(category, []);
          order.push(category);
        }
        byCategory.get(category)!.push(command);
      });
      return order.map((category: string) => {
        return { category, commands: byCategory.get(category)! };
      });
    };

    if (!trimmedQuery) {
      // Browsing: "Recent" first (when we have any), then the full catalog.
      if (recentCommandIds.length > 0) {
        const commandById: Map<string, PaletteCommand> = new Map();
        props.commands.forEach((command: PaletteCommand) => {
          commandById.set(command.id, command);
        });
        const recentCommands: Array<PaletteCommand> = [];
        recentCommandIds.forEach((commandId: string) => {
          const command: PaletteCommand | undefined =
            commandById.get(commandId);
          if (command) {
            recentCommands.push(command);
          }
        });
        if (recentCommands.length > 0) {
          pushSection(
            "recent",
            "Recent",
            false,
            recentCommands
              .slice(0, RECENT_COMMANDS_LIMIT)
              /*
               * Recents repeat commands that also sit in their category
               * section below — prefix the entry id so option test ids and
               * DOM ids stay unique.
               */
              .map((command: PaletteCommand) => {
                return commandToEntry(command, "recent-");
              }),
          );
        }
      }

      /*
       * Pages and the actions on them are offered while searching only:
       * listed here they would be hundreds of rows to scroll past.
       */
      groupByCategory(
        props.commands.filter((command: PaletteCommand): boolean => {
          return !command.isSearchOnly;
        }),
      ).forEach(
        (group: { category: string; commands: Array<PaletteCommand> }) => {
          pushSection(
            getPaletteSectionId(group.category),
            group.category,
            false,
            group.commands.map((command: PaletteCommand) => {
              return commandToEntry(command, "");
            }),
          );
        },
      );
    } else {
      /*
       * Searching: ranked command matches grouped by category — the ranked
       * order decides both row order within a section and which category
       * surfaces first — then one section per async provider.
       */
      const matches: Array<PaletteCommandMatch> = filterPaletteCommands(
        props.commands,
        query,
      ).slice(0, PALETTE_SEARCH_RESULT_LIMIT);
      groupByCategory(
        matches.map((match: PaletteCommandMatch) => {
          return match.command;
        }),
      ).forEach(
        (group: { category: string; commands: Array<PaletteCommand> }) => {
          pushSection(
            getPaletteSectionId(group.category),
            group.category,
            false,
            group.commands.map((command: PaletteCommand) => {
              return commandToEntry(command, "");
            }),
          );
        },
      );

      providerSections.forEach((providerSection: ProviderSearchSection) => {
        /*
         * Only render a provider section once it has results. Pending state is
         * communicated by a single calm inline spinner in the input bar instead
         * of per-provider pulsing placeholder headers that cause layout thrash.
         */
        if (providerSection.results.length === 0) {
          return;
        }
        pushSection(
          providerSection.provider.id,
          providerSection.provider.title,
          providerSection.isPending,
          providerSection.results.map((result: PaletteSearchResult) => {
            return {
              id: `${providerSection.provider.id}-${result.id}`,
              title: result.title,
              description: result.description,
              icon: result.icon,
              iconColor: result.iconColor,
              breadcrumb: result.breadcrumb,
              shortcut: undefined,
              recentCommandId: result.recentCommandId || null,
              onSelect: result.onSelect,
              onOpenInNewTab: result.onOpenInNewTab,
            };
          }),
        );
      });
    }

    // Stamp each entry with its index in the flattened keyboard order.
    let flatIndex: number = 0;
    built.forEach((section: PaletteSectionView) => {
      section.entries.forEach((entry: FlatEntry) => {
        entry.flatIndex = flatIndex;
        flatIndex++;
      });
    });

    return built;
  }, [trimmedQuery, query, props.commands, recentCommandIds, providerSections]);

  const isSearchingProviders: boolean = providerSections.some(
    (section: ProviderSearchSection): boolean => {
      return section.isPending;
    },
  );

  /*
   * Nothing matches the words so far: no command, and no row a search has
   * answered with. What getFallbackCommands offers is listed from then on,
   * and stays while the records and docs are still searched (#13528): it
   * was hidden for that search, so an Enter on the offer the person had
   * just seen ran nothing, and Search stayed open. Rows found take its
   * place.
   */
  const isMatchingNothing: boolean =
    trimmedQuery.length >= PROVIDER_SEARCH_MIN_QUERY_LENGTH &&
    !matchedSections.some((section: PaletteSectionView): boolean => {
      return section.entries.length > 0;
    });

  /*
   * A search that found nothing (props.onSearchFoundNothing): nothing
   * matches, and nothing is still searching. Reported once the list has
   * settled so, or when the palette closes on it, and when what
   * getFallbackCommands offers in its place is taken (runEntry): that offer
   * is not a match.
   */
  const isShowingNothing: boolean =
    isMatchingNothing &&
    !isSearchingProviders &&
    !hasPendingSection(matchedSections);

  const getFallbackCommands:
    | ((query: string) => Array<PaletteCommand>)
    | undefined = props.getFallbackCommands;

  // What is offered in place of "No results found.", while nothing matches.
  const sections: Array<PaletteSectionView> = useMemo(() => {
    if (!isMatchingNothing || !getFallbackCommands) {
      return matchedSections;
    }

    let fallbackCommands: Array<PaletteCommand> = [];

    try {
      fallbackCommands = getFallbackCommands(trimmedQuery);
    } catch {
      // An offer is never worth breaking the palette.
      fallbackCommands = [];
    }

    if (fallbackCommands.length === 0) {
      return matchedSections;
    }

    return [
      ...matchedSections,
      {
        id: "fallback",
        title: fallbackCommands[0]!.category,
        isPending: false,
        // Nothing matched, so these are the whole keyboard order.
        entries: fallbackCommands.map(
          (command: PaletteCommand, index: number): FlatEntry => {
            return {
              ...commandToEntry(command, "fallback-"),
              recentCommandId: null,
              isFallback: true,
              flatIndex: index,
            };
          },
        ),
      },
    ];
  }, [matchedSections, isMatchingNothing, trimmedQuery, getFallbackCommands]);

  // Flattened list in render order — the keyboard walks this.
  const flatEntries: Array<FlatEntry> = useMemo(() => {
    return sections.reduce(
      (accumulator: Array<FlatEntry>, section: PaletteSectionView) => {
        section.entries.forEach((entry: FlatEntry) => {
          accumulator.push(entry);
        });
        return accumulator;
      },
      [],
    );
  }, [sections]);

  // A new query snaps the selection back to the best match.
  useEffect(() => {
    setActiveIndex(0);
  }, [query]);

  const onSearchFoundNothingRef: React.MutableRefObject<
    ((query: string) => void) | undefined
  > = useRef<((query: string) => void) | undefined>(props.onSearchFoundNothing);

  useEffect(() => {
    onSearchFoundNothingRef.current = props.onSearchFoundNothing;
  }, [props.onSearchFoundNothing]);

  const reportedQueryRef: React.MutableRefObject<string | null> = useRef<
    string | null
  >(null);
  const unreportedQueryRef: React.MutableRefObject<string | null> = useRef<
    string | null
  >(null);

  const reportFoundNothing: (searchedQuery: string) => void = (
    searchedQuery: string,
  ): void => {
    unreportedQueryRef.current = null;

    if (reportedQueryRef.current === searchedQuery) {
      return;
    }

    reportedQueryRef.current = searchedQuery;

    try {
      onSearchFoundNothingRef.current?.(searchedQuery);
    } catch {
      // A report is never worth breaking the palette.
    }
  };

  useEffect(() => {
    if (!isShowingNothing || !onSearchFoundNothingRef.current) {
      unreportedQueryRef.current = null;
      return undefined;
    }

    unreportedQueryRef.current = trimmedQuery;

    const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
      reportFoundNothing(trimmedQuery);
    }, SEARCH_FOUND_NOTHING_SETTLE_MS);

    return () => {
      clearTimeout(timer);
    };
  }, [isShowingNothing, trimmedQuery]);

  // Closed while it showed nothing: that search found nothing too.
  useEffect(() => {
    return () => {
      if (unreportedQueryRef.current) {
        reportFoundNothing(unreportedQueryRef.current);
      }
    };
  }, []);

  /*
   * Clamp the selection when async results shrink the list under it. The
   * functional updater matters: on a query change this effect and the reset
   * above run in the same pass, and reading activeIndex from the closure here
   * would clobber the queued reset with a stale clamp.
   */
  useEffect(() => {
    if (flatEntries.length === 0) {
      return;
    }
    setActiveIndex((index: number) => {
      return index > flatEntries.length - 1 ? flatEntries.length - 1 : index;
    });
  }, [flatEntries.length]);

  // Keep the active row scrolled into view as the selection moves.
  useEffect(() => {
    const row: HTMLDivElement | null = rowRefs.current[activeIndex] || null;
    if (row && typeof row.scrollIntoView === "function") {
      row.scrollIntoView({ block: "nearest" });
    }
  }, [activeIndex]);

  const runEntry: (
    entry: FlatEntry,
    options?: { openInNewTab?: boolean | undefined },
  ) => void = (
    entry: FlatEntry,
    options?: { openInNewTab?: boolean | undefined },
  ): void => {
    /*
     * The offer made in place of a match, taken: its search found nothing
     * the person could use. Closing reports a search only while nothing is
     * still searching, and the offer is listed, and taken, while the
     * records and docs still are (#13528).
     */
    if (entry.isFallback) {
      reportFoundNothing(trimmedQuery);
    }
    if (entry.recentCommandId && props.recentStorageKey) {
      writeRecentCommandId(props.recentStorageKey, entry.recentCommandId);
    }
    if (options?.openInNewTab && entry.onOpenInNewTab) {
      entry.onOpenInNewTab();
    } else {
      entry.onSelect();
    }
    props.onClose();
  };

  /*
   * Trap Tab / Shift+Tab inside the open palette panel so keyboard focus never
   * escapes behind the modal onto the page beneath it.
   */
  const trapTabFocus: (event: React.KeyboardEvent<HTMLDivElement>) => void = (
    event: React.KeyboardEvent<HTMLDivElement>,
  ): void => {
    const panel: HTMLDivElement | null = panelRef.current;

    if (!panel) {
      event.preventDefault();
      inputRef.current?.focus();
      return;
    }

    const focusable: Array<HTMLElement> = Array.from(
      panel.querySelectorAll<HTMLElement>(
        'input:not([disabled]), button:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])',
      ),
    );

    if (focusable.length <= 1) {
      event.preventDefault();
      (focusable[0] || inputRef.current)?.focus();
      return;
    }

    const first: HTMLElement = focusable[0]!;
    const last: HTMLElement = focusable[focusable.length - 1]!;
    const active: Element | null = document.activeElement;

    if (event.shiftKey) {
      if (active === first || !panel.contains(active)) {
        event.preventDefault();
        last.focus();
      }
    } else if (active === last || !panel.contains(active)) {
      event.preventDefault();
      first.focus();
    }
  };

  /*
   * One handler on the dialog root: keys fired in the input bubble here, and
   * so do keys fired with focus anywhere else inside the palette. Every
   * handled key calls preventDefault so listeners beneath the palette
   * (page shortcuts, scrolling) can see the key was consumed. Escape goes
   * one step further and also stops propagating: the topmost dialog consumes
   * its dismiss key outright, so document/window Escape listeners underneath
   * (the Ask AI panel, page-level shortcuts) never see it at all.
   */
  const handleKeyDown: (event: React.KeyboardEvent<HTMLDivElement>) => void = (
    event: React.KeyboardEvent<HTMLDivElement>,
  ): void => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      props.onClose();
      return;
    }

    if (event.key === "Tab") {
      trapTabFocus(event);
      return;
    }

    if (flatEntries.length === 0) {
      return;
    }

    const isCtrlMoveDown: boolean =
      event.ctrlKey &&
      !event.metaKey &&
      !event.altKey &&
      event.key.toLowerCase() === "n";
    const isCtrlMoveUp: boolean =
      event.ctrlKey &&
      !event.metaKey &&
      !event.altKey &&
      event.key.toLowerCase() === "p";

    if (event.key === "ArrowDown" || isCtrlMoveDown) {
      event.preventDefault();
      setActiveIndex((index: number) => {
        return (index + 1) % flatEntries.length;
      });
    } else if (event.key === "ArrowUp" || isCtrlMoveUp) {
      event.preventDefault();
      setActiveIndex((index: number) => {
        return (index - 1 + flatEntries.length) % flatEntries.length;
      });
    } else if (event.key === "Home") {
      event.preventDefault();
      setActiveIndex(0);
    } else if (event.key === "End") {
      event.preventDefault();
      setActiveIndex(flatEntries.length - 1);
    } else if (event.key === "Enter") {
      // Allow activating an explicit focused button (e.g. Clear) directly.
      if (
        event.target instanceof HTMLButtonElement &&
        !(event.metaKey || event.ctrlKey)
      ) {
        return;
      }
      event.preventDefault();
      const entry: FlatEntry | undefined = flatEntries[activeIndex];
      if (entry) {
        runEntry(entry, {
          openInNewTab: Boolean(event.metaKey || event.ctrlKey),
        });
      }
    }
  };

  /*
   * Drag-safe backdrop dismissal (Modal's pattern): only dismiss when both
   * press and release stay outside the palette panel, so dragging to select
   * text in the input and releasing outside never closes the palette.
   */
  const isEventOutsidePanel: (
    event: React.MouseEvent<HTMLDivElement>,
  ) => boolean = (event: React.MouseEvent<HTMLDivElement>): boolean => {
    const panel: HTMLDivElement | null = panelRef.current;

    if (!panel) {
      return false;
    }

    const target: Node = event.target as Node;

    if (!event.currentTarget.contains(target)) {
      return false;
    }

    return !panel.contains(target);
  };

  const handleBackdropMouseDown: (
    event: React.MouseEvent<HTMLDivElement>,
  ) => void = (event: React.MouseEvent<HTMLDivElement>): void => {
    backdropPressEndedInsideRef.current = false;

    if (wasPressConsumedByAnAnchoredPopup(event.nativeEvent)) {
      backdropPressStartedInsideRef.current = true;
      return;
    }

    backdropPressStartedInsideRef.current = !isEventOutsidePanel(event);
  };

  const handleBackdropMouseUp: (
    event: React.MouseEvent<HTMLDivElement>,
  ) => void = (event: React.MouseEvent<HTMLDivElement>): void => {
    backdropPressEndedInsideRef.current = !isEventOutsidePanel(event);
  };

  const handleBackdropClick: (
    event: React.MouseEvent<HTMLDivElement>,
  ) => void = (event: React.MouseEvent<HTMLDivElement>): void => {
    const pressStartedInside: boolean = backdropPressStartedInsideRef.current;
    const pressEndedInside: boolean = backdropPressEndedInsideRef.current;
    backdropPressStartedInsideRef.current = false;
    backdropPressEndedInsideRef.current = false;

    if (pressStartedInside || pressEndedInside || !isEventOutsidePanel(event)) {
      return;
    }

    props.onClose();
  };

  /*
   * A mousedown on non-interactive panel chrome (section headers, the hints
   * footer, the empty state) would move focus to the body and kill arrow-key
   * navigation. preventDefault keeps focus in the input. Interactive targets
   * keep their default: the input (caret/selection), option rows, and the
   * scroll container itself — a scrollbar drag starts as a mousedown on it,
   * and preventDefault would cancel the drag.
   */
  const handlePanelMouseDown: (
    event: React.MouseEvent<HTMLDivElement>,
  ) => void = (event: React.MouseEvent<HTMLDivElement>): void => {
    const target: HTMLElement | null =
      event.target instanceof HTMLElement ? event.target : null;

    if (!target) {
      return;
    }

    if (target.id === "command-palette-listbox") {
      return;
    }

    if (target.closest('input, textarea, select, button, a, [role="option"]')) {
      return;
    }

    event.preventDefault();
  };

  const activeEntry: FlatEntry | undefined = flatEntries[activeIndex];

  /*
   * Once the panel has settled it carries no transform at all — a lingering
   * scale would make it the containing block for position:fixed descendants
   * (the Modal invariant).
   */
  const panelTransitionClassName: string = hasEntered
    ? "opacity-100"
    : "scale-[0.98] opacity-0";

  const resultCount: number = flatEntries.length;

  return (
    <div
      className="relative z-50"
      role="dialog"
      aria-modal="true"
      aria-label={tx("Command palette")}
      data-testid="command-palette"
      onKeyDown={handleKeyDown}
    >
      {/* Backdrop */}
      <div
        className={`fixed inset-0 bg-gray-500/25 backdrop-blur-sm transition-opacity duration-150 ease-out motion-reduce:transition-none ${
          hasEntered ? "opacity-100" : "opacity-0"
        }`}
        data-testid="command-palette-backdrop"
        aria-hidden="true"
      />

      {/* Scroll + click-away container */}
      <div
        className="fixed inset-0 z-50 overflow-y-auto"
        onMouseDown={handleBackdropMouseDown}
        onMouseUp={handleBackdropMouseUp}
        onClick={handleBackdropClick}
      >
        <div className="flex min-h-full items-start justify-center p-4 sm:p-6">
          <div
            ref={panelRef}
            className={`relative mt-[15vh] flex w-full max-w-xl flex-col overflow-hidden rounded-xl bg-white shadow-2xl ring-1 ring-black/5 transition duration-150 ease-out motion-reduce:transition-none ${panelTransitionClassName}`}
            data-testid="command-palette-panel"
            onMouseDown={handlePanelMouseDown}
          >
            {/* Search input */}
            <div className="flex items-center gap-3 border-b border-gray-100 px-4 py-3.5">
              <Icon
                icon={IconProp.Search}
                className="h-5 w-5 flex-shrink-0 text-gray-400"
              />
              <input
                data-unsaved-changes-ignore
                ref={inputRef}
                data-testid="command-palette-input"
                type="text"
                role="combobox"
                aria-expanded={true}
                aria-autocomplete="list"
                aria-controls="command-palette-listbox"
                aria-activedescendant={
                  activeEntry
                    ? `command-palette-option-${activeEntry.id}`
                    : undefined
                }
                aria-label={tx("Search pages, actions…")}
                autoComplete="off"
                autoCorrect="off"
                autoCapitalize="off"
                spellCheck={false}
                value={query}
                onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
                  setQuery(event.target.value);
                }}
                placeholder={tx("Search pages, actions…")}
                className="flex-1 border-0 bg-transparent p-0 text-sm text-gray-900 placeholder-gray-400 focus:outline-none focus:ring-0"
              />
              {isSearchingProviders && (
                <span
                  role="status"
                  aria-label={tx("Searching…")}
                  data-testid="command-palette-searching"
                  className="inline-flex flex-shrink-0 items-center"
                >
                  <span
                    aria-hidden="true"
                    className="h-4 w-4 animate-spin rounded-full border-2 border-gray-300 border-t-indigo-600 motion-reduce:animate-none"
                  />
                </span>
              )}
              {query.length > 0 && (
                <button
                  type="button"
                  data-testid="command-palette-clear"
                  aria-label={tx("Clear")}
                  title={tx("Clear")}
                  onClick={() => {
                    setQuery("");
                    inputRef.current?.focus();
                  }}
                  className="inline-flex h-6 w-6 flex-shrink-0 items-center justify-center rounded-md text-gray-500 hover:bg-gray-100 hover:text-gray-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 transition-colors"
                >
                  <Icon icon={IconProp.Close} className="h-3.5 w-3.5" />
                </button>
              )}
              <KeyboardShortcut
                keys={[KeyboardKey.Mod, "K"]}
                size={KeyboardShortcutSize.Small}
                className="max-sm:hidden flex-shrink-0 sm:inline-flex"
              />
            </div>

            {/* Screen readers hear how many rows the query produced. */}
            <p
              aria-live="polite"
              data-testid="command-palette-result-count"
              className="sr-only"
            >
              {translator.translatePlural(
                COMMAND_PALETTE_RESULT_COUNT,
                resultCount,
              )}
            </p>

            {/* Results */}
            <div
              id="command-palette-listbox"
              role="listbox"
              aria-label={tx("Commands")}
              className="max-h-[55vh] flex-1 overflow-y-auto overscroll-contain p-2"
            >
              {flatEntries.length === 0 && !isSearchingProviders ? (
                <div
                  data-testid="command-palette-empty"
                  className="flex flex-col items-center justify-center py-14 text-center"
                >
                  <div className="mb-3 flex h-10 w-10 items-center justify-center rounded-full bg-gray-50 ring-1 ring-gray-100">
                    <Icon
                      icon={IconProp.Search}
                      className="h-4 w-4 text-gray-400"
                    />
                  </div>
                  <p className="text-sm font-medium text-gray-900">
                    {tx("No results found.")}
                  </p>
                  {query.trim() && (
                    <p className="mt-1 text-xs text-gray-500">
                      &ldquo;{query.trim()}&rdquo;
                    </p>
                  )}
                </div>
              ) : flatEntries.length === 0 && isSearchingProviders ? (
                <div
                  data-testid="command-palette-searching-empty"
                  className="flex items-center justify-center gap-2 py-10 text-sm text-gray-500"
                >
                  {tx("Searching…")}
                </div>
              ) : (
                sections.map((section: PaletteSectionView) => {
                  return (
                    <div
                      key={section.id}
                      role="group"
                      aria-label={section.title}
                      data-testid={`command-palette-section-${section.id}`}
                      className="mb-1 last:mb-0"
                    >
                      <div
                        aria-hidden="true"
                        className="flex items-center gap-2 px-3 pb-1 pt-2.5"
                      >
                        <h3 className="text-xs font-semibold uppercase tracking-wider text-gray-500">
                          {section.title}
                        </h3>
                      </div>
                      {section.entries.map((entry: FlatEntry) => {
                        return (
                          <PaletteRow
                            key={entry.id}
                            item={{
                              id: entry.id,
                              title: entry.title,
                              description: entry.description,
                              icon: entry.icon,
                              iconColor: entry.iconColor,
                              breadcrumb: entry.breadcrumb,
                              shortcut: entry.shortcut,
                            }}
                            query={query}
                            isActive={entry.flatIndex === activeIndex}
                            onActivate={() => {
                              setActiveIndex(entry.flatIndex);
                            }}
                            onSelect={() => {
                              runEntry(entry);
                            }}
                            setRowElement={(element: HTMLDivElement | null) => {
                              rowRefs.current[entry.flatIndex] = element;
                            }}
                          />
                        );
                      })}
                    </div>
                  );
                })
              )}
            </div>

            {/* Concise hint in empty-query browse mode */}
            {!trimmedQuery && props.browseHint && (
              <div
                data-testid="command-palette-browse-hint"
                className="border-t border-gray-100 bg-gray-50 px-4 py-2 text-xs text-gray-500"
              >
                {props.browseHint}
              </div>
            )}

            {/*
             * Keyboard hints. Each hint is one piece that never breaks (its
             * keys and its words), and the row wraps between hints: in
             * Hindi or German a phone's palette has no room for all three on
             * one line, and words broken under their own key read as six
             * scraps.
             */}
            <div
              data-testid="command-palette-footer"
              className={COMMAND_PALETTE_FOOTER_CLASS_NAME}
            >
              <span className={COMMAND_PALETTE_HINT_CLASS_NAME}>
                <KeyboardShortcut
                  keys={[KeyboardKey.ArrowUp, KeyboardKey.ArrowDown]}
                  size={KeyboardShortcutSize.ExtraSmall}
                  variant={KeyboardShortcutVariant.Ghost}
                />
                {tx("to navigate")}
              </span>
              <span className={COMMAND_PALETTE_HINT_CLASS_NAME}>
                <KeyboardShortcut
                  keys={[KeyboardKey.Enter]}
                  size={KeyboardShortcutSize.ExtraSmall}
                  variant={KeyboardShortcutVariant.Ghost}
                />
                {tx("to select")}
              </span>
              {activeEntry?.onOpenInNewTab && (
                <span
                  data-testid="command-palette-new-tab-hint"
                  className={COMMAND_PALETTE_HINT_CLASS_NAME}
                >
                  <KeyboardShortcut
                    keys={[KeyboardKey.Mod, KeyboardKey.Enter]}
                    size={KeyboardShortcutSize.ExtraSmall}
                    variant={KeyboardShortcutVariant.Ghost}
                  />
                  {tx("to open in new tab")}
                </span>
              )}
              <span className={COMMAND_PALETTE_HINT_CLASS_NAME}>
                <KeyboardShortcut
                  keys={[KeyboardKey.Escape]}
                  size={KeyboardShortcutSize.ExtraSmall}
                  variant={KeyboardShortcutVariant.Ghost}
                />
                {tx("to close")}
              </span>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
};

/**
 * Generic Linear-style command palette. Knows nothing about routes or models:
 * callers pass a static command catalog (grouped by `category`), optional
 * async search providers for entity results, and control open state.
 *
 * Portals to document.body at the modal z-tier (z-50).
 */
const CommandPalette: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  /*
   * No hooks in this component on purpose: the early return below would
   * otherwise change hook order between renders. The panel handles all state
   * and mounts fresh on every open.
   */
  if (!props.isOpen) {
    return <></>;
  }

  return createPortal(
    <CommandPalettePanel
      commands={props.commands}
      searchProviders={props.searchProviders || EMPTY_PROVIDERS}
      onClose={props.onClose}
      recentStorageKey={props.recentStorageKey}
      initialQuery={props.initialQuery}
      browseHint={props.browseHint}
      onSearchFoundNothing={props.onSearchFoundNothing}
      getFallbackCommands={props.getFallbackCommands}
    />,
    document.body,
  );
};

export default CommandPalette;
