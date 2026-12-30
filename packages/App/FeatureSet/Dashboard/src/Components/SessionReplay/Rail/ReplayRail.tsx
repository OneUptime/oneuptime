import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import React, {
  ForwardedRef,
  ReactElement,
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import Route from "Common/Types/API/Route";
import Icon from "Common/UI/Components/Icon/Icon";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { getTranslatedLineDirection } from "Common/UI/Utils/LineDirection";
import {
  PluralTemplate,
  translatableTerm,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import IconProp from "Common/Types/Icon/IconProp";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import {
  buildReplayFingerprintLinks,
  buildReplayLogsAtMomentRoute,
} from "../../../Utils/ReplayCorrelation";
import { ReplayTimelineEventKind } from "../ReplayTimelineTypes";
import {
  formatReplayOffsetInLanguage,
  formatReplayOffsetPreciseInLanguage,
  writeReplayMeasureInLanguage,
} from "../ReplayTimeFormat";
import {
  ReplayButtonGroup,
  ReplayToolButton,
  getReplaySegmentClassName,
} from "../ReplayUi";
import {
  REPLAY_BACKEND_SIGNALS_REFRESH_TICK_MS,
  ReplayBackendSignalsSnapshot,
  ReplayBackendSignalsStore,
  makeIdleBackendSignalsState,
} from "./ReplayBackendSignals";
import {
  computeClockAlignment,
  describeClockAlignment,
  formatAlignmentUncertainty,
  makePendingClockAlignment,
  networkAnchorsFromSignals,
  spanAnchorsFromRows,
} from "./ReplayClockAlignment";
import ReplayRailDetail, { ReplayRailLinks } from "./ReplayRailDetail";
import { ReplayRailEmptyCopy, getRailEmptyCopy } from "./ReplayRailEmptyCopy";
import {
  REPLAY_RAIL_CHIPS,
  ReplayRailChip,
  ReplayRailChipId,
  ReplayRailParsedQuery,
  ReplayRailScope,
  isSignalInTab,
  makePlayheadScope,
  matchesSignal,
  parseRailQuery,
  signalsForTab,
} from "./ReplayRailFilters";
import ReplayRailRow from "./ReplayRailRow";
import {
  REPLAY_RAIL_ROW_HEIGHT_PX,
  REPLAY_RAIL_TABS,
  ReplayRailRowModel,
  ReplayRailTabDefinition,
  ReplayRailTabModel,
  ReplayRailWindow,
  backendKindForTab,
  buildRailTabModels,
  computeRailWindow,
  describeRailCoverage,
  findRowIndexForSignalId,
  groupRepeatedSignals,
  stepRailRow,
  tabsWithTruncatedRecordingRows,
} from "./ReplayRailTabs";
import {
  ReplayBackendSignalKind,
  ReplayBackendSignalsSlot,
  ReplayClockAlignmentState,
  ReplayRailTabId,
  ReplaySignal,
  ReplayTelemetryClock,
} from "./ReplaySignalTypes";
import {
  REPLAY_SIGNAL_SEEK_PRE_ROLL_MS,
  ReplaySignalMatch,
  buildErrorCounterpartIndex,
  findLastSignalIndexAtOrBefore,
  findSignalMatch,
  fromExceptionRow,
  fromLogRow,
  getActiveSignalIndex,
  groupSpansIntoTraces,
  mergeSignals,
  pairClientAndServerErrors,
} from "./ReplaySignals";

/*
 * The synced rail beside the stage: one list of everything that happened
 * in the session - what the recording captured and what the backend
 * logged, traced or threw for it - on the session clock, nine tabs, a
 * "now" divider that follows the playhead, and an inline detail per row.
 *
 * Replaces ReplayDevtoolsPanel. rrweb-free: it renders ReplaySignal rows
 * (WP-P4a's adapters) and never touches a chunk. Telemetry is fetched
 * lazily through ReplayBackendSignalsStore on the first open of Logs,
 * Traces or Errors (or immediately once footage has expired, when the
 * rail is the whole product), aligned to the recording's clock through
 * trace anchoring, and refreshed every minute while the session is live.
 *
 * FOLLOW is the devtools pattern: on by default, a wheel or touch inside
 * the list turns it off, a "Resume following" chip (or the m key) turns
 * it back on, and "Jump to now" scrolls once without re-enabling it.
 * Selecting a row never moves the list. The old checkbox scrolled only
 * while playing and never yielded to the viewer (scrubber-devtools-6).
 *
 * SELECTION is explicit and separate from the active row. Clicking a row
 * seeks one second BEFORE it (so the cause is on screen too), which by
 * the plain "last row the playhead passed" rule highlighted the previous
 * row and dimmed the one just clicked (scrubber-devtools-5). The active
 * rule now honours the selected row while the playhead sits in its
 * pre-roll window; see getActiveSignalIndex.
 */

export type ReplayRailScopeMode = "session" | "playhead";

export interface ReplayRailProps {
  /* Recording rows, adapted by fromTimelineEvents; any order. */
  signals: Array<ReplaySignal>;
  /*
   * The backend store for this session (one per session, created by the
   * player). null = no telemetry (no session start known yet).
   */
  backendStore?: ReplayBackendSignalsStore | null | undefined;
  sessionId: string;
  /* header.startTimeUnixMs, the session clock's zero; null before the manifest. */
  startTimeUnixMs: number | null;
  /* The manifest's client-vs-server delta; only labels uncertainty. */
  clockSkewMs?: number | null | undefined;
  /* primaryEntityId -> service name for telemetry rows. */
  serviceNameById?: Record<string, string> | undefined;
  isFinalized: boolean;
  /* Footage expired: telemetry tabs still work, recording tabs say why they are empty. */
  isExpiredFootage: boolean;
  /* The manifest is still loading: skeleton rows instead of empty copy. */
  isLoading?: boolean | undefined;

  currentTimeMs: number;
  isPlaying: boolean;
  selectedSignalId: string | null;
  onSeek: (offsetMs: number) => void;
  onSelectSignal: (signalId: string | null) => void;
  /* Ghost playhead on the timeline while a row is hovered. */
  onHoverSignal?: ((offsetMs: number | null) => void) | undefined;

  /* Controlled view state (mirrored to the URL / prefs by the player). */
  activeTab?: ReplayRailTabId | undefined;
  onTabChange?: ((tabId: ReplayRailTabId) => void) | undefined;
  query?: string | undefined;
  onQueryChange?: ((query: string) => void) | undefined;
  follow?: boolean | undefined;
  onFollowChange?: ((follow: boolean) => void) | undefined;
  scope?: ReplayRailScopeMode | undefined;
  onScopeChange?: ((scope: ReplayRailScopeMode) => void) | undefined;

  /* Recording-side extraction caps that were hit, per kind. */
  truncatedKinds?: ReadonlyArray<ReplayTimelineEventKind> | null | undefined;
  /* Coverage: chunks decoded so far vs. the manifest's total. */
  loadedChunkCount?: number | null | undefined;
  totalChunkCount?: number | null | undefined;
  /* header.recorderCapabilities, for the old-recording explanation. */
  recorderCapabilities?: ReadonlyArray<string> | null | undefined;
  /*
   * A React Native recording: the empty Logs and Traces tabs give the
   * manual onSessionChange step instead of the web's automatic link.
   */
  isMobileReplay?: boolean | undefined;

  /* Override any link builder (tests, or a page without RouteMap context). */
  links?: Partial<ReplayRailLinks> | undefined;
  onShowOnStage?: ((x: number, y: number) => void) | undefined;
  /* "Copy link to this moment" hover action; absent = no button. */
  onCopyLink?: ((signal: ReplaySignal) => void) | undefined;
  /*
   * The adapted telemetry rows and the alignment they were placed with,
   * whenever either changes - the player hands them to the timeline for
   * its markers so both surfaces draw the same rows.
   */
  onTelemetrySignalsChange?:
    | ((
        signals: Array<ReplaySignal>,
        alignment: ReplayClockAlignmentState,
      ) => void)
    | undefined;
  onCollapse?: (() => void) | undefined;
  className?: string | undefined;
}

/* What the player drives from the keyboard map. */
export interface ReplayRailHandle {
  /* [ and ]: seek to and select the previous/next row of the current tab. */
  stepSignal: (delta: 1 | -1) => ReplaySignal | null;
  /* j and k: move the selection without seeking. */
  moveSelection: (delta: 1 | -1) => ReplaySignal | null;
  /* Enter: seek to the selected row. */
  seekSelected: () => void;
  /* Escape: clear the selection. */
  clearSelection: () => void;
  /* /: focus the search box. */
  focusSearch: () => void;
  /* Reveal a signal by id (from ?signal=): switch tab if needed, select, seek. */
  revealSignal: (signalId: string) => boolean;
  /*
   * Same, but WITHOUT seeking: ?signal= together with an explicit ?t or
   * ?at means "select this row, at the time the URL already names".
   * Returns false when no row on any tab answers to that id.
   */
  selectSignal: (signalId: string) => boolean;
}

/* Scope windows move in whole seconds so the list does not churn at 30Hz. */
const SCOPE_QUANTUM_MS: number = 1000;

/* A row-click seek that lands within this of its target suppresses follow. */
const ROW_SEEK_SETTLE_MS: number = 1500;

/* The divider is kept this far down the list while following. */
const FOLLOW_ANCHOR_FRACTION: number = 0.4;

/* jsdom and a collapsed panel report no height; assume a sensible one. */
const FALLBACK_LIST_HEIGHT_PX: number = 600;

const SKELETON_ROW_COUNT: number = 8;

/*
 * The rail's own sentences, each looked up whole in the reader's language
 * (the tabs, the chips and the buttons are looked up as they are drawn).
 */
const RAIL_SUBTITLE: string = translationKey(
  "Explore activity at each moment.",
);
const RAIL_KIND_CAP_NOTICE: string = translationKey(
  "Recording rows on this tab stop at the per-kind cap: the footage held more than the rail keeps, and the earliest rows were kept.",
);
const RAIL_TRACE_SET_CAPPED_NOTICE: string = translationKey(
  "This session has more traces than one fetch names, so the rows of some of its traces were not fetched; the scope defaults to ±30s around the playhead so nothing here reads as the whole session.",
);
const RAIL_FIRST_ROWS_NOTICE: PluralTemplate = {
  one: "Only the first {{count}} row was fetched; the scope defaults to ±30s around the playhead so nothing here reads as the whole session.",
  other:
    "Only the first {{count}} rows were fetched; the scope defaults to ±30s around the playhead so nothing here reads as the whole session.",
};
const RAIL_ERRORS_LOCKED_NOTICE: string = translationKey(
  'Server exceptions are locked: your role lacks "{{permission}}". Client errors from the recording are shown.',
);
// The divider at the playhead: "now 0:12".
const RAIL_NOW_DIVIDER: string = translationKey("now {{time}}");
// The list's name for a screen reader: "Console signals".
const RAIL_LIST_NAME: string = translationKey("{{tab}} signals");
const RAIL_SELECTED_ROW: string = translationKey(
  "Selected {{title}} at {{time}}",
);

const EMPTY_SNAPSHOT: ReplayBackendSignalsSnapshot = {
  slots: makeIdleBackendSignalsState(),
  rows: { log: [], span: [], exception: [] },
};

function noopSubscribe(): () => void {
  return (): void => {
    return;
  };
}

function getEmptySnapshot(): ReplayBackendSignalsSnapshot {
  return EMPTY_SNAPSHOT;
}

function safeRoute(build: () => Route | null): Route | null {
  try {
    return build();
  } catch {
    /* A route that cannot be populated is no link, never a crash in render. */
    return null;
  }
}

/*
 * The default link builders, from RouteMap. Each one is guarded so a
 * missing project context (a test, a page rendered outside the app)
 * yields "no link" rather than an exception out of a row.
 */
function buildDefaultLinks(
  sessionId: string,
  startTimeUnixMs: number | null,
): ReplayRailLinks {
  const traceView: (traceId: string) => Route | null = (
    traceId: string,
  ): Route | null => {
    if (!traceId) {
      return null;
    }

    return safeRoute((): Route | null => {
      return RouteUtil.populateRouteParams(
        RouteMap[PageMap.TRACE_VIEW] as Route,
        { modelId: traceId },
      );
    });
  };

  return {
    traceView: traceView,
    spanView: (traceId: string, spanId: string): Route | null => {
      const base: Route | null = traceView(traceId);

      if (!base || !spanId) {
        return base;
      }

      return safeRoute((): Route | null => {
        return new Route(base.toString()).addQueryParams({
          spanId: encodeURIComponent(spanId),
        });
      });
    },
    exceptionGroup: (fingerprint: string): Route | null => {
      return safeRoute((): Route | null => {
        return (
          buildReplayFingerprintLinks(
            [fingerprint],
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.EXCEPTIONS_UNRESOLVED] as Route,
            ),
          )[0]?.route || null
        );
      });
    },
    logsAtMoment: (offsetMs: number): Route | null => {
      if (startTimeUnixMs === null) {
        return null;
      }

      return safeRoute((): Route | null => {
        return buildReplayLogsAtMomentRoute({
          sessionId: sessionId,
          momentUnixMs: startTimeUnixMs + Math.max(0, offsetMs),
          logsExplorerRoute: RouteUtil.populateRouteParams(
            RouteMap[PageMap.LOGS] as Route,
          ),
        });
      });
    },
  };
}

/*
 * Controlled-with-fallback state: the player mirrors tab, query, follow
 * and scope to the URL and prefs, but the rail stays usable (and
 * testable) when a caller does not wire a setter.
 */
function useControllable<T>(
  value: T | undefined,
  fallback: T,
  onChange: ((next: T) => void) | undefined,
): [T, (next: T) => void] {
  const [internal, setInternal] = useState<T>(fallback);
  const current: T = value === undefined ? internal : value;
  const set: (next: T) => void = useCallback(
    (next: T): void => {
      setInternal(next);
      onChange?.(next);
    },
    [onChange],
  );

  return [current, set];
}

/* The tab a signal lives on when it is not on the current one. */
function homeTabForSignal(signal: ReplaySignal): ReplayRailTabId {
  for (const tab of REPLAY_RAIL_TABS) {
    if (tab.id !== "all" && isSignalInTab(signal, tab.id)) {
      return tab.id;
    }
  }

  return "all";
}

const ReplayRailComponent: React.ForwardRefRenderFunction<
  ReplayRailHandle,
  ReplayRailProps
> = (
  props: ReplayRailProps,
  ref: ForwardedRef<ReplayRailHandle>,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [activeTab, setActiveTab] = useControllable<ReplayRailTabId>(
    props.activeTab,
    "all",
    props.onTabChange,
  );
  const [query, setQuery] = useControllable<string>(
    props.query,
    "",
    props.onQueryChange,
  );
  const [follow, setFollow] = useControllable<boolean>(
    props.follow,
    true,
    props.onFollowChange,
  );
  const [scope, setScope] = useControllable<ReplayRailScopeMode>(
    props.scope,
    "session",
    props.onScopeChange,
  );
  const [activeChips, setActiveChips] = useState<Array<ReplayRailChipId>>([]);
  const [isDividerOffscreen, setIsDividerOffscreen] = useState<boolean>(false);
  const [scrollCenterIndex, setScrollCenterIndex] = useState<number>(0);

  const listRef: React.RefObject<HTMLDivElement> = useRef<HTMLDivElement>(null);
  const dividerRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);
  const searchRef: React.RefObject<HTMLInputElement> =
    useRef<HTMLInputElement>(null);
  /*
   * The tab buttons by id. The tablist uses a roving tabindex (only the
   * selected tab is in the Tab order), so Left/Right/Home/End are the only
   * way a keyboard reaches the other eight tabs and they have to move DOM
   * focus themselves - see handleTabsKeyDown.
   */
  const tabRefs: React.MutableRefObject<
    Map<ReplayRailTabId, HTMLButtonElement>
  > = useRef<Map<ReplayRailTabId, HTMLButtonElement>>(
    new Map<ReplayRailTabId, HTMLButtonElement>(),
  );
  /* Set when a list command moved the selection from the keyboard. */
  const pendingRowFocusRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);
  /* The offset a row click is seeking to; follow stays still for it. */
  const rowSeekTargetRef: React.MutableRefObject<number | null> = useRef<
    number | null
  >(null);
  /* Programmatic scrolls must not be mistaken for the viewer scrolling. */
  const programmaticScrollRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);
  /* The scope was defaulted to +-30s once for a truncated fetch. */
  const scopeDefaultedRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);
  /* The playhead as of the last render, read by effects that must not re-run per tick. */
  const currentTimeRef: React.MutableRefObject<number> = useRef<number>(
    props.currentTimeMs,
  );

  currentTimeRef.current = props.currentTimeMs;

  /* ---- Backend store binding. ---- */

  const store: ReplayBackendSignalsStore | null = props.backendStore || null;
  const subscribe: (listener: () => void) => () => void = useCallback(
    (listener: () => void): (() => void) => {
      return store ? store.subscribe(listener) : noopSubscribe();
    },
    [store],
  );
  const getSnapshot: () => ReplayBackendSignalsSnapshot =
    useCallback((): ReplayBackendSignalsSnapshot => {
      return store ? store.getSnapshot() : getEmptySnapshot();
    }, [store]);
  const snapshot: ReplayBackendSignalsSnapshot = useSyncExternalStore(
    subscribe,
    getSnapshot,
    getSnapshot,
  );

  const loadBackend: (kind: ReplayBackendSignalKind, force?: boolean) => void =
    useCallback(
      (kind: ReplayBackendSignalKind, force?: boolean): void => {
        if (!store) {
          return;
        }

        void store.load(kind, { force: force === true });
      },
      [store],
    );

  /* First open of a telemetry tab fetches its rows. */
  useEffect(() => {
    const kind: ReplayBackendSignalKind | null = backendKindForTab(activeTab);

    if (kind) {
      loadBackend(kind);
    }
  }, [activeTab, loadBackend]);

  /* Expired footage: the rail IS the product, so load everything now. */
  useEffect(() => {
    if (props.isExpiredFootage && store) {
      void store.loadAll();
    }
  }, [props.isExpiredFootage, store]);

  /*
   * Live sessions: refresh whatever is loaded, once a minute. The tick only
   * asks; the store decides what is due. Ticking at the refresh interval
   * itself skipped every other tick (the slot's age fell short by the
   * read's latency), so the refresh really ran every two minutes.
   *
   * It asks every 5 seconds while the session is live, paused while the tab
   * is hidden (#12692): one ask on coming back, and none while the reads
   * the last ask started are still out.
   */
  useVisibilityAwareInterval(
    async (): Promise<void> => {
      await store?.refreshIfDue();
    },
    store && !props.isFinalized ? REPLAY_BACKEND_SIGNALS_REFRESH_TICK_MS : null,
  );

  /* ---- Telemetry adapted onto the session clock. ---- */

  const hasTelemetry: boolean =
    snapshot.slots.log.rowCount !== null ||
    snapshot.slots.span.rowCount !== null ||
    snapshot.slots.exception.rowCount !== null;

  const alignment: ReplayClockAlignmentState = useMemo(() => {
    if (props.startTimeUnixMs === null) {
      return makePendingClockAlignment();
    }

    return computeClockAlignment({
      startTimeUnixMs: props.startTimeUnixMs,
      networkAnchors: networkAnchorsFromSignals(props.signals),
      spanAnchors: spanAnchorsFromRows(snapshot.rows.span),
      clockSkewMs: props.clockSkewMs,
      hasTelemetry: hasTelemetry,
    });
  }, [
    props.startTimeUnixMs,
    props.signals,
    snapshot.rows.span,
    props.clockSkewMs,
    hasTelemetry,
  ]);

  const telemetrySignals: Array<ReplaySignal> = useMemo(() => {
    if (props.startTimeUnixMs === null) {
      return [];
    }

    const clock: ReplayTelemetryClock = {
      startTimeUnixMs: props.startTimeUnixMs,
      alignment: alignment,
      serviceNameById: props.serviceNameById,
      // The rows' own words in the reader's language (#6516).
      translator: translator,
    };
    const logs: Array<ReplaySignal> = [];
    const exceptions: Array<ReplaySignal> = [];

    for (const row of snapshot.rows.log) {
      const signal: ReplaySignal | null = fromLogRow(row, clock);

      if (signal) {
        logs.push(signal);
      }
    }

    for (const row of snapshot.rows.exception) {
      const signal: ReplaySignal | null = fromExceptionRow(row, clock);

      if (signal) {
        exceptions.push(signal);
      }
    }

    return mergeSignals(
      logs,
      groupSpansIntoTraces(snapshot.rows.span, clock),
      exceptions,
    );
  }, [
    props.startTimeUnixMs,
    alignment,
    props.serviceNameById,
    snapshot.rows.log,
    snapshot.rows.span,
    snapshot.rows.exception,
    translator.language,
  ]);

  useEffect(() => {
    /* Fires on data changes only; the callback's identity is the player's concern. */
    props.onTelemetrySignalsChange?.(telemetrySignals, alignment);
  }, [telemetrySignals, alignment]);

  const allSignals: Array<ReplaySignal> = useMemo(() => {
    return mergeSignals(props.signals, telemetrySignals);
  }, [props.signals, telemetrySignals]);

  /* ---- Filtering. ---- */

  const parsedQuery: ReplayRailParsedQuery = useMemo(() => {
    return parseRailQuery(query);
  }, [query]);
  const isQueryActive: boolean =
    parsedQuery.terms.length > 0 || parsedQuery.tokens.length > 0;

  const quantisedTimeMs: number =
    Math.floor(props.currentTimeMs / SCOPE_QUANTUM_MS) * SCOPE_QUANTUM_MS;
  const scopeWindow: ReplayRailScope | null = useMemo(() => {
    return scope === "playhead" ? makePlayheadScope(quantisedTimeMs) : null;
  }, [scope, quantisedTimeMs]);

  const tabChips: ReadonlyArray<ReplayRailChip> = REPLAY_RAIL_CHIPS[activeTab];
  const chipsOnTab: Array<ReplayRailChipId> = useMemo(() => {
    const ids: Set<ReplayRailChipId> = new Set<ReplayRailChipId>(
      tabChips.map((chip: ReplayRailChip): ReplayRailChipId => {
        return chip.id;
      }),
    );

    return activeChips.filter((chipId: ReplayRailChipId): boolean => {
      return ids.has(chipId);
    });
  }, [activeChips, tabChips]);

  const isFiltering: boolean =
    isQueryActive || chipsOnTab.length > 0 || scopeWindow !== null;

  const unfilteredTabCount: number = useMemo(() => {
    return signalsForTab(allSignals, activeTab).length;
  }, [allSignals, activeTab]);

  const tabSignals: Array<ReplaySignal> = useMemo(() => {
    return signalsForTab(allSignals, activeTab, {
      query: parsedQuery,
      chips: chipsOnTab,
      scope: scopeWindow,
    });
  }, [allSignals, activeTab, parsedQuery, chipsOnTab, scopeWindow]);

  const rows: Array<ReplayRailRowModel> = useMemo(() => {
    return groupRepeatedSignals(tabSignals);
  }, [tabSignals]);

  const rowSignals: Array<ReplaySignal> = useMemo(() => {
    return rows.map((row: ReplayRailRowModel): ReplaySignal => {
      return row.signal;
    });
  }, [rows]);

  const selectedIndex: number = useMemo(() => {
    return findRowIndexForSignalId(rows, props.selectedSignalId);
  }, [rows, props.selectedSignalId]);

  const activeIndex: number = useMemo(() => {
    return getActiveSignalIndex(
      rowSignals,
      props.currentTimeMs,
      selectedIndex !== -1 ? rowSignals[selectedIndex]?.id : undefined,
    );
  }, [rowSignals, props.currentTimeMs, selectedIndex]);

  /*
   * The plain rule, WITHOUT the selection override: the last row at or
   * before the playhead. Rows are sorted by offset, so "index >
   * plainActiveIndex" is exactly "offsetMs > currentTimeMs" - which is
   * what dims a future row - without comparing every windowed row against
   * the clock on every tick. activeIndex is the wrong reference for this:
   * inside a selected row's pre-roll window it jumps ahead to that row, and
   * the rows between the playhead and it must stay dimmed.
   */
  const plainActiveIndex: number = useMemo(() => {
    return findLastSignalIndexAtOrBefore(rowSignals, props.currentTimeMs);
  }, [rowSignals, props.currentTimeMs]);

  const counterpartIndex: Map<string, string> = useMemo(() => {
    return buildErrorCounterpartIndex(pairClientAndServerErrors(allSignals));
  }, [allSignals]);

  const matchingSignals: Array<ReplaySignal> | null = useMemo(() => {
    if (!isQueryActive) {
      return null;
    }

    return allSignals.filter((signal: ReplaySignal): boolean => {
      return matchesSignal(signal, parsedQuery);
    });
  }, [allSignals, parsedQuery, isQueryActive]);

  const tabModels: Array<ReplayRailTabModel> = useMemo(() => {
    return buildRailTabModels({
      signals: allSignals,
      matchingSignals: matchingSignals,
      slots: store ? snapshot.slots : null,
    });
  }, [allSignals, matchingSignals, store, snapshot.slots]);

  const activeBackendKind: ReplayBackendSignalKind | null =
    backendKindForTab(activeTab);
  const activeSlot: ReplayBackendSignalsSlot | null =
    activeBackendKind && store ? snapshot.slots[activeBackendKind] : null;

  const truncatedTabs: Set<ReplayRailTabId> = useMemo(() => {
    return tabsWithTruncatedRecordingRows(props.truncatedKinds);
  }, [props.truncatedKinds]);

  /* A capped telemetry fetch defaults the scope to +-30s, once. */
  useEffect(() => {
    const anyTruncated: boolean =
      snapshot.slots.log.isTruncated ||
      snapshot.slots.span.isTruncated ||
      snapshot.slots.exception.isTruncated;

    if (anyTruncated && !scopeDefaultedRef.current) {
      scopeDefaultedRef.current = true;
      setScope("playhead");
    }
  }, [snapshot.slots, setScope]);

  const links: ReplayRailLinks = useMemo(() => {
    const defaults: ReplayRailLinks = buildDefaultLinks(
      props.sessionId,
      props.startTimeUnixMs,
    );

    return { ...defaults, ...(props.links || {}) };
  }, [props.sessionId, props.startTimeUnixMs, props.links]);

  /*
   * The link-out per row, built once per rows/links change. ReplayRailRow
   * is a shallow memo: a `{ route, label }` literal created in renderRows
   * would be a new object on every tick and re-render every trace-linked
   * row (every span row, every traced request) 30 times a second, and each
   * traceView call builds a Route besides.
   */
  const rowLinks: Map<string, { route: Route; label: string }> = useMemo(() => {
    const byId: Map<string, { route: Route; label: string }> = new Map();

    for (const row of rows) {
      const traceId: string | undefined = row.signal.links.traceId;

      if (!traceId) {
        continue;
      }

      const route: Route | null = links.traceView(traceId);

      if (route) {
        byId.set(row.signal.id, {
          route: route,
          label: translationKey("trace"),
        });
      }
    }

    return byId;
  }, [rows, links]);

  /* ---- Actions. ---- */

  /* Every rail seek lands one second early, so the cause is on screen too. */
  const seekToOffset: (offsetMs: number) => void = useCallback(
    (offsetMs: number): void => {
      const target: number = Math.max(
        0,
        offsetMs - REPLAY_SIGNAL_SEEK_PRE_ROLL_MS,
      );

      rowSeekTargetRef.current = target;
      props.onSeek(target);
    },
    [props.onSeek],
  );

  const seekToSignal: (signal: ReplaySignal) => void = useCallback(
    (signal: ReplaySignal): void => {
      seekToOffset(signal.offsetMs);
    },
    [seekToOffset],
  );

  const activateRow: (row: ReplayRailRowModel) => void = useCallback(
    (row: ReplayRailRowModel): void => {
      props.onSelectSignal(row.signal.id);
      seekToSignal(row.signal);
    },
    [props.onSelectSignal, seekToSignal],
  );

  const seekRow: (row: ReplayRailRowModel) => void = useCallback(
    (row: ReplayRailRowModel): void => {
      seekToSignal(row.signal);
    },
    [seekToSignal],
  );

  const hoverRow: (offsetMs: number | null) => void = useCallback(
    (offsetMs: number | null): void => {
      props.onHoverSignal?.(offsetMs);
    },
    [props.onHoverSignal],
  );

  const copyRow: ((row: ReplayRailRowModel) => void) | undefined =
    useMemo(() => {
      if (!props.onCopyLink) {
        return undefined;
      }

      const onCopyLink: (signal: ReplaySignal) => void = props.onCopyLink;

      return (row: ReplayRailRowModel): void => {
        onCopyLink(row.signal);
      };
    }, [props.onCopyLink]);

  /*
   * Select a signal wherever it lives WITHOUT moving the playhead: on
   * this tab, select it; on another, switch there first (the row is
   * selected by id, so it is highlighted as soon as that tab's rows
   * render). This is what ?signal= with an explicit ?t does - the URL's
   * own time wins, and seeking to the row would throw it away.
   */
  const selectSignal: (signalId: string) => boolean = useCallback(
    (signalId: string): boolean => {
      const match: ReplaySignalMatch | null = findSignalMatch(
        allSignals,
        signalId,
      );

      if (!match) {
        return false;
      }

      if (!isSignalInTab(match.signal, activeTab)) {
        setActiveTab(homeTabForSignal(match.signal));
      }

      props.onSelectSignal(match.signal.id);

      return true;
    },
    [allSignals, activeTab, setActiveTab, props.onSelectSignal],
  );

  /*
   * Reveal a signal: select it as above AND seek to the moment the id
   * addresses - which for a span id inside a trace row is that span's
   * start, not the trace's.
   */
  const revealSignal: (signalId: string) => boolean = useCallback(
    (signalId: string): boolean => {
      const match: ReplaySignalMatch | null = findSignalMatch(
        allSignals,
        signalId,
      );

      if (!match) {
        return false;
      }

      if (!isSignalInTab(match.signal, activeTab)) {
        setActiveTab(homeTabForSignal(match.signal));
      }

      props.onSelectSignal(match.signal.id);
      seekToOffset(match.offsetMs);

      return true;
    },
    [allSignals, activeTab, setActiveTab, props.onSelectSignal, seekToOffset],
  );

  const stepSignal: (delta: 1 | -1) => ReplaySignal | null = useCallback(
    (delta: 1 | -1): ReplaySignal | null => {
      const row: ReplayRailRowModel | null = stepRailRow(rows, {
        selectedSignalId: props.selectedSignalId,
        currentTimeMs: props.currentTimeMs,
        delta: delta,
      });

      if (!row) {
        return null;
      }

      activateRow(row);

      return row.signal;
    },
    [rows, props.selectedSignalId, props.currentTimeMs, activateRow],
  );

  const moveSelection: (delta: 1 | -1) => ReplaySignal | null = useCallback(
    (delta: 1 | -1): ReplaySignal | null => {
      const row: ReplayRailRowModel | null = stepRailRow(rows, {
        selectedSignalId: props.selectedSignalId,
        currentTimeMs: props.currentTimeMs,
        delta: delta,
      });

      if (!row) {
        return null;
      }

      props.onSelectSignal(row.signal.id);

      return row.signal;
    },
    [rows, props.selectedSignalId, props.currentTimeMs, props.onSelectSignal],
  );

  const seekSelected: () => void = useCallback((): void => {
    const row: ReplayRailRowModel | undefined =
      selectedIndex !== -1 ? rows[selectedIndex] : undefined;

    if (row) {
      seekToSignal(row.signal);
    }
  }, [rows, selectedIndex, seekToSignal]);

  const clearSelection: () => void = useCallback((): void => {
    props.onSelectSignal(null);
  }, [props.onSelectSignal]);

  const focusSearch: () => void = useCallback((): void => {
    searchRef.current?.focus();
    searchRef.current?.select();
  }, []);

  const filterLogsByTrace: (traceId: string) => void = useCallback(
    (traceId: string): void => {
      setActiveTab("logs");
      setQuery(`trace:${traceId}`);
    },
    [setActiveTab, setQuery],
  );

  useImperativeHandle(ref, (): ReplayRailHandle => {
    return {
      stepSignal: stepSignal,
      moveSelection: moveSelection,
      seekSelected: seekSelected,
      clearSelection: clearSelection,
      focusSearch: focusSearch,
      revealSignal: revealSignal,
      selectSignal: selectSignal,
    };
  }, [
    stepSignal,
    moveSelection,
    seekSelected,
    clearSelection,
    focusSearch,
    revealSignal,
    selectSignal,
  ]);

  /* ---- Follow. ---- */

  const scrollDividerIntoPlace: () => void = useCallback((): void => {
    const list: HTMLDivElement | null = listRef.current;
    const divider: HTMLDivElement | null = dividerRef.current;

    if (!list || !divider) {
      return;
    }

    const height: number = list.clientHeight || FALLBACK_LIST_HEIGHT_PX;
    const target: number = divider.offsetTop - height * FOLLOW_ANCHOR_FRACTION;

    programmaticScrollRef.current = true;
    list.scrollTop = Math.max(0, target);
    setIsDividerOffscreen(false);
  }, []);

  useEffect(() => {
    if (!follow) {
      return;
    }

    /*
     * A row click seeks to the row's pre-roll; the viewer is already
     * looking at that row, so following would only shove it around.
     */
    if (rowSeekTargetRef.current !== null) {
      const settled: boolean =
        Math.abs(currentTimeRef.current - rowSeekTargetRef.current) <=
        ROW_SEEK_SETTLE_MS;

      rowSeekTargetRef.current = null;

      if (settled) {
        return;
      }
    }

    scrollDividerIntoPlace();
    /*
     * Re-anchor whenever the divider moves (a new active row, a tab or
     * filter change) or follow resumes - not on every tick, which would
     * write scrollTop 30 times a second for nothing.
     */
  }, [follow, activeIndex, activeTab, rows.length, scrollDividerIntoPlace]);

  const stopFollowing: () => void = useCallback((): void => {
    if (follow) {
      setFollow(false);
    }
  }, [follow, setFollow]);

  const handleScroll: () => void = useCallback((): void => {
    const list: HTMLDivElement | null = listRef.current;

    if (!list) {
      return;
    }

    if (programmaticScrollRef.current) {
      programmaticScrollRef.current = false;
    }

    const height: number = list.clientHeight || FALLBACK_LIST_HEIGHT_PX;
    const center: number = Math.floor(
      (list.scrollTop + height / 2) / REPLAY_RAIL_ROW_HEIGHT_PX,
    );

    setScrollCenterIndex(center);

    const divider: HTMLDivElement | null = dividerRef.current;

    if (divider) {
      const top: number = divider.offsetTop;
      const offscreen: boolean =
        top < list.scrollTop || top > list.scrollTop + height;

      setIsDividerOffscreen(offscreen);
    }
  }, []);

  /* ---- Windowing. ---- */

  const rowWindow: ReplayRailWindow = useMemo(() => {
    return computeRailWindow({
      rowCount: rows.length,
      centerIndex: follow ? Math.max(0, activeIndex) : scrollCenterIndex,
      mustIncludeIndexes: [selectedIndex, activeIndex],
    });
  }, [rows.length, follow, activeIndex, scrollCenterIndex, selectedIndex]);

  /*
   * Roving tabindex: exactly ONE row is in the Tab order, so tabbing into
   * the rail lands on the row that matters (the selected one, else the
   * one under the playhead, else the first rendered row) instead of
   * walking hundreds of rows. It must be inside the mounted window or the
   * rail would have no tab stop at all.
   */
  const focusStopIndex: number = useMemo(() => {
    const isMounted: (index: number) => boolean = (index: number): boolean => {
      return index >= rowWindow.startIndex && index < rowWindow.endIndex;
    };

    if (isMounted(selectedIndex)) {
      return selectedIndex;
    }

    if (isMounted(activeIndex)) {
      return activeIndex;
    }

    return rowWindow.startIndex;
  }, [selectedIndex, activeIndex, rowWindow]);

  /*
   * j/k/Arrow move the selection; focus follows it so the row a screen
   * reader reads is the row the viewer is on. Only when focus is already
   * inside the list: a selection driven by the URL or by the player's own
   * shortcuts must never steal focus from wherever the viewer is.
   */
  useEffect(() => {
    if (!pendingRowFocusRef.current) {
      return;
    }

    pendingRowFocusRef.current = false;

    const list: HTMLDivElement | null = listRef.current;

    if (!list || !list.contains(document.activeElement)) {
      return;
    }

    const body: HTMLElement | null = list.querySelector<HTMLElement>(
      "[data-testid='rail-row'][data-selected='true'] [data-rail-row-body='true']",
    );

    body?.focus();
  });

  /* ---- Keyboard on the tab strip (WAI-ARIA tabs pattern). ---- */

  /*
   * Roving tabindex means Tab lands on the selected tab and skips the
   * other eight; the arrows are what a keyboard user navigates with. The
   * handler moves selection AND focus together (automatic activation,
   * which is right here because switching a tab is cheap and reversible),
   * and stops the event so the player's global map never reads it as a
   * seek - ReplayKeyboardMap yields role="tab" arrows for the same reason.
   */
  const handleTabsKeyDown: (
    event: React.KeyboardEvent<HTMLDivElement>,
  ) => void = useCallback(
    (event: React.KeyboardEvent<HTMLDivElement>): void => {
      const tabIds: Array<ReplayRailTabId> = tabModels.map(
        (tab: ReplayRailTabModel): ReplayRailTabId => {
          return tab.id;
        },
      );

      if (tabIds.length === 0) {
        return;
      }

      const currentIndex: number = Math.max(0, tabIds.indexOf(activeTab));
      let nextIndex: number | null = null;

      switch (event.key) {
        case "ArrowRight":
          nextIndex = (currentIndex + 1) % tabIds.length;
          break;
        case "ArrowLeft":
          nextIndex = (currentIndex - 1 + tabIds.length) % tabIds.length;
          break;
        case "Home":
          nextIndex = 0;
          break;
        case "End":
          nextIndex = tabIds.length - 1;
          break;
        default:
          return;
      }

      const nextTab: ReplayRailTabId | undefined = tabIds[nextIndex];

      if (!nextTab) {
        return;
      }

      event.preventDefault();
      event.stopPropagation();
      setActiveTab(nextTab);
      /* The button exists across this re-render (keyed by tab id). */
      tabRefs.current.get(nextTab)?.focus();
    },
    [tabModels, activeTab, setActiveTab],
  );

  /* ---- Keyboard inside the list. ---- */

  const handleListKeyDown: (
    event: React.KeyboardEvent<HTMLDivElement>,
  ) => void = useCallback(
    (event: React.KeyboardEvent<HTMLDivElement>): void => {
      const target: HTMLElement = event.target as HTMLElement;

      /* Typing in the search box is never a list command. */
      if (target.tagName === "INPUT" || target.tagName === "TEXTAREA") {
        return;
      }

      /*
       * Enter and Space belong to whatever control has focus - the row's
       * own body button, Seek, Copy, the trace link. Consuming them here
       * used to seek the SELECTED row when the viewer meant to activate
       * the focused one.
       */
      const isOnControl: boolean =
        typeof target.closest === "function" &&
        Boolean(target.closest("button, a, [role='button']"));

      if (isOnControl && (event.key === "Enter" || event.key === " ")) {
        return;
      }

      let handled: boolean = true;

      switch (event.key) {
        case "j":
        case "ArrowDown":
          if (moveSelection(1)) {
            pendingRowFocusRef.current = true;
          }
          break;
        case "k":
        case "ArrowUp":
          if (moveSelection(-1)) {
            pendingRowFocusRef.current = true;
          }
          break;
        case "Enter":
          seekSelected();
          break;
        case "Escape":
          clearSelection();
          break;
        case "]":
          stepSignal(1);
          break;
        case "[":
          stepSignal(-1);
          break;
        case "PageDown":
        case "PageUp":
          stopFollowing();
          handled = false;
          break;
        default:
          handled = false;
          break;
      }

      if (handled) {
        event.preventDefault();
        /* The player's keyboard map must not see a key the rail consumed. */
        event.stopPropagation();
      }
    },
    [moveSelection, seekSelected, clearSelection, stepSignal, stopFollowing],
  );

  /* ---- Derived copy. ---- */

  const alignmentNote: string = describeClockAlignment(alignment, translator);
  // "±3s" in the reader's digits, as the row's time beside it (#6516).
  const uncertaintyLabel: string = writeReplayMeasureInLanguage(
    formatAlignmentUncertainty(alignment),
    translator.language,
  );
  const coverageNote: string | null = describeRailCoverage({
    loadedChunkCount: props.loadedChunkCount,
    totalChunkCount: props.totalChunkCount,
    translator: translator,
  });

  const emptyCopy: ReplayRailEmptyCopy | null =
    rows.length === 0 && !props.isLoading
      ? getRailEmptyCopy({
          tabId: activeTab,
          isFiltering: isFiltering,
          hadRowsBeforeFilter: unfilteredTabCount > 0,
          slot: activeSlot,
          isExpiredFootage: props.isExpiredFootage,
          recorderCapabilities: props.recorderCapabilities,
          isMobileReplay: props.isMobileReplay === true,
          hasLoadedFootage:
            typeof props.loadedChunkCount === "number"
              ? props.loadedChunkCount > 0
              : props.signals.length > 0,
        })
      : null;

  const selectedRow: ReplayRailRowModel | null =
    selectedIndex !== -1 ? rows[selectedIndex] || null : null;

  const railId: string = `replay-rail-${props.sessionId || "session"}`;

  /* ---- Render. ---- */

  const renderTab: (tab: ReplayRailTabModel) => ReactElement = (
    tab: ReplayRailTabModel,
  ): ReactElement => {
    const isSelected: boolean = tab.id === activeTab;
    let badge: ReactElement | null = null;

    if (tab.status === "locked") {
      badge = (
        <Icon
          icon={IconProp.Lock}
          className="ml-1 h-3 w-3 text-gray-400"
          aria-hidden="true"
        />
      );
    } else if (tab.count !== null) {
      /* A lower bound: the fetch was capped, or part of it failed. */
      const isLowerBound: boolean = tab.isTruncated || tab.isPartial;
      // Counted in the reader's digits, as every count is (#7318).
      const count: string = translator.formatNumber(tab.count);
      const total: string = `${count}${isLowerBound ? "+" : ""}`;
      const matching: string | null =
        tab.matchingCount !== null
          ? translator.formatNumber(tab.matchingCount)
          : null;
      const text: string = matching !== null ? `${matching}/${total}` : total;
      let title: string | undefined = undefined;

      if (matching !== null) {
        title = `${matching} of ${total} match the search`;
      } else if (tab.isPartial) {
        title = `${count} loaded; some rows did not load`;
      } else if (tab.isTraceIdSetCapped) {
        /* The same cause the notice names, not the row cap. */
        title = `${count} rows; this session has more traces than one fetch names, so the rows of some of its traces were not fetched`;
      } else if (tab.isTruncated) {
        title = `The first ${count} rows; the fetch was capped`;
      }

      badge = (
        <span
          className={`ml-1 rounded-full px-1 py-px text-xs font-semibold tabular-nums ${
            isSelected
              ? "bg-indigo-100 text-indigo-700"
              : "bg-gray-200/70 text-gray-500"
          }`}
          title={title}
          data-testid={`rail-tab-badge-${tab.id}`}
        >
          {text}
        </span>
      );
    } else if (tab.status === "loading") {
      badge = (
        <span
          className="ml-1 text-[10px] text-gray-400"
          aria-label={translator.translateText("Loading")}
        >
          …
        </span>
      );
    }

    return (
      <button
        key={tab.id}
        type="button"
        role="tab"
        ref={(element: HTMLButtonElement | null): void => {
          if (element) {
            tabRefs.current.set(tab.id, element);
          } else {
            tabRefs.current.delete(tab.id);
          }
        }}
        id={`${railId}-tab-${tab.id}`}
        data-testid={`rail-tab-${tab.id}`}
        aria-selected={isSelected}
        aria-controls={`${railId}-list`}
        tabIndex={isSelected ? 0 : -1}
        className={getReplaySegmentClassName({
          isSelected: isSelected,
          size: "compact",
        })}
        onClick={(): void => {
          setActiveTab(tab.id);
        }}
      >
        {translator.translateText(tab.label)}
        {badge}
      </button>
    );
  };

  const renderNotices: () => ReactElement | null = (): ReactElement | null => {
    const notices: Array<ReactElement> = [];

    if (truncatedTabs.has(activeTab)) {
      notices.push(
        <div key="truncated" className="text-xs text-amber-700">
          {translator.translateText(RAIL_KIND_CAP_NOTICE)}
        </div>,
      );
    }

    if (activeSlot?.isTruncated) {
      notices.push(
        <div
          key="slot-truncated"
          className="text-xs text-amber-700"
          data-testid="rail-slot-truncated"
        >
          {activeSlot.isTraceIdSetCapped
            ? translator.translateText(RAIL_TRACE_SET_CAPPED_NOTICE)
            : translator.translatePlural(
                RAIL_FIRST_ROWS_NOTICE,
                activeSlot.rowCount ?? 0,
              )}
        </div>,
      );
    }

    if (
      activeTab === "errors" &&
      activeSlot?.status === "locked" &&
      rows.length > 0
    ) {
      notices.push(
        <div key="errors-locked" className="text-xs text-gray-500">
          {translator.translateTemplate(RAIL_ERRORS_LOCKED_NOTICE, {
            permission: activeSlot.lockedPermission || "",
          })}
        </div>,
      );
    }

    /* With rows on screen the failure is a notice; with none, the empty copy carries it. */
    if (
      activeSlot?.status === "error" &&
      activeBackendKind &&
      rows.length > 0
    ) {
      notices.push(
        <div
          key="slot-error"
          className="flex items-center gap-2 text-xs text-rose-700"
        >
          <span>{activeSlot.errorMessage}</span>
          <button
            type="button"
            className="rounded border border-rose-200 bg-white px-1.5 py-0.5 font-medium hover:bg-rose-50"
            onClick={(): void => {
              loadBackend(activeBackendKind, true);
            }}
          >
            {translator.translateText("Retry")}
          </button>
        </div>,
      );
    }

    if (notices.length === 0) {
      return null;
    }

    return <div className="space-y-1 px-3 pb-1">{notices}</div>;
  };

  const renderEmpty: () => ReactElement | null = (): ReactElement | null => {
    if (props.isLoading && rows.length === 0) {
      return (
        <div className="space-y-1 px-2 py-2" data-testid="rail-skeleton">
          {Array.from({ length: SKELETON_ROW_COUNT }).map(
            (_: unknown, index: number): ReactElement => {
              return (
                <div
                  key={index}
                  className={`h-4 animate-pulse rounded bg-gray-100 ${
                    index % 3 === 0
                      ? "w-3/4"
                      : index % 3 === 1
                        ? "w-1/2"
                        : "w-2/3"
                  }`}
                />
              );
            },
          )}
        </div>
      );
    }

    if (!emptyCopy) {
      return null;
    }

    /*
     * The detail in the reader's language. A line that is still English
     * on a page read from the right (the server's own failure text) reads
     * from the left, so its full stop is not drawn first.
     */
    const emptyDetail: string = emptyCopy.isDetailAsWritten
      ? emptyCopy.detail
      : translator.translateTemplate(
          emptyCopy.detail,
          emptyCopy.detailValues || {},
        );

    return (
      <div
        className="px-3 py-4 text-xs"
        data-testid="rail-empty"
        data-tab={activeTab}
      >
        <div className="text-sm font-medium text-gray-800">
          {translator.translateText(emptyCopy.title) || emptyCopy.title}
        </div>
        <div
          className="mt-1 text-gray-500"
          data-testid="rail-empty-detail"
          dir={getTranslatedLineDirection(emptyDetail, translator.language)}
        >
          {emptyDetail}
        </div>
        {emptyCopy.snippet && (
          <pre className="mt-2 overflow-x-auto rounded-lg bg-gray-50 p-2 font-mono text-xs leading-4 text-gray-700 ring-1 ring-inset ring-gray-100">
            {emptyCopy.snippet}
          </pre>
        )}
        {emptyCopy.capabilities && (
          <div className="mt-2 flex flex-wrap gap-1">
            {emptyCopy.capabilities.map((capability: string): ReactElement => {
              return (
                <code
                  key={capability}
                  className="rounded-md bg-gray-100 px-1.5 py-0.5 text-xs text-gray-600"
                >
                  {capability}
                </code>
              );
            })}
          </div>
        )}
        {activeSlot?.status === "error" && activeBackendKind && (
          <button
            type="button"
            className="mt-2 rounded border border-rose-200 bg-white px-2 py-0.5 text-[11px] font-medium text-rose-700 hover:bg-rose-50"
            onClick={(): void => {
              loadBackend(activeBackendKind, true);
            }}
          >
            {translator.translateText("Retry")}
          </button>
        )}
        {isFiltering && unfilteredTabCount > 0 && (
          <button
            type="button"
            className="mt-2 rounded border border-gray-200 bg-white px-2 py-0.5 text-[11px] font-medium text-gray-700 hover:bg-gray-50"
            onClick={(): void => {
              setQuery("");
              setActiveChips([]);
              setScope("session");
            }}
          >
            {translator.translateText("Clear filters")}
          </button>
        )}
      </div>
    );
  };

  const dividerElement: ReactElement = (
    <div
      ref={dividerRef}
      data-testid="rail-now-divider"
      className="my-1 flex items-center gap-2 px-2"
      aria-hidden="true"
    >
      <div className="h-px flex-1 bg-indigo-200" />
      <span className="rounded-full bg-indigo-50 px-1.5 py-px font-mono text-[10px] font-semibold tabular-nums text-indigo-600">
        {/* Tenths only while paused: at 1x the decimal would flicker ten times a second. */}
        {translator.translateTemplate(RAIL_NOW_DIVIDER, {
          time: props.isPlaying
            ? formatReplayOffsetInLanguage(
                props.currentTimeMs,
                translator.language,
              )
            : formatReplayOffsetPreciseInLanguage(
                props.currentTimeMs,
                translator.language,
              ),
        })}
      </span>
      <div className="h-px flex-1 bg-indigo-200" />
    </div>
  );

  const renderRows: () => Array<ReactElement> = (): Array<ReactElement> => {
    const elements: Array<ReactElement> = [];

    if (rowWindow.startIndex > 0) {
      elements.push(
        <div
          key="spacer-top"
          style={{
            height: `${rowWindow.startIndex * REPLAY_RAIL_ROW_HEIGHT_PX}px`,
          }}
          aria-hidden="true"
        />,
      );
    }

    /* The divider sits before the first future row; before row 0 when nothing has happened yet. */
    if (activeIndex === -1 && rowWindow.startIndex === 0) {
      elements.push(
        <React.Fragment key="divider">{dividerElement}</React.Fragment>,
      );
    }

    for (
      let index: number = rowWindow.startIndex;
      index < rowWindow.endIndex;
      index++
    ) {
      const row: ReplayRailRowModel | undefined = rows[index];

      if (!row) {
        continue;
      }

      const isSelected: boolean = index === selectedIndex;
      const isActive: boolean = index === activeIndex;
      const counterpartId: string | undefined = counterpartIndex.get(
        row.signal.id,
      );

      elements.push(
        <ReplayRailRow
          key={row.signal.id}
          row={row}
          domId={`${railId}-option-${index}`}
          isActive={isActive}
          isSelected={isSelected}
          isFocusStop={index === focusStopIndex}
          isFuture={index > plainActiveIndex && !isActive}
          uncertaintyLabel={
            row.signal.alignment === "unanchored" ? uncertaintyLabel : null
          }
          counterpartNote={
            counterpartId
              ? translator.translateText(
                  row.signal.kind === "client-error"
                    ? "also reported server-side"
                    : "also seen in the browser",
                )
              : null
          }
          link={rowLinks.get(row.signal.id) ?? null}
          onActivate={activateRow}
          onSeek={seekRow}
          onHover={hoverRow}
          onCopyLink={copyRow}
          detail={
            isSelected ? (
              <ReplayRailDetail
                signal={row.signal}
                signals={allSignals}
                repeat={
                  row.repeatCount > 1
                    ? { count: row.repeatCount, lastOffsetMs: row.lastOffsetMs }
                    : null
                }
                links={links}
                spanSlot={store ? snapshot.slots.span : null}
                onLoadBackend={store ? loadBackend : undefined}
                onSeek={(offsetMs: number): void => {
                  props.onSeek(
                    Math.max(0, offsetMs - REPLAY_SIGNAL_SEEK_PRE_ROLL_MS),
                  );
                }}
                onSelectSignal={revealSignal}
                onShowOnStage={props.onShowOnStage}
                onFilterLogsByTrace={filterLogsByTrace}
                onClose={clearSelection}
                startTimeUnixMs={props.startTimeUnixMs}
              />
            ) : null
          }
        />,
      );

      if (index === activeIndex) {
        elements.push(
          <React.Fragment key="divider">{dividerElement}</React.Fragment>,
        );
      }
    }

    /* The active row is outside the window (never, by construction) or past the end. */
    if (activeIndex >= rowWindow.endIndex) {
      elements.push(
        <React.Fragment key="divider">{dividerElement}</React.Fragment>,
      );
    }

    if (rowWindow.endIndex < rows.length) {
      elements.push(
        <div
          key="spacer-bottom"
          style={{
            height: `${(rows.length - rowWindow.endIndex) * REPLAY_RAIL_ROW_HEIGHT_PX}px`,
          }}
          aria-hidden="true"
        />,
      );
    }

    return elements;
  };

  return (
    <div
      className={`flex h-full min-h-0 flex-col overflow-hidden rounded-xl border border-gray-200 bg-white shadow-sm ${
        props.className || ""
      }`}
      data-testid="replay-rail"
    >
      {/*
       * One row of chrome: every pixel the header gives up is another list
       * row. The subtitle stays for screen readers (and as the heading's
       * tooltip) but no longer takes a line; the alignment note truncates
       * beside the heading with the full sentence in its title. The heading
       * keeps its bare "Events" name, so the sr-only copy sits outside it.
       */}
      <div
        className="flex items-center justify-between gap-2 border-b border-gray-200 px-3 py-2"
        data-testid="replay-rail-header"
      >
        <div className="flex min-w-0 items-center gap-2">
          <h3
            className="shrink-0 text-sm font-semibold text-gray-900"
            title={translator.translateText(RAIL_SUBTITLE)}
          >
            {translator.translateText("Events")}
          </h3>
          <p className="sr-only">{translator.translateText(RAIL_SUBTITLE)}</p>
          {alignmentNote && (
            <span
              className="min-w-0 truncate text-xs text-gray-500"
              data-testid="rail-alignment-note"
              title={alignmentNote}
            >
              {alignmentNote}
            </span>
          )}
        </div>

        <div className="flex shrink-0 items-center gap-1">
          {props.onCollapse && (
            <ReplayToolButton
              dataTestId="replay-rail-collapse"
              icon={IconProp.ChevronRight}
              ariaLabel="Collapse the events rail"
              title="Collapse the events rail"
              className="max-xl:hidden xl:inline-flex"
              onClick={props.onCollapse}
            />
          )}
          {!follow && (
            <Button
              title="Resume following"
              dataTestId="rail-resume-follow"
              buttonStyle={ButtonStyleType.PRIMARY}
              buttonSize={ButtonSize.Small}
              tooltip="Keep the now divider in view as playback moves (m)"
              onClick={(): void => {
                setFollow(true);
              }}
            />
          )}
          {!follow && isDividerOffscreen && (
            <button
              type="button"
              data-testid="rail-jump-to-now"
              className="rounded-full bg-indigo-50 px-2.5 py-1 text-[11px] font-medium text-indigo-700 ring-1 ring-inset ring-indigo-100 transition-colors hover:bg-indigo-100"
              title={translator.translateText(
                "Scroll to the playhead once, without following",
              )}
              onClick={scrollDividerIntoPlace}
            >
              {translator.translateText("Jump to now")}
            </button>
          )}
          {follow && (
            <span
              className="inline-flex items-center gap-1.5 text-xs font-medium text-gray-500"
              title={translator.translateText(
                "The list follows the playhead; scroll to pause it",
              )}
            >
              {translator.translateText("Following")}
            </span>
          )}
        </div>
      </div>

      {coverageNote && (
        <div
          className="px-3 pt-2 text-xs text-gray-500"
          data-testid="rail-coverage-note"
        >
          {coverageNote}
        </div>
      )}

      <div
        role="tablist"
        aria-label={translator.translateText("Signal tabs")}
        data-testid="rail-tablist"
        className="mx-3 mt-2 flex flex-wrap items-center gap-1 border-b border-gray-100 pb-2"
        onKeyDown={handleTabsKeyDown}
      >
        {tabModels.map(renderTab)}
      </div>

      {/*
       * Search and scope share a row when the rail is wide enough and wrap
       * onto two when it is not: the input keeps a 10rem floor so it never
       * shrinks to an unusable sliver beside the scope toggle.
       */}
      <div
        className="flex flex-wrap items-center gap-2 px-3 py-2"
        data-testid="replay-rail-search-row"
      >
        <div className="group relative min-w-[10rem] flex-1">
          <span
            aria-hidden="true"
            className="pointer-events-none absolute inset-y-0 start-0 flex items-center ps-2.5 text-gray-400 transition-colors duration-150 group-focus-within:text-indigo-500"
          >
            <Icon icon={IconProp.Search} className="h-3.5 w-3.5" />
          </span>
          <input
            data-unsaved-changes-ignore
            ref={searchRef}
            type="text"
            value={query}
            data-testid="rail-search-input"
            placeholder={translator.translateText("Search events")}
            title={translator.translateText(
              "Search text, status:>=400, level:error, or trace: followed by an ID",
            )}
            aria-label={translator.translateText("Filter signals")}
            className={`h-8 w-full rounded-md border border-gray-300 bg-white ps-8 text-sm text-gray-800 shadow-sm placeholder:text-gray-400 transition-colors focus:border-indigo-500 focus:outline-none focus:ring-1 focus:ring-indigo-500 ${
              query ? "pe-9" : "pe-2.5"
            }`}
            onChange={(event: React.ChangeEvent<HTMLInputElement>): void => {
              setQuery(event.target.value);
            }}
            onKeyDown={(event: React.KeyboardEvent<HTMLInputElement>): void => {
              if (event.key === "Escape") {
                if (query) {
                  setQuery("");
                } else {
                  searchRef.current?.blur();
                }

                event.stopPropagation();
              }
            }}
          />
          {query && (
            <button
              type="button"
              data-testid="rail-search-clear"
              aria-label={translator.translateText("Clear event search")}
              className="absolute inset-y-0 end-1.5 my-auto flex h-6 w-6 items-center justify-center rounded-md text-gray-400 transition-colors hover:bg-gray-100 hover:text-gray-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
              onClick={(): void => {
                setQuery("");
                searchRef.current?.focus();
              }}
            >
              <Icon icon={IconProp.Close} className="h-4 w-4" />
            </button>
          )}
        </div>

        <span className="sr-only">
          {translator.translateText("Show events")}
        </span>
        <ReplayButtonGroup ariaLabel="Scope" dataTestId="rail-scope-toggle">
          <ReplayToolButton
            label="Whole session"
            variant="segment"
            isPressed={scope === "session"}
            title="Every signal in the recording"
            ariaLabel="Scope: whole session"
            onClick={(): void => {
              setScope("session");
            }}
          />
          <ReplayToolButton
            label="Around playhead"
            variant="segment"
            isPressed={scope === "playhead"}
            title="Only rows within 30 seconds of the playhead"
            ariaLabel="Scope: within 30 seconds of the playhead"
            onClick={(): void => {
              setScope("playhead");
            }}
          />
        </ReplayButtonGroup>
      </div>

      {tabChips.length > 0 && (
        <div
          className="flex flex-wrap gap-1.5 px-3 pb-2"
          role="group"
          aria-label={translator.translateText("Quick filters")}
        >
          {tabChips.map((chip: ReplayRailChip): ReactElement => {
            const isOn: boolean = chipsOnTab.includes(chip.id);

            return (
              <button
                key={chip.id}
                type="button"
                aria-pressed={isOn}
                data-testid={`rail-chip-${chip.id}`}
                className={`rounded-md px-2.5 py-1 text-xs font-medium transition-colors ${
                  isOn
                    ? "bg-indigo-50 text-indigo-700 ring-1 ring-inset ring-indigo-200"
                    : "bg-gray-50 text-gray-600 ring-1 ring-inset ring-gray-200 hover:bg-gray-100 hover:text-gray-900"
                }`}
                onClick={(): void => {
                  setActiveChips(
                    isOn
                      ? activeChips.filter((id: ReplayRailChipId): boolean => {
                          return id !== chip.id;
                        })
                      : [...activeChips, chip.id],
                  );
                }}
              >
                {translator.translateText(chip.label)}
              </button>
            );
          })}
        </div>
      )}

      {renderNotices()}

      {/*
       * A list, not a listbox: rows carry their own controls and an
       * expandable detail, which ARIA's "children presentational" rule
       * would have hidden under role="option". Selection lives on the
       * row's body button (aria-expanded) and focus roves with j/k.
       */}
      <div
        ref={listRef}
        id={`${railId}-list`}
        role="list"
        aria-label={translator.translateTemplate(RAIL_LIST_NAME, {
          tab: translatableTerm(
            (
              REPLAY_RAIL_TABS.find((tab: ReplayRailTabDefinition): boolean => {
                return tab.id === activeTab;
              }) as ReplayRailTabDefinition
            ).label,
          ),
        })}
        tabIndex={0}
        data-testid="rail-list"
        className="min-h-0 flex-1 overflow-y-auto px-1.5 pb-2 focus:outline-none focus-visible:ring-1 focus-visible:ring-indigo-300"
        onWheel={stopFollowing}
        onTouchMove={stopFollowing}
        onScroll={handleScroll}
        onKeyDown={handleListKeyDown}
      >
        {rows.length === 0 ? renderEmpty() : renderRows()}
      </div>

      {selectedRow && (
        <div className="sr-only" aria-live="polite">
          {translator.translateTemplate(RAIL_SELECTED_ROW, {
            title: selectedRow.signal.title,
            time: formatReplayOffsetPreciseInLanguage(
              selectedRow.signal.offsetMs,
              translator.language,
            ),
          })}
        </div>
      )}
    </div>
  );
};

const ReplayRail: React.ForwardRefExoticComponent<
  ReplayRailProps & React.RefAttributes<ReplayRailHandle>
> = forwardRef<ReplayRailHandle, ReplayRailProps>(ReplayRailComponent);

ReplayRail.displayName = "ReplayRail";

export default ReplayRail;
