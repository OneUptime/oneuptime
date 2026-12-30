import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import API from "Common/UI/Utils/API/API";
import { getValueOrQuietDash } from "Common/UI/Components/Table/TableEmptyValue";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { APP_API_URL } from "Common/UI/Config";
import URL from "Common/Types/API/URL";
import Route from "Common/Types/API/Route";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import SessionReplayTriggerReason from "Common/Types/Rum/SessionReplayTriggerReason";
import { readStoredAddress } from "Common/Utils/Rum/UserFlow";
import {
  readDtoBoolean,
  readDtoNumber,
  readDtoOptionalNumber,
  readDtoString,
  readDtoStringArray,
  readDtoStringMap,
  SessionReplayListCursorDto,
  SessionReplaySortBy,
  parseSessionReplayListCursor,
  SessionReplaySortedListCursorDto,
} from "Common/Types/Rum/SessionReplayApi";
import ActionButtonSchema, {
  ActionButtonPlacement,
} from "Common/UI/Components/ActionButton/ActionButtonSchema";
import Card from "Common/UI/Components/Card/Card";
import { TimeRangePickerSize } from "Common/UI/Components/Date/TimeRangePickerDropdown";
import AppliedFilters from "Common/UI/Components/Filters/AppliedFilters";
import MoreMenuItem from "Common/UI/Components/MoreMenu/MoreMenuItem";
import MoreMenuSection from "Common/UI/Components/MoreMenu/MoreMenuSection";
import RecordIdModal from "Common/UI/Components/ObjectID/RecordIdModal";
import Table from "Common/UI/Components/Table/Table";
import {
  TABLE_HEADER_OPEN_SEARCH_BESIDE_BUTTONS_CLASS_NAME,
  TableHeaderSearchSlot,
  TableHeaderToolbar,
  renderTableHeaderMoreMenu,
  useTableHeaderSearchShortcut,
} from "Common/UI/Components/Table/TableHeaderControls";
import TelemetryTimeRangePicker from "Common/UI/Components/TelemetryViewer/components/TelemetryTimeRangePicker";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import {
  composedValue,
  createTranslator,
  DEFAULT_LANGUAGE,
  formatInline,
  formatList,
  translatableTerm,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { joinWithArrowsOn } from "Common/Types/DirectionArrow";
import DirectionArrow from "Common/UI/Components/DirectionArrow/DirectionArrow";
import Permission from "Common/Types/Permission";
import { getSessionReplayPermissionTitle } from "./SessionReplayPermissionTitle";
import Columns from "Common/UI/Components/Table/Types/Columns";
import FieldType from "Common/UI/Components/Types/FieldType";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import SessionReplayFacets from "./SessionReplayFacets";
import StatusBadge, {
  StatusBadgeType,
} from "Common/UI/Components/StatusBadge/StatusBadge";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Icon from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import Navigation from "Common/UI/Utils/Navigation";
import { VoidFunction } from "Common/Types/FunctionTypes";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import SessionReplayFilterModal from "./SessionReplayFilterModal";
import SessionReplaySearchBar from "./SessionReplaySearchBar";
import SessionReplayEmptyState, {
  describeSessionReplayListError,
  SessionReplayListErrorCopy,
  SessionReplayListFailure,
} from "./SessionReplayEmptyState";
import {
  buildSessionReplayFilterChips,
  SessionReplayFilterChip,
} from "./SessionReplayFilterFields";
import {
  buildCursorMemoryKey,
  buildFilteredUrl,
  buildSessionReplayListFilters,
  buildTimeRangeSearch,
  buildUserFilterLabelStorageKey,
  DEFAULT_SESSION_REPLAY_ITEMS_ON_PAGE,
  DEFAULT_SESSION_REPLAY_SORT_BY,
  EMPTY_ADVANCED_FILTERS,
  HandedOffUserFilterLabel,
  parseCursorMemory,
  readListStateFromSearch,
  resolveHandedOffUserFilter,
  serializeCursorMemory,
  SESSION_REPLAY_ITEMS_ON_PAGE_OPTIONS,
  SESSION_REPLAY_SORT_OPTIONS,
  SessionReplayAdvancedFilters,
  SessionReplayCursorMemory,
  SessionReplayListUrlState,
  SessionReplaySortOption,
} from "./SessionReplayListFilters";
import {
  SEARCH_BOX_CHIP_FIELDS,
  stringifySessionReplaySearchBox,
} from "./SessionReplaySearchQuery";
import {
  describeTriggerReason,
  formatIdleShare,
  formatSessionDuration,
  getSessionReplayPlayability,
  isSessionReplayRecordingLive,
  SessionReplayPlayability,
  SessionReplayPlayabilitySeverity,
} from "./SessionReplayPlayability";
import { buildReplayMomentRoute } from "./ReplayPlayerUrlState";
import {
  describeSessionUser,
  SessionUserDescription,
} from "./SessionReplayUserIdentity";
import { buildUserFlowScopeRoute } from "../UserFlow/UserFlowScopeRoute";
import SessionReplayUserAvatar from "./SessionReplayUserAvatar";
import SessionReplayIdentityNudge, {
  hasAnyVisitorId,
  shouldShowIdentityNudge,
} from "./SessionReplayIdentityNudge";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import { formatReaderNumber } from "Common/Types/DateLanguage";
export {
  buildSessionReplayListFilters,
  EMPTY_ADVANCED_FILTERS,
  hasAnyAdvancedFilter,
} from "./SessionReplayListFilters";
export type { SessionReplayAdvancedFilters } from "./SessionReplayListFilters";
export { formatSessionDuration } from "./SessionReplayPlayability";

/*
 * The shared Table renders the same headers, spacing, loading states and
 * responsive cards as ModelTable. The replay endpoint remains responsible for
 * deduplicating ReplacingMergeTree session versions and keyset pagination.
 */

/* One deduplicated header row. Mirrors the /list projection. */
export interface SessionReplaySummary {
  sessionId: string;
  startTime: string;
  endTime: string;
  durationMs: number;
  chunkCount: number;
  missingChunkCount: number;
  eventCount: number;
  payloadBytes: number;
  isFinalized: boolean;
  sealedReason: string;
  hasError: boolean;
  errorCount: number;
  rageClickCount: number;
  deadClickCount: number;
  errorClickCount: number;
  refreshRageCount: number;
  pageCount: number;
  triggerReason: string;
  entryUrl: string;
  exitUrl: string;
  browserName: string;
  browserVersion: string;
  osName: string;
  deviceType: string;
  countryCode: string;
  identifiedUserLabel: string;
  /*
   * The pseudonymous digest the label is stored under; "" when the page
   * never identified anyone. Present for every role - it names nobody -
   * and it is what "every session from this user" filters by when the
   * label itself is withheld.
   */
  identifiedUserKey: string;
  /*
   * The recorder's per-browser anonymous visitor id; "" from a recorder
   * that predates it. Groups one browser's sessions without identify().
   */
  visitorId: string;
  maskingMode: string;
  fidelityNotices: Array<string>;

  /* ---- Additive projections; undefined = the server did not measure it. ---- */
  samplePercentageAtCapture?: number | undefined;
  routes?: Array<string> | undefined;
  traceCount?: number | undefined;
  exceptionGroupCount?: number | undefined;
  clickCount?: number | undefined;
  activeMs?: number | undefined;
  firstErrorOffsetMs?: number | undefined;
  expiresAtUnixMs?: number | undefined;
  tags?: Record<string, string> | undefined;
  startTimeUnixMs?: number | undefined;
  identifiedUserTraits?: Record<string, string> | undefined;
  /*
   * Whether the identity column was in the payload at all. The server
   * omits it for viewers without the identity permission; an empty label
   * WITH the column means "anonymous", no column means "hidden from you".
   */
  isIdentityVisible?: boolean | undefined;
  /*
   * Every tab of this unfinalized session has closed, so the row reads
   * "Recording ended" rather than "Recording now" (see
   * SessionReplayPlayability). The parser always sets it, false when an
   * older server did not send the flag; optional only so a summary built
   * by hand elsewhere need not name it.
   */
  hasRecordingEnded?: boolean | undefined;
  /*
   * The application's own signals (issue #6443): every hit, the hits that
   * counted as frustration, and the sorted names hit. Undefined from an
   * older server; 0, 0 and [] for a session recorded before them.
   */
  customSignalCount?: number | undefined;
  customSignalFrustrationCount?: number | undefined;
  customSignalNames?: Array<string> | undefined;
}

export interface SessionReplayListFilter {
  signal: string;
  startTime: Date;
  endTime: Date;
}

/*
 * Keyset pagination cursor, echoed straight back to the endpoint VERBATIM:
 * {startTimeUnixMs, sessionId} for the newest sort, {sortBy, sortValue,
 * sessionId} otherwise. The list is a raw ClickHouse projection with no
 * COUNT, so there is no total and no skip: the only way to page is to hand
 * back the last row of the previous page. A cursor from another ordering is
 * a 400, which is why the cursor map is cleared whenever the sort changes.
 */
export type SessionReplayListCursor = SessionReplayListCursorDto;

export interface SessionReplayListResult {
  sessions: Array<SessionReplaySummary>;
  /*
   * Null when this was the last page. There is no total count anywhere in
   * this response - pagination is prev/next rather than a page count it
   * cannot prove.
   */
  nextCursor: SessionReplayListCursor | null;
  /*
   * Filters the server says it dropped (additive, defensive: today it
   * drops identifiedUserRef silently for viewers without the identity
   * permission, and the table detects that from the rows instead).
   */
  ignoredFilters: Array<string>;
}

const SESSION_REPLAY_LIST_ROUTE: string = "/telemetry/rum/session-replay/list";

/*
 * How often the list re-reads its current page on its own while that page
 * shows a session the finalizer has not counted yet. A closed tab turns
 * "Recording now" into "Recording ended" about a minute after its last
 * chunk was stored (the server waits out a short grace, in case the next
 * page of the app picks the session up), and into Playable once the
 * finalizer has counted it, usually a minute or so after that; without a
 * refresh the badge a viewer is looking at stays whatever it was when the
 * page loaded. The same cadence as the player's live manifest poll
 * (LIVE_MANIFEST_POLL_MS), and only while the document is visible - a
 * background tab polling the list endpoint twice a minute is load nobody
 * is looking at.
 */
export const SESSION_REPLAY_LIST_AUTO_REFRESH_MS: number = 30 * 1000;

/*
 * The most silent refreshes the list makes on its own before it stops:
 * 20 ticks, about 10 minutes. Counted from the last load the viewer
 * started (the first load, a filter, sort or page change, Refresh, Retry)
 * or the last time the tab became visible again, each of which restores
 * the whole budget.
 *
 * Without a cap the refresh never ends on a busy application: the newest
 * page nearly always holds a session that is still recording, so "stop
 * once every row is finalized" never comes, and every open list re-runs
 * the whole window's list aggregation twice a minute for as long as it is
 * on a screen. Ten minutes is several times what a viewer who is watching
 * waits for - a closed tab's "Recording now" becoming "Recording ended"
 * and then Playable takes two or three minutes - and past it, a list left
 * open on a wall screen waits for its Refresh button like any other page.
 */
export const SESSION_REPLAY_LIST_AUTO_REFRESH_MAX_TICKS: number = 20;

/*
 * Where the list stamps its own URL so the player's "Sessions" back link
 * can restore the filters. Same key ReplayViewPrefs.ts declares; spelled
 * here so the list does not depend on the player module.
 */
export const SESSION_REPLAY_LIST_URL_STORAGE_KEY: string =
  "oneuptime.replay.listUrl";

/* Per-application cursor memory, so a reload on ?page=3 can honour it. */
export const SESSION_REPLAY_LIST_CURSOR_STORAGE_KEY_PREFIX: string =
  "oneuptime.replay.listCursors:";

/*
 * The pages a row writes out after the one the session entered on; the rest
 * are counted ("+2").
 */
export const MAX_ROUTE_TRAIL_PAGES: number = 3;

export interface SessionReplayRouteTrail {
  shown: Array<string>;
  // The pages after the shown ones, counted rather than written out.
  hiddenCount: number;
}

/*
 * The pages a session went to after the page it entered on, for the line
 * under the row's title ("→ /cart → /checkout"). The entry page IS the
 * title, so a trail that starts with it does not say it again - the row
 * used to: "/collections" over "/collections > /cart > /checkout".
 */
export function getSessionReplayRouteTrail(
  entryPath: string,
  routePaths: Array<string>,
): SessionReplayRouteTrail {
  const afterEntry: Array<string> =
    routePaths.length > 0 && routePaths[0] === entryPath
      ? routePaths.slice(1)
      : routePaths;

  return {
    shown: afterEntry.slice(0, MAX_ROUTE_TRAIL_PAGES),
    hiddenCount: Math.max(0, afterEntry.length - MAX_ROUTE_TRAIL_PAGES),
  };
}

/*
 * A line of a cell that says one thing: it stays on one line and ends in
 * "..." where its column does, the whole of it under the pointer. A cell is
 * a stack of these - the way every table's rows read, one fact per line -
 * so a narrow column never breaks a phrase in two ("On / error",
 * "Always- / on") or wraps a row of pills over three lines.
 */
export const SESSION_REPLAY_CELL_LINE_CLASS_NAME: string =
  "min-w-0 truncate whitespace-nowrap";

/*
 * The Session cell's last line: when the session started, then its short
 * id. One line tall (h-4, the text's own line) and clipped below it, and
 * its pieces wrap whole: a piece that does not fit beside the start goes to
 * the clipped second line - out of sight rather than cut to "aaa...".
 */
export const SESSION_REPLAY_WHEN_LINE_CLASS_NAME: string =
  "mt-0.5 flex h-4 min-w-0 flex-wrap items-center gap-x-1.5 overflow-hidden whitespace-nowrap text-xs text-gray-500";

/*
 * The device types a row draws a phone for: a browser's mobile and tablet,
 * and the mobile SDK's own - it writes the platform, "ios" or "android" -
 * whose recordings were drawn with a desktop's monitor.
 */
export const SESSION_REPLAY_HANDHELD_DEVICE_TYPES: ReadonlyArray<string> = [
  "mobile",
  "tablet",
  "ios",
  "android",
];

export function isSessionReplayHandheldDevice(deviceType: string): boolean {
  return SESSION_REPLAY_HANDHELD_DEVICE_TYPES.includes(
    (deviceType || "").toLowerCase(),
  );
}

/*
 * The floors of the list's columns (see SESSION_REPLAY_COLUMNS), below the
 * table's 10rem: the six of them fit a laptop's card at 1280px, so no
 * column goes under the sticky Actions column.
 */
export const SESSION_REPLAY_SHORT_COLUMN_MIN_WIDTH_CLASS_NAME: string =
  "min-w-[7rem]";

export const SESSION_REPLAY_SESSION_COLUMN_MIN_WIDTH_CLASS_NAME: string =
  "min-w-[8rem]";

/*
 * The applied filters neither the search box nor the chips can show: an
 * exact page (set in the filter form) and the pseudonymous user key (set by
 * clicking a person whose name your role cannot read). They are listed in
 * the box every table shows over a filtered list (AppliedFilters). Every
 * other filter is shown once, where it is changed: free text, user:,
 * visitor:, url: and tag: in the search box, the rest in the chips.
 */
export const SESSION_REPLAY_APPLIED_BOX_FIELDS: ReadonlyArray<
  keyof SessionReplayAdvancedFilters
> = ["route", "identifiedUserKey"];

/*
 * Signal badges shown on a row before the rest fold into "+N". Three is
 * what fits the column at the widths the table is laid out for; a row
 * with errors, rage, dead clicks, traces and exception groups used to
 * wrap to three lines and push every other row's height with it.
 */
const MAX_SIGNAL_BADGES: number = 3;

export function parseSessionReplaySummary(
  row: JSONObject,
): SessionReplaySummary {
  const record: Record<string, unknown> = row as Record<string, unknown>;

  return {
    sessionId: readDtoString(record, "sessionId"),
    startTime: readDtoString(record, "startTime"),
    endTime: readDtoString(record, "endTime"),
    durationMs: readDtoNumber(record, "durationMs"),
    chunkCount: readDtoNumber(record, "chunkCount"),
    missingChunkCount: readDtoNumber(record, "missingChunkCount"),
    eventCount: readDtoNumber(record, "eventCount"),
    payloadBytes: readDtoNumber(record, "payloadBytes"),
    isFinalized: readDtoBoolean(record, "isFinalized"),
    sealedReason: readDtoString(record, "sealedReason"),
    hasError: readDtoBoolean(record, "hasError"),
    errorCount: readDtoNumber(record, "errorCount"),
    rageClickCount: readDtoNumber(record, "rageClickCount"),
    deadClickCount: readDtoNumber(record, "deadClickCount"),
    errorClickCount: readDtoNumber(record, "errorClickCount"),
    refreshRageCount: readDtoNumber(record, "refreshRageCount"),
    pageCount: readDtoNumber(record, "pageCount"),
    triggerReason: readDtoString(record, "triggerReason"),
    entryUrl: readDtoString(record, "entryUrl"),
    exitUrl: readDtoString(record, "exitUrl"),
    browserName: readDtoString(record, "browserName"),
    browserVersion: readDtoString(record, "browserVersion"),
    osName: readDtoString(record, "osName"),
    deviceType: readDtoString(record, "deviceType"),
    countryCode: readDtoString(record, "countryCode"),
    identifiedUserLabel: readDtoString(record, "identifiedUserLabel"),
    identifiedUserKey: readDtoString(record, "identifiedUserKey"),
    visitorId: readDtoString(record, "visitorId"),
    maskingMode: readDtoString(record, "maskingMode"),
    fidelityNotices: readDtoStringArray(record, "fidelityNotices"),
    samplePercentageAtCapture: readDtoOptionalNumber(
      record,
      "samplePercentageAtCapture",
    ),
    routes: Array.isArray(record["routes"])
      ? readDtoStringArray(record, "routes")
      : undefined,
    traceCount: readDtoOptionalNumber(record, "traceCount"),
    exceptionGroupCount: readDtoOptionalNumber(record, "exceptionGroupCount"),
    clickCount: readDtoOptionalNumber(record, "clickCount"),
    activeMs: readDtoOptionalNumber(record, "activeMs"),
    firstErrorOffsetMs: readDtoOptionalNumber(record, "firstErrorOffsetMs"),
    expiresAtUnixMs: readDtoOptionalNumber(record, "expiresAtUnixMs"),
    tags: readDtoStringMap(record, "tags"),
    startTimeUnixMs: readDtoOptionalNumber(record, "startTimeUnixMs"),
    identifiedUserTraits:
      record["identifiedUserTraits"] === undefined
        ? undefined
        : readDtoStringMap(record, "identifiedUserTraits"),
    isIdentityVisible:
      record["identifiedUserLabel"] !== undefined &&
      record["identifiedUserLabel"] !== null,
    /*
     * Absent from an older server, which reads as false: "not finalized"
     * then keeps meaning "recording", the only thing that server can say.
     */
    hasRecordingEnded: readDtoBoolean(record, "hasRecordingEnded"),
    customSignalCount: readDtoOptionalNumber(record, "customSignalCount"),
    customSignalFrustrationCount: readDtoOptionalNumber(
      record,
      "customSignalFrustrationCount",
    ),
    customSignalNames: Array.isArray(record["customSignalNames"])
      ? readDtoStringArray(record, "customSignalNames")
      : undefined,
  };
}

export async function fetchSessionReplayList(request: {
  rumApplicationId: ObjectID;
  signal: string;
  advancedFilters?: SessionReplayAdvancedFilters | undefined;
  startTime: Date;
  endTime: Date;
  limit: number;
  cursor?: SessionReplayListCursor | undefined;
  sortBy?: SessionReplaySortBy | undefined;
}): Promise<SessionReplayListResult> {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse = await API.post(
    {
      url: URL.fromString(APP_API_URL.toString()).addRoute(
        SESSION_REPLAY_LIST_ROUTE,
      ),
      data: {
        rumApplicationId: request.rumApplicationId.toString(),
        startTime: OneUptimeDate.toString(request.startTime),
        endTime: OneUptimeDate.toString(request.endTime),
        filters: buildSessionReplayListFilters(
          request.signal,
          request.advancedFilters,
        ),
        limit: request.limit,
        ...(request.sortBy && request.sortBy !== DEFAULT_SESSION_REPLAY_SORT_BY
          ? { sortBy: request.sortBy }
          : {}),
        /*
         * Echoed verbatim: the server decides which cursor shape it emits
         * and refuses one that belongs to another ordering. Spread into a
         * plain object because a declared interface has no index signature
         * to satisfy JSONObject.
         */
        ...(request.cursor
          ? { cursor: { ...request.cursor } as JSONObject }
          : {}),
      },
      headers: {
        ...ModelAPI.getCommonHeaders(),
      },
    },
  );

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }

  const rows: JSONArray = (response.data["sessions"] as JSONArray) || [];
  const rawCursor: unknown = response.data["nextCursor"];
  const nextCursor: SessionReplaySortedListCursorDto | null =
    parseSessionReplayListCursor(rawCursor);

  return {
    sessions: rows.map((row: JSONObject): SessionReplaySummary => {
      return parseSessionReplaySummary(row);
    }),
    /*
     * The server's own object, not the normalised one: the legacy shape
     * has to go back as the legacy shape so an older server keeps paging.
     */
    nextCursor:
      nextCursor === null
        ? null
        : (rawCursor as JSONObject as unknown as SessionReplayListCursor),
    ignoredFilters: Array.isArray(response.data["ignoredFilters"])
      ? readDtoStringArray(
          response.data as Record<string, unknown>,
          "ignoredFilters",
        )
      : [],
  };
}

export interface SessionReplayTableProps {
  rumApplicationId: ObjectID;
  /* Overrides the default "Sessions" card copy on embedded uses. */
  title?: string | undefined;
  description?: string | undefined;
}

/* ---- Signals column ---- */

export interface SessionReplaySignalBadge {
  key: string;
  severity: SessionReplayPlayabilitySeverity;
  /* undefined = not measured on this row: no badge, never "0". */
  getCount: (row: SessionReplaySummary) => number | undefined;
  /*
   * The badge's words for a count, in the language of the translator handed
   * in; English, word for word, without one.
   */
  getText: (count: number, translator?: Translator) => string;
  /*
   * The text when the row knows more than a count - the names of the
   * application's own signals. getText stays the fallback.
   */
  getRowText?:
    | ((
        row: SessionReplaySummary,
        count: number,
        translator?: Translator,
      ) => string)
    | undefined;
  /* The severity when it depends on the row; severity stays the fallback. */
  getRowSeverity?:
    | ((row: SessionReplaySummary) => SessionReplayPlayabilitySeverity)
    | undefined;
  /*
   * The text in two parts, each drawn on one line: a name, which ends in
   * "..." where the room ends, and how many more ("+2"), always whole.
   * Their words joined are getRowText's.
   */
  getRowParts?:
    | ((
        row: SessionReplaySummary,
        count: number,
        translator?: Translator,
      ) => SessionReplayBadgeParts)
    | undefined;
  /*
   * What the badge says on hover when its own text can be cut short: every
   * name, where the badge shows the first and "+2", or ends one in "...".
   */
  getRowHoverText?:
    | ((row: SessionReplaySummary) => string | undefined)
    | undefined;
  /*
   * Whether getRowText's words are a name someone typed, drawn as they are
   * and never looked up in the reader's language.
   */
  isRowTextUserContent?: ((row: SessionReplaySummary) => boolean) | undefined;
  /* The rail tab the badge links into. */
  rail: string;
  /*
   * The link's hover when no names are on it: which rail it opens. English,
   * a key the link looks up in the reader's language.
   */
  railTitle: string;
}

/*
 * Every counter the server's hasFrustration predicate sums over. Pinned by
 * a test against SESSION_REPLAY_SIGNAL_BADGES: a session that the
 * Frustration filter selects must show at least one badge, or the filter
 * looks broken and the row reads "Clean".
 */
export const SESSION_REPLAY_FRUSTRATION_COUNTERS: ReadonlyArray<
  keyof SessionReplaySummary
> = [
  "rageClickCount",
  "deadClickCount",
  "errorClickCount",
  "refreshRageCount",
  "customSignalFrustrationCount",
];

export interface SessionReplayBadgeParts {
  text: string;
  suffix: string | undefined;
}

/*
 * English, word for word, for a caller that hands in no translator: the
 * node tests, and anything that reads a badge's words outside the list.
 */
const ENGLISH: Translator = createTranslator(undefined, DEFAULT_LANGUAGE, {
  drawsOnPage: true,
});

// A fixed line in the translator's language.
function translateLine(text: string, translator: Translator): string {
  return translator.translateText(text) || text;
}

/*
 * The badge of the application's own signals: the name when one fired,
 * the first name and how many more when several did, so a row says
 * "Payment failed" rather than "2 signals". Amber when any of them counted
 * as frustration, grey when they were all markers. The name and "+2" are
 * drawn as two badges, each on one line (getSessionReplayCells).
 */
export function getCustomSignalBadgeParts(
  row: SessionReplaySummary,
  count: number,
  translator: Translator = ENGLISH,
): SessionReplayBadgeParts {
  const names: Array<string> = getCustomSignalNames(row);

  if (names.length === 0) {
    return {
      text: translator.translatePlural(
        { one: "{{count}} signal", other: "{{count}} signals" },
        count,
      ),
      suffix: undefined,
    };
  }

  return {
    text: names[0]!,
    suffix: names.length > 1 ? `+${names.length - 1}` : undefined,
  };
}

export function getCustomSignalBadgeText(
  row: SessionReplaySummary,
  count: number,
  translator: Translator = ENGLISH,
): string {
  const parts: SessionReplayBadgeParts = getCustomSignalBadgeParts(
    row,
    count,
    translator,
  );

  return parts.suffix ? `${parts.text} ${parts.suffix}` : parts.text;
}

// The names of the signals a row hit, without blank ones.
function getCustomSignalNames(row: SessionReplaySummary): Array<string> {
  return (row.customSignalNames ?? []).filter((name: string): boolean => {
    return name.trim().length > 0;
  });
}

/*
 * The widest an own signal's name is drawn, where the list has the room:
 * "Support chat opened" whole. A longer name ends in "...", so one long
 * name cannot take the room of the columns beside it.
 */
export const SESSION_REPLAY_ONE_LINE_BADGE_MAX_WIDTH_CLASS_NAME: string =
  "max-w-[10rem]";

export const SESSION_REPLAY_SIGNAL_BADGES: Array<SessionReplaySignalBadge> = [
  {
    key: "errors",
    severity: "danger",
    getCount: (row: SessionReplaySummary): number => {
      return row.errorCount;
    },
    getText: (count: number, translator: Translator = ENGLISH): string => {
      return translator.translatePlural(
        { one: "{{count}} error", other: "{{count}} errors" },
        count,
      );
    },
    rail: "errors",
    railTitle: translationKey("Open the errors rail of this session"),
  },
  {
    key: "rage",
    severity: "warning",
    getCount: (row: SessionReplaySummary): number => {
      return row.rageClickCount;
    },
    getText: (count: number, translator: Translator = ENGLISH): string => {
      return translator.translatePlural(
        { one: "{{count}} rage", other: "{{count}} rage" },
        count,
      );
    },
    rail: "interactions",
    railTitle: translationKey("Open the interactions rail of this session"),
  },
  {
    key: "dead",
    severity: "neutral",
    getCount: (row: SessionReplaySummary): number => {
      return row.deadClickCount;
    },
    getText: (count: number, translator: Translator = ENGLISH): string => {
      return translator.translatePlural(
        { one: "{{count}} dead", other: "{{count}} dead" },
        count,
      );
    },
    rail: "interactions",
    railTitle: translationKey("Open the interactions rail of this session"),
  },
  {
    key: "error-clicks",
    severity: "danger",
    getCount: (row: SessionReplaySummary): number => {
      return row.errorClickCount;
    },
    getText: (count: number, translator: Translator = ENGLISH): string => {
      return translator.translatePlural(
        { one: "{{count}} error click", other: "{{count}} error clicks" },
        count,
      );
    },
    rail: "interactions",
    railTitle: translationKey("Open the interactions rail of this session"),
  },
  {
    key: "refresh",
    severity: "info",
    getCount: (row: SessionReplaySummary): number => {
      return row.refreshRageCount;
    },
    getText: (count: number, translator: Translator = ENGLISH): string => {
      return translator.translatePlural(
        { one: "{{count}} refresh rage", other: "{{count}} refresh rage" },
        count,
      );
    },
    rail: "interactions",
    railTitle: translationKey("Open the interactions rail of this session"),
  },
  {
    key: "custom-signals",
    severity: "neutral",
    getCount: (row: SessionReplaySummary): number | undefined => {
      /*
       * Every hit, frustrating or not. The larger of the two, so a row
       * whose frustration count arrived without the total still shows.
       */
      if (
        row.customSignalCount === undefined &&
        row.customSignalFrustrationCount === undefined
      ) {
        return undefined;
      }

      return Math.max(
        row.customSignalCount ?? 0,
        row.customSignalFrustrationCount ?? 0,
      );
    },
    getText: (count: number, translator: Translator = ENGLISH): string => {
      return translator.translatePlural(
        { one: "{{count}} signal", other: "{{count}} signals" },
        count,
      );
    },
    getRowText: getCustomSignalBadgeText,
    getRowParts: getCustomSignalBadgeParts,
    isRowTextUserContent: (row: SessionReplaySummary): boolean => {
      return getCustomSignalNames(row).length > 0;
    },
    getRowHoverText: (row: SessionReplaySummary): string | undefined => {
      const names: Array<string> = getCustomSignalNames(row);

      return names.length > 0 ? names.join(", ") : undefined;
    },
    getRowSeverity: (
      row: SessionReplaySummary,
    ): SessionReplayPlayabilitySeverity => {
      return (row.customSignalFrustrationCount ?? 0) > 0
        ? "warning"
        : "neutral";
    },
    rail: "interactions",
    railTitle: translationKey("Open the interactions rail of this session"),
  },
  {
    key: "traces",
    severity: "info",
    getCount: (row: SessionReplaySummary): number | undefined => {
      return row.traceCount;
    },
    getText: (count: number, translator: Translator = ENGLISH): string => {
      return translator.translatePlural(
        { one: "{{count}} trace", other: "{{count}} traces" },
        count,
      );
    },
    rail: "traces",
    railTitle: translationKey("Open the traces rail of this session"),
  },
  {
    key: "exception-groups",
    severity: "neutral",
    getCount: (row: SessionReplaySummary): number | undefined => {
      return row.exceptionGroupCount;
    },
    getText: (count: number, translator: Translator = ENGLISH): string => {
      return translator.translatePlural(
        {
          one: "{{count}} exception group",
          other: "{{count}} exception groups",
        },
        count,
      );
    },
    rail: "errors",
    railTitle: translationKey("Open the errors rail of this session"),
  },
];

const SEVERITY_TO_BADGE: Record<
  SessionReplayPlayabilitySeverity,
  StatusBadgeType
> = {
  success: StatusBadgeType.Success,
  info: StatusBadgeType.Info,
  warning: StatusBadgeType.Warning,
  danger: StatusBadgeType.Danger,
  neutral: StatusBadgeType.Neutral,
};

/*
 * "/checkout/payment" from a stored URL; the raw string when it is not one,
 * and a React Native screen stored as "null/<route>" before #8384 its route
 * (readStoredAddress).
 */
export function pathOf(url: string): string {
  if (!url) {
    return "";
  }

  const stored: string = readStoredAddress(url);

  try {
    const parsed: globalThis.URL = new globalThis.URL(stored);

    return `${parsed.pathname}${parsed.search}` || "/";
  } catch {
    return stored;
  }
}

/*
 * The value the player's "Sessions" back link accepts: a SAME-ORIGIN
 * relative path with its query string. readReplayListUrl (ReplayViewPrefs)
 * refuses anything that is not a "/..." path - it is about to be handed to
 * the router, so an absolute or protocol-relative value would be an open
 * redirect - and stamping window.location.href there meant the back link
 * silently fell back to the unfiltered list every time.
 */
export function toListBackLinkValue(href: string): string {
  try {
    const parsed: globalThis.URL = new globalThis.URL(
      href,
      window.location.href,
    );

    return `${parsed.pathname}${parsed.search}` || "/";
  } catch {
    return "";
  }
}

/*
 * Whether anyone can see the list right now. A backgrounded tab, a
 * minimised window or a locked screen reads "hidden", and the list stops
 * refreshing itself until it is looked at again.
 */
function isDocumentVisible(): boolean {
  return document.visibilityState === "visible";
}

/*
 * "visible": a load the viewer caused - it shows the skeleton and reports
 * errors. "silent": the auto-refresh re-reading the page in place.
 */
type SessionReplayListLoadMode = "visible" | "silent";

function readStorage(key: string): string | null {
  try {
    return window.sessionStorage.getItem(key);
  } catch {
    return null;
  }
}

function writeStorage(key: string, value: string): void {
  try {
    window.sessionStorage.setItem(key, value);
  } catch {
    /* Private mode or a full store: the memory is a convenience. */
  }
}

function removeStorage(key: string): void {
  try {
    window.sessionStorage.removeItem(key);
  } catch {
    /* Nothing to clear, or nowhere to clear it from. */
  }
}

/* What the mount reads: the list state, and the hand-off it was resolved from. */
interface InitialListState {
  state: SessionReplayListUrlState;
  /*
   * The digest the URL carried and the label it was swapped for, or null
   * when nothing was handed off. Kept so the URL this list writes can keep
   * saying userKey=<digest> for as long as the reference filter is that
   * person (see SessionReplayListUrlExtras.handedOffUser).
   */
  handedOffUser: HandedOffUserFilterLabel | null;
}

/*
 * The list state the URL names, with the Users page's hand-off resolved:
 * when the URL carries userKey= and the Users page parked that person's
 * label for us, the digest becomes the reference so the search box, the
 * chip and the request all read as if the label had been clicked here.
 * The entry is consumed on the way, but the digest stays in the address
 * bar - so a reload of the same URL narrows by the digest, exactly like a
 * pasted link would, rather than by nobody.
 */
function readInitialListState(rumApplicationId: string): InitialListState {
  const state: SessionReplayListUrlState = readListStateFromSearch(
    window.location.search,
  );
  const storageKey: string = buildUserFilterLabelStorageKey(rumApplicationId);
  const resolved: SessionReplayListUrlState = resolveHandedOffUserFilter(
    state,
    readStorage(storageKey),
  );

  if (resolved === state) {
    return { state: state, handedOffUser: null };
  }

  removeStorage(storageKey);

  return {
    state: resolved,
    handedOffUser: {
      identifiedUserKey: state.advanced.identifiedUserKey.trim(),
      identifiedUserLabel: resolved.advanced.identifiedUserRef,
    },
  };
}

/* ---- Row ---- */

interface SessionReplayRowProps {
  row: SessionReplaySummary;
  rumApplicationId: string;
  nowUnixMs: number;
  onOpen: (route: Route, openInNewTab: boolean) => void;
  /*
   * "Every session from this person": the user cell hands back the one
   * identity filter that selects them (see describeSessionUser) and the
   * table applies it in place of any other identity filter.
   */
  onFilterByUser: (filter: Partial<SessionReplayAdvancedFilters>) => void;
  // The reader's: every word the row draws is looked up with it.
  translator: Translator;
}

function routeForSession(
  rumApplicationId: string,
  sessionId: string,
): Route | null {
  if (!sessionId) {
    return null;
  }

  try {
    return RouteUtil.populateRouteParams(
      RouteMap[PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_VIEW] as Route,
      { modelId: new ObjectID(rumApplicationId), subModelId: sessionId },
    );
  } catch {
    return null;
  }
}

function getSessionReplayCells(
  props: SessionReplayRowProps,
): Array<ReactElement> {
  const { row, translator } = props;
  const route: Route | null = routeForSession(
    props.rumApplicationId,
    row.sessionId,
  );
  const playability: SessionReplayPlayability = getSessionReplayPlayability(
    row,
    props.nowUnixMs,
  );

  const startedAt: Date | null =
    row.startTimeUnixMs !== undefined
      ? new Date(row.startTimeUnixMs)
      : row.startTime
        ? OneUptimeDate.fromString(row.startTime)
        : null;
  const hasStart: boolean = startedAt !== null && !isNaN(startedAt.getTime());
  const absoluteStart: string = hasStart
    ? OneUptimeDate.getDateAsLocalFormattedString(startedAt as Date)
    : "";

  const entryPath: string = pathOf(row.entryUrl);
  const routePaths: Array<string> = (row.routes ?? [])
    .map((url: string): string => {
      return pathOf(url);
    })
    .filter((path: string): boolean => {
      return path.length > 0;
    });

  const deviceParts: Array<string> = [
    [row.browserName, row.browserVersion].filter(Boolean).join(" "),
    row.osName,
    row.countryCode,
  ].filter((part: string): boolean => {
    return Boolean(part);
  });

  const deviceIcon: IconProp = isSessionReplayHandheldDevice(row.deviceType)
    ? IconProp.DevicePhoneMobile
    : IconProp.ComputerDesktop;

  const signalEntries: Array<{ text: string; element: ReactElement }> =
    SESSION_REPLAY_SIGNAL_BADGES.flatMap(
      (
        badge: SessionReplaySignalBadge,
      ): Array<{ text: string; element: ReactElement }> => {
        const count: number | undefined = badge.getCount(row);

        if (count === undefined || count <= 0) {
          return [];
        }

        const text: string = badge.getRowText
          ? badge.getRowText(row, count, translator)
          : badge.getText(count, translator);
        const severity: SessionReplayPlayabilitySeverity = badge.getRowSeverity
          ? badge.getRowSeverity(row)
          : badge.severity;
        const badgeRoute: Route | null = buildReplayMomentRoute({
          rumApplicationId: props.rumApplicationId,
          sessionId: row.sessionId,
          rail: badge.rail,
        });
        const parts: SessionReplayBadgeParts | null = badge.getRowParts
          ? badge.getRowParts(row, count, translator)
          : null;
        const isUserContent: boolean =
          badge.isRowTextUserContent?.(row) ?? false;
        /*
         * A name on one line, and how many more beside it - or under it,
         * where the column has no room for both: "Payment failed" stays
         * whole in the Signals column at 1280px, where "Payment failed +1"
         * in one badge ran onto a second line, "+1" alone on it. The name's
         * box asks the table for no room of its own - a grid of one
         * minmax(0, 1fr) column is 0px wide at its narrowest - so a long
         * name ends in "..." in the column the list fits a laptop with,
         * rather than push Recording under the sticky Watch column; with
         * room to spare it is drawn whole, up to its widest.
         */
        const element: ReactElement = parts ? (
          <>
            <span
              className={`grid min-w-0 grid-cols-1 justify-items-start ${SESSION_REPLAY_ONE_LINE_BADGE_MAX_WIDTH_CLASS_NAME}`}
            >
              <StatusBadge
                text={parts.text}
                isOneLine={true}
                type={SEVERITY_TO_BADGE[severity]}
                isUserContent={isUserContent}
              />
            </span>
            {parts.suffix ? (
              <>
                {/* A space for the words read aloud; the gap draws it. */}{" "}
                <span
                  className="inline-flex"
                  data-testid="session-row-more-own-signals"
                >
                  <StatusBadge
                    text={parts.suffix}
                    type={SEVERITY_TO_BADGE[severity]}
                  />
                </span>
              </>
            ) : (
              <></>
            )}
          </>
        ) : (
          <StatusBadge
            text={text}
            type={SEVERITY_TO_BADGE[severity]}
            isUserContent={isUserContent}
          />
        );
        const boxClassName: string = parts
          ? "inline-flex min-w-0 max-w-full flex-wrap items-center gap-1.5"
          : "inline-flex";

        return [
          {
            text: text,
            element: badgeRoute ? (
              <Link
                key={badge.key}
                to={badgeRoute}
                className={boxClassName}
                title={badge.getRowHoverText?.(row) ?? badge.railTitle}
              >
                {element}
              </Link>
            ) : (
              <span key={badge.key} className={boxClassName}>
                {element}
              </span>
            ),
          },
        ];
      },
    );

  if (row.triggerReason === SessionReplayTriggerReason.Performance) {
    signalEntries.push({
      // For the "+N" fold's list; the badge looks "Slow" up itself.
      text: translateLine("Slow", translator),
      element: (
        <span key="slow" className="inline-flex">
          <StatusBadge text="Slow" type={StatusBadgeType.Warning} />
        </span>
      ),
    });
  }

  /*
   * The first few badges, then one "+N" that names the rest on hover and
   * for a screen reader: folding them must not lose a signal, only the
   * space it took.
   */
  const shownSignals: Array<ReactElement> = signalEntries
    .slice(0, MAX_SIGNAL_BADGES)
    .map((entry: { text: string; element: ReactElement }): ReactElement => {
      return entry.element;
    });
  const foldedSignals: Array<string> = signalEntries
    .slice(MAX_SIGNAL_BADGES)
    .map((entry: { text: string; element: ReactElement }): string => {
      return entry.text;
    });
  const badges: Array<ReactElement> = [...shownSignals];

  if (foldedSignals.length > 0) {
    badges.push(
      <span
        key="more"
        className="inline-flex"
        title={formatList(foldedSignals, translator)}
        data-testid="session-row-more-signals"
      >
        <StatusBadge
          text={`+${foldedSignals.length}`}
          type={StatusBadgeType.Neutral}
        />
        <span className="sr-only">
          : {formatList(foldedSignals, translator)}
        </span>
      </span>,
    );
  }

  const idleShare: string | null = formatIdleShare(
    row.activeMs,
    row.durationMs,
  );
  const activityParts: Array<string> = [];

  if (row.pageCount > 0) {
    activityParts.push(
      translator.translatePlural(
        { one: "{{count}} page", other: "{{count}} pages" },
        row.pageCount,
      ),
    );
  }

  if (row.clickCount !== undefined && row.clickCount > 0) {
    activityParts.push(
      translator.translatePlural(
        { one: "{{count}} click", other: "{{count}} clicks" },
        row.clickCount,
      ),
    );
  }

  // "3 pages · 9 clicks", or why there is nothing to count yet.
  const activityText: string =
    activityParts.length > 0
      ? formatInline(activityParts, translator)
      : row.isFinalized
        ? translateLine("no pages counted", translator)
        : translateLine("counting", translator);

  /*
   * Who this session belongs to, ranked the one way every cell ranks it
   * (SessionReplayUserIdentity): a readable label, a withheld one, a
   * visitor id, or nothing. The name is a button whenever a fact on the
   * row can select this person's other sessions - which is the question a
   * support engineer opens this list to answer.
   */
  const user: SessionUserDescription = describeSessionUser(
    {
      identifiedUserLabel: row.identifiedUserLabel,
      isIdentityVisible: row.isIdentityVisible !== false,
      identifiedUserKey: row.identifiedUserKey,
      visitorId: row.visitorId,
    },
    translator,
  );

  const userNameClassName: string =
    user.kind === "identified"
      ? "font-medium text-gray-900"
      : user.kind === "hidden"
        ? "italic text-gray-500"
        : user.kind === "visitor"
          ? "text-gray-700"
          : "text-gray-500";

  const userName: ReactElement = (
    <span
      className={`truncate text-sm ${userNameClassName}`}
      data-testid="session-row-user"
      data-user-kind={user.kind}
    >
      {user.text}
    </span>
  );

  const userLabel: ReactElement = user.filter ? (
    <button
      type="button"
      className={`block min-w-0 max-w-full truncate rounded text-left text-sm hover:text-indigo-700 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${userNameClassName}`}
      title={user.title}
      data-testid="session-row-user-filter"
      onClick={(): void => {
        props.onFilterByUser(
          user.filter as Partial<SessionReplayAdvancedFilters>,
        );
      }}
    >
      {userName}
    </button>
  ) : (
    <Tooltip text={user.title} isTextTranslated={true}>
      <span
        className="block min-w-0 max-w-full truncate"
        tabIndex={0}
        /*
         * The cell's words, then its hover: for a hidden user the request
         * that names the grant (#7320), as the tooltip says it.
         */
        aria-label={translator.translateTemplate("{{label}}: {{description}}", {
          label: user.text,
          description: user.title,
        })}
      >
        {userName}
      </span>
    </Tooltip>
  );

  /*
   * Active share of the wall clock as a bar: the "idle 40%" text beside
   * the duration says it, the bar makes a page of rows scannable for the
   * sessions where somebody was actually doing something.
   */
  const activePercent: number | null =
    row.activeMs !== undefined && row.durationMs > 0
      ? Math.max(
          0,
          Math.min(100, Math.round((row.activeMs / row.durationMs) * 100)),
        )
      : null;

  const triggerLabel: string = describeTriggerReason(
    row.triggerReason,
    row.samplePercentageAtCapture,
  );

  /*
   * Every cell is a one-column grid (a minmax(0, 1fr) track adds nothing to
   * the column's minimum width) holding a stack of one-line facts
   * (SESSION_REPLAY_CELL_LINE_CLASS_NAME): a line ends in "..." where its
   * column does rather than widening the table - the Recording column went
   * under the sticky Actions column from a laptop up to 1600px - or
   * wrapping onto the next. A row reads in three short lines, as a table's
   * rows do, where it used to run to six at 1280.
   */
  const trail: SessionReplayRouteTrail = getSessionReplayRouteTrail(
    entryPath,
    routePaths,
  );
  /*
   * The whole journey, entry page first, for the trail's title: each page
   * set apart, the arrows pointing the way the page reads.
   */
  const journeyTitle: string = joinWithArrowsOn(
    (routePaths[0] === entryPath
      ? routePaths
      : [entryPath, ...routePaths]
    ).filter((path: string): boolean => {
      return path.length > 0;
    }),
    translator.language,
  );
  const sessionIdText: string = row.sessionId.slice(0, 8) || EMPTY_VALUE_MARK;

  return [
    <div key="0" className="grid grid-cols-1">
      <div className="min-w-0">
        <div className="flex min-w-0 items-center gap-2">
          {/*
           * Only a session that may still receive footage pulses. An
           * ended one is waiting on the finalizer, not on the end user.
           */}
          {isSessionReplayRecordingLive(row) &&
            playability.kind === "recording" && (
              <span
                className="h-2 w-2 flex-none animate-pulse rounded-full bg-red-500"
                role="img"
                aria-label={translateLine("Recording now", translator)}
                data-testid="session-row-live"
              />
            )}
          {route ? (
            <Link
              to={route}
              className="truncate text-sm font-semibold text-gray-900 group-hover:text-indigo-700"
              title={row.entryUrl || undefined}
            >
              {entryPath || translateLine("Unknown page", translator)}
            </Link>
          ) : (
            <span className="truncate text-sm font-semibold text-gray-900">
              {entryPath || translateLine("Unknown page", translator)}
            </span>
          )}
        </div>
        {/*
         * Where the session went next, on one line under the page it
         * entered on: "→ /cart → /checkout", then "+2" for the pages not
         * written out. The whole journey is on the line's title.
         */}
        {trail.shown.length > 0 && (
          <div
            className="mt-0.5 flex min-w-0 items-center text-xs text-gray-500"
            data-testid="session-row-routes"
            title={journeyTitle}
          >
            <span className={SESSION_REPLAY_CELL_LINE_CLASS_NAME}>
              {trail.shown.map((path: string, index: number): ReactElement => {
                return (
                  <Fragment key={`${path}-${index}`}>
                    <span aria-hidden="true" className="text-gray-400">
                      {index > 0 ? " " : ""}
                      <DirectionArrow />{" "}
                    </span>
                    <bdi className="font-medium text-gray-600">{path}</bdi>
                  </Fragment>
                );
              })}
            </span>
            {trail.hiddenCount > 0 && (
              <span
                className="ml-1 flex-none text-gray-500"
                data-testid="session-row-routes-more"
              >
                +{formatReaderNumber(trail.hiddenCount)}
              </span>
            )}
          </div>
        )}
        {/*
         * When it started, then the short id, on one line. The start is
         * kept whole - never "7 minute..." - and the id is shown whole or
         * not at all: where the column is too narrow for both, it wraps
         * onto a second line the row clips (SESSION_REPLAY_WHEN_LINE_CLASS_NAME)
         * rather than reading "aaa...". The whole id is on its title and in
         * the row's ⋯ (Show ID), and the exact start on the start's title.
         */}
        <div
          className={SESSION_REPLAY_WHEN_LINE_CLASS_NAME}
          data-testid="session-row-when"
        >
          {hasStart && (
            <time
              className="flex-none"
              dateTime={(startedAt as Date).toISOString()}
              title={absoluteStart}
              data-testid="session-row-start"
            >
              {OneUptimeDate.fromNow(startedAt as Date)}
            </time>
          )}
          <span
            className="inline-flex flex-none items-center gap-1.5"
            data-testid="session-row-id"
          >
            {hasStart && (
              <span aria-hidden="true" className="text-gray-400">
                <InlineSeparator markOnly />
              </span>
            )}
            <span
              className="font-mono text-xs text-gray-500"
              title={row.sessionId}
            >
              {getValueOrQuietDash(sessionIdText, { isSmall: true })}
            </span>
          </span>
        </div>
      </div>
    </div>,
    <div key="1" className="grid grid-cols-1">
      <div className="flex min-w-0 items-center gap-2">
        <SessionReplayUserAvatar
          initials={user.initials}
          hue={user.hue}
          size="sm"
        />
        <div className="min-w-0">
          {userLabel}
          <div className="mt-0.5 flex items-center gap-1 truncate text-xs text-gray-500">
            <Icon
              icon={deviceIcon}
              className="h-3.5 w-3.5 flex-none text-gray-400"
            />
            <span className="truncate">
              {deviceParts.length > 0
                ? formatInline(deviceParts, translator)
                : translateLine("Unknown device", translator)}
            </span>
          </div>
        </div>
      </div>
    </div>,
    <div key="2" className="grid grid-cols-1">
      <div className="font-mono text-sm font-medium tabular-nums text-gray-900">
        {getValueOrQuietDash(formatSessionDuration(row.durationMs, translator))}
      </div>
      <div
        className={`mt-0.5 text-xs text-gray-500 ${SESSION_REPLAY_CELL_LINE_CLASS_NAME}`}
        title={activityText}
        data-testid="session-row-activity"
      >
        {activityText}
      </div>
      {/*
       * How much of it somebody was doing something: the active share as a
       * bar, and the idle share beside it in words.
       */}
      {(activePercent !== null || idleShare) && (
        <div className="mt-1 flex min-w-0 items-center gap-2">
          {activePercent !== null && (
            <div
              className="h-1 w-12 flex-none overflow-hidden rounded-full bg-gray-100"
              title={translator.translateTemplate(
                "active {{active}}% · idle {{idle}}%",
                {
                  active: translator.formatNumber(activePercent),
                  idle: translator.formatNumber(100 - activePercent),
                },
              )}
              data-testid="session-row-activity-bar"
            >
              <div
                className="h-full rounded-full bg-indigo-400"
                style={{ width: `${activePercent}%` }}
              />
            </div>
          )}
          {idleShare && (
            <span
              className={`text-xs text-gray-500 ${SESSION_REPLAY_CELL_LINE_CLASS_NAME}`}
              data-testid="session-row-idle"
            >
              {idleShare}
            </span>
          )}
        </div>
      )}
    </div>,
    <div key="3">
      {/*
       * The badges sit side by side while the column has room, and under
       * one another where it has none - three to the column at a laptop's
       * 1280px. Under one another they are 4px apart, as a table row's
       * labels are (Labels' TABLE_LABELS_CLASS_NAME): three Pills 6px apart
       * made the row 105px, past the three short lines and a badge a row
       * of this list is held to.
       */}
      {badges.length > 0 ? (
        <div className="flex flex-wrap gap-x-1.5 gap-y-1">{badges}</div>
      ) : row.isFinalized ? (
        <span className="text-sm text-gray-500">
          {translateLine("Clean", translator)}
        </span>
      ) : (
        /*
         * "Clean" is a claim, and it is only true once the finalizer has
         * counted every chunk. Before that the header carries chunk 0's
         * signals only.
         */
        <span className="text-sm text-gray-500">
          {translateLine("Not counted yet", translator)}
        </span>
      )}
    </div>,
    <div key="4" className="grid grid-cols-1">
      <div className="flex items-center gap-1.5">
        <Tooltip text={playability.tooltip}>
          <span
            className="inline-flex"
            tabIndex={0}
            aria-label={translator.translateTemplate(
              "{{label}}: {{description}}",
              {
                label: translateLine(playability.text, translator),
                description: translateLine(playability.tooltip, translator),
              },
            )}
            data-testid="session-row-playability"
            data-kind={playability.kind}
          >
            <StatusBadge
              text={playability.text}
              type={SEVERITY_TO_BADGE[playability.severity]}
            />
          </span>
        </Tooltip>
      </div>
      {/*
       * Under the badge, a line each: its facts ("about 15s missing",
       * "expires in 28d", "live") and why the session was uploaded ("On
       * error", "Always-on").
       */}
      {playability.detailLines.map((line: string): ReactElement => {
        return (
          <div
            key={line}
            className={`mt-0.5 text-xs text-gray-500 ${SESSION_REPLAY_CELL_LINE_CLASS_NAME}`}
            title={line}
            data-testid="session-row-playability-detail"
          >
            {line}
          </div>
        );
      })}
      <div
        className={`mt-0.5 text-xs text-gray-500 ${SESSION_REPLAY_CELL_LINE_CLASS_NAME}`}
        title={translator.translateTemplate(
          "Why this session was uploaded: {{trigger}}",
          { trigger: triggerLabel },
        )}
        data-testid="session-row-trigger"
      >
        {triggerLabel}
      </div>
      {row.fidelityNotices.length > 0 && (
        <div
          className={`mt-0.5 text-xs text-amber-700 ${SESSION_REPLAY_CELL_LINE_CLASS_NAME}`}
        >
          {translator.translatePlural(
            {
              one: "{{count}} fidelity notice",
              other: "{{count}} fidelity notices",
            },
            row.fidelityNotices.length,
          )}
        </div>
      )}
    </div>,
    /*
     * The row's one button. It stays a real link rather than becoming an
     * action button, so Cmd-click and middle-click still open the player in
     * a new tab. Everything else the row can do sits in the ⋯ menu that the
     * Table draws beside it - see getSessionReplayRowActions.
     */
    <div key="5">
      {route &&
        (playability.isWatchable ? (
          <Link
            to={route}
            className="inline-flex items-center gap-1.5 rounded-lg bg-white px-3 py-1.5 text-xs font-semibold text-gray-700 shadow-sm ring-1 ring-inset ring-gray-300 transition-colors hover:bg-indigo-600 hover:text-white hover:ring-indigo-600"
            title={translator.translateTemplate("Watch session {{id}}", {
              id: row.sessionId.slice(0, 8),
            })}
            isTitleTranslated={true}
          >
            <Icon icon={IconProp.Play} className="h-3.5 w-3.5" />
            <span data-testid="session-row-watch">
              {translateLine("Watch", translator)}
            </span>
          </Link>
        ) : (
          <Link
            to={route}
            className="inline-flex items-center gap-1.5 rounded-lg bg-white px-3 py-1.5 text-xs font-medium text-gray-500 shadow-sm ring-1 ring-inset ring-gray-300 transition-colors hover:bg-gray-50 hover:text-gray-800"
            title={translator.translateTemplate(
              "{{status}}: open the session's signals without footage",
              {
                status: composedValue((sentence: Translator): string => {
                  return translateLine(playability.text, sentence);
                }),
              },
            )}
            isTitleTranslated={true}
          >
            <span data-testid="session-row-signals-only">
              {translateLine("Signals only", translator)}
            </span>
          </Link>
        ))}
    </div>,
  ];
}

/*
 * Where "Watch from first error" opens this row: the player one second
 * before the first error, on the errors rail. Null whenever the row has no
 * such moment to offer - no session route, footage that will not play, or
 * no error - and then the action is not on the row at all, exactly as the
 * old "from 1st error" link was not.
 */
export function getSessionReplayFirstErrorRoute(
  props: Pick<SessionReplayRowProps, "row" | "rumApplicationId" | "nowUnixMs">,
): Route | null {
  const { row } = props;

  if (!routeForSession(props.rumApplicationId, row.sessionId)) {
    return null;
  }

  if (!getSessionReplayPlayability(row, props.nowUnixMs).isWatchable) {
    return null;
  }

  if (row.errorCount <= 0) {
    return null;
  }

  return buildReplayMomentRoute({
    rumApplicationId: props.rumApplicationId,
    sessionId: row.sessionId,
    t: row.firstErrorOffsetMs ?? 0,
    rail: "errors",
  });
}

function getSessionReplayRowProps(
  props: SessionReplayRowProps,
): React.HTMLAttributes<HTMLElement> {
  const { row, translator } = props;
  const route: Route | null = routeForSession(
    props.rumApplicationId,
    row.sessionId,
  );
  const openRow: (event: React.MouseEvent | React.KeyboardEvent) => void = (
    event: React.MouseEvent | React.KeyboardEvent,
  ): void => {
    if (!route) {
      return;
    }

    const target: HTMLElement | null = event.target as HTMLElement | null;

    /*
     * The row's ⋯ menu is portalled to document.body, but React still
     * bubbles its clicks up the component tree to this row. A click that
     * landed outside the row's own elements - on the menu's padding, say -
     * is not a click on the row.
     */
    if (
      target instanceof Node &&
      event.currentTarget instanceof Node &&
      !event.currentTarget.contains(target)
    ) {
      return;
    }

    /* A click on a link or button inside the row is that control's, not the row's. */
    if (
      target &&
      target.closest &&
      target.closest("a, button, input, select")
    ) {
      return;
    }

    const openInNewTab: boolean =
      "metaKey" in event && (event.metaKey || event.ctrlKey || event.shiftKey);

    props.onOpen(route, openInNewTab);
  };

  const attributes: React.HTMLAttributes<HTMLElement> & {
    "data-testid": string;
    "data-session-id": string;
  } = {
    "data-testid": "session-row",
    "data-session-id": row.sessionId,
    className: route
      ? "group cursor-pointer transition-colors hover:bg-gray-50 focus-within:bg-indigo-50/40 focus-visible:outline-indigo-600"
      : "",
    tabIndex: route ? 0 : undefined,
    "aria-label": route
      ? pathOf(row.entryUrl)
        ? translator.translateTemplate("Open session {{id}} from {{page}}", {
            id: row.sessionId.slice(0, 8),
            page: pathOf(row.entryUrl),
          })
        : translator.translateTemplate(
            "Open session {{id}} from an unknown page",
            { id: row.sessionId.slice(0, 8) },
          )
      : undefined,
    onClick: openRow,
    onKeyDown: (event: React.KeyboardEvent<HTMLElement>): void => {
      if (event.key === "Enter" && event.target === event.currentTarget) {
        openRow(event);
      }
    },
  };
  return attributes;
}

interface SessionReplayTableRow extends SessionReplaySummary {
  cells: Array<ReactElement>;
  /* See getSessionReplayFirstErrorRoute; null keeps the action off the row. */
  firstErrorRoute: Route | null;
  /* This session on the User Flows page. */
  journeyRoute: Route | null;
}

/*
 * The row's ⋯ menu. Watch (or Signals only) is the row's button and stays
 * a link in the Actions cell; what used to hang under it as a small "from
 * 1st error" link is a menu item now, so a row reads as one control rather
 * than two stacked ones. It is pinned to the menu because it is never the
 * first thing to reach for - Watch is - and with no other action beside it
 * the split would otherwise promote it to a second button.
 *
 * Every row's menu also has Show ID - the session's whole ID, to copy into a
 * ticket or the search box's id: - as every model table's rows have. So every
 * row carries a ⋯, and the rows' Watch buttons line up in one column: a row
 * without one used to draw its Watch where the others' ⋯ was. View journey
 * sits there too: the session's pages in order, which a row's route list,
 * sorted and cut short, cannot say.
 *
 * The one thing given up: menu items are buttons, and a row action never sees
 * the click event, so Cmd/Ctrl-click and middle-click cannot open this jump in
 * a new tab the way the old inline link could. Watch - the row's link - still
 * can, and the player it opens has the errors rail one click away.
 */
function getSessionReplayRowActions(
  openSession: (route: Route, openInNewTab: boolean) => void,
  showSessionId: (sessionId: string) => void,
): Array<ActionButtonSchema<SessionReplayTableRow>> {
  return [
    {
      title: "Watch from first error",
      icon: IconProp.Play,
      buttonStyleType: ButtonStyleType.OUTLINE,
      placement: ActionButtonPlacement.MoreMenu,
      tooltip: "Open the player one second before the first error",
      isVisible: (row: SessionReplayTableRow): boolean => {
        return Boolean(row.firstErrorRoute);
      },
      onClick: (
        row: SessionReplayTableRow,
        onCompleteAction: VoidFunction,
      ): void => {
        /*
         * The way the row itself opens a session, so the player's back
         * link is re-stamped with the list exactly as the viewer left it.
         */
        if (row.firstErrorRoute) {
          openSession(row.firstErrorRoute, false);
        }

        onCompleteAction();
      },
    },
    {
      title: "View journey",
      icon: IconProp.Share,
      buttonStyleType: ButtonStyleType.OUTLINE,
      placement: ActionButtonPlacement.MoreMenu,
      tooltip: "See this session's pages in order, on User Flows",
      isVisible: (row: SessionReplayTableRow): boolean => {
        return Boolean(row.journeyRoute);
      },
      onClick: (
        row: SessionReplayTableRow,
        onCompleteAction: VoidFunction,
      ): void => {
        if (row.journeyRoute) {
          openSession(row.journeyRoute, false);
        }

        onCompleteAction();
      },
    },
    {
      title: "Show ID",
      // The ID card "Show ID" wears in every menu.
      icon: IconProp.Identification,
      buttonStyleType: ButtonStyleType.OUTLINE,
      placement: ActionButtonPlacement.MoreMenu,
      // Never offered on a row with no ID to show.
      isVisible: (row: SessionReplayTableRow): boolean => {
        return Boolean(row.sessionId);
      },
      onClick: (
        row: SessionReplayTableRow,
        onCompleteAction: VoidFunction,
      ): void => {
        showSessionId(row.sessionId);
        onCompleteAction();
      },
    },
  ];
}

const SESSION_REPLAY_COLUMNS: Columns<SessionReplayTableRow> = [
  {
    title: "Session",
    key: "startTime",
    wrapContent: true,
    wrapMaxWidthClassName: "max-w-xs",
    contentClassName: SESSION_REPLAY_SESSION_COLUMN_MIN_WIDTH_CLASS_NAME,
  },
  {
    title: "User & device",
    key: "identifiedUserLabel",
    wrapContent: true,
    wrapMaxWidthClassName: "max-w-xs",
  },
  /*
   * Three short columns - a duration over its activity, a few badges, a
   * badge over a line - whose words wrap, on a lower floor than the table's.
   */
  {
    title: "Duration",
    key: "durationMs",
    wrapContent: true,
    wrapMaxWidthClassName: "max-w-48",
    contentClassName: SESSION_REPLAY_SHORT_COLUMN_MIN_WIDTH_CLASS_NAME,
  },
  {
    title: "Signals",
    key: "errorCount",
    wrapContent: true,
    wrapMaxWidthClassName: "max-w-56",
    contentClassName: SESSION_REPLAY_SHORT_COLUMN_MIN_WIDTH_CLASS_NAME,
  },
  {
    title: "Recording",
    key: "isFinalized",
    wrapContent: true,
    wrapMaxWidthClassName: "max-w-56",
    contentClassName: SESSION_REPLAY_SHORT_COLUMN_MIN_WIDTH_CLASS_NAME,
  },
  { title: "Actions", key: "sessionId", type: FieldType.Actions },
].map(
  (
    column: {
      title: string;
      key: string | null;
      type?: FieldType;
      wrapContent?: boolean;
      wrapMaxWidthClassName?: string;
      contentClassName?: string;
    },
    index: number,
  ) => {
    return {
      ...column,
      key: column.key as keyof SessionReplayTableRow | null,
      type: column.type || FieldType.Element,
      disableSort: true,
      getElement: (row: SessionReplayTableRow): ReactElement => {
        return row.cells[index] as ReactElement;
      },
    };
  },
);

/* ---- Table ---- */

const SessionReplayTable: FunctionComponent<SessionReplayTableProps> = (
  props: SessionReplayTableProps,
): ReactElement => {
  /*
   * Navigation.getLastParamAsObjectID returns a NEW ObjectID on every call and
   * the page recomputes it every render, so keying the fetch on the object
   * itself would refire the whole list on any unrelated parent re-render.
   */
  const rumApplicationIdString: string = props.rumApplicationId.toString();

  /*
   * Read once per mount: every later URL write comes from this component,
   * so re-reading the address bar would only echo our own state back.
   */
  const [initial] = useState<InitialListState>((): InitialListState => {
    return readInitialListState(rumApplicationIdString);
  });
  const initialState: SessionReplayListUrlState = initial.state;
  const handedOffUser: HandedOffUserFilterLabel | null = initial.handedOffUser;

  const [rows, setRows] = useState<Array<SessionReplaySummary>>([]);
  const [hasMore, setHasMore] = useState<boolean>(false);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  /*
   * What failed, as the server said it; worded where it is drawn
   * (describeSessionReplayListError), so the words follow the reader's
   * language.
   */
  const [error, setError] = useState<SessionReplayListFailure | null>(null);
  const [signal, setSignal] = useState<string>(initialState.signal);
  /*
   * Applied filters drive the fetch. The search box and the modal both
   * edit this one object; chips announce it above the rows.
   */
  const [advancedFilters, setAdvancedFilters] =
    useState<SessionReplayAdvancedFilters>(initialState.advanced);
  const [sortBy, setSortBy] = useState<SessionReplaySortBy>(
    initialState.sortBy,
  );
  const [timeRange, setTimeRange] = useState<RangeStartAndEndDateTime>(
    initialState.timeRange,
  );
  const [itemsOnPage, setItemsOnPage] = useState<number>(
    DEFAULT_SESSION_REPLAY_ITEMS_ON_PAGE,
  );
  const [isFilterModalOpen, setIsFilterModalOpen] = useState<boolean>(false);
  // The session whose whole ID a row's Show ID put on screen.
  const [shownSessionId, setShownSessionId] = useState<string | null>(null);
  /*
   * Whether the reader opened the header's search (its pill, "/", or the
   * box taking focus). It also stays open while it holds text.
   */
  const [isSearchOpen, setIsSearchOpen] = useState<boolean>(false);
  const searchInputRef: React.RefObject<HTMLInputElement> =
    useRef<HTMLInputElement>(null);
  const translator: Translator = useTranslator();
  const [isIdentityFilterIgnored, setIsIdentityFilterIgnored] =
    useState<boolean>(false);
  const [nowUnixMs, setNowUnixMs] = useState<number>((): number => {
    return Date.now();
  });

  /*
   * cursorForPage[n] is the cursor that fetches page n+1, learned when page
   * n came back. Keyset pagination has no skip, so a page is only reachable
   * once its predecessor has been fetched - which is exactly what the
   * Previous/Next controls do. A ?page=3 in the URL is honoured only when
   * the cursor memory for this exact query still holds page 2's cursor.
   */
  const cursorMemoryKey: string = useMemo((): string => {
    return buildCursorMemoryKey({
      rumApplicationId: rumApplicationIdString,
      signal: signal,
      advanced: advancedFilters,
      sortBy: sortBy,
      timeRange: timeRange,
      itemsOnPage: itemsOnPage,
    });
  }, [
    rumApplicationIdString,
    signal,
    advancedFilters,
    sortBy,
    timeRange,
    itemsOnPage,
  ]);

  const cursorForPageRef: React.MutableRefObject<
    Map<number, SessionReplayListCursor>
  > = useRef<Map<number, SessionReplayListCursor>>(
    parseCursorMemory(
      readStorage(
        `${SESSION_REPLAY_LIST_CURSOR_STORAGE_KEY_PREFIX}${rumApplicationIdString}`,
      ),
      cursorMemoryKey,
    ),
  );

  const [pageNumber, setPageNumber] = useState<number>((): number => {
    if (initialState.page <= 1) {
      return 1;
    }

    return cursorForPageRef.current.has(initialState.page - 1)
      ? initialState.page
      : 1;
  });

  /*
   * Generation counter guards every fetch - including manual retries - so a
   * slow stale response can never overwrite a newer one. Copied from
   * Components/Profiles/ProfileFlamegraph.tsx.
   */
  const loadGenerationRef: React.MutableRefObject<number> = useRef<number>(0);

  /*
   * The generation of the load that is still waiting on the server, or
   * null when none is. The silent refresh reads it so a tick never
   * supersedes a load the viewer started (which would leave that load's
   * spinner to a response the generation check then throws away), and
   * never stacks a second request behind a slow one of its own.
   */
  const inFlightGenerationRef: React.MutableRefObject<number | null> = useRef<
    number | null
  >(null);

  /* When the rows on screen were last read, for the refresh on return. */
  const lastLoadedAtRef: React.MutableRefObject<number> = useRef<number>(0);

  /*
   * Silent refreshes made since the viewer last started a load or came
   * back to the tab; the auto-refresh stops at
   * SESSION_REPLAY_LIST_AUTO_REFRESH_MAX_TICKS. A ref, not state: counting
   * a tick must not re-render the list.
   */
  const silentRefreshCountRef: React.MutableRefObject<number> =
    useRef<number>(0);

  /*
   * Bumped by every load the viewer starts. The auto-refresh effect lists
   * it, so a load that restores the budget also restarts a timer that had
   * run out - the Refresh button leaves the rows' finalized state, and so
   * the effect's other dependencies, exactly as they were.
   */
  const [viewerLoadEpoch, setViewerLoadEpoch] = useState<number>(0);

  /*
   * The table's own region (header and rows), and whether the pointer is
   * over it. Read by the auto-refresh, which stands down while the viewer
   * is interacting with the rows: see isViewerInteractingWithTable.
   */
  const tableRegionRef: React.MutableRefObject<HTMLDivElement | null> =
    useRef<HTMLDivElement | null>(null);
  const isPointerOverTableRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  /*
   * A stable callback ref, so it runs only when the region mounts or
   * unmounts. The region unmounts while the list shows an error, and
   * mouseleave does not fire for an element that is removed from under
   * the pointer, so the flag is cleared here rather than left to claim a
   * hover that ended with the element.
   */
  const setTableRegion: (element: HTMLDivElement | null) => void = useCallback(
    (element: HTMLDivElement | null): void => {
      tableRegionRef.current = element;

      if (!element) {
        isPointerOverTableRef.current = false;
      }
    },
    [],
  );

  const load: (
    generation: number,
    mode?: SessionReplayListLoadMode,
  ) => Promise<void> = useCallback(
    async (
      generation: number,
      mode: SessionReplayListLoadMode = "visible",
    ): Promise<void> => {
      /*
       * A silent load is the auto-refresh: the same page, filters, sort
       * and cursor, re-read in place. It never shows the skeleton (which
       * would collapse the table and throw the viewer's scroll position),
       * never clears an error or the cursors learned for later pages, and
       * a failure keeps the rows already on screen - the next tick is the
       * retry, and a viewer who wants one now has the Refresh button.
       */
      const isSilent: boolean = mode === "silent";

      inFlightGenerationRef.current = generation;

      if (!isSilent) {
        /*
         * The viewer asked for this read, so they are looking: the
         * auto-refresh gets its whole budget back, and its timer restarts
         * if it had run out.
         */
        silentRefreshCountRef.current = 0;
        setViewerLoadEpoch((epoch: number): number => {
          return epoch + 1;
        });
      }

      try {
        if (!isSilent) {
          setIsLoading(true);
          setError(null);
        }

        const range: InBetween<Date> =
          RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);

        if (pageNumber === 1 && !isSilent) {
          /*
           * Back at the top, so every cursor learned under the previous
           * filter, range, sort or page size is stale - and a cursor from
           * another ordering is a 400.
           */
          cursorForPageRef.current.clear();
        }

        const cursor: SessionReplayListCursor | undefined =
          cursorForPageRef.current.get(pageNumber - 1);

        const result: SessionReplayListResult = await fetchSessionReplayList({
          rumApplicationId: new ObjectID(rumApplicationIdString),
          signal: signal,
          advancedFilters: advancedFilters,
          startTime: range.startValue,
          endTime: range.endValue,
          limit: itemsOnPage,
          sortBy: sortBy,
          ...(cursor ? { cursor: cursor } : {}),
        });

        if (generation !== loadGenerationRef.current) {
          return;
        }

        if (result.nextCursor) {
          cursorForPageRef.current.set(pageNumber, result.nextCursor);
        }

        const memory: SessionReplayCursorMemory = {
          key: cursorMemoryKey,
          cursors: Array.from(cursorForPageRef.current.entries()),
        };

        writeStorage(
          `${SESSION_REPLAY_LIST_CURSOR_STORAGE_KEY_PREFIX}${rumApplicationIdString}`,
          serializeCursorMemory(memory),
        );

        /*
         * The server names the filters it dropped for this viewer (it
         * drops identifiedUserRef when the role cannot read end-user
         * identity, and answers 200 with the WHOLE list). Read from that
         * list and not from the rows: an ignored filter that matches
         * nothing comes back with zero rows, and a row-shape heuristic
         * cannot see a drop it has no rows to look at - which is exactly
         * the case where the viewer most needs to be told.
         */
        setIsIdentityFilterIgnored(
          result.ignoredFilters.includes("identifiedUserRef"),
        );
        lastLoadedAtRef.current = Date.now();
        setNowUnixMs(lastLoadedAtRef.current);
        setRows(result.sessions);
        setHasMore(result.nextCursor !== null);
      } catch (err) {
        if (generation === loadGenerationRef.current && !isSilent) {
          setError({
            message: API.getFriendlyMessage(err),
            statusCode:
              err instanceof HTTPErrorResponse ? err.statusCode : undefined,
          });
        }
      } finally {
        if (inFlightGenerationRef.current === generation) {
          inFlightGenerationRef.current = null;
        }

        if (generation === loadGenerationRef.current) {
          setIsLoading(false);
        }
      }
    },
    [
      rumApplicationIdString,
      signal,
      advancedFilters,
      sortBy,
      timeRange,
      pageNumber,
      itemsOnPage,
      cursorMemoryKey,
    ],
  );

  /*
   * Every state change is reflected in the address bar, and the address is
   * stamped into sessionStorage so the player's "Sessions" link brings the
   * viewer back to this exact triage.
   */
  useEffect((): void => {
    const href: string = buildFilteredUrl(
      window.location.href,
      signal,
      advancedFilters,
      {
        sortBy: sortBy,
        timeRange: timeRange,
        page: pageNumber,
        handedOffUser: handedOffUser,
      },
    );

    window.history.replaceState(window.history.state, "", href);

    /* Relative, because that is the only shape the reader honours. */
    const backLink: string = toListBackLinkValue(href);

    if (backLink) {
      writeStorage(SESSION_REPLAY_LIST_URL_STORAGE_KEY, backLink);
    }
  }, [signal, advancedFilters, sortBy, timeRange, pageNumber, handedOffUser]);

  const reload: VoidFunction = useCallback((): void => {
    loadGenerationRef.current += 1;
    void load(loadGenerationRef.current);
  }, [load]);

  useEffect((): (() => void) => {
    loadGenerationRef.current += 1;
    void load(loadGenerationRef.current);
    return (): void => {
      // Invalidate in-flight responses when scope changes or we unmount.
      loadGenerationRef.current += 1;
    };
  }, [load]);

  /*
   * Auto-refresh while this page shows a session that is not finalized.
   *
   * Such a row's badge is a moment's truth: "Recording now" becomes
   * "Recording ended" about a minute after its last tab closed, and
   * Playable once the finalizer has counted it, usually a minute or so
   * later. The page re-reads itself every SESSION_REPLAY_LIST_AUTO_REFRESH_MS
   * until every row on it is finalized, then stops - a page of finished
   * sessions has nothing left to change.
   *
   * Silent (see load): same filters, sort, page and cursor, no skeleton,
   * no pagination reset. It takes a generation like every other load, so
   * a response that lands after the viewer changed the query is dropped
   * by the same check; and it skips a tick while any load is still in the
   * air rather than superseding it.
   *
   * Bounded: at most SESSION_REPLAY_LIST_AUTO_REFRESH_MAX_TICKS silent
   * reads since the viewer last started a load or came back to the tab,
   * then the timer stops until one of those happens again. On a busy
   * application the newest page always holds a live session, so "until
   * every row is finalized" alone would never end.
   *
   * Never under the viewer's hand. Rows are keyed by position (Common
   * Table), so a refresh that inserts a session at the top leaves every
   * row element in place carrying the NEXT session's props: the row a
   * keyboard user has focused, or the one under the pointer, would open a
   * different session than the one they chose. A tick that finds focus in
   * the table or the pointer over it does nothing and costs nothing - the
   * next tick tries again.
   *
   * Only while the document is visible. Hidden, the timer is cleared;
   * back to visible, it restarts - with an immediate read when the rows
   * are already a full interval old, so a viewer returning after ten
   * minutes is not shown ten-minute-old badges for another thirty seconds.
   * No timer while the list shows an error: its Retry is the way back.
   */
  const hasUnfinalizedRow: boolean = rows.some(
    (row: SessionReplaySummary): boolean => {
      return !row.isFinalized;
    },
  );
  const isShowingError: boolean = error !== null;

  useEffect((): (() => void) | void => {
    if (!hasUnfinalizedRow || isShowingError) {
      return;
    }

    let timer: ReturnType<typeof setInterval> | null = null;

    const stop: VoidFunction = (): void => {
      if (timer !== null) {
        clearInterval(timer);
        timer = null;
      }
    };

    const isViewerInteractingWithTable: () => boolean = (): boolean => {
      if (isPointerOverTableRef.current) {
        return true;
      }

      const region: HTMLDivElement | null = tableRegionRef.current;
      const focused: Element | null = document.activeElement;

      /*
       * A row's ⋯ menu is portalled to document.body: the focus it holds
       * is outside the region, and it stays open after the pointer has
       * left. Its trigger is inside, and says whether the menu is open.
       * Rows are keyed by position, so a read that reordered them under an
       * open menu would leave it acting on whichever session moved into
       * that slot.
       */
      if (
        region &&
        region.querySelector('[aria-haspopup="menu"][aria-expanded="true"]')
      ) {
        return true;
      }

      return Boolean(
        region && focused && focused !== region && region.contains(focused),
      );
    };

    const refreshSilently: VoidFunction = (): void => {
      if (inFlightGenerationRef.current !== null) {
        return;
      }

      if (
        silentRefreshCountRef.current >=
        SESSION_REPLAY_LIST_AUTO_REFRESH_MAX_TICKS
      ) {
        stop();
        return;
      }

      if (isViewerInteractingWithTable()) {
        return;
      }

      silentRefreshCountRef.current += 1;
      loadGenerationRef.current += 1;
      void load(loadGenerationRef.current, "silent");
    };

    const start: VoidFunction = (): void => {
      if (
        timer !== null ||
        !isDocumentVisible() ||
        silentRefreshCountRef.current >=
          SESSION_REPLAY_LIST_AUTO_REFRESH_MAX_TICKS
      ) {
        return;
      }

      timer = setInterval(refreshSilently, SESSION_REPLAY_LIST_AUTO_REFRESH_MS);
    };

    const handleVisibilityChange: VoidFunction = (): void => {
      if (!isDocumentVisible()) {
        stop();
        /*
         * Switching tabs moves no pointer out of anything, so no
         * mouseleave follows. Whoever comes back gets a fresh reading on
         * their first move, not a hover remembered from before.
         */
        isPointerOverTableRef.current = false;
        return;
      }

      /* Back to the tab: somebody is looking again. */
      silentRefreshCountRef.current = 0;

      if (
        timer === null &&
        Date.now() - lastLoadedAtRef.current >=
          SESSION_REPLAY_LIST_AUTO_REFRESH_MS
      ) {
        refreshSilently();
      }

      start();
    };

    start();
    document.addEventListener("visibilitychange", handleVisibilityChange);

    return (): void => {
      stop();
      document.removeEventListener("visibilitychange", handleVisibilityChange);
    };
  }, [hasUnfinalizedRow, isShowingError, load, viewerLoadEpoch]);

  const openSession: (route: Route, openInNewTab: boolean) => void =
    useCallback((route: Route, openInNewTab: boolean): void => {
      /*
       * Re-stamped on the way out in case the address bar moved since the
       * last state change - still relative, see toListBackLinkValue.
       */
      writeStorage(
        SESSION_REPLAY_LIST_URL_STORAGE_KEY,
        `${window.location.pathname}${window.location.search}`,
      );
      Navigation.navigate(route, openInNewTab ? { openInNewTab: true } : {});
    }, []);

  const navigateToSessionId: (sessionId: string) => void = useCallback(
    (sessionId: string): void => {
      const route: Route | null = routeForSession(
        rumApplicationIdString,
        sessionId,
      );

      if (route) {
        openSession(route, false);
      }
    },
    [rumApplicationIdString, openSession],
  );

  /* Back to page one on every query change; the cursor map follows. */
  const applyFilters: (next: SessionReplayAdvancedFilters) => void =
    useCallback((next: SessionReplayAdvancedFilters): void => {
      setPageNumber(1);
      setAdvancedFilters(next);
    }, []);

  /*
   * "Every session from this person", from a user cell. Exactly one
   * identity predicate is left standing: the reference, the digest and the
   * visitor id each select a person on their own, and two of them together
   * would either be redundant or - for two different people - select
   * nobody. Everything else the viewer had applied (a URL, a device, the
   * Errors signal) stays, because "this person's checkout errors" is a
   * real question.
   */
  const filterByUser: (filter: Partial<SessionReplayAdvancedFilters>) => void =
    useCallback((filter: Partial<SessionReplayAdvancedFilters>): void => {
      setPageNumber(1);
      setAdvancedFilters(
        (
          existing: SessionReplayAdvancedFilters,
        ): SessionReplayAdvancedFilters => {
          return {
            ...existing,
            identifiedUserRef: "",
            identifiedUserKey: "",
            visitorId: "",
            ...filter,
          };
        },
      );
    }, []);

  /*
   * The Users page: the same window rolled up by person. Its own route,
   * so the side menu, a bookmark and the identify() nudge can all name it.
   * The time range is the one thing the two pages share, and it rides
   * along so the rollup is of the sessions the viewer was just looking at;
   * the default window is written as absence, like everywhere else.
   */
  const openUsersPage: VoidFunction = useCallback((): void => {
    const usersRoute: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_USERS] as Route,
      { modelId: new ObjectID(rumApplicationIdString) },
    );

    Navigation.navigate(
      new Route(`${usersRoute.toString()}${buildTimeRangeSearch(timeRange)}`),
    );
  }, [rumApplicationIdString, timeRange]);

  const chips: Array<SessionReplayFilterChip> =
    useMemo((): Array<SessionReplayFilterChip> => {
      return buildSessionReplayFilterChips(
        signal === "slow"
          ? {
              ...advancedFilters,
              triggerReason: SessionReplayTriggerReason.Performance,
            }
          : advancedFilters,
        {
          hideIdentity: isIdentityFilterIgnored,
          hideSearch: true,
          translator: translator,
        },
      );
    }, [advancedFilters, isIdentityFilterIgnored, signal, translator]);

  const removeChip: (field: keyof SessionReplayAdvancedFilters) => void =
    useCallback(
      (field: keyof SessionReplayAdvancedFilters): void => {
        if (field === "triggerReason" && signal === "slow") {
          setSignal("all");
        }
        applyFilters({ ...advancedFilters, [field]: "" });
      },
      [advancedFilters, applyFilters, signal],
    );

  const clearFilters: VoidFunction = useCallback((): void => {
    setPageNumber(1);
    setSignal("all");
    setAdvancedFilters(EMPTY_ADVANCED_FILTERS);
  }, []);

  /*
   * The chip row's "Clear all": the Signal chip and every facet chip, and
   * nothing the search box or the filter form holds.
   */
  const clearChipFilters: VoidFunction = useCallback((): void => {
    setPageNumber(1);
    setSignal("all");
    setAdvancedFilters(
      (
        existing: SessionReplayAdvancedFilters,
      ): SessionReplayAdvancedFilters => {
        const next: SessionReplayAdvancedFilters = { ...existing };

        for (const field of SEARCH_BOX_CHIP_FIELDS) {
          next[field] = "";
        }

        return next;
      },
    );
  }, []);

  // A sort is one of the ⋯'s ticked choices; a new one starts at page one.
  const changeSort: (value: SessionReplaySortBy) => void = useCallback(
    (value: SessionReplaySortBy): void => {
      if (value === sortBy) {
        return;
      }

      setPageNumber(1);
      setSortBy(value);
    },
    [sortBy],
  );

  const openSearch: VoidFunction = useCallback((): void => {
    setIsSearchOpen(true);
    // Wait one frame so the box is shown before it takes the focus.
    requestAnimationFrame((): void => {
      searchInputRef.current?.focus();
    });
  }, []);

  // "/" opens the search, as it does on every table.
  useTableHeaderSearchShortcut(true, openSearch);

  const tableRows: Array<SessionReplayTableRow> =
    useMemo((): Array<SessionReplayTableRow> => {
      return rows.map((row: SessionReplaySummary): SessionReplayTableRow => {
        return {
          ...row,
          cells: getSessionReplayCells({
            row,
            rumApplicationId: rumApplicationIdString,
            nowUnixMs,
            onOpen: openSession,
            onFilterByUser: filterByUser,
            translator: translator,
          }),
          firstErrorRoute: getSessionReplayFirstErrorRoute({
            row,
            rumApplicationId: rumApplicationIdString,
            nowUnixMs,
          }),
          journeyRoute: buildUserFlowScopeRoute({
            rumApplicationId: rumApplicationIdString,
            scope: row.sessionId
              ? { kind: "session", sessionId: row.sessionId }
              : null,
            timeRange: timeRange,
          }),
        };
      });
    }, [
      rows,
      rumApplicationIdString,
      nowUnixMs,
      openSession,
      filterByUser,
      timeRange,
      translator.language,
    ]);

  const rowActions: Array<ActionButtonSchema<SessionReplayTableRow>> =
    useMemo((): Array<ActionButtonSchema<SessionReplayTableRow>> => {
      return getSessionReplayRowActions(openSession, setShownSessionId);
    }, [openSession]);

  const showIdentityNudge: boolean =
    !error && shouldShowIdentityNudge(rows, isLoading, advancedFilters);
  const errorCopy: SessionReplayListErrorCopy | null = error
    ? describeSessionReplayListError(
        error.message,
        error.statusCode,
        translator,
      )
    : null;
  const appliedBoxChips: Array<SessionReplayFilterChip> = chips.filter(
    (chip: SessionReplayFilterChip): boolean => {
      return SESSION_REPLAY_APPLIED_BOX_FIELDS.includes(chip.field);
    },
  );

  /*
   * Open while the reader has it open, and while it holds anything: a list
   * narrowed by the box says so in the box.
   */
  const isSearchShown: boolean =
    isSearchOpen ||
    stringifySessionReplaySearchBox(advancedFilters).trim().length > 0;

  /*
   * The ⋯: the order of the rows (a ticked choice, as a feed's sort order
   * is), then Refresh and the filter form - what every table keeps behind
   * it, in a model table's order (Refresh, Filter, Columns).
   */
  const moreMenu: ReactElement | null = renderTableHeaderMoreMenu([], {
    dataTestId: "session-replay-more",
    sections: [
      <MoreMenuSection key="sort" title="Sort">
        {SESSION_REPLAY_SORT_OPTIONS.map(
          (option: SessionReplaySortOption): ReactElement => {
            const isSelected: boolean = option.value === sortBy;

            return (
              <MoreMenuItem
                key={option.value}
                text={option.label}
                icon={isSelected ? IconProp.Check : undefined}
                isIconSpaceReserved={true}
                isChecked={isSelected}
                dataTestId={`session-sort-${option.value}`}
                onClick={(): void => {
                  changeSort(option.value);
                }}
              />
            );
          },
        )}
      </MoreMenuSection>,
      <MoreMenuItem
        key="refresh"
        text="Refresh"
        icon={IconProp.Refresh}
        dataTestId="session-refresh"
        onClick={reload}
      />,
      <MoreMenuItem
        key="filter"
        text="Filter"
        icon={IconProp.Filter}
        dataTestId="session-open-filters"
        onClick={(): void => {
          setIsFilterModalOpen(true);
        }}
      />,
    ],
  });

  /*
   * The header's controls, as every table's: the search, then - because a
   * recording list is read over a window - the time range, then the ⋯. All
   * one height. They stay beside an opened search: the window is what a
   * search for one person's sessions is most often widened by.
   */
  const headerToolbar: ReactElement = (
    <TableHeaderToolbar
      key="session-replay-header"
      dataTestId="session-replay-header-toolbar"
      isSearchOpen={isSearchShown}
      keepButtonsWhileSearching={true}
      search={
        <TableHeaderSearchSlot
          isOpen={isSearchShown}
          onOpen={openSearch}
          openClassName={TABLE_HEADER_OPEN_SEARCH_BESIDE_BUTTONS_CLASS_NAME}
          dataTestId="session-search-slot"
        >
          <SessionReplaySearchBar
            filters={advancedFilters}
            onFiltersChange={applyFilters}
            onNavigateToSession={navigateToSessionId}
            isIdentityFilterIgnored={isIdentityFilterIgnored}
            isOpen={isSearchShown}
            inputRef={searchInputRef}
            onFocus={(): void => {
              setIsSearchOpen(true);
            }}
            onClose={(): void => {
              setIsSearchOpen(false);
            }}
          />
        </TableHeaderSearchSlot>
      }
    >
      <TelemetryTimeRangePicker
        value={timeRange}
        size={TimeRangePickerSize.Header}
        onChange={(value: RangeStartAndEndDateTime): void => {
          setPageNumber(1);
          setTimeRange(value);
        }}
      />
      {moreMenu}
    </TableHeaderToolbar>
  );

  return (
    <Fragment>
      <Card
        title={props.title || "Session Replay"}
        description={
          props.description ||
          "Explore recorded sessions, understand user journeys, and investigate errors."
        }
        /*
         * The header every table has: the title and its controls share the
         * first line, and the description runs under both.
         */
        headerLayout="toolbar"
        buttons={[headerToolbar]}
      >
        <div>
          <SessionReplayFacets
            rows={rows}
            filters={advancedFilters}
            onFiltersChange={applyFilters}
            signal={signal}
            onSignalChange={(value: string): void => {
              setPageNumber(1);
              setSignal(value);
            }}
            onClearAll={clearChipFilters}
          />

          {showIdentityNudge && (
            <SessionReplayIdentityNudge
              key={rumApplicationIdString}
              rumApplicationId={rumApplicationIdString}
              hasVisitorIds={hasAnyVisitorId(rows)}
              onShowUsers={openUsersPage}
            />
          )}

          {isIdentityFilterIgnored &&
            advancedFilters.identifiedUserRef.trim().length > 0 && (
              <Alert
                type={AlertType.WARNING}
                dataTestId="identity-filter-ignored"
                strongTitle="User filter ignored"
                title={translator.translateTemplate(
                  'Your role cannot read end-user identity, so the server dropped the user filter "{{user}}" and this list is NOT narrowed to that user. Ask a Project Admin for the "{{permission}}" permission, or filter by URL, tag or device instead.',
                  {
                    user: advancedFilters.identifiedUserRef.trim(),
                    // End-user identity is read with the watch permission.
                    permission: getSessionReplayPermissionTitle(
                      Permission.ReadRumSessionReplayPayload,
                    ),
                  },
                )}
              />
            )}

          {appliedBoxChips.length > 0 && (
            <AppliedFilters
              dataTestId="session-applied-filters"
              title={translator.translateTemplate(
                "Showing {{itemsName}} that match",
                { itemsName: translatableTerm("Sessions") },
              )}
              chips={appliedBoxChips.map(
                (chip: SessionReplayFilterChip): ReactElement => {
                  return (
                    <span
                      key={chip.field}
                      data-testid="session-filter-chip"
                      data-field={chip.field}
                    >
                      <TranslatedSentence
                        template="{{field}} is {{value}}"
                        slots={{
                          field: (
                            <span className="font-medium">
                              {translator.translateText(chip.label)}
                            </span>
                          ),
                          /*
                           * A page's address as it was given; the key's
                           * stand-in is a phrase of ours.
                           */
                          value: (
                            <span className="font-medium">
                              {chip.field === "identifiedUserKey"
                                ? translator.translateText(chip.text)
                                : chip.text}
                            </span>
                          ),
                        }}
                      />
                    </span>
                  );
                },
              )}
              onEditFilters={(): void => {
                setIsFilterModalOpen(true);
              }}
              onClearFilters={(): void => {
                const next: SessionReplayAdvancedFilters = {
                  ...advancedFilters,
                };

                for (const field of SESSION_REPLAY_APPLIED_BOX_FIELDS) {
                  next[field] = "";
                }

                applyFilters(next);
              }}
            />
          )}

          {errorCopy ? (
            <div
              role="alert"
              data-testid="list-error"
              data-kind={errorCopy.kind}
              className="rounded-xl border border-red-200 bg-red-50 p-4"
            >
              <p className="text-sm font-semibold text-red-800">
                {errorCopy.title}
              </p>
              <p className="mt-1 text-sm text-red-700">{errorCopy.detail}</p>
              {/*
               * Retry starts level with the words above it: Button's own
               * left margin (md:ml-3, a dialog footer's) used to put it
               * 12px right of them.
               */}
              <div className="mt-3 flex flex-wrap gap-2">
                <Button
                  title="Retry"
                  icon={IconProp.Refresh}
                  buttonStyle={ButtonStyleType.NORMAL}
                  dataTestId="list-error-retry"
                  onClick={reload}
                />
                {errorCopy.kind === "narrow-range" && (
                  <Button
                    title="Clear the search text"
                    buttonStyle={ButtonStyleType.SECONDARY_LINK}
                    onClick={(): void => {
                      applyFilters({ ...advancedFilters, search: "" });
                    }}
                  />
                )}
              </div>
            </div>
          ) : (
            <div
              data-testid="session-table"
              ref={setTableRegion}
              onMouseEnter={(): void => {
                isPointerOverTableRef.current = true;
              }}
              onMouseLeave={(): void => {
                isPointerOverTableRef.current = false;
              }}
            >
              <Table<SessionReplayTableRow>
                id="session-replay-table"
                data={tableRows}
                columns={SESSION_REPLAY_COLUMNS}
                actionButtons={rowActions}
                getRowProps={(
                  row: SessionReplayTableRow,
                ): React.HTMLAttributes<HTMLElement> => {
                  return getSessionReplayRowProps({
                    row,
                    rumApplicationId: rumApplicationIdString,
                    nowUnixMs,
                    onOpen: openSession,
                    onFilterByUser: filterByUser,
                    translator: translator,
                  });
                }}
                isLoading={isLoading}
                error=""
                singularLabel="Session"
                pluralLabel="Sessions"
                currentPageNumber={pageNumber}
                totalItemsCount={itemsOnPage * (pageNumber - 1) + rows.length}
                itemsOnPage={itemsOnPage}
                itemsOnPageOptions={SESSION_REPLAY_ITEMS_ON_PAGE_OPTIONS}
                hasMore={hasMore}
                // A page is found by the cursor that the one before it ends on.
                isSequential={true}
                paginationDataTestId="session-pagination"
                onNavigateToPage={(page: number, onPage: number): void => {
                  /*
                   * A different page size invalidates every cursor, so it
                   * restarts from the first page rather than paging with
                   * offsets that no longer line up.
                   */
                  if (onPage !== itemsOnPage) {
                    setItemsOnPage(onPage);
                    setPageNumber(1);
                    return;
                  }

                  setPageNumber(page);
                }}
                sortBy={null}
                sortOrder={SortOrder.Descending}
                onSortChanged={(): void => {
                  /* The endpoint supports the toolbar's sort choices. */
                }}
                noItemsMessage={
                  <SessionReplayEmptyState
                    rumApplicationId={rumApplicationIdString}
                    context={{
                      isLoading: isLoading,
                      error: "",
                      rowCount: rows.length,
                      page: pageNumber,
                      signal: signal,
                      advanced: advancedFilters,
                      timeRange: timeRange,
                    }}
                    chips={chips}
                    onRemoveChip={removeChip}
                    onClearFilters={clearFilters}
                    onSetTimeRange={(range: RangeStartAndEndDateTime): void => {
                      setPageNumber(1);
                      setTimeRange(range);
                    }}
                    onPreviousPage={(): void => {
                      setPageNumber(Math.max(1, pageNumber - 1));
                    }}
                    onRefresh={reload}
                  />
                }
              />
            </div>
          )}
        </div>
      </Card>

      {shownSessionId !== null && (
        <RecordIdModal
          recordId={shownSessionId}
          itemName="Session"
          onClose={(): void => {
            setShownSessionId(null);
          }}
        />
      )}

      {isFilterModalOpen && (
        <SessionReplayFilterModal
          filters={advancedFilters}
          isIdentityFilterIgnored={isIdentityFilterIgnored}
          onClose={(): void => {
            setIsFilterModalOpen(false);
          }}
          onApply={(next: SessionReplayAdvancedFilters): void => {
            applyFilters(next);
            setIsFilterModalOpen(false);
          }}
        />
      )}
    </Fragment>
  );
};

export default SessionReplayTable;
