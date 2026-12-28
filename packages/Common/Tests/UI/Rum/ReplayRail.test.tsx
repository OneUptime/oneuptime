import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
/*
 * The Dashboard has its own copy of react, so a component imported from there
 * would otherwise call hooks on a DIFFERENT React instance than the one
 * react-dom renders with. Common's jest moduleNameMapper pins react,
 * react-dom and react-router-dom to this project's single copy for every
 * importer; see the note at the top of ReplayStage.test.tsx.
 */
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import Route from "../../../Types/API/Route";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../MockType";
import {
  advance,
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "../../App/Dashboard/SlowLoadHarness";
import {
  Deferred,
  deferred,
} from "../../App/Dashboard/TimeRangeZoomPageHarness";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import ObjectID from "../../../Types/ObjectID";
import ExceptionInstance from "../../../Models/AnalyticsModels/ExceptionInstance";
import Log from "../../../Models/AnalyticsModels/Log";
import Span from "../../../Models/AnalyticsModels/Span";
import AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import ListResult from "../../../Types/BaseDatabase/ListResult";
import Includes from "../../../Types/BaseDatabase/Includes";
import LogSeverity from "../../../Types/Log/LogSeverity";
import ReplayRail, {
  ReplayRailHandle,
  ReplayRailProps,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SessionReplay/Rail/ReplayRail";
import {
  REPLAY_BACKEND_SIGNALS_LIVE_REFRESH_MS,
  REPLAY_BACKEND_SIGNALS_REFRESH_TICK_MS,
  ReplayBackendListRequest,
  ReplayBackendSignalsStore,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SessionReplay/Rail/ReplayBackendSignals";
import {
  ReplayBackendSignalKind,
  ReplayBackendSignalsSlot,
  ReplayRailTabId,
  ReplaySignal,
  ReplaySignalKind,
  ReplaySignalSeverity,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SessionReplay/Rail/ReplaySignalTypes";
import {
  REPLAY_CLICK_EVENTS_CAPABILITY,
  REPLAY_RAIL_CROSS_ORIGIN_STEP,
  REPLAY_RAIL_MOBILE_NO_AUTO_LINK,
  REPLAY_RAIL_SAME_ORIGIN_SWITCH_CAVEAT,
  getRailEmptyCopy,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SessionReplay/Rail/ReplayRailEmptyCopy";
import { SESSION_REPLAY_RECORDER_CAPABILITIES } from "../../../Types/Rum/SessionReplay";
import {
  buildRailTabModels,
  computeRailWindow,
  glyphForSignal,
  groupRepeatedSignals,
  stepRailRow,
  tabsWithTruncatedRecordingRows,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SessionReplay/Rail/ReplayRailTabs";
import { fromTimelineEvent } from "../../../../App/FeatureSet/Dashboard/src/Components/SessionReplay/Rail/ReplaySignals";

/*
 * The synced rail. What is pinned here is the contract the player and the
 * E2E suite rely on: the tabs never claim a telemetry count before a fetch,
 * the "now" divider sits between past and future rows, a row click seeks
 * one second early AND leaves the clicked row active (scrubber-devtools-5),
 * following yields to the viewer's scroll and comes back on the chip
 * (scrubber-devtools-6), a locked tab names the permission, and long lists
 * mount only a window of rows.
 */

const START_UNIX_MS: number = 1_725_000_000_000;
const SESSION_ID: string = "0123456789abcdef0123456789abcdef";
const TRACE_ID: string = "4bf92f3577b34da6a3ce929d0e0e4736";

let ordinal: number = 0;

function makeSignal(
  kind: ReplaySignalKind,
  offsetMs: number,
  overrides?: Partial<ReplaySignal>,
): ReplaySignal {
  ordinal++;

  const severity: ReplaySignalSeverity =
    kind === "client-error" || kind === "server-error" ? "error" : "info";
  const detailByKind: Record<string, Record<string, unknown>> = {
    console: {
      level: "log",
      message: `console line ${ordinal}`,
      atUnixMs: null,
    },
    network: {
      method: "GET",
      url: `https://api.example.com/items/${ordinal}`,
      origin: "https://api.example.com",
      path: `/items/${ordinal}`,
      status: 200,
      durationMs: 120,
      responseBytes: 512,
      requestBytes: null,
      initiator: "fetch",
      traceId: null,
      isError: false,
      failedBeforeResponse: false,
      isSlow: false,
      atUnixMs: null,
    },
    navigation: {
      from: "/cart",
      to: "/checkout",
      kind: "pushState",
      viewportWidth: null,
      viewportHeight: null,
      atUnixMs: null,
    },
    "client-error": {
      kind: "error",
      message: `TypeError ${ordinal}`,
      source: "app.js",
      lineNumber: 12,
      columnNumber: 5,
      stack: "TypeError: boom\n    at app.js:12:5",
      location: "app.js:12:5",
      atUnixMs: null,
    },
    interaction: {
      selector: "button.pay",
      text: "Pay now",
      x: 100,
      y: 200,
      isCoordinateOnly: false,
      atUnixMs: null,
    },
  };

  return {
    id: `rec:${Math.floor(offsetMs / 15000)}:${ordinal}`,
    kind: kind,
    source: "recording",
    offsetMs: offsetMs,
    severity: severity,
    title: `${kind} at ${offsetMs}`,
    chunkIndex: Math.floor(offsetMs / 15000),
    links: {},
    detail: detailByKind[kind] || {},
    alignment: "exact",
    ...overrides,
  };
}

function defaultSignals(): Array<ReplaySignal> {
  return [
    makeSignal("network", 2000, {
      id: "rec:0:1",
      title: "POST 500 /api/orders",
      severity: "error",
      links: { traceId: TRACE_ID },
      detail: {
        method: "POST",
        url: "https://api.example.com/api/orders",
        origin: "https://api.example.com",
        path: "/api/orders",
        status: 500,
        durationMs: 220,
        responseBytes: 1200,
        requestBytes: null,
        initiator: "fetch",
        traceId: TRACE_ID,
        isError: true,
        failedBeforeResponse: false,
        isSlow: false,
        atUnixMs: null,
      },
    }),
    makeSignal("console", 2500, { id: "rec:0:2", title: "order save failed" }),
    makeSignal("navigation", 4000, {
      id: "rec:0:3",
      title: "/cart → /checkout",
    }),
    makeSignal("client-error", 9000, {
      id: "rec:0:4",
      title: "TypeError: cannot read total",
    }),
  ];
}

interface RenderResult {
  seeks: Array<number>;
  selections: Array<string | null>;
  follows: Array<boolean>;
  tabs: Array<ReplayRailTabId>;
  queries: Array<string>;
  handle: React.RefObject<ReplayRailHandle>;
  rerender: (overrides: Partial<ReplayRailProps>) => void;
}

function renderRail(overrides?: Partial<ReplayRailProps>): RenderResult {
  const seeks: Array<number> = [];
  const selections: Array<string | null> = [];
  const follows: Array<boolean> = [];
  const tabs: Array<ReplayRailTabId> = [];
  const queries: Array<string> = [];
  const handle: React.RefObject<ReplayRailHandle> =
    React.createRef<ReplayRailHandle>();

  const baseProps: ReplayRailProps = {
    signals: defaultSignals(),
    sessionId: SESSION_ID,
    startTimeUnixMs: START_UNIX_MS,
    isFinalized: true,
    isExpiredFootage: false,
    currentTimeMs: 3000,
    isPlaying: false,
    selectedSignalId: null,
    onSeek: (offsetMs: number): void => {
      seeks.push(offsetMs);
    },
    onSelectSignal: (signalId: string | null): void => {
      selections.push(signalId);
    },
    onFollowChange: (follow: boolean): void => {
      follows.push(follow);
    },
    onTabChange: (tabId: ReplayRailTabId): void => {
      tabs.push(tabId);
    },
    onQueryChange: (query: string): void => {
      queries.push(query);
    },
    loadedChunkCount: 1,
    totalChunkCount: 1,
  };

  const view: ReturnType<typeof render> = render(
    <MemoryRouter>
      <ReplayRail ref={handle} {...baseProps} {...overrides} />
    </MemoryRouter>,
  );

  return {
    seeks: seeks,
    selections: selections,
    follows: follows,
    tabs: tabs,
    queries: queries,
    handle: handle,
    rerender: (next: Partial<ReplayRailProps>): void => {
      view.rerender(
        <MemoryRouter>
          <ReplayRail ref={handle} {...baseProps} {...overrides} {...next} />
        </MemoryRouter>,
      );
    },
  };
}

function rows(): Array<HTMLElement> {
  return screen.queryAllByTestId("rail-row");
}

function rowTitles(): Array<string> {
  return rows().map((row: HTMLElement): string => {
    return row.getAttribute("data-signal-id") || "";
  });
}

function listResult<T extends AnalyticsBaseModel>(
  data: Array<T>,
): ListResult<T> {
  return { data: data, count: data.length, skip: 0, limit: 500 };
}

function makeStore(options: {
  logs?: Array<Log>;
  spans?: Array<Span>;
  exceptions?: Array<ExceptionInstance>;
  reject?: Partial<Record<"log" | "span" | "exception", unknown>>;
}): {
  store: ReplayBackendSignalsStore;
  calls: Array<string>;
} {
  const calls: Array<string> = [];

  const fetchList: <T extends AnalyticsBaseModel>(
    request: ReplayBackendListRequest<T>,
  ) => Promise<ListResult<T>> = async <T extends AnalyticsBaseModel>(
    request: ReplayBackendListRequest<T>,
  ): Promise<ListResult<T>> => {
    const modelType: unknown = request.modelType;
    const kind: "log" | "span" | "exception" =
      modelType === Log ? "log" : modelType === Span ? "span" : "exception";

    calls.push(kind);

    if (options.reject && options.reject[kind] !== undefined) {
      throw options.reject[kind];
    }

    const data: Array<AnalyticsBaseModel> =
      kind === "log"
        ? options.logs || []
        : kind === "span"
          ? options.spans || []
          : options.exceptions || [];

    return listResult(data as Array<T>);
  };

  return {
    store: new ReplayBackendSignalsStore({
      sessionId: SESSION_ID,
      startTimeUnixMs: START_UNIX_MS,
      endTimeUnixMs: START_UNIX_MS + 60_000,
      isFinalized: true,
      fetchList: fetchList,
    }),
    calls: calls,
  };
}

/*
 * A store whose log reads answer by key: read A (by session id), read B
 * (by trace id, when the grouped span read or the header named ids) and
 * the grouped span read each have their own answer, so a test can fail B
 * alone or cap the id set.
 */
function makeTraceJoinStore(options: {
  sessionLogs?: Array<Log>;
  traceLogs?: Array<Log>;
  rejectTraceRead?: unknown;
  sessionTraceIds?: Array<string>;
  sessionTraceIdsHasMore?: boolean;
}): { store: ReplayBackendSignalsStore; calls: Array<string> } {
  const calls: Array<string> = [];

  const fetchList: <T extends AnalyticsBaseModel>(
    request: ReplayBackendListRequest<T>,
  ) => Promise<ListResult<T>> = async <T extends AnalyticsBaseModel>(
    request: ReplayBackendListRequest<T>,
  ): Promise<ListResult<T>> => {
    const query: Record<string, unknown> = request.query as Record<
      string,
      unknown
    >;
    const isLogRead: boolean = (request.modelType as unknown) === Log;

    if (request.groupBy !== undefined) {
      calls.push("span-ids");

      const rows: Array<Span> = (options.sessionTraceIds || []).map(
        (traceId: string): Span => {
          const row: Span = new Span();

          row.traceId = traceId;

          return row;
        },
      );

      return {
        ...listResult(rows as Array<AnalyticsBaseModel> as Array<T>),
        hasMore: options.sessionTraceIdsHasMore === true,
      };
    }

    if (query["traceId"] instanceof Includes) {
      calls.push(`${isLogRead ? "log" : "other"}-by-trace`);

      if (options.rejectTraceRead !== undefined) {
        throw options.rejectTraceRead;
      }

      return listResult(
        (isLogRead
          ? options.traceLogs || []
          : []) as Array<AnalyticsBaseModel> as Array<T>,
      );
    }

    calls.push(`${isLogRead ? "log" : "other"}-by-session`);

    return listResult(
      (isLogRead
        ? options.sessionLogs || []
        : []) as Array<AnalyticsBaseModel> as Array<T>,
    );
  };

  return {
    store: new ReplayBackendSignalsStore({
      sessionId: SESSION_ID,
      startTimeUnixMs: START_UNIX_MS,
      endTimeUnixMs: START_UNIX_MS + 60_000,
      isFinalized: true,
      fetchList: fetchList,
    }),
    calls: calls,
  };
}

function makeLog(id: string, atMs: number, body: string): Log {
  const log: Log = new Log();

  log.id = new ObjectID(id);
  log.time = new Date(START_UNIX_MS + atMs);
  log.body = body;
  log.severityText = LogSeverity.Error;
  log.traceId = TRACE_ID;

  return log;
}

describe("ReplayRail tabs and counts", () => {
  it("counts recording rows per tab and never claims a telemetry count before a fetch", () => {
    renderRail();

    expect(screen.getByTestId("rail-tab-all")).toHaveTextContent("All4");
    expect(screen.getByTestId("rail-tab-network")).toHaveTextContent(
      "Network1",
    );
    expect(screen.getByTestId("rail-tab-console")).toHaveTextContent(
      "Console1",
    );
    /* The client error is real; the server half is unknown, so the count is the client's. */
    expect(screen.getByTestId("rail-tab-errors")).toHaveTextContent("Errors1");
    /* Logs and Traces have no number at all - not "0". */
    expect(screen.getByTestId("rail-tab-logs")).toHaveTextContent(/^Logs$/);
    expect(screen.getByTestId("rail-tab-traces")).toHaveTextContent(/^Traces$/);
  });

  it("keeps Errors count-less before the exception fetch when the recording has no client error", () => {
    renderRail({
      signals: [makeSignal("network", 2000), makeSignal("console", 2500)],
    });

    expect(screen.getByTestId("rail-tab-errors")).toHaveTextContent(/^Errors$/);
  });

  it("shows matching/total on the tab badges while a search is active", () => {
    renderRail({ query: "status:>=400" });

    expect(screen.getByTestId("rail-tab-network")).toHaveTextContent(
      "Network1/1",
    );
    expect(screen.getByTestId("rail-tab-console")).toHaveTextContent(
      "Console0/1",
    );
    expect(screen.getByTestId("rail-tab-all")).toHaveTextContent("All1/4");
  });

  it("switches tabs with role=tab buttons and reports the change", () => {
    const result: RenderResult = renderRail();

    fireEvent.click(screen.getByTestId("rail-tab-network"));

    expect(result.tabs).toEqual(["network"]);
    expect(rowTitles()).toEqual(["rec:0:1"]);
    expect(screen.getByTestId("rail-tab-network")).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });

  /*
   * ux-01: the strip is a roving-tabindex tablist, so Tab reaches only the
   * selected tab. Without an arrow handler the other eight tabs could not
   * be reached from the keyboard at all - and the player's global map read
   * the arrows as +-5s seeks.
   */
  it("moves between tabs with the arrow keys, carrying focus", () => {
    const result: RenderResult = renderRail();
    const tablist: HTMLElement = screen.getByTestId("rail-tablist");

    fireEvent.keyDown(tablist, { key: "ArrowRight" });

    expect(result.tabs).toEqual(["console"]);
    expect(screen.getByTestId("rail-tab-console")).toHaveFocus();

    result.rerender({ activeTab: "console" });
    fireEvent.keyDown(tablist, { key: "ArrowLeft" });

    expect(result.tabs).toEqual(["console", "all"]);
    expect(screen.getByTestId("rail-tab-all")).toHaveFocus();
  });

  it("wraps at the ends and jumps with Home and End", () => {
    const result: RenderResult = renderRail();
    const tablist: HTMLElement = screen.getByTestId("rail-tablist");

    /* "all" is first: ArrowLeft wraps to the last tab. */
    fireEvent.keyDown(tablist, { key: "ArrowLeft" });

    expect(result.tabs).toEqual(["traces"]);

    result.rerender({ activeTab: "traces" });
    fireEvent.keyDown(tablist, { key: "Home" });

    expect(result.tabs).toEqual(["traces", "all"]);

    fireEvent.keyDown(tablist, { key: "End" });

    expect(result.tabs).toEqual(["traces", "all", "traces"]);
  });

  it("keeps the arrow keys away from the player's seek shortcuts", () => {
    const result: RenderResult = renderRail();

    /* fireEvent returns false when the handler called preventDefault. */
    const wasNotPrevented: boolean = fireEvent.keyDown(
      screen.getByTestId("rail-tablist"),
      { key: "ArrowRight" },
    );

    expect(wasNotPrevented).toBe(false);
    expect(result.seeks).toEqual([]);
  });

  it("renders the coverage note while chunks are still loading and hides it once all are in", () => {
    const result: RenderResult = renderRail({
      loadedChunkCount: 2,
      totalChunkCount: 9,
    });

    expect(screen.getByTestId("rail-coverage-note")).toHaveTextContent(
      "Recording rows come from 2 of 9 segments loaded so far",
    );

    result.rerender({ loadedChunkCount: 9, totalChunkCount: 9 });

    expect(screen.queryByTestId("rail-coverage-note")).not.toBeInTheDocument();
  });
});

/*
 * The idle pause (issue #4208): the two rows that say where the footage
 * stopped and started again are markers, so they list under All and Nav,
 * and they carry a glyph of their own so a viewer scanning the merged
 * stream finds the pause without reading every title.
 */
describe("ReplayRail recording pauses", () => {
  function pauseSignals(): Array<ReplaySignal> {
    return [
      fromTimelineEvent(
        {
          id: "rec:0:5",
          kind: "idle-pause",
          chunkIndex: 0,
          offsetMs: 10_000,
          idlePauseEdge: "paused",
          idleSinceUnixMs: START_UNIX_MS - 290_000,
          pausedAtUnixMs: START_UNIX_MS + 10_000,
        },
        { startTimeUnixMs: START_UNIX_MS },
      ),
      fromTimelineEvent(
        {
          id: "rec:1:0",
          kind: "idle-pause",
          chunkIndex: 1,
          offsetMs: 70_000,
          idlePauseEdge: "resumed",
          pausedAtUnixMs: START_UNIX_MS + 10_000,
          resumedAtUnixMs: START_UNIX_MS + 70_000,
          pausedAtOffsetMs: 10_000,
        },
        { startTimeUnixMs: START_UNIX_MS },
      ),
    ];
  }

  it("lists the pause and the resume under All and Nav, in time order", () => {
    const result: RenderResult = renderRail({
      signals: [...defaultSignals(), ...pauseSignals()],
    });

    expect(screen.getByTestId("rail-tab-all")).toHaveTextContent("All6");
    expect(screen.getByTestId("rail-tab-navigation")).toHaveTextContent("Nav3");
    expect(rowTitles()).toEqual([
      "rec:0:1",
      "rec:0:2",
      "rec:0:3",
      "rec:0:4",
      "rec:0:5",
      "rec:1:0",
    ]);

    result.rerender({ activeTab: "navigation" });

    expect(rowTitles()).toEqual(["rec:0:3", "rec:0:5", "rec:1:0"]);
  });

  it("reads each pause row out with its own glyph and its length", () => {
    renderRail({ signals: pauseSignals() });

    const buttons: Array<HTMLElement> = rows().map(
      (row: HTMLElement): HTMLElement => {
        return row.querySelector("[data-rail-row-body='true']") as HTMLElement;
      },
    );

    expect(buttons[0]!.getAttribute("aria-label")).toBe(
      "recording pause at 0:10.0: Recording paused: no input for 5m",
    );
    expect(buttons[1]!.getAttribute("aria-label")).toBe(
      "recording pause at 1:10.0: Recording resumed after 1m idle",
    );
    expect(buttons[0]).toHaveTextContent("‖");
  });

  it("gives only the pause markers the pause glyph", () => {
    const [paused] = pauseSignals();
    const hidden: ReplaySignal = fromTimelineEvent(
      {
        id: "rec:0:9",
        kind: "visibility",
        chunkIndex: 0,
        offsetMs: 1000,
        visibilityState: "hidden",
      },
      { startTimeUnixMs: START_UNIX_MS },
    );

    expect(glyphForSignal(paused!).label).toBe("‖");
    expect(glyphForSignal(paused!).description).toBe("recording pause");
    expect(glyphForSignal(hidden).label).toBe("#");
    expect(glyphForSignal(hidden).description).toBe("marker");
  });

  it("puts a capped run of pause rows' notice under Nav, where the rows are", () => {
    expect([...tabsWithTruncatedRecordingRows(["idle-pause"])].sort()).toEqual([
      "all",
      "navigation",
    ]);
  });
});

describe("ReplayRail playhead sync", () => {
  it("places the now divider between past and future rows and dims the future ones", () => {
    renderRail({ currentTimeMs: 3000 });

    const list: HTMLElement = screen.getByTestId("rail-list");
    const children: Array<Element> = Array.from(list.children);
    const dividerIndex: number = children.findIndex(
      (child: Element): boolean => {
        return child.getAttribute("data-testid") === "rail-now-divider";
      },
    );

    /* Two rows are at or before 3000ms (2000, 2500); the divider follows them. */
    expect(dividerIndex).toBe(2);
    expect(screen.getByTestId("rail-now-divider")).toHaveTextContent(
      "now 0:03.0",
    );

    const allRows: Array<HTMLElement> = rows();

    expect(allRows[0]).toHaveAttribute("data-future", "false");
    expect(allRows[1]).toHaveAttribute("data-future", "false");
    expect(allRows[2]).toHaveAttribute("data-future", "true");
    expect(allRows[3]).toHaveAttribute("data-future", "true");
  });

  it("marks the last row the playhead passed as active with aria-current", () => {
    renderRail({ currentTimeMs: 3000 });

    const active: HTMLElement = screen.getByTestId("rail-row-active");
    const activeRow: HTMLElement = active.closest(
      "[data-testid='rail-row']",
    ) as HTMLElement;

    expect(activeRow).toHaveAttribute("data-signal-id", "rec:0:2");
    expect(activeRow).toHaveAttribute("data-active", "true");
    expect(activeRow).toHaveAttribute("role", "listitem");
    expect(screen.getByTestId("rail-list")).toHaveAttribute("role", "list");

    /*
     * ux-13: the row's clickable surface is a real focusable button that
     * carries aria-current, not a bare div inside a role=option whose
     * children ARIA would have hidden.
     */
    const body: HTMLElement = within(activeRow).getByRole("button", {
      name: /TypeError|console|request|navigation|click/i,
    });

    expect(body.tagName).toBe("BUTTON");
    expect(body).toHaveAttribute("aria-current", "true");
  });

  it("puts the divider before the first row when nothing has happened yet", () => {
    renderRail({ currentTimeMs: 0 });

    const list: HTMLElement = screen.getByTestId("rail-list");

    expect(list.children[0]).toHaveAttribute("data-testid", "rail-now-divider");
    expect(screen.queryByTestId("rail-row-active")).not.toBeInTheDocument();
  });
});

describe("ReplayRail row click (scrubber-devtools-5)", () => {
  it("seeks one second before the row and selects it", () => {
    const result: RenderResult = renderRail();

    fireEvent.click(within(rows()[3] as HTMLElement).getByText(/TypeError/));

    expect(result.seeks).toEqual([8000]);
    expect(result.selections).toEqual(["rec:0:4"]);
  });

  it("keeps the clicked row active while the playhead sits in its pre-roll window", () => {
    const result: RenderResult = renderRail();

    fireEvent.click(within(rows()[3] as HTMLElement).getByText(/TypeError/));

    /* The player applies the seek and the selection. */
    result.rerender({ currentTimeMs: 8000, selectedSignalId: "rec:0:4" });

    const activeRow: HTMLElement = screen
      .getByTestId("rail-row-active")
      .closest("[data-testid='rail-row']") as HTMLElement;

    expect(activeRow).toHaveAttribute("data-signal-id", "rec:0:4");
    expect(activeRow).toHaveAttribute("data-selected", "true");
    expect(activeRow).toHaveAttribute("data-future", "false");
    /* The row before it is NOT the active one, which is what the old rule did. */
    expect(rows()[2]).toHaveAttribute("data-active", "false");
  });

  it("keeps a row between the playhead and the pre-roll-selected row dimmed as future", () => {
    /*
     * isFuture is "offset > playhead", NOT "after the active row": in the
     * selected row's pre-roll window the active row jumps ahead of the
     * playhead, and a row sitting between the two has not happened yet.
     */
    const signals: Array<ReplaySignal> = [
      ...defaultSignals(),
      makeSignal("console", 8500, { id: "rec:0:5", title: "between" }),
    ];
    const result: RenderResult = renderRail({ signals: signals });

    fireEvent.click(within(rows()[4] as HTMLElement).getByText(/TypeError/));

    result.rerender({ currentTimeMs: 8000, selectedSignalId: "rec:0:4" });

    const allRows: Array<HTMLElement> = rows();

    expect(rowTitles()).toEqual([
      "rec:0:1",
      "rec:0:2",
      "rec:0:3",
      "rec:0:5",
      "rec:0:4",
    ]);
    expect(allRows[2]).toHaveAttribute("data-future", "false");
    expect(allRows[2]).toHaveAttribute("data-active", "false");
    /* 8500 > 8000: still ahead of the playhead even though the active row is past it. */
    expect(allRows[3]).toHaveAttribute("data-future", "true");
    expect(allRows[3]).toHaveAttribute("data-active", "false");
    expect(allRows[4]).toHaveAttribute("data-active", "true");
    expect(allRows[4]).toHaveAttribute("data-selected", "true");
    expect(allRows[4]).toHaveAttribute("data-future", "false");
  });

  it("keeps the trace link on a row across playhead ticks", () => {
    const traceViewCalls: Array<string> = [];
    const result: RenderResult = renderRail({
      currentTimeMs: 1000,
      links: {
        traceView: (traceId: string): Route => {
          traceViewCalls.push(traceId);

          return new Route(`/dashboard/p/traces/${traceId}`);
        },
      },
    });

    const row: HTMLElement = rows()[0] as HTMLElement;
    const href: string | null =
      within(row).getByText("trace").closest("a")?.getAttribute("href") ?? null;

    expect(href).not.toBeNull();
    expect(href).toContain(TRACE_ID);

    /*
     * Ticks across the row's own offset (2000ms), so the run also covers
     * the moment isFuture flips: the row must keep its element and its
     * link identity through the flip, not be rebuilt by it.
     */
    for (let tick: number = 1; tick <= 30; tick++) {
      result.rerender({ currentTimeMs: 1000 + tick * 40 });
    }

    const sameRow: HTMLElement = rows()[0] as HTMLElement;

    expect(sameRow).toBe(row);
    expect(
      within(sameRow).getByText("trace").closest("a")?.getAttribute("href"),
    ).toBe(href);
    expect(sameRow).toHaveAttribute("data-future", "false");

    /*
     * The route is built once per rows/links change, not once per row per
     * tick. Without that, every trace-linked row got a fresh
     * `{ route, label }` object on every publish - defeating the row's
     * own memo and building a Route each time - and the element identity
     * above would still have held, because React keys the rows by signal
     * id. So the count is the assertion that can actually fail.
     */
    expect(traceViewCalls.length).toBeLessThanOrEqual(2);
  });

  it("expands the detail under the selected row and closes it from the detail", () => {
    const result: RenderResult = renderRail({ selectedSignalId: "rec:0:4" });

    const detail: HTMLElement = screen.getByTestId("rail-detail");

    expect(detail).toHaveAttribute("data-signal-kind", "client-error");
    expect(detail).toHaveTextContent("app.js:12:5");

    fireEvent.click(screen.getByLabelText("Close detail"));

    expect(result.selections).toEqual([null]);
  });

  it("keeps the trace link a sibling of the seek button, never nested inside it", () => {
    renderRail();

    const row: HTMLElement = rows()[0] as HTMLElement;
    const link: HTMLElement = within(row).getByText("trace");
    const seek: HTMLElement = within(row).getByLabelText(/^Seek to/);

    expect(link.closest("a")).not.toBeNull();
    expect(seek.tagName.toLowerCase()).toBe("button");
    expect(seek.contains(link)).toBe(false);
    expect(link.closest("button")).toBeNull();
    expect(link.closest("a")?.parentElement).toBe(seek.parentElement);
  });

  it("the seek hover action seeks without changing the selection", () => {
    const result: RenderResult = renderRail();

    fireEvent.click(
      within(rows()[1] as HTMLElement).getByLabelText(/^Seek to/),
    );

    expect(result.seeks).toEqual([1500]);
    expect(result.selections).toEqual([]);
  });
});

describe("ReplayRail follow (scrubber-devtools-6)", () => {
  it("turns follow off on a wheel inside the list and offers to resume", () => {
    const result: RenderResult = renderRail();

    expect(screen.queryByTestId("rail-resume-follow")).not.toBeInTheDocument();

    fireEvent.wheel(screen.getByTestId("rail-list"), { deltaY: 40 });

    expect(result.follows).toEqual([false]);
    expect(screen.getByTestId("rail-resume-follow")).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("rail-resume-follow"));

    expect(result.follows).toEqual([false, true]);
    expect(screen.queryByTestId("rail-resume-follow")).not.toBeInTheDocument();
  });

  it("re-anchors the divider after a seek while paused, not only while playing", () => {
    const result: RenderResult = renderRail({
      currentTimeMs: 0,
      isPlaying: false,
    });
    const list: HTMLElement = screen.getByTestId("rail-list");

    Object.defineProperty(list, "clientHeight", {
      configurable: true,
      value: 100,
    });

    let scrollTop: number = 0;

    Object.defineProperty(list, "scrollTop", {
      configurable: true,
      get: (): number => {
        return scrollTop;
      },
      set: (value: number): void => {
        scrollTop = value;
      },
    });

    const divider: HTMLElement = screen.getByTestId("rail-now-divider");

    Object.defineProperty(divider, "offsetTop", {
      configurable: true,
      value: 500,
    });

    /* A marker click while paused moves the playhead past three rows. */
    result.rerender({ currentTimeMs: 5000, isPlaying: false });

    /* offsetTop (500) - 40% of the list height (40) = 460. */
    expect(scrollTop).toBe(460);
  });

  it("offers Jump to now when following is off and the divider is off-screen", () => {
    renderRail({ follow: false, currentTimeMs: 3000 });

    const list: HTMLElement = screen.getByTestId("rail-list");
    const divider: HTMLElement = screen.getByTestId("rail-now-divider");

    Object.defineProperty(list, "clientHeight", {
      configurable: true,
      value: 100,
    });
    Object.defineProperty(list, "scrollTop", {
      configurable: true,
      value: 900,
      writable: true,
    });
    Object.defineProperty(divider, "offsetTop", {
      configurable: true,
      value: 50,
    });

    fireEvent.scroll(list);

    expect(screen.getByTestId("rail-jump-to-now")).toBeInTheDocument();
    /* Resume is offered too, but Jump to now must not turn following on. */
    expect(screen.getByTestId("rail-resume-follow")).toBeInTheDocument();
  });
});

describe("ReplayRail keyboard and stepping", () => {
  it("] and [ step through the rows of the current tab, seeking and selecting", () => {
    const result: RenderResult = renderRail({ currentTimeMs: 3000 });

    /* The playhead is on row 1 (2500ms); next is the navigation at 4000. */
    fireEvent.keyDown(screen.getByTestId("rail-list"), { key: "]" });

    expect(result.seeks).toEqual([3000]);
    expect(result.selections).toEqual(["rec:0:3"]);

    /* From the selected row, previous is the console row at 2500. */
    result.rerender({ currentTimeMs: 3000, selectedSignalId: "rec:0:3" });
    fireEvent.keyDown(screen.getByTestId("rail-list"), { key: "[" });

    expect(result.seeks).toEqual([3000, 1500]);
    expect(result.selections).toEqual(["rec:0:3", "rec:0:2"]);
  });

  it("stepping stays inside the current tab", () => {
    const result: RenderResult = renderRail({
      currentTimeMs: 0,
      activeTab: "console",
    });

    /* Only one console row; next lands on it, next again has nowhere to go. */
    expect(result.handle.current?.stepSignal(1)?.id).toBe("rec:0:2");

    result.rerender({
      currentTimeMs: 1500,
      activeTab: "console",
      selectedSignalId: "rec:0:2",
    });

    expect(result.handle.current?.stepSignal(1)).toBeNull();
    expect(result.seeks).toEqual([1500]);
  });

  it("j/k move the selection without seeking, Enter seeks to it, Escape clears it", () => {
    const result: RenderResult = renderRail({ currentTimeMs: 3000 });
    const list: HTMLElement = screen.getByTestId("rail-list");

    fireEvent.keyDown(list, { key: "j" });

    expect(result.selections).toEqual(["rec:0:3"]);
    expect(result.seeks).toEqual([]);

    result.rerender({ currentTimeMs: 3000, selectedSignalId: "rec:0:3" });
    fireEvent.keyDown(list, { key: "Enter" });

    expect(result.seeks).toEqual([3000]);

    fireEvent.keyDown(list, { key: "Escape" });

    expect(result.selections).toEqual(["rec:0:3", null]);
  });

  /*
   * ux-13: the row's primary surface is a real button, so a keyboard user
   * can reach and activate it - the old role=option row body was a bare
   * div with an onClick and no tab stop at all. Exactly one row is in the
   * Tab order, and j/k carry focus with the selection.
   */
  it("gives the rows a focusable body button with one tab stop, and moves focus with j/k", () => {
    const result: RenderResult = renderRail({
      currentTimeMs: 3000,
      selectedSignalId: "rec:0:2",
    });

    const bodies: Array<HTMLElement> = rows().map((row: HTMLElement) => {
      return row.querySelector("[data-rail-row-body='true']") as HTMLElement;
    });

    expect(
      bodies.every((body: HTMLElement): boolean => {
        return body.tagName === "BUTTON";
      }),
    ).toBe(true);
    expect(
      bodies.filter((body: HTMLElement): boolean => {
        return body.getAttribute("tabindex") === "0";
      }),
    ).toHaveLength(1);
    /* The selected row is the tab stop, and says its detail is open. */
    expect(bodies[1]).toHaveAttribute("tabindex", "0");
    expect(bodies[1]).toHaveAttribute("aria-expanded", "true");
    expect(bodies[0]).toHaveAttribute("aria-expanded", "false");

    (bodies[1] as HTMLElement).focus();
    fireEvent.keyDown(screen.getByTestId("rail-list"), { key: "j" });

    expect(result.selections).toEqual(["rec:0:3"]);

    result.rerender({ currentTimeMs: 3000, selectedSignalId: "rec:0:3" });

    expect(
      (rows()[2] as HTMLElement).querySelector("[data-rail-row-body='true']"),
    ).toHaveFocus();
  });

  it("leaves Enter to the row control that has focus", () => {
    const result: RenderResult = renderRail({
      currentTimeMs: 3000,
      selectedSignalId: "rec:0:1",
    });

    /* The hover Seek button of a DIFFERENT row than the selected one. */
    const seekButton: HTMLElement = within(
      rows()[3] as HTMLElement,
    ).getByLabelText(/^Seek to /);

    seekButton.focus();

    const wasNotPrevented: boolean = fireEvent.keyDown(seekButton, {
      key: "Enter",
    });

    /* The list must not swallow it and seek the SELECTED row instead. */
    expect(wasNotPrevented).toBe(true);
    expect(result.seeks).toEqual([]);

    fireEvent.click(seekButton);

    expect(result.seeks).toEqual([8000]);
  });

  it("the handle reveals a signal on another tab by switching to it", () => {
    const result: RenderResult = renderRail({
      currentTimeMs: 0,
      activeTab: "console",
    });

    let revealed: boolean | undefined = undefined;

    act((): void => {
      revealed = result.handle.current?.revealSignal("rec:0:1");
    });

    expect(revealed).toBe(true);
    expect(result.tabs).toEqual(["network"]);
    expect(result.selections).toEqual(["rec:0:1"]);
    expect(result.seeks).toEqual([1000]);
    act((): void => {
      revealed = result.handle.current?.revealSignal("rec:9:9");
    });

    expect(revealed).toBe(false);
  });

  /*
   * integration-003: a "view the session here" link from a span carries
   * the id of the span that was CLICKED, but the Traces tab keys its rows
   * by the ROOT span, so ?signal=span:<child> selected nothing at all.
   */
  it("reveals a trace row from any span id it contains, at that span's moment", () => {
    const trace: ReplaySignal = makeSignal("span", 4000, {
      id: "span:root-a",
      title: "GET /api/orders",
      links: { traceId: TRACE_ID, spanId: "root-a" },
      detail: {
        traceId: TRACE_ID,
        rootSpanId: "root-a",
        rootName: "GET /api/orders",
        serviceId: null,
        serviceName: "orders-svc",
        durationMs: 900,
        spanCount: 2,
        errorSpanCount: 0,
        hasError: false,
        startUnixMs: START_UNIX_MS + 4000,
        baselineOffsetMs: 4000,
        isWaterfallTruncated: false,
        spans: [
          {
            spanId: "root-a",
            parentSpanId: null,
            name: "GET /api/orders",
            serviceName: "orders-svc",
            depth: 0,
            startOffsetMs: 0,
            durationMs: 900,
            hasError: false,
            sessionOffsetMs: 4000,
          },
          {
            spanId: "child-b",
            parentSpanId: "root-a",
            name: "SELECT orders",
            serviceName: "orders-svc",
            depth: 1,
            startOffsetMs: 300,
            durationMs: 200,
            hasError: false,
            sessionOffsetMs: 4300,
          },
        ],
      },
    });

    const result: RenderResult = renderRail({
      signals: [trace],
      currentTimeMs: 0,
      activeTab: "console",
    });

    let revealed: boolean | undefined = undefined;

    act((): void => {
      revealed = result.handle.current?.revealSignal("span:child-b");
    });

    expect(revealed).toBe(true);
    expect(result.tabs).toEqual(["traces"]);
    expect(result.selections).toEqual(["span:root-a"]);
    /* The child's own moment, one second early like every rail seek. */
    expect(result.seeks).toEqual([3300]);
  });

  it("selectSignal selects without moving the playhead", () => {
    const result: RenderResult = renderRail({
      currentTimeMs: 0,
      activeTab: "console",
    });

    let selected: boolean | undefined = undefined;

    act((): void => {
      selected = result.handle.current?.selectSignal("rec:0:1");
    });

    expect(selected).toBe(true);
    expect(result.tabs).toEqual(["network"]);
    expect(result.selections).toEqual(["rec:0:1"]);
    expect(result.seeks).toEqual([]);
  });

  it("/ handler focuses the search box through the handle", () => {
    const result: RenderResult = renderRail();

    act((): void => {
      result.handle.current?.focusSearch();
    });

    expect(screen.getByTestId("rail-search-input")).toHaveFocus();
  });
});

describe("ReplayRail filtering", () => {
  it("clears event search from its visible action and restores keyboard focus", () => {
    const result: RenderResult = renderRail();
    const search: HTMLElement = screen.getByTestId("rail-search-input");

    expect(
      screen.queryByRole("button", { name: "Clear event search" }),
    ).not.toBeInTheDocument();
    fireEvent.change(search, { target: { value: "status:>=400" } });
    expect(rowTitles()).toEqual(["rec:0:1"]);
    fireEvent.click(screen.getByRole("button", { name: "Clear event search" }));

    expect(result.queries).toEqual(["status:>=400", ""]);
    expect(search).toHaveValue("");
    expect(search).toHaveFocus();
    expect(rowTitles()).toEqual(["rec:0:1", "rec:0:2", "rec:0:3", "rec:0:4"]);
    expect(
      screen.queryByRole("button", { name: "Clear event search" }),
    ).not.toBeInTheDocument();
  });

  it("clearing text preserves the selected event type and quick filter", () => {
    renderRail({ activeTab: "network" });
    fireEvent.click(screen.getByTestId("rail-chip-network-2xx"));
    fireEvent.change(screen.getByTestId("rail-search-input"), {
      target: { value: "checkout" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Clear event search" }));

    expect(screen.getByTestId("rail-tab-network")).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.getByTestId("rail-chip-network-2xx")).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(rows()).toHaveLength(0);
  });

  it("places collapse in the Events header only when a collapse action is supplied", () => {
    const collapse: MockFunction = getJestMockFunction();
    const result: RenderResult = renderRail({ onCollapse: collapse });
    expect(screen.getByRole("heading", { name: "Events" })).toBeInTheDocument();
    fireEvent.click(
      screen.getByRole("button", { name: "Collapse the events rail" }),
    );
    expect(collapse).toHaveBeenCalledTimes(1);
    result.rerender({ onCollapse: undefined });
    expect(
      screen.queryByRole("button", { name: "Collapse the events rail" }),
    ).not.toBeInTheDocument();
  });

  it("filters rows by query tokens and reports the query", () => {
    const result: RenderResult = renderRail();

    fireEvent.change(screen.getByTestId("rail-search-input"), {
      target: { value: "status:>=400" },
    });

    expect(result.queries).toEqual(["status:>=400"]);
    expect(rowTitles()).toEqual(["rec:0:1"]);
  });

  it("chips narrow the current tab and clear together with the query", () => {
    renderRail({ activeTab: "network" });

    fireEvent.click(screen.getByTestId("rail-chip-network-2xx"));

    expect(rows()).toHaveLength(0);
    expect(screen.getByTestId("rail-empty")).toHaveTextContent(
      "No requests match this filter",
    );

    fireEvent.click(screen.getByText("Clear filters"));

    expect(rows()).toHaveLength(1);
  });

  it("the ±30s scope keeps only rows near the playhead", () => {
    renderRail({
      currentTimeMs: 2000,
      signals: [
        makeSignal("console", 1000, { id: "rec:0:1" }),
        makeSignal("console", 50_000, { id: "rec:3:2" }),
      ],
    });

    fireEvent.click(
      screen.getByRole("button", {
        name: "Scope: within 30\u00A0seconds of the playhead",
      }),
    );

    expect(rowTitles()).toEqual(["rec:0:1"]);
  });

  it("collapses consecutive identical rows into one with a repeat count", () => {
    renderRail({
      signals: [
        makeSignal("console", 1000, { id: "rec:0:1", title: "render loop" }),
        makeSignal("console", 1100, { id: "rec:0:2", title: "render loop" }),
        makeSignal("console", 1200, { id: "rec:0:3", title: "render loop" }),
        makeSignal("console", 1300, { id: "rec:0:4", title: "other" }),
      ],
    });

    expect(rows()).toHaveLength(2);
    expect(rows()[0]).toHaveTextContent("×3");
    expect(screen.getByTestId("rail-tab-console")).toHaveTextContent(
      "Console4",
    );
  });
});

describe("ReplayRail telemetry tabs", () => {
  it("fetches logs on first open and counts them once loaded", async () => {
    const { store, calls } = makeStore({
      logs: [makeLog("aaaaaaaaaaaaaaaaaaaaaaaa", 5000, "charge failed")],
    });
    const result: RenderResult = renderRail({ backendStore: store });

    expect(calls).toEqual([]);

    fireEvent.click(screen.getByTestId("rail-tab-logs"));

    await waitFor((): void => {
      expect(screen.getByTestId("rail-tab-logs")).toHaveTextContent("Logs1");
    });

    /*
     * The log read, then the grouped span read that supplies the
     * session's trace ids; it found none, so no trace-id log read followed.
     */
    expect(calls).toEqual(["log", "span"]);
    expect(rows()).toHaveLength(1);
    expect(rows()[0]).toHaveTextContent("[ERROR] charge failed");
    /* Server-stamped rows carry the alignment note in the header. */
    expect(screen.getByTestId("rail-alignment-note")).toHaveTextContent(
      /unanchored/,
    );

    /* Switching back does not refetch a finalized session. */
    fireEvent.click(screen.getByTestId("rail-tab-all"));
    expect(calls).toEqual(["log", "span"]);
    expect(result.tabs).toEqual(["logs", "all"]);
  });

  it("names the missing permission on a locked tab", async () => {
    const { store } = makeStore({
      reject: {
        log: new HTTPErrorResponse(403, { message: "Forbidden" }, {}),
      },
    });

    renderRail({ backendStore: store, activeTab: "logs" });

    await waitFor((): void => {
      expect(store.getSnapshot().slots.log.status).toBe("locked");
    });

    const permission: string = store.getSnapshot().slots.log
      .lockedPermission as string;

    expect(permission.length).toBeGreaterThan(0);
    expect(screen.getByTestId("rail-empty")).toHaveTextContent(
      `Your role lacks "${permission}"`,
    );
    expect(screen.getByTestId("rail-empty")).toHaveTextContent(
      "Backend logs are locked",
    );
  });

  it("loads every telemetry kind immediately once footage has expired", async () => {
    const { store, calls } = makeStore({});

    renderRail({ backendStore: store, isExpiredFootage: true, signals: [] });

    /* Three row reads plus one grouped span read shared by logs and exceptions. */
    await waitFor((): void => {
      expect(calls.length).toBe(4);
    });

    expect(new Set(calls)).toEqual(new Set(["log", "span", "exception"]));
    expect(screen.getByTestId("rail-empty")).toHaveTextContent(
      "Signals expired with the footage",
    );
  });

  it("offers a retry when a fetch fails", async () => {
    const { store, calls } = makeStore({
      reject: { log: new HTTPErrorResponse(502, { message: "bad" }, {}) },
    });

    renderRail({ backendStore: store, activeTab: "logs" });

    await waitFor((): void => {
      expect(store.getSnapshot().slots.log.status).toBe("error");
    });

    expect(screen.getByTestId("rail-empty")).toHaveTextContent(/HTTP 502/);
    expect(screen.getAllByText(/HTTP 502/)).toHaveLength(1);

    fireEvent.click(screen.getByText("Retry"));

    /* The retry reuses the finalized session's grouped span read. */
    await waitFor((): void => {
      expect(calls).toEqual(["log", "span", "log"]);
    });
  });

  /*
   * Review round 2: the trace-id read is the only read that finds OTLP
   * logs, and its failure used to publish a ready slot - "No backend logs
   * matched this session", no Retry, until a page reload.
   */
  it("keeps the session read's rows beside a Retry when only the trace-id read fails", async () => {
    const { store, calls } = makeTraceJoinStore({
      sessionLogs: [makeLog("aaaaaaaaaaaaaaaaaaaaaaaa", 5000, "stamped log")],
      sessionTraceIds: [TRACE_ID],
      rejectTraceRead: new HTTPErrorResponse(502, { message: "bad" }, {}),
    });

    renderRail({ backendStore: store, activeTab: "logs" });

    await waitFor((): void => {
      expect(store.getSnapshot().slots.log.status).toBe("error");
    });

    expect(rows()).toHaveLength(1);
    expect(rows()[0]).toHaveTextContent("stamped log");
    expect(
      screen.getByText(
        "Some linked backend logs did not load (HTTP 502). Retry.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("rail-empty")).not.toBeInTheDocument();

    fireEvent.click(screen.getByText("Retry"));

    await waitFor((): void => {
      expect(
        calls.filter((call: string): boolean => {
          return call === "log-by-trace";
        }),
      ).toHaveLength(2);
    });
  });

  it("says the logs did not load, with a Retry, when the session read is empty and the trace-id read fails", async () => {
    const { store } = makeTraceJoinStore({
      sessionTraceIds: [TRACE_ID],
      rejectTraceRead: new HTTPErrorResponse(504, { message: "timeout" }, {}),
    });

    renderRail({ backendStore: store, activeTab: "logs" });

    await waitFor((): void => {
      expect(store.getSnapshot().slots.log.status).toBe("error");
    });

    const empty: HTMLElement = screen.getByTestId("rail-empty");

    expect(empty).toHaveTextContent("Backend logs did not load");
    expect(empty).toHaveTextContent(
      "Some linked backend logs did not load (HTTP 504). Retry.",
    );
    expect(empty).not.toHaveTextContent("No backend logs matched");
    expect(within(empty).getByText("Retry")).toBeInTheDocument();
  });

  /*
   * Review round 2: a session with more traces than one trace-id read
   * names used to show an exact count and no notice.
   */
  it("marks the count and names the cause when the session's trace ids were capped", async () => {
    const { store } = makeTraceJoinStore({
      traceLogs: [makeLog("bbbbbbbbbbbbbbbbbbbbbbbb", 5000, "joined log")],
      sessionTraceIds: [TRACE_ID],
      sessionTraceIdsHasMore: true,
    });

    renderRail({ backendStore: store, activeTab: "logs", scope: "session" });

    await waitFor((): void => {
      expect(screen.getByTestId("rail-tab-logs")).toHaveTextContent("Logs1+");
    });

    const notice: HTMLElement = screen.getByTestId("rail-slot-truncated");

    expect(notice).toHaveTextContent(
      "This session has more traces than one fetch names, so the rows of some of its traces were not fetched; the scope defaults to ±30s around the playhead",
    );
    expect(notice).not.toHaveTextContent("Only the first");
  });

  it("keeps the row-cap wording for a slot that hit the row cap", async () => {
    const logs: Array<Log> = [];

    for (let i: number = 0; i < 500; i++) {
      logs.push(
        makeLog(i.toString(16).padStart(24, "0"), 1000 + i, `row ${i}`),
      );
    }

    const { store } = makeStore({ logs: logs });

    renderRail({ backendStore: store, activeTab: "logs", scope: "session" });

    await waitFor((): void => {
      expect(screen.getByTestId("rail-slot-truncated")).toHaveTextContent(
        "Only the first 500 rows were fetched; the scope defaults to ±30s",
      );
    });

    expect(screen.getByTestId("rail-tab-badge-logs")).toHaveTextContent("500+");
    expect(screen.getByTestId("rail-tab-badge-logs")).toHaveAttribute(
      "title",
      "The first 500 rows; the fetch was capped",
    );
  });

  /*
   * Review round 3: the notice named the id cap, but the badge's tooltip
   * still described the row cap ("The first N rows").
   */
  it("gives an id-capped tab's badge the notice's cause, not the row cap's", async () => {
    const { store } = makeTraceJoinStore({
      traceLogs: [makeLog("bbbbbbbbbbbbbbbbbbbbbbbb", 5000, "joined log")],
      sessionTraceIds: [TRACE_ID],
      sessionTraceIdsHasMore: true,
    });

    renderRail({ backendStore: store, activeTab: "logs", scope: "session" });

    await waitFor((): void => {
      expect(screen.getByTestId("rail-tab-logs")).toHaveTextContent("Logs1+");
    });

    const title: string =
      screen.getByTestId("rail-tab-badge-logs").getAttribute("title") || "";

    expect(title).toContain(
      "this session has more traces than one fetch names, so the rows of some of its traces were not fetched",
    );
    expect(title).not.toContain("The first");
  });

  /*
   * Review round 3: a failed trace-id read left an error slot whose count
   * the badge still showed as the whole answer - "Logs 0" when nothing
   * loaded (the backend "has no logs"), "Logs 1" when only read A did.
   */
  it("badges a partly failed fetch's rows as a lower bound", async () => {
    const { store } = makeTraceJoinStore({
      sessionLogs: [makeLog("aaaaaaaaaaaaaaaaaaaaaaaa", 5000, "stamped log")],
      sessionTraceIds: [TRACE_ID],
      rejectTraceRead: new HTTPErrorResponse(502, { message: "bad" }, {}),
    });

    renderRail({ backendStore: store, activeTab: "all" });

    await act(async (): Promise<void> => {
      await store.load("log");
    });

    expect(store.getSnapshot().slots.log.status).toBe("error");
    expect(screen.getByTestId("rail-tab-logs")).toHaveTextContent("Logs1+");
    expect(screen.getByTestId("rail-tab-badge-logs")).toHaveAttribute(
      "title",
      "1 loaded; some rows did not load",
    );
  });

  it("claims no count when a partly failed fetch loaded nothing", async () => {
    const { store } = makeTraceJoinStore({
      sessionTraceIds: [TRACE_ID],
      rejectTraceRead: new HTTPErrorResponse(504, { message: "timeout" }, {}),
    });

    renderRail({ backendStore: store, activeTab: "all" });

    await act(async (): Promise<void> => {
      await store.load("log");
    });

    expect(store.getSnapshot().slots.log.status).toBe("error");
    expect(store.getSnapshot().slots.log.rowCount).toBe(0);
    expect(screen.getByTestId("rail-tab-logs")).toHaveTextContent(/^Logs$/);
    expect(screen.queryByTestId("rail-tab-badge-logs")).not.toBeInTheDocument();
  });

  /*
   * Review round 3: the rail ticked refreshIfDue every 60 s against a 60 s
   * age, so a tab opened between ticks - or any read latency - made the
   * next tick miss and the refresh ran every two minutes.
   */
  it("re-reads a live session's open tab about a minute after the first read, even when it was opened between ticks and reads take time", async () => {
    jest.useFakeTimers({
      doNotFake: ["performance", "hrtime", "nextTick", "queueMicrotask"],
    });

    try {
      const t0: number = Date.now();
      const reads: Array<number> = [];
      const store: ReplayBackendSignalsStore = new ReplayBackendSignalsStore({
        sessionId: SESSION_ID,
        startTimeUnixMs: START_UNIX_MS,
        endTimeUnixMs: null,
        isFinalized: false,
        isRecordingLive: true,
        fetchList: <T extends AnalyticsBaseModel>(
          _request: ReplayBackendListRequest<T>,
        ): Promise<ListResult<T>> => {
          reads.push(Date.now() - t0);

          return new Promise<ListResult<T>>(
            (resolve: (value: ListResult<T>) => void): void => {
              setTimeout((): void => {
                resolve(listResult<T>([]));
              }, 300);
            },
          );
        },
      });

      renderRail({ backendStore: store, isFinalized: false });

      const advance: (ms: number) => Promise<void> = async (
        ms: number,
      ): Promise<void> => {
        for (let elapsed: number = 0; elapsed < ms; elapsed += 100) {
          await act(async (): Promise<void> => {
            jest.advanceTimersByTime(100);
          });
        }
      };

      /* Opened 7 s in: between two ticks of any interval started at mount. */
      await advance(7_000);
      fireEvent.click(screen.getByTestId("rail-tab-traces"));
      await advance(1_000);

      expect(reads).toHaveLength(1);

      /*
       * One interval plus a 5 s tick plus the latency, spelled out so a
       * longer tick cannot loosen it. A rail ticking every 60 s read again
       * only at 120 s here.
       */
      const oneRefreshLateMs: number =
        REPLAY_BACKEND_SIGNALS_LIVE_REFRESH_MS + 5_000 + 300;

      await advance(oneRefreshLateMs);

      expect(reads).toHaveLength(2);
      expect((reads[1] as number) - (reads[0] as number)).toBeLessThanOrEqual(
        oneRefreshLateMs,
      );

      cleanup();
      store.dispose();
    } finally {
      jest.useRealTimers();
    }
  });
});

/*
 * #12692: a live session's rail asks its store whether a refresh is due
 * every 5 seconds only while its tab is shown. It asked on a setInterval of
 * its own, 720 times an hour in a tab left hidden, every due answer a round
 * of telemetry reads.
 */
describe("ReplayRail live refresh while the tab is hidden", () => {
  const HOUR_MS: number = 60 * 60 * 1000;

  let store: ReplayBackendSignalsStore;

  beforeEach(() => {
    jest.useFakeTimers();
    tickOnTheInterval();

    store = new ReplayBackendSignalsStore({
      sessionId: SESSION_ID,
      startTimeUnixMs: START_UNIX_MS,
      endTimeUnixMs: null,
      isFinalized: false,
      isRecordingLive: true,
      fetchList: async <T extends AnalyticsBaseModel>(): Promise<
        ListResult<T>
      > => {
        return listResult<T>([]);
      },
    });
  });

  afterEach(() => {
    cleanup();
    store.dispose();
    jest.useRealTimers();
    jest.restoreAllMocks();
    resetTabVisibility();
  });

  it("hidden for an hour it asks nothing; shown again, once at once, and again 5 seconds later", async () => {
    const asks: ReturnType<typeof jest.spyOn> = jest.spyOn(
      store,
      "refreshIfDue",
    );

    renderRail({ backendStore: store, isFinalized: false });

    await advance(REPLAY_BACKEND_SIGNALS_REFRESH_TICK_MS);
    expect(asks).toHaveBeenCalledTimes(1);

    await setTabVisibility("hidden");
    await advance(HOUR_MS);
    expect(asks).toHaveBeenCalledTimes(1);

    await setTabVisibility("visible");
    expect(asks).toHaveBeenCalledTimes(2);

    await advance(REPLAY_BACKEND_SIGNALS_REFRESH_TICK_MS - 1_000);
    expect(asks).toHaveBeenCalledTimes(2);
    await advance(1_000);
    expect(asks).toHaveBeenCalledTimes(3);
  });

  it("an ask whose reads outlast the tick is left to finish: no ask starts on top of it", async () => {
    const held: Deferred<Array<ReplayBackendSignalKind>> =
      deferred<Array<ReplayBackendSignalKind>>();
    const asks: ReturnType<typeof jest.spyOn> = jest
      .spyOn(store, "refreshIfDue")
      .mockImplementation((): Promise<Array<ReplayBackendSignalKind>> => {
        return held.promise;
      });

    renderRail({ backendStore: store, isFinalized: false });

    await advance(REPLAY_BACKEND_SIGNALS_REFRESH_TICK_MS);
    expect(asks).toHaveBeenCalledTimes(1);

    // Half a minute goes by while its reads run: not an ask among them.
    await advance(6 * REPLAY_BACKEND_SIGNALS_REFRESH_TICK_MS);
    expect(asks).toHaveBeenCalledTimes(1);

    await act(async () => {
      held.resolve([]);
    });

    // The next tick asks once more, not the six it skipped.
    await advance(REPLAY_BACKEND_SIGNALS_REFRESH_TICK_MS);
    expect(asks).toHaveBeenCalledTimes(2);
  });

  it("a finalized session's rail asks nothing, shown or not", async () => {
    const asks: ReturnType<typeof jest.spyOn> = jest.spyOn(
      store,
      "refreshIfDue",
    );

    renderRail({ backendStore: store, isFinalized: true });

    await advance(HOUR_MS);
    expect(asks).not.toHaveBeenCalled();
  });
});

describe("ReplayRail empty copy", () => {
  it("explains why each tab is empty rather than saying nothing", () => {
    const cases: Array<[ReplayRailTabId, string]> = [
      ["console", "No console output was recorded in the loaded footage"],
      ["network", "No requests were recorded in the loaded footage"],
      ["logs", "No backend logs matched this session"],
      ["traces", "No backend traces matched this session"],
    ];

    for (const [tabId, expected] of cases) {
      const copy: {
        title: string;
        detail: string;
        snippet?: string | undefined;
      } = getRailEmptyCopy({
        tabId: tabId,
        isFiltering: false,
        hadRowsBeforeFilter: false,
        slot:
          tabId === "logs" || tabId === "traces"
            ? {
                status: "ready",
                rowCount: 0,
                isTruncated: false,
                fetchedAtUnixMs: START_UNIX_MS,
              }
            : null,
        isExpiredFootage: false,
        recorderCapabilities: null,
        hasLoadedFootage: true,
      });

      expect(copy.title).toBe(expected);
      expect(copy.detail.length).toBeGreaterThan(20);
    }
  });

  /*
   * Issue #3979: backend rows reach a recording with no customer code. The
   * recorder carries the session id on same-origin requests (tracestate),
   * ingest stamps it and the rail joins logs by trace id. The empty tabs
   * used to prescribe an onSessionChange snippet plus server-side work;
   * they now explain the automatic path and name the one step that is
   * still the customer's: listing an API on another origin.
   */
  for (const tabId of ["logs", "traces"] as Array<ReplayRailTabId>) {
    for (const isMobileReplay of [undefined, false]) {
      it(`explains the automatic link and the cross-origin step on ${tabId} of a web recording (isMobileReplay ${String(isMobileReplay)}), with no manual snippet`, () => {
        renderRail({
          signals: [],
          activeTab: tabId,
          backendStore: null,
          isMobileReplay: isMobileReplay,
        });

        const empty: HTMLElement = screen.getByTestId("rail-empty");

        expect(empty).toHaveAttribute("data-tab", tabId);
        expect(empty).toHaveTextContent("own origin");
        expect(empty).toHaveTextContent("automatically");
        expect(empty).toHaveTextContent("Trace propagation origins");
        expect(empty).toHaveTextContent("Access-Control-Allow-Headers");
        expect(empty).toHaveTextContent("by trace id");

        /* Nothing to paste: no code block, no manual hook, no server step. */
        expect(empty.querySelector("pre")).toBeNull();
        expect(empty).not.toHaveTextContent("onSessionChange");
        expect(empty).not.toHaveTextContent("resource.attributes");
        expect(empty).not.toHaveTextContent("baggage");
        expect(empty).not.toHaveTextContent(/server side/i);
        expect(empty).not.toHaveTextContent("React Native");
      });
    }

    /*
     * Review round 2: the application can turn the same-origin link off
     * (the documented fix for a redirect that drops the headers); the copy
     * must not promise a link the switch removed.
     */
    it(`qualifies the automatic link on ${tabId} with the Same-origin trace propagation switch`, () => {
      renderRail({ signals: [], activeTab: tabId, backendStore: null });

      const empty: HTMLElement = screen.getByTestId("rail-empty");

      expect(REPLAY_RAIL_SAME_ORIGIN_SWITCH_CAVEAT).toBe(
        "unless Same-origin trace propagation is turned off in the Replay Policy",
      );
      expect(empty).toHaveTextContent(
        "automatically, unless Same-origin trace propagation is turned off in the Replay Policy, so",
      );
    });
  }

  /*
   * #6658 part 3 UI review: each detail is now one whole sentence (a
   * translation keys it by its English, and orders its clauses its own
   * way), so the shared steps are written out inside each one. They must
   * still say the steps word for word, or the four details drift apart.
   */
  it("says the shared steps word for word inside each whole-sentence detail", () => {
    const readySlot: Parameters<typeof getRailEmptyCopy>[0]["slot"] = {
      status: "ready",
      rowCount: 0,
      isTruncated: false,
      fetchedAtUnixMs: START_UNIX_MS,
    };

    for (const tabId of ["logs", "traces"] as Array<ReplayRailTabId>) {
      const web: ReturnType<typeof getRailEmptyCopy> = getRailEmptyCopy({
        tabId: tabId,
        isFiltering: false,
        hadRowsBeforeFilter: false,
        slot: readySlot,
        isExpiredFootage: false,
        recorderCapabilities: null,
        hasLoadedFootage: true,
      });
      const mobile: ReturnType<typeof getRailEmptyCopy> = getRailEmptyCopy({
        tabId: tabId,
        isFiltering: false,
        hadRowsBeforeFilter: false,
        slot: readySlot,
        isExpiredFootage: false,
        recorderCapabilities: null,
        hasLoadedFootage: true,
        isMobileReplay: true,
      });

      expect(web.detail).toContain(
        `, ${REPLAY_RAIL_SAME_ORIGIN_SWITCH_CAVEAT}, so`,
      );
      expect(web.detail.endsWith(` ${REPLAY_RAIL_CROSS_ORIGIN_STEP}`)).toBe(
        true,
      );
      expect(web.detailValues).toBeUndefined();
      expect(
        mobile.detail.startsWith(`${REPLAY_RAIL_MOBILE_NO_AUTO_LINK} `),
      ).toBe(true);
      expect(mobile.detail).not.toContain(REPLAY_RAIL_CROSS_ORIGIN_STEP);
    }
  });

  /*
   * A locked tab's detail keeps the permission out of the sentence, as a
   * value the translation places; the store's own failure line is drawn as
   * the store worded it.
   */
  it("passes the missing permission as a value, and the store's failure line as written", () => {
    const locked: ReturnType<typeof getRailEmptyCopy> = getRailEmptyCopy({
      tabId: "logs",
      isFiltering: false,
      hadRowsBeforeFilter: false,
      slot: {
        status: "locked",
        rowCount: null,
        isTruncated: false,
        fetchedAtUnixMs: null,
        lockedPermission: "Read Logs",
      } as Parameters<typeof getRailEmptyCopy>[0]["slot"],
      isExpiredFootage: false,
      recorderCapabilities: null,
      hasLoadedFootage: true,
    });

    expect(locked.detail).toBe(
      'Your role lacks "{{permission}}". Ask a Project Admin for that permission to see these rows.',
    );
    expect(locked.detailValues).toEqual({ permission: "Read Logs" });
    expect(locked.isDetailAsWritten).toBeFalsy();

    const failed: ReturnType<typeof getRailEmptyCopy> = getRailEmptyCopy({
      tabId: "traces",
      isFiltering: false,
      hadRowsBeforeFilter: false,
      slot: {
        status: "error",
        rowCount: null,
        isTruncated: false,
        fetchedAtUnixMs: null,
        errorMessage: "Fehler beim Laden der Traces (HTTP 502).",
      } as Parameters<typeof getRailEmptyCopy>[0]["slot"],
      isExpiredFootage: false,
      recorderCapabilities: null,
      hasLoadedFootage: true,
    });

    expect(failed.detail).toBe("Fehler beim Laden der Traces (HTTP 502).");
    expect(failed.isDetailAsWritten).toBe(true);
  });

  /*
   * Review round 2: the React Native SDK patches no fetch or XHR and
   * ignores Trace propagation origins, so the web copy told a mobile
   * customer that linking was automatic and gave a step that does
   * nothing. onSessionChange is the only link there is.
   */
  it("gives a React Native recording the onSessionChange step and none of the web copy", () => {
    const readySlot: Parameters<typeof getRailEmptyCopy>[0]["slot"] = {
      status: "ready",
      rowCount: 0,
      isTruncated: false,
      fetchedAtUnixMs: START_UNIX_MS,
    };

    for (const tabId of ["logs", "traces"] as Array<ReplayRailTabId>) {
      for (const isExpiredFootage of [false, true]) {
        const copy: ReturnType<typeof getRailEmptyCopy> = getRailEmptyCopy({
          tabId: tabId,
          isFiltering: false,
          hadRowsBeforeFilter: false,
          slot: readySlot,
          isExpiredFootage: isExpiredFootage,
          recorderCapabilities: null,
          hasLoadedFootage: true,
          isMobileReplay: true,
        });
        const text: string = `${copy.title} ${copy.detail}`;

        expect(copy.title).toBe(
          tabId === "logs"
            ? "No backend logs matched this session"
            : "No backend traces matched this session",
        );
        expect(copy.detail).toContain(
          "The React Native SDK adds nothing to your app's requests, so nothing links on its own.",
        );
        expect(copy.detail).toContain("OneUptimeReplay.onSessionChange()");
        expect(copy.detail).toContain("session.id");
        expect(copy.detail).toContain("update it whenever the session rotates");
        expect(copy.detail).toContain("on the session clock");
        expect(text).not.toContain("own origin");
        expect(text).not.toContain("Trace propagation origins");
        expect(text).not.toContain("Same-origin trace propagation");
        expect(text).not.toContain("automatically");
        expect(text).not.toContain("tracestate");
        expect(copy.snippet).toBeUndefined();
      }
    }

    const logs: ReturnType<typeof getRailEmptyCopy> = getRailEmptyCopy({
      tabId: "logs",
      isFiltering: false,
      hadRowsBeforeFilter: false,
      slot: readySlot,
      isExpiredFootage: false,
      recorderCapabilities: null,
      hasLoadedFootage: true,
      isMobileReplay: true,
    });

    expect(logs.detail).toBe(
      "The React Native SDK adds nothing to your app's requests, so nothing links on its own. Stamp session.id on your OpenTelemetry logs and spans with OneUptimeReplay.onSessionChange() and update it whenever the session rotates; those rows then land here on the session clock.",
    );

    /* Expired errors: no claim about "this session's requests" either. */
    const errors: ReturnType<typeof getRailEmptyCopy> = getRailEmptyCopy({
      tabId: "errors",
      isFiltering: false,
      hadRowsBeforeFilter: false,
      slot: readySlot,
      isExpiredFootage: true,
      recorderCapabilities: null,
      hasLoadedFootage: true,
      isMobileReplay: true,
    });

    expect(errors.detail).not.toContain("requests");
    expect(errors.detail).toContain("stamped with this session's id");
  });

  it("renders the React Native copy on the rail when the player says the recording is mobile", () => {
    for (const tabId of ["logs", "traces"] as Array<ReplayRailTabId>) {
      const view: RenderResult = renderRail({
        signals: [],
        activeTab: tabId,
        backendStore: null,
        isMobileReplay: true,
      });

      const empty: HTMLElement = screen.getByTestId("rail-empty");

      expect(empty).toHaveAttribute("data-tab", tabId);
      expect(empty).toHaveTextContent("React Native SDK adds nothing");
      expect(empty).toHaveTextContent("OneUptimeReplay.onSessionChange()");
      expect(empty).not.toHaveTextContent("own origin");
      expect(empty).not.toHaveTextContent("Trace propagation origins");

      /* The same rail flips back to the web copy for a web recording. */
      view.rerender({ isMobileReplay: false });
      expect(screen.getByTestId("rail-empty")).toHaveTextContent("own origin");
      expect(screen.getByTestId("rail-empty")).not.toHaveTextContent(
        "onSessionChange",
      );

      cleanup();
    }
  });

  it("says tracestate carries the session id on Traces, and a trace-id join on Logs", () => {
    const readySlot: Parameters<typeof getRailEmptyCopy>[0]["slot"] = {
      status: "ready",
      rowCount: 0,
      isTruncated: false,
      fetchedAtUnixMs: START_UNIX_MS,
    };

    const traces: ReturnType<typeof getRailEmptyCopy> = getRailEmptyCopy({
      tabId: "traces",
      isFiltering: false,
      hadRowsBeforeFilter: false,
      slot: readySlot,
      isExpiredFootage: false,
      recorderCapabilities: null,
      hasLoadedFootage: true,
    });
    const logs: ReturnType<typeof getRailEmptyCopy> = getRailEmptyCopy({
      tabId: "logs",
      isFiltering: false,
      hadRowsBeforeFilter: false,
      slot: readySlot,
      isExpiredFootage: true,
      recorderCapabilities: null,
      hasLoadedFootage: false,
    });

    expect(traces.title).toBe("No backend traces matched this session");
    expect(traces.detail).toContain("traceparent");
    expect(traces.detail).toContain("tracestate");
    expect(traces.detail).toContain("W3C trace context");
    expect(traces.snippet).toBeUndefined();

    /* Expired footage changes nothing: the telemetry is still there. */
    expect(logs.title).toBe("No backend logs matched this session");
    expect(logs.detail).toContain("by trace id");
    expect(logs.snippet).toBeUndefined();
  });

  it("never prescribes the manual session.id wiring on any telemetry tab of a web recording, in any state", () => {
    const telemetryTabs: Array<ReplayRailTabId> = ["logs", "traces", "errors"];
    const slots: Array<Parameters<typeof getRailEmptyCopy>[0]["slot"]> = [
      {
        status: "idle",
        rowCount: null,
        isTruncated: false,
        fetchedAtUnixMs: null,
      },
      {
        status: "loading",
        rowCount: null,
        isTruncated: false,
        fetchedAtUnixMs: null,
      },
      {
        status: "ready",
        rowCount: 0,
        isTruncated: false,
        fetchedAtUnixMs: START_UNIX_MS,
      },
    ];
    const manualStep: RegExp =
      /onSessionChange|resource\.attributes|baggage|carried this session's id|carry this session's id/;
    const seen: Array<string> = [];

    for (const tabId of telemetryTabs) {
      for (const slot of slots) {
        for (const isExpiredFootage of [false, true]) {
          /* Web only: unset and an explicit false are both a web recording. */
          for (const isMobileReplay of [undefined, false]) {
            const copy: ReturnType<typeof getRailEmptyCopy> = getRailEmptyCopy({
              tabId: tabId,
              isFiltering: false,
              hadRowsBeforeFilter: false,
              slot: slot,
              isExpiredFootage: isExpiredFootage,
              recorderCapabilities: null,
              hasLoadedFootage: true,
              isMobileReplay: isMobileReplay,
            });
            const text: string = [copy.title, copy.detail, copy.snippet || ""]
              .join(" ")
              .trim();

            seen.push(text);

            if (manualStep.test(text)) {
              throw new Error(
                `${tabId} (${slot?.status}, expired=${isExpiredFootage}) still prescribes a manual step: ${text}`,
              );
            }
          }
        }
      }
    }

    /* 3 tabs x 3 slot states x 2 footage states x 2 web flags, none blank. */
    expect(seen).toHaveLength(36);
    expect(
      seen.every((text: string): boolean => {
        return text.length > 20;
      }),
    ).toBe(true);
  });

  /*
   * ux-04: the capability names are a closed vocabulary and the recorder
   * announces "click-events". The copy compared against "click", so every
   * CURRENT recorder was told its recording predates click labels.
   */
  it("tells old recordings apart on the Interactions tab, listing capabilities", () => {
    renderRail({
      signals: [],
      activeTab: "interactions",
      recorderCapabilities: ["web-vitals", "visibility"],
    });

    expect(screen.getByTestId("rail-empty")).toHaveTextContent(
      "This recording predates click labels",
    );
    expect(screen.getByTestId("rail-empty")).toHaveTextContent("web-vitals");
  });

  it("does not accuse a current recorder of predating click labels", () => {
    expect(SESSION_REPLAY_RECORDER_CAPABILITIES).toContain(
      REPLAY_CLICK_EVENTS_CAPABILITY,
    );

    renderRail({
      signals: [],
      activeTab: "interactions",
      recorderCapabilities: [...SESSION_REPLAY_RECORDER_CAPABILITIES],
    });

    expect(screen.getByTestId("rail-empty")).toHaveTextContent(
      "No clicks in the loaded footage",
    );
    expect(screen.getByTestId("rail-empty")).not.toHaveTextContent(
      "predates click labels",
    );
  });

  it("says nothing about the recorder before the first chunk has decoded", () => {
    renderRail({
      signals: [],
      activeTab: "interactions",
      recorderCapabilities: ["web-vitals"],
      loadedChunkCount: 0,
      totalChunkCount: 4,
    });

    expect(screen.getByTestId("rail-empty")).toHaveTextContent(
      "No interactions yet",
    );
    expect(screen.getByTestId("rail-empty")).not.toHaveTextContent(
      "predates click labels",
    );
  });

  it("renders skeleton rows, never empty copy, while the manifest loads", () => {
    renderRail({ signals: [], isLoading: true });

    expect(screen.getByTestId("rail-skeleton")).toBeInTheDocument();
    expect(screen.queryByTestId("rail-empty")).not.toBeInTheDocument();
  });
});

describe("ReplayRail windowing", () => {
  it("mounts only a slice of a long list around the active row", () => {
    const many: Array<ReplaySignal> = [];

    for (let i: number = 0; i < 700; i++) {
      many.push(
        makeSignal("network", i * 100, {
          id: `rec:${Math.floor(i / 150)}:${i}`,
          title: `GET 200 /items/${i}`,
        }),
      );
    }

    renderRail({ signals: many, currentTimeMs: 35_000 });

    const mounted: Array<HTMLElement> = rows();

    expect(mounted.length).toBeGreaterThan(0);
    expect(mounted.length).toBeLessThan(700);

    /* The active row (index 350) is inside the window. */
    expect(screen.getByTestId("rail-row-active")).toBeInTheDocument();

    const ids: Array<string> = rowTitles();

    expect(ids).toContain("rec:2:350");
    expect(ids).not.toContain("rec:0:0");
    expect(ids).not.toContain("rec:4:699");
  });

  it("computeRailWindow always includes the selected row", () => {
    expect(
      computeRailWindow({
        rowCount: 1000,
        centerIndex: 100,
        mustIncludeIndexes: [900],
      }),
    ).toEqual({ startIndex: 0, endIndex: 901 });
    expect(computeRailWindow({ rowCount: 20, centerIndex: 5 })).toEqual({
      startIndex: 0,
      endIndex: 20,
    });
  });
});

describe("ReplayRail pure helpers", () => {
  it("groupRepeatedSignals only merges consecutive identical groupable rows", () => {
    const grouped: ReturnType<typeof groupRepeatedSignals> =
      groupRepeatedSignals([
        makeSignal("console", 1, { id: "a", title: "x" }),
        makeSignal("console", 2, { id: "b", title: "x" }),
        makeSignal("network", 3, { id: "c", title: "x" }),
        makeSignal("network", 4, { id: "d", title: "x" }),
        makeSignal("console", 5, { id: "e", title: "x" }),
      ]);

    expect(
      grouped.map(
        (row: { repeatCount: number; memberIds: Array<string> }): number => {
          return row.repeatCount;
        },
      ),
    ).toEqual([2, 1, 1, 1]);
    expect(grouped[0]?.memberIds).toEqual(["a", "b"]);
  });

  it("stepRailRow starts from the selection, else the playhead, and clamps", () => {
    const list: ReturnType<typeof groupRepeatedSignals> = groupRepeatedSignals([
      makeSignal("console", 1000, { id: "a" }),
      makeSignal("console", 2000, { id: "b" }),
      makeSignal("network", 3000, { id: "c" }),
    ]);

    expect(
      stepRailRow(list, { selectedSignalId: null, currentTimeMs: 0, delta: 1 })
        ?.signal.id,
    ).toBe("a");
    expect(
      stepRailRow(list, {
        selectedSignalId: null,
        currentTimeMs: 0,
        delta: -1,
      }),
    ).toBeNull();
    expect(
      stepRailRow(list, { selectedSignalId: "b", currentTimeMs: 0, delta: 1 })
        ?.signal.id,
    ).toBe("c");
    expect(
      stepRailRow(list, { selectedSignalId: "c", currentTimeMs: 0, delta: 1 }),
    ).toBeNull();
  });

  it("buildRailTabModels leaves telemetry counts null until a slot has rows", () => {
    const models: ReturnType<typeof buildRailTabModels> = buildRailTabModels({
      signals: defaultSignals(),
      matchingSignals: null,
      slots: null,
    });
    const byId: Record<string, number | null> = {};

    for (const model of models) {
      byId[model.id] = model.count;
    }

    expect(byId["all"]).toBe(4);
    expect(byId["logs"]).toBeNull();
    expect(byId["traces"]).toBeNull();
    expect(byId["errors"]).toBe(1);
  });

  /* Review round 3: an error slot is a partial answer, never a claimed 0. */
  it("buildRailTabModels treats an error slot as partial: rows are a lower bound, none is no count", () => {
    const slot: (
      overrides: Partial<ReplayBackendSignalsSlot>,
    ) => ReplayBackendSignalsSlot = (
      overrides: Partial<ReplayBackendSignalsSlot>,
    ): ReplayBackendSignalsSlot => {
      return {
        status: "error",
        rowCount: 0,
        isTruncated: false,
        errorMessage: "Some linked rows did not load (HTTP 504). Retry.",
        fetchedAtUnixMs: START_UNIX_MS,
        ...overrides,
      };
    };
    const byId: (
      models: ReturnType<typeof buildRailTabModels>,
      id: ReplayRailTabId,
    ) => ReturnType<typeof buildRailTabModels>[number] = (
      models: ReturnType<typeof buildRailTabModels>,
      id: ReplayRailTabId,
    ): ReturnType<typeof buildRailTabModels>[number] => {
      return models.find((model: { id: ReplayRailTabId }): boolean => {
        return model.id === id;
      }) as ReturnType<typeof buildRailTabModels>[number];
    };

    /* Nothing loaded at all: no number, on Logs, Traces and Errors alike. */
    const empty: ReturnType<typeof buildRailTabModels> = buildRailTabModels({
      signals: [],
      matchingSignals: null,
      slots: { log: slot({}), span: slot({}), exception: slot({}) },
    });

    for (const id of ["logs", "traces", "errors"] as Array<ReplayRailTabId>) {
      expect(byId(empty, id).count).toBeNull();
      expect(byId(empty, id).isPartial).toBe(false);
    }

    /* Rows that did load: counted, and flagged as a lower bound. */
    const partial: ReturnType<typeof buildRailTabModels> = buildRailTabModels({
      signals: [
        makeSignal("log", 1000, { id: "log:a", source: "telemetry" }),
        makeSignal("log", 2000, { id: "log:b", source: "telemetry" }),
        makeSignal("client-error", 3000, { id: "rec:0:9" }),
      ],
      matchingSignals: null,
      slots: {
        log: slot({ rowCount: 2 }),
        span: slot({ status: "ready" }),
        exception: slot({}),
      },
    });

    expect(byId(partial, "logs").count).toBe(2);
    expect(byId(partial, "logs").isPartial).toBe(true);
    /* The client half is real; the failed server half makes it a lower bound. */
    expect(byId(partial, "errors").count).toBe(1);
    expect(byId(partial, "errors").isPartial).toBe(true);
    /* A read that succeeded may say 0. */
    expect(byId(partial, "traces").count).toBe(0);
    expect(byId(partial, "traces").isPartial).toBe(false);
  });

  it("buildRailTabModels carries the id-cap flag so the badge can name its cause", () => {
    const models: ReturnType<typeof buildRailTabModels> = buildRailTabModels({
      signals: [makeSignal("log", 1000, { id: "log:a", source: "telemetry" })],
      matchingSignals: null,
      slots: {
        log: {
          status: "ready",
          rowCount: 1,
          isTruncated: true,
          isTraceIdSetCapped: true,
          fetchedAtUnixMs: START_UNIX_MS,
        },
        span: {
          status: "ready",
          rowCount: 0,
          isTruncated: true,
          fetchedAtUnixMs: START_UNIX_MS,
        },
        exception: {
          status: "idle",
          rowCount: null,
          isTruncated: false,
          fetchedAtUnixMs: null,
        },
      },
    });
    const logs: ReturnType<typeof buildRailTabModels>[number] | undefined =
      models.find((model: { id: ReplayRailTabId }): boolean => {
        return model.id === "logs";
      });
    const traces: ReturnType<typeof buildRailTabModels>[number] | undefined =
      models.find((model: { id: ReplayRailTabId }): boolean => {
        return model.id === "traces";
      });

    expect(logs?.isTraceIdSetCapped).toBe(true);
    expect(logs?.isTruncated).toBe(true);
    expect(traces?.isTraceIdSetCapped).toBe(false);
    expect(traces?.isTruncated).toBe(true);
  });
});

/*
 * Player redesign: the rail's fixed chrome (header, tabs, search, scope) used
 * to take ~250px above the list. It is compacted so the list gets more rows,
 * without losing a test id, a role, an accessible name or the subtitle copy.
 * Class names are pinned here deliberately: they ARE the compaction.
 */
describe("ReplayRail compact chrome", () => {
  function header(): HTMLElement {
    return screen.getByTestId("replay-rail-header");
  }

  function searchRow(): HTMLElement {
    return screen.getByTestId("replay-rail-search-row");
  }

  it("renders the header as one centred row with slim padding", () => {
    renderRail();

    const element: HTMLElement = header();

    expect(element).toHaveClass(
      "flex",
      "items-center",
      "justify-between",
      "gap-2",
      "border-b",
      "border-gray-200",
      "px-3",
      "py-2",
    );
    expect(element).not.toHaveClass("items-start");
    expect(element).not.toHaveClass("px-4");
    expect(element).not.toHaveClass("py-4");
    expect(screen.getByTestId("replay-rail").firstElementChild).toBe(element);
  });

  it("keeps the Events heading's accessible name while shrinking it to text-sm", () => {
    renderRail();

    const heading: HTMLElement = screen.getByRole("heading", {
      name: "Events",
    });

    expect(heading.tagName).toBe("H3");
    expect(heading).toHaveTextContent(/^Events$/);
    expect(heading).toHaveClass("text-sm", "font-semibold");
    expect(heading).not.toHaveClass("text-base");
    expect(header()).toContainElement(heading);
  });

  it("moves the subtitle to the heading's title and a screen-reader-only line", () => {
    renderRail();

    const heading: HTMLElement = screen.getByRole("heading", {
      name: "Events",
    });
    const subtitle: HTMLElement = screen.getByText(
      "Explore activity at each moment.",
    );

    expect(heading).toHaveAttribute(
      "title",
      "Explore activity at each moment.",
    );
    expect(subtitle).toHaveClass("sr-only");
    expect(header()).toContainElement(subtitle);
    /* The sr-only copy is a sibling, so it does not leak into the heading's name. */
    expect(heading).not.toContainElement(subtitle);
    expect(
      screen.getAllByText("Explore activity at each moment."),
    ).toHaveLength(1);
  });

  it("keeps the follow state and the collapse button on the header row", () => {
    const collapse: MockFunction = getJestMockFunction();

    renderRail({ onCollapse: collapse });

    expect(within(header()).getByText("Following")).toBeInTheDocument();
    expect(header()).toContainElement(
      screen.getByTestId("replay-rail-collapse"),
    );
    expect(screen.getByTestId("replay-rail-collapse")).toHaveAttribute(
      "aria-label",
      "Collapse the events rail",
    );

    fireEvent.click(screen.getByTestId("replay-rail-collapse"));

    expect(collapse).toHaveBeenCalledTimes(1);
  });

  it("keeps Resume following and Jump to now on the header row once following stops", () => {
    renderRail({ follow: false, currentTimeMs: 3000 });

    const list: HTMLElement = screen.getByTestId("rail-list");

    Object.defineProperty(list, "clientHeight", {
      configurable: true,
      value: 100,
    });
    Object.defineProperty(list, "scrollTop", {
      configurable: true,
      value: 900,
      writable: true,
    });
    Object.defineProperty(screen.getByTestId("rail-now-divider"), "offsetTop", {
      configurable: true,
      value: 50,
    });

    fireEvent.scroll(list);

    expect(header()).toContainElement(screen.getByTestId("rail-resume-follow"));
    expect(header()).toContainElement(screen.getByTestId("rail-jump-to-now"));
    expect(within(header()).queryByText("Following")).not.toBeInTheDocument();
  });

  it("truncates the clock alignment note beside the heading with the full copy in its title", async () => {
    const { store } = makeStore({
      logs: [makeLog("bbbbbbbbbbbbbbbbbbbbbbbb", 5000, "charge failed")],
    });

    renderRail({ backendStore: store, activeTab: "logs" });

    await waitFor((): void => {
      expect(screen.getByTestId("rail-alignment-note")).toBeInTheDocument();
    });

    const note: HTMLElement = screen.getByTestId("rail-alignment-note");

    expect(header()).toContainElement(note);
    expect(note).toHaveClass("min-w-0", "truncate");
    expect(note).not.toHaveClass("block");
    expect(note).toHaveTextContent(/unanchored/);
    expect(note.getAttribute("title")).toBe(note.textContent);
  });

  it("renders no alignment note before any telemetry arrives", () => {
    renderRail();

    expect(screen.queryByTestId("rail-alignment-note")).not.toBeInTheDocument();
  });

  it("tightens the tab strip's margins while it keeps wrapping", () => {
    renderRail();

    const tablist: HTMLElement = screen.getByRole("tablist", {
      name: "Signal tabs",
    });

    expect(tablist).toBe(screen.getByTestId("rail-tablist"));
    expect(tablist).toHaveClass("mx-3", "mt-2", "pb-2", "flex", "flex-wrap");
    expect(tablist).not.toHaveClass("mx-4");
    expect(tablist).not.toHaveClass("mt-3");
    expect(tablist).not.toHaveClass("pb-3");
    expect(tablist).not.toHaveClass("overflow-x-auto");
    expect(within(tablist).getAllByRole("tab").length).toBeGreaterThan(1);
  });

  it("puts search and scope in one wrapping row", () => {
    renderRail();

    const row: HTMLElement = searchRow();

    expect(row).toHaveClass(
      "flex",
      "flex-wrap",
      "items-center",
      "gap-2",
      "px-3",
      "py-2",
    );
    expect(row).not.toHaveClass("px-4");
    expect(row).not.toHaveClass("pt-3");
    expect(row).not.toHaveClass("pb-3");
    expect(row).toContainElement(screen.getByTestId("rail-search-input"));
    expect(row).toContainElement(screen.getByTestId("rail-scope-toggle"));
    expect(
      within(row).getByRole("group", { name: "Scope" }),
    ).toBeInTheDocument();
    /* The tabs sit above the row, not inside it. */
    expect(row).not.toContainElement(screen.getByTestId("rail-tablist"));
  });

  it("lets the search input grow beside the scope toggle with a 10rem floor", () => {
    renderRail();

    const input: HTMLElement = screen.getByTestId("rail-search-input");
    const wrapper: HTMLElement = input.parentElement as HTMLElement;

    expect(wrapper.parentElement).toBe(searchRow());
    expect(wrapper).toHaveClass("relative", "min-w-[10rem]", "flex-1");
    expect(wrapper).not.toHaveClass("w-full");
    expect(input).toHaveClass("h-8", "w-full");
    expect(input).not.toHaveClass("h-9");
    expect(input).toHaveAttribute("placeholder", "Search events");
    expect(input).toHaveAttribute("aria-label", "Filter signals");
  });

  it("keeps the clear button inside the compact input wrapper", () => {
    renderRail({ query: "checkout" });

    const clear: HTMLElement = screen.getByRole("button", {
      name: "Clear event search",
    });

    expect(clear).toBe(screen.getByTestId("rail-search-clear"));
    expect(clear.parentElement).toBe(
      screen.getByTestId("rail-search-input").parentElement,
    );
    expect(clear.parentElement).toHaveClass("min-w-[10rem]", "flex-1");
  });

  it("keeps the Show events label for screen readers only", () => {
    renderRail();

    const label: HTMLElement = screen.getByText("Show events");

    expect(label).toHaveClass("sr-only");
    expect(label).not.toHaveClass("text-xs");
    expect(searchRow()).toContainElement(label);
  });

  it("keeps both scope buttons with their names and pressed state", () => {
    renderRail();

    const whole: HTMLElement = screen.getByRole("button", {
      name: "Scope: whole session",
    });
    const around: HTMLElement = screen.getByRole("button", {
      name: "Scope: within 30\u00A0seconds of the playhead",
    });

    expect(whole).toHaveAttribute("aria-pressed", "true");
    expect(around).toHaveAttribute("aria-pressed", "false");

    fireEvent.click(around);

    expect(whole).toHaveAttribute("aria-pressed", "false");
    expect(around).toHaveAttribute("aria-pressed", "true");
  });

  it("aligns the quick filters and coverage note with the slimmer gutter", () => {
    renderRail({
      activeTab: "network",
      loadedChunkCount: 1,
      totalChunkCount: 3,
    });

    const chips: HTMLElement = screen.getByRole("group", {
      name: "Quick filters",
    });

    expect(chips).toHaveClass("flex", "flex-wrap", "px-3", "pb-2");
    expect(chips).not.toHaveClass("px-4");
    expect(chips).not.toHaveClass("pb-3");
    expect(screen.getByTestId("rail-coverage-note")).toHaveClass(
      "px-3",
      "pt-2",
    );
    expect(screen.getByTestId("rail-coverage-note")).not.toHaveClass("px-4");
  });

  it("orders the chrome header, tabs, search row, then the list", () => {
    renderRail();

    const children: Array<Element> = Array.from(
      screen.getByTestId("replay-rail").children,
    );
    const indexOf: (element: HTMLElement) => number = (
      element: HTMLElement,
    ): number => {
      return children.indexOf(element);
    };

    const headerIndex: number = indexOf(header());
    const tabsIndex: number = indexOf(screen.getByTestId("rail-tablist"));
    const searchIndex: number = indexOf(searchRow());
    const listIndex: number = indexOf(screen.getByTestId("rail-list"));

    expect(headerIndex).toBe(0);
    expect(tabsIndex).toBeGreaterThan(headerIndex);
    expect(searchIndex).toBeGreaterThan(tabsIndex);
    expect(listIndex).toBeGreaterThan(searchIndex);
    /* The list still takes every leftover pixel. */
    expect(screen.getByTestId("rail-list")).toHaveClass(
      "min-h-0",
      "flex-1",
      "overflow-y-auto",
    );
  });
});

describe("ReplayRail hover", () => {
  it("reports the hovered row's offset for the ghost playhead and clears it on leave", () => {
    const hovers: Array<number | null> = [];

    renderRail({
      onHoverSignal: (offsetMs: number | null): void => {
        hovers.push(offsetMs);
      },
    });

    fireEvent.mouseEnter(rows()[0] as HTMLElement);
    fireEvent.mouseLeave(rows()[0] as HTMLElement);

    expect(hovers).toEqual([2000, null]);
  });
});

/* Keep jest from flagging the unused helper on platforms without a real clipboard. */
export const noop: () => void = jest.fn() as unknown as () => void;
