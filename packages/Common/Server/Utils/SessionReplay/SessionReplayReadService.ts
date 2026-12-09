import { SQL, Statement } from "../AnalyticsDatabase/Statement";
import { getQuerySettings } from "../AnalyticsDatabase/QuerySettingsHelper";
import {
  hasPathSpellings,
  pathSpellingOfValue,
  pathSpellingSql,
} from "../AnalyticsDatabase/PathSpelling";
import RumSessionService from "../../Services/RumSessionService";
import RumSessionChunkService from "../../Services/RumSessionChunkService";
import ExceptionInstanceService, {
  EXCEPTION_ORIGINALS_SQL,
} from "../../Services/ExceptionInstanceService";
import {
  DbJSONResponse,
  Results,
} from "../../Services/AnalyticsDatabaseService";
import logger from "../Logger";
import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import Includes from "../../../Types/BaseDatabase/Includes";
import IncludesNone from "../../../Types/BaseDatabase/IncludesNone";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import OneUptimeDate from "../../../Types/Date";
import ChunkMath from "../../../Utils/Rum/ChunkMath";
import {
  SessionReplayTabEndFacts,
  hasSessionRecordingEnded,
  hasTabRecordingEnded,
} from "../../../Utils/Rum/SessionReplayRecordingEnded";
import {
  MAX_SESSION_REPLAY_CHUNKS_PER_READ,
  MAX_SESSION_REPLAY_READ_BYTES,
  SESSION_REPLAY_LIST_SEARCH_MAX_LENGTH,
  SESSION_REPLAY_MAX_SESSION_MS,
  SESSION_REPLAY_MAX_TAG_KEYS,
  SESSION_REPLAY_RECORDER_CAPABILITIES,
  SessionReplayChunkManifestEntry,
  SessionReplayGap,
  SessionReplaySealedReason,
} from "../../../Types/Rum/SessionReplay";
import {
  SESSION_REPLAY_SESSION_ID_BATCH_MAX,
  SESSION_REPLAY_SESSION_ID_MAX_LENGTH,
  SESSION_REPLAY_SORT_BY_VALUES,
  SessionReplaySortBy,
  SessionReplaySortedListCursorDto,
  SessionReplayUserKind,
  SessionReplayUsersCursorDto,
} from "../../../Types/Rum/SessionReplayApi";
import BadDataException from "../../../Types/Exception/BadDataException";
import CaptureSpan from "../Telemetry/CaptureSpan";
import {
  primaryEntityTypeIs,
  primaryEntityTypeIsServiceOrUntyped,
} from "../Telemetry/PrimaryEntityTypeCondition";
import ServiceType from "../../../Types/Telemetry/ServiceType";
import { toExceptionGroupFingerprints } from "../../../Types/Telemetry/ExceptionGroupFingerprints";
import OldestKeyMap from "../../../Utils/OldestKeyMap";
import {
  appendSessionHeaderSemiJoin,
  SessionHeaderMatch,
} from "./SessionHeaderSemiJoin";
import { matchUserKeys } from "./UserKeyMatch";

/*
 * Bespoke ClickHouse reads for session-replay playback.
 *
 * Why this exists at all instead of BaseAnalyticsAPI / the generic ORM
 * read path:
 *
 *  1. There is NO `FINAL` support anywhere in this repo — neither
 *     StatementGenerator nor AnalyticsDatabaseService ever emits it. Both
 *     replay tables are ReplacingMergeTree, so until a background merge
 *     runs a session is physically several rows: a provisional header
 *     written on chunk 0 and a finalized header written minutes later,
 *     plus one extra chunk row per retried delivery. A naive SELECT shows
 *     every one of them. That is worst for the NEWEST sessions, which are
 *     exactly the rows a session list sorts first. Every read here
 *     therefore collapses duplicates itself: `argMax(col, version)` over
 *     the replace key for the header table (the convention
 *     SloHistoryService documents), and `ORDER BY ... version DESC LIMIT
 *     1 BY ...` for the chunk table where whole rows, not aggregates, are
 *     wanted.
 *
 *  2. `toFindStatement` clamps limit to LIMIT_PER_PROJECT, has no cursor,
 *     and runs with `timeout_overflow_mode = 'break'`, which returns
 *     PARTIAL RESULTS WITHOUT ERRORING. A silently short session list is
 *     merely annoying; a silently short chunk page renders a DOM the user
 *     never saw. Every statement here uses 'throw' instead.
 *
 *  3. The manifest read must never name the `payload` column, so
 *     ClickHouse never touches (and never decompresses) the only column
 *     in the system that holds a recording of a real person's screen.
 *     getChunks is the one read that names it, and it measures
 *     `length(payload)` in the same statement that ships the bytes, so
 *     the column is decompressed exactly once per page.
 *
 * NOTE on aliases: ClickHouse substitutes SELECT aliases into same-level
 * unqualified WHERE references, and an aggregate alias there is an
 * ILLEGAL_AGGREGATION error. Every aggregate below is therefore aliased
 * to a name that does NOT collide with a real column, so WHERE keeps
 * referring to the physical column and HAVING/ORDER BY can safely use the
 * alias.
 */

/* Both replay tables carry retentionDate, so both reads need the filter. */
const RETENTION_FILTER: string = " AND retentionDate >= now()";

/*
 * The path of the route a hash router keeps in a stored URL's fragment
 * ("https://shop.example.com/#!/orders/42" -> "/orders/42"), or '' when
 * the URL has none. The scrubber keeps no other fragment, and no query
 * inside this one (UrlScrubber.scrubHashRoute). `url` is a column or a
 * lambda argument this file names, never a value from a request.
 */
function toHashRoutePathSql(url: string): string {
  return `if(startsWith(fragment(${url}), '!/'), substring(fragment(${url}), 2), fragment(${url}))`;
}

/*
 * Wall-clock cap. 'throw' rather than 'break': see (2) above. 30s is well
 * inside the App pool's 58s request_timeout, so a query that blows the
 * budget surfaces as an error the player can retry rather than as a
 * truncated recording.
 */
const READ_QUERY_SETTINGS: string = getQuerySettings({
  maxExecutionTimeInSeconds: 30,
  timeoutOverflowMode: "throw",
});

/* Page sizes for the session list. */
export const DEFAULT_SESSION_REPLAY_LIST_LIMIT: number = 50;
export const MAX_SESSION_REPLAY_LIST_LIMIT: number = 200;

/*
 * How many header rows findNewestSessions reads first per session of the
 * page: a session is its provisional, finalized and pinned versions until a
 * merge folds them. A read that ends before the page is known is repeated
 * with this many times more rows, at most this many reads in all.
 */
export const NEWEST_SESSION_ROWS_PER_SESSION: number = 4;
export const NEWEST_SESSION_READ_GROWTH: number = 4;
export const NEWEST_SESSION_READS: number = 3;

/*
 * Audit tables and replay links resolve the opaque session ids on one page
 * in a single ClickHouse read. Keep both the number of bound IN values and
 * each value's size bounded; session ids are browser-minted 32-character hex
 * strings, but older recorders and hand-written API callers may have stored
 * another shape. Shared with the Dashboard, which splits its batches to fit.
 */
export const MAX_SESSION_REPLAY_SUMMARIES_BATCH_SIZE: number =
  SESSION_REPLAY_SESSION_ID_BATCH_MAX;
export const MAX_SESSION_REPLAY_SESSION_ID_LENGTH: number =
  SESSION_REPLAY_SESSION_ID_MAX_LENGTH;

/*
 * Page sizes for the per-user rollup (listUsers). Same figures as the
 * list, but the cost model differs: every page of the rollup
 * re-aggregates the whole window (see listUsers), so the cap bounds the
 * response, not the work.
 */
export const DEFAULT_SESSION_REPLAY_USERS_LIMIT: number = 50;
export const MAX_SESSION_REPLAY_USERS_LIMIT: number = 200;

/* Sessions returned by the exception -> replay lookup. */
export const MAX_SESSION_REPLAY_FOR_EXCEPTION_LIMIT: number = 20;

/*
 * Default window for the exception -> replay lookup when the caller gives
 * none. RumSession is partitioned by day, so an unbounded lookup scans
 * every partition the project has ever written; 30 days covers every
 * retention tier a recording can still be played under.
 */
export const DEFAULT_SESSION_REPLAY_FOR_EXCEPTION_WINDOW_DAYS: number = 30;

/*
 * Sessions the exception-instance side index may name. The instance table
 * carries the session id of the page that threw, which is how a session
 * is found BEFORE the finalizer has written its fingerprint list.
 */
const MAX_EXCEPTION_INSTANCE_SESSION_IDS: number = 100;

/*
 * Padding around an exception's own timestamp when the caller pins the
 * lookup to a moment: a session that contains the error started at most
 * SESSION_REPLAY_MAX_SESSION_MS before it, and clock skew between the
 * browser and the server is bounded far below this.
 */
export const SESSION_REPLAY_EXCEPTION_WINDOW_PADDING_MS: number = 5 * 60 * 1000;

/*
 * Row ceiling on one manifest. A session is capped at
 * MAX_SESSION_REPLAY_CHUNKS_PER_SESSION (480) chunks PER TAB, and a
 * session can legitimately span several tabs, so the manifest is bounded
 * separately. Hitting it is reported rather than silently truncating the
 * timeline.
 */
const MAX_MANIFEST_ROWS: number = 4096;

/*
 * How long one application's activity summary is served from memory. The
 * health card polls every 10-60s per viewer and the summary is a small
 * aggregate over a day of headers, so a 30s cache turns N viewers into
 * one ClickHouse query per pod per half minute.
 */
export const SESSION_REPLAY_ACTIVITY_SUMMARY_CACHE_TTL_MS: number = 30 * 1000;
const MAX_ACTIVITY_SUMMARY_CACHE_ENTRIES: number = 1000;

/* The header attribute the ingest writes chunk 0's capability list into. */
export const RECORDER_CAPABILITIES_ATTRIBUTE: string = "recorder.capabilities";

/*
 * The keyset cursor the list accepts and emits. The legacy
 * {startTimeUnixMs, sessionId} shape is normalised to this by
 * parseSessionReplayListCursor before it reaches the service.
 */
export type SessionReplayListCursor = SessionReplaySortedListCursorDto;

export interface SessionReplayListFilters {
  hasError?: boolean | undefined;
  /*
   * Any frustration signal (rage/dead/error clicks, refresh rage, and the
   * application's own signals set to count as frustration).
   * Server-side, so "frustration" filters the whole table — the old
   * client-side version filtered only the fetched page, silently showing
   * an empty list for a project whose frustrated sessions sat on page 2.
   */
  hasFrustration?: boolean | undefined;
  /*
   * "Sessions where Payment failed fired": exact membership in the names
   * of the application's own signals the session hit (issue #6443).
   */
  customSignalName?: string | undefined;
  isFinalized?: boolean | undefined;
  triggerReasons?: Array<string> | undefined;
  browserNames?: Array<string> | undefined;
  osNames?: Array<string> | undefined;
  deviceTypes?: Array<string> | undefined;
  countryCodes?: Array<string> | undefined;
  /*
   * One person's sessions: those whose newest header carries one of these
   * keys - the key of their reference, and while a rotation keeps
   * ENCRYPTION_SECRET_PREVIOUS the key it made, which their sessions from
   * before it carry (SessionReplayIdentity.buildUserKeys, #13027).
   */
  identifiedUserKeys?: Array<string> | undefined;
  /*
   * Exact match on the recorder-minted anonymous visitor id: "every
   * session from this browser". The handler has already checked the
   * shape. Like identifiedUserKey it is a random token the list returns
   * to every caller on every row, so it carries no identity gate.
   */
  visitorId?: string | undefined;
  /* "sessions that hit /checkout" - matches the routes array. */
  route?: string | undefined;
  minDurationMs?: number | undefined;
  /*
   * Free text: sessionId prefix, entry/exit URL and routes substring, exact
   * trace id, and the identified user label when the caller may read it.
   * Capped at SESSION_REPLAY_LIST_SEARCH_MAX_LENGTH by the handler.
   */
  search?: string | undefined;
  /* startsWith over the routes array and the entry URL. */
  urlPrefix?: string | undefined;
  /* Every pair must match the session's tag map. */
  tags?: Record<string, string> | undefined;
  hasIdentifiedUser?: boolean | undefined;
  /* (not finalized OR has chunks) AND not recording-lost. */
  isPlayable?: boolean | undefined;
  hasTraces?: boolean | undefined;
}

export interface SessionReplayListRequest {
  projectId: ObjectID;
  rumApplicationId: ObjectID;
  startTime: Date;
  endTime: Date;
  filters: SessionReplayListFilters;
  limit: number;
  cursor?: SessionReplayListCursor | undefined;
  /* Absent means "startTime", which is what the list always did. */
  sortBy?: SessionReplaySortBy | undefined;
  /*
   * The raw end-user identifier has its own, narrower column ACL than the
   * rest of the header row. This raw-SQL path never invokes
   * ModelPermission, so the caller decides column-by-column and the
   * column is simply not named in the SELECT when it is not permitted.
   * Gates the traits column and the label half of the search predicate
   * as well.
   */
  includeIdentifiedUserLabel: boolean;
  /*
   * Server "now" in unix ms for the hasRecordingEnded grace. Absent means
   * Date.now(); a test seam, like getApplicationActivitySummary's.
   */
  nowUnixMs?: number | undefined;
}

export interface SessionReplayListItem {
  sessionId: string;
  rumApplicationId: string;
  startTime: Date;
  endTime: Date;
  durationMs: number;
  isFinalized: boolean;
  sealedReason: string;
  chunkCount: number;
  maxChunkIndex: number;
  missingChunkCount: number;
  eventCount: number;
  payloadBytes: number;
  hasError: boolean;
  errorCount: number;
  rageClickCount: number;
  deadClickCount: number;
  errorClickCount: number;
  refreshRageCount: number;
  /*
   * The application's own signals (issue #6443): every hit, the hits set
   * to count as frustration, and the sorted names hit. 0, 0 and [] for a
   * session recorded before them.
   */
  customSignalCount: number;
  customSignalFrustrationCount: number;
  customSignalNames: Array<string>;
  pageCount: number;
  triggerReason: string;
  entryUrl: string;
  exitUrl: string;
  browserName: string;
  browserVersion: string;
  osName: string;
  deviceType: string;
  countryCode: string;
  viewportWidth: number;
  viewportHeight: number;
  identifiedUserKey: string;
  /*
   * The recorder's per-browser anonymous visitor id; "" for a session an
   * older recorder produced. Under the ordinary session ACL like the
   * digest above: it names a browser, never a person.
   */
  visitorId: string;
  /* Present only when the caller holds the narrower identity permission. */
  identifiedUserLabel?: string | undefined;
  identifiedUserTraits?: Record<string, string> | undefined;
  samplePercentageAtCapture: number;
  /* First MAX_LIST_ROUTES routes, in order. */
  routes: Array<string>;
  traceCount: number;
  exceptionGroupCount: number;
  /*
   * The first exception fingerprint of the session, "" when there is none.
   * The list's errors badge links at the exception group with it.
   */
  topExceptionFingerprint: string;
  clickCount: number;
  activeMs: number;
  firstErrorOffsetMs: number;
  expiresAtUnixMs: number;
  tags: Record<string, string>;
  startTimeUnixMs: number;
  endTimeUnixMs: number;
  /*
   * True when the session is not finalized yet but every tab of it has
   * ended (sent its final chunk, or stored its last permitted chunk
   * index) and nothing has been stored for any of them for
   * SESSION_REPLAY_ENDED_FINALIZE_GRACE_MS, judged from the chunk rows by
   * the shared rule in Common/Utils/Rum/SessionReplayRecordingEnded.ts.
   * "Not finalized" only says the finalizer has not run; this says the
   * recording itself is over, which is what the Dashboard needs to stop
   * calling a closed tab "Recording now". The grace is the finalizer's
   * own, measured on the same server clock, so a multi-page app's next
   * page (a new tab id whose first chunk is still on its way) does not
   * flip a live session to "ended" for a poll. Always false for a
   * finalized session, and false when the chunk rows could not be read -
   * the list never fails for it.
   */
  hasRecordingEnded: boolean;
}

export interface SessionReplayListResult {
  sessions: Array<SessionReplayListItem>;
  nextCursor: SessionReplayListCursor | null;
}

// A header row of the newest-first key read: when its session started, and which.
export interface NewestSessionRow {
  startMs: number;
  sessionId: string;
}

/*
 * The newest sessions of an unfiltered list, newest first. Every other
 * session has all its rows before boundaryStartMs (unix ms). It is null when
 * they are every session the read could list.
 */
export interface NewestSessions {
  sessionIds: Array<string>;
  boundaryStartMs: number | null;
}

/*
 * The rows findNewestSessions reads: the session list's window and keyset
 * cursor, or the window of User Flows' read over everyone, which has no
 * cursor (#12538).
 */
export type NewestSessionsWindow = Pick<
  SessionReplayListRequest,
  "projectId" | "rumApplicationId" | "startTime" | "endTime" | "cursor"
>;

export interface SessionReplaySummariesRequest {
  projectId: ObjectID;
  rumApplicationId: ObjectID;
  sessionIds: Array<string>;
}

/*
 * Deliberately excludes every identity field. An audit list needs enough
 * context to distinguish recordings, not the person or browser identifier
 * attached to them.
 */
export interface SessionReplaySummary {
  sessionId: string;
  startTime: Date;
  startTimeUnixMs: number;
  durationMs: number;
  entryUrl: string;
  browserName: string;
  browserVersion: string;
  osName: string;
  deviceType: string;
}

export interface SessionReplayResolveRequest {
  projectId: ObjectID;
  sessionIds: Array<string>;
  /*
   * null means "no label restriction". An EMPTY array means the caller can
   * reach no application at all and must get no rows - the two are not the
   * same, and collapsing them would resolve every session in the project.
   */
  accessibleRumApplicationIds: Array<ObjectID> | null;
  /*
   * Applications whose sessions are never resolved, whatever
   * accessibleRumApplicationIds says: the ones a block with labels takes
   * away from the caller.
   */
  excludedRumApplicationIds?: Array<ObjectID> | undefined;
}

/*
 * Where a session id was recorded: the one fact a telemetry row lacks to
 * build a player link. Deliberately nothing more - no identity, no URL, no
 * device: a link needs none of it, and this read answers project-wide for
 * callers who arrive from a log line rather than from the session list.
 */
export interface SessionReplayResolvedSession {
  sessionId: string;
  rumApplicationId: string;
  startTime: Date;
  startTimeUnixMs: number;
}

/* Routes projected onto a list row; the table shows three and says "(N pages)". */
export const MAX_LIST_ROUTES: number = 5;

/* The keyset cursor the per-user rollup accepts and emits. */
export type SessionReplayUsersCursor = SessionReplayUsersCursorDto;

export interface SessionReplayUsersRequest {
  projectId: ObjectID;
  rumApplicationId: ObjectID;
  startTime: Date;
  endTime: Date;
  limit: number;
  cursor?: SessionReplayUsersCursor | undefined;
  /*
   * The same column-level identity ACL as SessionReplayListRequest: the
   * label and traits are named at neither level of the statement unless
   * the handler has already passed canReadIdentifiedUserLabel.
   */
  includeIdentifiedUserLabel: boolean;
}

/*
 * One person (or one browser, or the anonymous remainder) across every
 * session of theirs in the window. Mirrors SessionReplayUserRollupDto
 * field for field; the handler serialises it as-is.
 */
export interface SessionReplayUserRollup {
  /*
   * "u:<identifiedUserKey>" for an identified person, "v:<visitorId>" for
   * a linked browser, "" for the anonymous bucket. The row key and the
   * cursor tiebreak; opaque to the client.
   */
  groupKey: string;
  kind: SessionReplayUserKind;
  /* "" unless kind is "identified". */
  identifiedUserKey: string;
  /* The visitor id of the newest session in the group; "" when it had none. */
  visitorId: string;
  /* Present only when the caller holds the narrower identity permission. */
  identifiedUserLabel?: string | undefined;
  identifiedUserTraits?: Record<string, string> | undefined;
  sessionCount: number;
  /* Sessions still being recorded (not finalized). */
  liveSessionCount: number;
  firstSeenUnixMs: number;
  lastSeenUnixMs: number;
  totalDurationMs: number;
  /* Sums over the group's sessions. */
  errorCount: number;
  frustrationCount: number;
  errorSessionCount: number;
  pageCount: number;
  /* The newest session, so "Watch latest" needs no second request. */
  lastSessionId: string;
  lastEntryUrl: string;
  /* Device facts of the newest session. */
  browserName: string;
  browserVersion: string;
  osName: string;
  deviceType: string;
  countryCode: string;
}

export interface SessionReplayUsersResult {
  users: Array<SessionReplayUserRollup>;
  nextCursor: SessionReplayUsersCursor | null;
}

export interface SessionReplaySessionHeader {
  sessionId: string;
  projectId: string;
  rumApplicationId: string;
  startTime: Date;
  endTime: Date;
  durationMs: number;
  isFinalized: boolean;
  sealedReason: string;
  chunkCount: number;
  maxChunkIndex: number;
  missingChunkCount: number;
  eventCount: number;
  payloadBytes: number;
  hasError: boolean;
  errorCount: number;
  rageClickCount: number;
  deadClickCount: number;
  errorClickCount: number;
  refreshRageCount: number;
  /* The application's own signals; see SessionReplayListItem. */
  customSignalCount: number;
  customSignalFrustrationCount: number;
  customSignalNames: Array<string>;
  pageCount: number;
  triggerReason: string;
  maskingMode: string;
  consentState: string;
  recorderKind: string;
  recorderVersion: string;
  rrwebVersion: string;
  schemaVersion: number;
  wireVersion: number;
  entryUrl: string;
  exitUrl: string;
  routes: Array<string>;
  browserName: string;
  browserVersion: string;
  osName: string;
  deviceType: string;
  countryCode: string;
  viewportWidth: number;
  viewportHeight: number;
  fidelityNotices: Array<string>;
  fullSnapshotChunkIndexes: Array<number>;
  traceIds: Array<string>;
  exceptionFingerprints: Array<string>;
  clockSkewMs: number;
  /*
   * The session clock as numbers, so the player places every telemetry
   * row at rowUnixMs - startTimeUnixMs without re-parsing an ISO string.
   */
  startTimeUnixMs: number;
  endTimeUnixMs: number;
  /* The recorder's own start clock, before the server clamped it. */
  clientReportedStartUnixMs: number;
  tags: Record<string, string>;
  expiresAtUnixMs: number;
  clickCount: number;
  customEventCount: number;
  activeMs: number;
  firstErrorOffsetMs: number;
  /*
   * From chunk 0's envelope (attributes["recorder.capabilities"]); empty
   * for recordings that predate the field.
   */
  recorderCapabilities: Array<string>;
  /*
   * The pseudonymous identity digest ("" when the page never identified
   * the user) and the per-browser visitor id ("" from an older recorder).
   * Both are what the player hands back to /list to find this person's
   * other sessions. Neither is identity-gated: the list already returns
   * both to every list-capable caller, and neither names anyone.
   */
  identifiedUserKey: string;
  visitorId: string;
  /*
   * Same meaning as SessionReplayListItem.hasRecordingEnded.
   *
   * JUDGED ONLY BY getManifest; getSessionHeader always answers false.
   * The header read is also the authorization lookup behind every chunk
   * and heartbeat request, and its result is cached for 30s there, so a
   * chunk-table read on it would add a query to every uncached seek and
   * cache an answer that goes stale the moment a tab closes. The manifest
   * is the one read that hands the header to the Dashboard, it always
   * resolves the header fresh, and it is pinned to the application the
   * caller was authorized against - which the chunk read needs.
   */
  hasRecordingEnded: boolean;
  /*
   * Never populated by getSessionHeader. The manifest handler fills them
   * from getSessionIdentity ONLY after canReadIdentifiedUserLabel passes,
   * so no statement names the identity columns for a caller who may not
   * read them.
   */
  identifiedUserLabel?: string | undefined;
  identifiedUserTraits?: Record<string, string> | undefined;
}

/* The two identity columns, read separately behind the identity ACL. */
export interface SessionReplaySessionIdentity {
  identifiedUserLabel: string;
  identifiedUserTraits: Record<string, string>;
}

/*
 * What is still knowable about a session whose header has aged out of
 * retention (or was never finalized), for the "this recording expired on
 * <date>" answer instead of a bare "not found".
 */
export interface SessionReplayExpiredSessionInfo {
  rumApplicationId: string;
  startTime: Date;
  expiresAt: Date;
}

/*
 * One tab's slice of the manifest. chunkIndex is minted PER TAB by the
 * recorder (sessionStorage is copied on tab duplication, so two live tabs
 * legitimately both start at 0), which means gap detection and seek
 * anchors are only meaningful within a tab.
 */
export interface SessionReplayManifestTab {
  tabId: string;
  chunks: Array<SessionReplayChunkManifestEntry>;
  chunkIndexes: Array<number>;
  fullSnapshotChunkIndexes: Array<number>;
  gaps: Array<SessionReplayGap>;
  maxChunkIndex: number;
  totalPayloadBytes: number;
  /* Where this tab's footage begins on the session clock. */
  firstChunkStartOffsetMs: number;
  /*
   * Whether THIS tab has stopped recording, so the player can list open
   * tabs before closed ones. A session id is shared by every tab and every
   * page load of a multi-page app (the recorder mints a new tab id per
   * load), so the header's hasRecordingEnded - "every tab has ended" -
   * cannot say which of them is still open.
   *
   * - A finalized header: true for every tab, with no extra read.
   * - Otherwise judged by getManifest from the same grouped chunk read as
   *   the header's hasRecordingEnded: true when the session as a whole has
   *   ended, or when hasTabRecordingEnded holds for this tab's facts. There
   *   is no grace per tab: the grace exists because a NEW tab id may still
   *   be about to register, which says nothing about whether this one
   *   sealed.
   * - No facts for the tab, or a failed read: false, the same "report it
   *   as still recording" fallback the header uses.
   */
  hasRecordingEnded: boolean;
}

export interface SessionReplayManifest {
  header: SessionReplaySessionHeader;
  tabs: Array<SessionReplayManifestTab>;
  /*
   * True when the chunk index itself was cut short by MAX_MANIFEST_ROWS.
   * Surfaced so the player can say the timeline is incomplete rather than
   * presenting a short recording as a whole one.
   */
  isChunkIndexTruncated: boolean;
}

export interface SessionReplayChunkPayload {
  chunkIndex: number;
  payload: string;
}

export interface SessionReplayChunkReadResult {
  /* The longest contiguous prefix of the requested chunks under the cap. */
  chunks: Array<SessionReplayChunkPayload>;
  /*
   * Chunks that exist and were requested but did not fit under
   * MAX_SESSION_REPLAY_READ_BYTES behind the ones served. A chunk absent
   * from storage is NOT listed here: that is a gap, not an omission.
   */
  omittedChunkIndexes: Array<number>;
}

export interface SessionReplayExceptionSession {
  sessionId: string;
  rumApplicationId: string;
  startTime: Date;
  endTime: Date;
  durationMs: number;
  hasError: boolean;
  errorCount: number;
  rageClickCount: number;
  deadClickCount: number;
  errorClickCount: number;
  refreshRageCount: number;
  maskingMode: string;
  triggerReason: string;
  entryUrl: string;
  browserName: string;
  osName: string;
  deviceType: string;
  isFinalized: boolean;
}

export interface SessionReplayApplicationActivitySummary {
  /* null when ClickHouse could not answer; the UI renders "unknown". */
  sessionsLast24h: number | null;
  playableSessionsLast24h: number | null;
  /* null when the application has no session in retention. */
  lastSessionStartedAt: Date | null;
  /*
   * What the NEWEST session's recorder said it could capture, filtered to
   * the known vocabulary. null when there is no session in retention, when
   * that session predates the attribute, or when the query failed - all
   * three render as "not reported yet", which is the honest answer.
   *
   * This is how an operator spots a stale cached recorder artifact
   * ("click labels: no") without opening a recording, which would write an
   * audit row. It rides on the last-session query that is already run for
   * lastSessionStartedAt, so it costs no extra round trip.
   */
  recorderCapabilities: Array<string> | null;
}

/*
 * Header columns that are aggregated with argMax and their SELECT alias.
 * Kept as data rather than a hand-written SELECT list so the list, header
 * and exception-lookup queries cannot drift apart on which columns they
 * de-duplicate.
 *
 * `expression` wraps 64-bit and 128-bit columns in toFloat64: the
 * ClickHouse JSON format quotes Int64/UInt64/Int128 as strings by
 * default, and unix-millisecond and byte-count magnitudes are far inside
 * Float64's exact-integer range.
 */
interface AggregatedColumn {
  alias: string;
  expression: string;
}

function argMaxColumn(column: string): string {
  return `argMax(${column}, version)`;
}

function argMaxNumeric(column: string): string {
  return `toFloat64(${argMaxColumn(column)})`;
}

function argMaxDateTime(column: string): string {
  return `toFloat64(toUnixTimestamp64Milli(${argMaxColumn(column)}))`;
}

/* A Date column (retentionDate) as unix milliseconds. */
function argMaxDate(column: string): string {
  return `toFloat64(toUnixTimestamp(${argMaxColumn(column)})) * 1000`;
}

/*
 * Duration that stays honest for a session the finalizer has not reached.
 *
 * The provisional header is written on chunk 0 with durationMs 0 and
 * endTime = chunk 0's end, and it stays that way for the 10+ minutes of
 * idleness the finalizer waits for. Reported verbatim, every live or
 * recently finished session read "0s" in the list and a "longer than"
 * filter hid all of them - the first thing a person testing their install
 * sees is a session that claims to be empty. Until the finalized row
 * exists, the span the header itself asserts (endTime - startTime) is the
 * best lower bound there is, so the live value is the larger of the two.
 * The finalized row's durationMs is authoritative and is used as-is.
 */
/*
 * durationMs is Int128 on disk while the clock arithmetic is Int64; both
 * branches are cast to Int64 (a session is capped at four hours, so the
 * cast cannot overflow) so `if` and `greatest` see one type.
 */
const LIVE_DURATION_EXPRESSION: string = `toFloat64(if(${argMaxColumn(
  "isFinalized",
)}, toInt64(${argMaxColumn("durationMs")}), greatest(toInt64(${argMaxColumn(
  "durationMs",
)}), toUnixTimestamp64Milli(${argMaxColumn(
  "endTime",
)}) - toUnixTimestamp64Milli(${argMaxColumn("startTime")}))))`;

/*
 * The frustration total, shared by the hasFrustration predicate and the
 * "frustration" sort so the two can never disagree about what counts.
 * The application's own signals join it only where they were set to
 * count as frustration (issue #6443); a marker-only signal never does.
 */
const FRUSTRATION_TOTAL_EXPRESSION: string =
  "(aggRageClickCount + aggDeadClickCount + aggErrorClickCount + aggRefreshRageCount + aggCustomSignalFrustrationCount)";

/*
 * Aliases deliberately differ from the physical column names. See the
 * ILLEGAL_AGGREGATION note in the file header.
 */
const HEADER_AGGREGATES: Array<AggregatedColumn> = [
  { alias: "aggStartTime", expression: argMaxDateTime("startTime") },
  { alias: "aggEndTime", expression: argMaxDateTime("endTime") },
  { alias: "aggDurationMs", expression: LIVE_DURATION_EXPRESSION },
  { alias: "aggIsFinalized", expression: argMaxColumn("isFinalized") },
  { alias: "aggSealedReason", expression: argMaxColumn("sealedReason") },
  { alias: "aggChunkCount", expression: argMaxNumeric("chunkCount") },
  { alias: "aggMaxChunkIndex", expression: argMaxNumeric("maxChunkIndex") },
  {
    alias: "aggMissingChunkCount",
    expression: argMaxNumeric("missingChunkCount"),
  },
  { alias: "aggEventCount", expression: argMaxNumeric("eventCount") },
  { alias: "aggPayloadBytes", expression: argMaxNumeric("payloadBytes") },
  { alias: "aggHasError", expression: argMaxColumn("hasError") },
  { alias: "aggErrorCount", expression: argMaxNumeric("errorCount") },
  { alias: "aggRageClickCount", expression: argMaxNumeric("rageClickCount") },
  { alias: "aggDeadClickCount", expression: argMaxNumeric("deadClickCount") },
  { alias: "aggErrorClickCount", expression: argMaxNumeric("errorClickCount") },
  {
    alias: "aggRefreshRageCount",
    expression: argMaxNumeric("refreshRageCount"),
  },
  /*
   * The application's own signals (issue #6443). The frustration half is
   * part of FRUSTRATION_TOTAL_EXPRESSION; the names are what the
   * customSignalName filter matches, over the argMax'd whole like routes.
   */
  {
    alias: "aggCustomSignalCount",
    expression: argMaxNumeric("customSignalCount"),
  },
  {
    alias: "aggCustomSignalFrustrationCount",
    expression: argMaxNumeric("customSignalFrustrationCount"),
  },
  {
    alias: "aggCustomSignalNames",
    expression: argMaxColumn("customSignalNames"),
  },
  { alias: "aggPageCount", expression: argMaxNumeric("pageCount") },
  { alias: "aggTriggerReason", expression: argMaxColumn("triggerReason") },
  { alias: "aggEntryUrl", expression: argMaxColumn("entryUrl") },
  { alias: "aggExitUrl", expression: argMaxColumn("exitUrl") },
  /*
   * The full routes array: the list projects the first MAX_LIST_ROUTES and
   * the urlPrefix / search predicates run over the argMax'd whole, never
   * the raw column (which would match a superseded header version).
   */
  { alias: "aggRoutes", expression: argMaxColumn("routes") },
  { alias: "aggBrowserName", expression: argMaxColumn("browserName") },
  { alias: "aggBrowserVersion", expression: argMaxColumn("browserVersion") },
  { alias: "aggOsName", expression: argMaxColumn("osName") },
  { alias: "aggDeviceType", expression: argMaxColumn("deviceType") },
  { alias: "aggCountryCode", expression: argMaxColumn("countryCode") },
  { alias: "aggViewportWidth", expression: argMaxNumeric("viewportWidth") },
  { alias: "aggViewportHeight", expression: argMaxNumeric("viewportHeight") },
  {
    alias: "aggIdentifiedUserKey",
    expression: argMaxColumn("identifiedUserKey"),
  },
  /*
   * The recorder-minted per-browser id. Under the ordinary session ACL
   * beside the digest, NOT in IDENTITY_AGGREGATES: it is a random token
   * that names a browser, never a person.
   */
  { alias: "aggVisitorId", expression: argMaxColumn("visitorId") },
  {
    alias: "aggSamplePercentage",
    expression: argMaxNumeric("samplePercentageAtCapture"),
  },
  /*
   * Counts rather than the arrays themselves: the list only says "3 traces"
   * and "2 exception groups", and the hasTraces predicate needs a number.
   */
  {
    alias: "aggTraceCount",
    expression: `toFloat64(length(${argMaxColumn("traceIds")}))`,
  },
  {
    alias: "aggExceptionGroupCount",
    expression: `toFloat64(length(${argMaxColumn("exceptionFingerprints")}))`,
  },
  /*
   * The first fingerprint, so the list's "3 errors" badge can link at the
   * exception group instead of at an unfiltered Exceptions page. Empty
   * string when the session recorded no exception group; arrayElement on
   * an empty array returns the type's default, which for String is ''.
   */
  {
    alias: "aggTopExceptionFingerprint",
    expression: `arrayElement(${argMaxColumn("exceptionFingerprints")}, 1)`,
  },
  { alias: "aggClickCount", expression: argMaxNumeric("clickCount") },
  { alias: "aggActiveMs", expression: argMaxNumeric("activeMs") },
  {
    alias: "aggFirstErrorOffsetMs",
    expression: argMaxNumeric("firstErrorOffsetMs"),
  },
  { alias: "aggExpiresAt", expression: argMaxDate("retentionDate") },
  { alias: "aggTags", expression: argMaxColumn("tags") },
];

/*
 * The narrow projection used by the audit-table summary lookup. Derive it
 * from the list's aggregates so live duration and replacement-row handling
 * cannot drift between the two reads.
 */
const SESSION_SUMMARY_AGGREGATE_ALIASES: ReadonlyArray<string> = [
  "aggStartTime",
  "aggDurationMs",
  "aggEntryUrl",
  "aggBrowserName",
  "aggBrowserVersion",
  "aggOsName",
  "aggDeviceType",
];

const SESSION_SUMMARY_AGGREGATES: Array<AggregatedColumn> =
  SESSION_SUMMARY_AGGREGATE_ALIASES.map((alias: string): AggregatedColumn => {
    const column: AggregatedColumn | undefined = HEADER_AGGREGATES.find(
      (candidate: AggregatedColumn): boolean => {
        return candidate.alias === alias;
      },
    );

    if (!column) {
      throw new Error(`HEADER_AGGREGATES has no column aliased ${alias}`);
    }

    return column;
  });

/* Only the manifest needs these; the list never renders them. */
const HEADER_DETAIL_AGGREGATES: Array<AggregatedColumn> = [
  { alias: "aggMaskingMode", expression: argMaxColumn("maskingMode") },
  { alias: "aggConsentState", expression: argMaxColumn("consentState") },
  { alias: "aggRecorderKind", expression: argMaxColumn("recorderKind") },
  { alias: "aggRecorderVersion", expression: argMaxColumn("recorderVersion") },
  { alias: "aggRrwebVersion", expression: argMaxColumn("rrwebVersion") },
  { alias: "aggSchemaVersion", expression: argMaxNumeric("schemaVersion") },
  { alias: "aggWireVersion", expression: argMaxNumeric("wireVersion") },
  { alias: "aggFidelityNotices", expression: argMaxColumn("fidelityNotices") },
  {
    alias: "aggFullSnapshotChunkIndexes",
    expression: argMaxColumn("fullSnapshotChunkIndexes"),
  },
  { alias: "aggTraceIds", expression: argMaxColumn("traceIds") },
  {
    alias: "aggExceptionFingerprints",
    expression: argMaxColumn("exceptionFingerprints"),
  },
  { alias: "aggClockSkewMs", expression: argMaxNumeric("clockSkewMs") },
  {
    alias: "aggClientReportedStart",
    expression: argMaxDateTime("clientReportedStartTime"),
  },
  {
    alias: "aggCustomEventCount",
    expression: argMaxNumeric("customEventCount"),
  },
  { alias: "aggAttributes", expression: argMaxColumn("attributes") },
];

/*
 * The two columns under the identity ACL. Named in a statement ONLY when
 * the caller has already passed canReadIdentifiedUserLabel for the
 * application the statement is pinned to.
 */
const IDENTITY_AGGREGATES: Array<AggregatedColumn> = [
  {
    alias: "aggIdentifiedUserLabel",
    expression: argMaxColumn("identifiedUserLabel"),
  },
  {
    alias: "aggIdentifiedUserTraits",
    expression: argMaxColumn("identifiedUserTraits"),
  },
];

/*
 * How far either side of the header's start getSessionIdentity reads. The
 * header carries its start in whole milliseconds, and the column holds
 * nanoseconds; a second covers the rounding with room to spare, and is
 * still a granule or two of the application's sessions.
 */
export const SESSION_IDENTITY_START_TOLERANCE_MS: number = 1000;

function toSelectList(columns: Array<AggregatedColumn>): string {
  return columns
    .map((column: AggregatedColumn): string => {
      return `${column.expression} AS ${column.alias}`;
    })
    .join(",\n        ");
}

/*
 * The per-session facts the user rollup (listUsers) reads at the inner,
 * per-session level of its statement. Picked out of HEADER_AGGREGATES by
 * alias rather than re-declared, so the rollup can never disagree with
 * the list about what a session's live duration or error count is.
 */
const USER_ROLLUP_SESSION_ALIASES: ReadonlyArray<string> = [
  "aggStartTime",
  "aggDurationMs",
  "aggIsFinalized",
  "aggHasError",
  "aggErrorCount",
  "aggRageClickCount",
  "aggDeadClickCount",
  "aggErrorClickCount",
  "aggRefreshRageCount",
  /* Part of FRUSTRATION_TOTAL_EXPRESSION, which the rollup sums. */
  "aggCustomSignalFrustrationCount",
  "aggPageCount",
  "aggEntryUrl",
  "aggBrowserName",
  "aggBrowserVersion",
  "aggOsName",
  "aggDeviceType",
  "aggCountryCode",
  "aggIdentifiedUserKey",
  "aggVisitorId",
];

const USER_ROLLUP_SESSION_AGGREGATES: Array<AggregatedColumn> =
  USER_ROLLUP_SESSION_ALIASES.map((alias: string): AggregatedColumn => {
    const column: AggregatedColumn | undefined = HEADER_AGGREGATES.find(
      (candidate: AggregatedColumn): boolean => {
        return candidate.alias === alias;
      },
    );

    if (!column) {
      throw new Error(`HEADER_AGGREGATES has no column aliased ${alias}`);
    }

    return column;
  });

/*
 * How a de-duplicated session is filed under a person. An identified
 * session belongs to its user whatever browser it came from; an
 * unidentified one belongs to its browser; one an older recorder left
 * with neither key goes in the single anonymous bucket (''). The
 * prefixes keep a user key and a visitor id from ever colliding, and
 * readUserRollupKind reads the kind straight back off them. Computed at
 * the per-session level so the outer GROUP BY can name it.
 */
const USER_ROLLUP_IDENTIFIED_PREFIX: string = "u:";
const USER_ROLLUP_VISITOR_PREFIX: string = "v:";
const USER_ROLLUP_KEY_ALIAS: string = "rollupKey";
const USER_ROLLUP_KEY_EXPRESSION: string = `if(aggIdentifiedUserKey != '', concat('${USER_ROLLUP_IDENTIFIED_PREFIX}', aggIdentifiedUserKey), if(aggVisitorId != '', concat('${USER_ROLLUP_VISITOR_PREFIX}', aggVisitorId), ''))`;

/*
 * The outer, per-person level. Every alias carries the `rollup` prefix
 * for the reason the per-session ones carry `agg`: none may spell a
 * physical column, so a WHERE on this level could never trip
 * ILLEGAL_AGGREGATION. The inputs are the per-session aliases: already
 * de-duplicated, and already Float64 unix milliseconds where they are
 * clocks (argMaxDateTime), so min/max/sum need no further conversion.
 * argMax over aggStartTime takes the newest session's value for the
 * "last seen" facts.
 */
const USER_ROLLUP_AGGREGATES: Array<AggregatedColumn> = [
  { alias: "rollupSessionCount", expression: "toFloat64(count())" },
  {
    alias: "rollupLiveSessionCount",
    expression: "toFloat64(countIf(aggIsFinalized = 0))",
  },
  {
    alias: "rollupFirstSeenUnixMs",
    expression: "toFloat64(min(aggStartTime))",
  },
  { alias: "rollupLastSeenUnixMs", expression: "toFloat64(max(aggStartTime))" },
  {
    alias: "rollupTotalDurationMs",
    expression: "toFloat64(sum(aggDurationMs))",
  },
  { alias: "rollupErrorCount", expression: "toFloat64(sum(aggErrorCount))" },
  {
    alias: "rollupFrustrationCount",
    expression: `toFloat64(sum${FRUSTRATION_TOTAL_EXPRESSION})`,
  },
  {
    alias: "rollupErrorSessionCount",
    expression: "toFloat64(countIf(aggHasError))",
  },
  { alias: "rollupPageCount", expression: "toFloat64(sum(aggPageCount))" },
  {
    alias: "rollupLastSessionId",
    expression: "argMax(sessionId, aggStartTime)",
  },
  {
    alias: "rollupLastEntryUrl",
    expression: "argMax(aggEntryUrl, aggStartTime)",
  },
  /*
   * Constant within an identified group and '' in every other, so any
   * row would do; argMax keeps it on the same footing as the rest.
   */
  {
    alias: "rollupIdentifiedUserKey",
    expression: "argMax(aggIdentifiedUserKey, aggStartTime)",
  },
  {
    alias: "rollupVisitorId",
    expression: "argMax(aggVisitorId, aggStartTime)",
  },
  {
    alias: "rollupBrowserName",
    expression: "argMax(aggBrowserName, aggStartTime)",
  },
  {
    alias: "rollupBrowserVersion",
    expression: "argMax(aggBrowserVersion, aggStartTime)",
  },
  { alias: "rollupOsName", expression: "argMax(aggOsName, aggStartTime)" },
  {
    alias: "rollupDeviceType",
    expression: "argMax(aggDeviceType, aggStartTime)",
  },
  {
    alias: "rollupCountryCode",
    expression: "argMax(aggCountryCode, aggStartTime)",
  },
];

/*
 * The identity pair at the person level. Named ONLY when the inner level
 * named IDENTITY_AGGREGATES, which is only behind the identity ACL.
 */
const USER_ROLLUP_IDENTITY_AGGREGATES: Array<AggregatedColumn> = [
  {
    alias: "rollupIdentifiedUserLabel",
    expression: "argMax(aggIdentifiedUserLabel, aggStartTime)",
  },
  {
    alias: "rollupIdentifiedUserTraits",
    expression: "argMax(aggIdentifiedUserTraits, aggStartTime)",
  },
];

/* The kind USER_ROLLUP_KEY_EXPRESSION encoded, read back off the prefix. */
function readUserRollupKind(groupKey: string): SessionReplayUserKind {
  if (groupKey.startsWith(USER_ROLLUP_IDENTIFIED_PREFIX)) {
    return "identified";
  }

  if (groupKey.startsWith(USER_ROLLUP_VISITOR_PREFIX)) {
    return "visitor";
  }

  return "anonymous";
}

function readNumber(row: JSONObject, key: string): number {
  const value: unknown = row[key];

  if (typeof value === "number" && Number.isFinite(value)) {
    return value;
  }

  /*
   * ClickHouse quotes 64-bit integers in JSON. Everything wide is wrapped
   * in toFloat64 above, but parse defensively so one un-wrapped column
   * added later degrades to a number rather than to NaN in the UI.
   */
  if (typeof value === "string" && value.length > 0) {
    const parsed: number = Number(value);
    return Number.isFinite(parsed) ? parsed : 0;
  }

  return 0;
}

function readBoolean(row: JSONObject, key: string): boolean {
  const value: unknown = row[key];

  if (typeof value === "boolean") {
    return value;
  }

  return value === 1 || value === "1" || value === "true";
}

function readString(row: JSONObject, key: string): string {
  const value: unknown = row[key];

  return typeof value === "string" ? value : "";
}

function readStringArray(row: JSONObject, key: string): Array<string> {
  const value: unknown = row[key];

  if (!Array.isArray(value)) {
    return [];
  }

  return value
    .filter((item: unknown): item is string => {
      return typeof item === "string";
    })
    .map((item: string): string => {
      return item;
    });
}

function readNumberArray(row: JSONObject, key: string): Array<number> {
  const value: unknown = row[key];

  if (!Array.isArray(value)) {
    return [];
  }

  const numbers: Array<number> = [];

  for (const item of value) {
    const parsed: number = typeof item === "number" ? item : Number(item);

    if (Number.isFinite(parsed)) {
      numbers.push(parsed);
    }
  }

  return numbers;
}

/*
 * A Map(String, String) column. ClickHouse serialises it as a JSON object;
 * anything else (including an array, or a row that predates the column)
 * reads as an empty map.
 */
function readStringMap(row: JSONObject, key: string): Record<string, string> {
  const value: unknown = row[key];
  const result: Record<string, string> = {};

  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return result;
  }

  for (const entryKey of Object.keys(value as Record<string, unknown>)) {
    const entry: unknown = (value as Record<string, unknown>)[entryKey];

    if (typeof entry === "string") {
      result[entryKey] = entry;
    } else if (typeof entry === "number" || typeof entry === "boolean") {
      result[entryKey] = String(entry);
    }
  }

  return result;
}

/*
 * Unix millis -> Date. The queries return epoch milliseconds as a Float64
 * precisely so no ClickHouse datetime string ever has to be re-parsed
 * (its "YYYY-MM-DD hh:mm:ss.nnnnnnnnn" form has no timezone and is a
 * long-standing source of off-by-hours bugs).
 */
function readDate(row: JSONObject, key: string): Date {
  return new Date(readNumber(row, key));
}

/*
 * A number that has to be MEASURED, not defaulted. readNumber answers 0 for
 * a missing or garbled value, which is the right degradation for a counter
 * on a table row but the wrong one for a clock the "has this tab ended?"
 * rule compares: a missing last-chunk start read as 0 would sit before
 * every final chunk and call a live tab ended. NaN instead, which the
 * shared rule refuses outright.
 */
function readMeasuredNumber(row: JSONObject, key: string): number {
  const value: unknown = row[key];

  if (typeof value === "number") {
    return Number.isFinite(value) ? value : Number.NaN;
  }

  /* Number("") and Number(" ") are 0, which is exactly the default above. */
  if (typeof value === "string" && value.trim().length > 0) {
    const parsed: number = Number(value);
    return Number.isFinite(parsed) ? parsed : Number.NaN;
  }

  return Number.NaN;
}

/*
 * The per-tab facts the shared rule in
 * Common/Utils/Rum/SessionReplayRecordingEnded.ts is judged on, written
 * exactly as that file documents them. The clocks and the version are
 * wrapped in toFloat64 for the same reason as every wide column above:
 * ClickHouse's JSON format quotes Int64 and UInt64 as strings. The chunk
 * index is an Int32 and would come back as a number anyway; it is wrapped
 * too so every fact in the group parses the same way. The aliases do not
 * collide with a real column (see the NOTE on aliases at the top of this
 * file).
 *
 * Two of the five are not about the tab's own clock:
 *
 * - tabMaxChunkIndex lets the rule call a tab that stored its last
 *   permitted chunk index ended. The ingest gate refuses everything past
 *   it, the recorder's own truncation seal included, so that tab never
 *   gets a final chunk and would otherwise read as "recording" until the
 *   idle finalizer.
 * - tabLastChunkStoredAtUnixMs is max(version): the SERVER unix ms at
 *   which the tab's newest chunk row was written. The grace is measured
 *   on it, never on the device clock the chunk times come from.
 */
const TAB_HAS_FINAL_CHUNK_ALIAS: string = "tabHasFinalChunk";
const TAB_FINAL_CHUNK_END_ALIAS: string = "tabFinalChunkEndUnixMs";
const TAB_LAST_CHUNK_START_ALIAS: string = "tabLastChunkStartUnixMs";
const TAB_MAX_CHUNK_INDEX_ALIAS: string = "tabMaxChunkIndex";
const TAB_LAST_CHUNK_STORED_AT_ALIAS: string = "tabLastChunkStoredAtUnixMs";

const TAB_END_FACT_AGGREGATES: Array<AggregatedColumn> = [
  {
    alias: TAB_HAS_FINAL_CHUNK_ALIAS,
    expression: "max(toUInt8(isFinal))",
  },
  {
    alias: TAB_FINAL_CHUNK_END_ALIAS,
    expression:
      "toFloat64(toUnixTimestamp64Milli(maxIf(chunkEndTime, isFinal)))",
  },
  {
    alias: TAB_LAST_CHUNK_START_ALIAS,
    expression: "toFloat64(toUnixTimestamp64Milli(max(chunkStartTime)))",
  },
  {
    alias: TAB_MAX_CHUNK_INDEX_ALIAS,
    expression: "toFloat64(max(chunkIndex))",
  },
  {
    alias: TAB_LAST_CHUNK_STORED_AT_ALIAS,
    expression: "toFloat64(max(version))",
  },
];

/* One tab-end-facts row, read with the defensive readers above. */
function readTabEndFacts(row: JSONObject): SessionReplayTabEndFacts {
  return {
    hasFinalChunk: readBoolean(row, TAB_HAS_FINAL_CHUNK_ALIAS),
    finalChunkEndUnixMs: readMeasuredNumber(row, TAB_FINAL_CHUNK_END_ALIAS),
    lastChunkStartUnixMs: readMeasuredNumber(row, TAB_LAST_CHUNK_START_ALIAS),
    maxChunkIndex: readMeasuredNumber(row, TAB_MAX_CHUNK_INDEX_ALIAS),
    lastChunkStoredAtUnixMs: readMeasuredNumber(
      row,
      TAB_LAST_CHUNK_STORED_AT_ALIAS,
    ),
  };
}

/*
 * GROUP BY sessionId, tabId makes every (session, tab) pair one row, so
 * this only ever runs on a result that repeats a pair. It folds the two
 * rows with the same maxima the GROUP BY applies, which is what one group
 * over both rows' chunks would have answered. A value that was not
 * measured on either side stays unmeasured (NaN), so a fold can never
 * read as "ended" on less evidence than its rows had.
 */
function foldTabEndFacts(
  first: SessionReplayTabEndFacts,
  second: SessionReplayTabEndFacts,
): SessionReplayTabEndFacts {
  const maxMeasured: (a: number, b: number) => number = (
    a: number,
    b: number,
  ): number => {
    return Number.isFinite(a) && Number.isFinite(b)
      ? Math.max(a, b)
      : Number.NaN;
  };

  return {
    hasFinalChunk: first.hasFinalChunk || second.hasFinalChunk,
    finalChunkEndUnixMs: maxMeasured(
      first.finalChunkEndUnixMs,
      second.finalChunkEndUnixMs,
    ),
    lastChunkStartUnixMs: maxMeasured(
      first.lastChunkStartUnixMs,
      second.lastChunkStartUnixMs,
    ),
    maxChunkIndex: maxMeasured(first.maxChunkIndex, second.maxChunkIndex),
    lastChunkStoredAtUnixMs: maxMeasured(
      first.lastChunkStoredAtUnixMs,
      second.lastChunkStoredAtUnixMs,
    ),
  };
}

/*
 * The capability list chunk 0 declared, filtered to the vocabulary this
 * build knows so a stored typo never reaches the player as a capability.
 */
function readRecorderCapabilities(row: JSONObject): Array<string> {
  const attributes: Record<string, string> = readStringMap(
    row,
    "aggAttributes",
  );
  const raw: string | undefined = attributes[RECORDER_CAPABILITIES_ATTRIBUTE];

  if (!raw) {
    return [];
  }

  return raw
    .split(",")
    .map((capability: string): string => {
      return capability.trim();
    })
    .filter((capability: string): boolean => {
      return SESSION_REPLAY_RECORDER_CAPABILITIES.includes(capability);
    });
}

interface ActivitySummaryCacheEntry {
  summary: SessionReplayApplicationActivitySummary;
  expiresAt: number;
}

const activitySummaryCache: OldestKeyMap<string, ActivitySummaryCacheEntry> =
  new OldestKeyMap<string, ActivitySummaryCacheEntry>();

/*
 * Where the published recorder version comes from. The recorder manifest
 * is read by App/FeatureSet/BrowserRecorder/Manifest.ts, which lives in
 * the App tree and cannot be imported from Common; the feature set that
 * mounts the read routes registers the reader at boot. Until it does, the
 * ingest-status route answers null - "unknown", never a guessed version.
 */
type PublishedRecorderVersionProvider = () => string | null;

let publishedRecorderVersionProvider: PublishedRecorderVersionProvider | null =
  null;

/*
 * The batch reads bind caller-supplied ids into one IN list. Validate the
 * raw array (so repeats cannot slip past the size ceiling), then bind each
 * id once, in first-occurrence order.
 */
function validateSessionIdBatch(sessionIds: Array<string>): Array<string> {
  if (sessionIds.length === 0) {
    throw new BadDataException("sessionIds must contain at least one id");
  }

  if (sessionIds.length > MAX_SESSION_REPLAY_SUMMARIES_BATCH_SIZE) {
    throw new BadDataException(
      `sessionIds must contain at most ${MAX_SESSION_REPLAY_SUMMARIES_BATCH_SIZE} ids`,
    );
  }

  for (const sessionId of sessionIds) {
    if (typeof sessionId !== "string" || sessionId.length === 0) {
      throw new BadDataException("Every sessionId must be a non-empty string");
    }

    if (sessionId.length > MAX_SESSION_REPLAY_SESSION_ID_LENGTH) {
      throw new BadDataException(
        `Every sessionId must be at most ${MAX_SESSION_REPLAY_SESSION_ID_LENGTH} characters.`,
      );
    }
  }

  return Array.from(new Set<string>(sessionIds));
}

export default class SessionReplayReadService {
  public static setPublishedRecorderVersionProvider(
    provider: PublishedRecorderVersionProvider | null,
  ): void {
    publishedRecorderVersionProvider = provider;
  }

  public static getPublishedRecorderVersion(): string | null {
    if (!publishedRecorderVersionProvider) {
      return null;
    }

    try {
      const version: string | null = publishedRecorderVersionProvider();

      return typeof version === "string" && version.length > 0 ? version : null;
    } catch {
      return null;
    }
  }

  /* Test seam: the summary cache is process-local. */
  public static clearActivitySummaryCache(): void {
    activitySummaryCache.clear();
  }

  /*
   * Resolve the opaque ids stored on audit rows into compact session facts.
   * This is intentionally one bespoke query instead of N getSessionHeader
   * calls (or AnalyticsModelAPI, which RumSession does not expose). The
   * project and application are both pinned before the caller-controlled IN
   * list, and argMax collapses provisional/finalized ReplacingMergeTree rows.
   */
  @CaptureSpan()
  public static async getSessionSummaries(
    request: SessionReplaySummariesRequest,
  ): Promise<Array<SessionReplaySummary>> {
    const sessionIds: Array<string> = validateSessionIdBatch(
      request.sessionIds,
    );

    const statement: Statement = SQL`
      SELECT
        sessionId,
    `;

    statement.append(`    ${toSelectList(SESSION_SUMMARY_AGGREGATES)}`);

    statement.append(SQL`
      FROM ${AnalyticsTableName.RumSession}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }}
        AND rumApplicationId = ${{
          type: TableColumnType.ObjectID,
          value: request.rumApplicationId,
        }}
        AND sessionId IN (${{
          type: TableColumnType.Text,
          value: new Includes(sessionIds),
        }})
    `);

    statement.append(RETENTION_FILTER);
    statement.append(
      " GROUP BY projectId, rumApplicationId, sessionId ORDER BY aggStartTime DESC",
    );
    statement.append(READ_QUERY_SETTINGS);

    const dbResult: Results = await RumSessionService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const requestedIds: Set<string> = new Set<string>(sessionIds);
    const summariesById: Map<string, SessionReplaySummary> = new Map<
      string,
      SessionReplaySummary
    >();

    for (const row of response.data || []) {
      const sessionId: string = readString(row, "sessionId");

      /* A malformed/unexpected driver row can never add data to the reply. */
      if (!requestedIds.has(sessionId) || summariesById.has(sessionId)) {
        continue;
      }

      const startTime: Date = readDate(row, "aggStartTime");

      summariesById.set(sessionId, {
        sessionId: sessionId,
        startTime: startTime,
        startTimeUnixMs: startTime.getTime(),
        durationMs: readNumber(row, "aggDurationMs"),
        entryUrl: readString(row, "aggEntryUrl"),
        browserName: readString(row, "aggBrowserName"),
        browserVersion: readString(row, "aggBrowserVersion"),
        osName: readString(row, "aggOsName"),
        deviceType: readString(row, "aggDeviceType"),
      });
    }

    /* Stable request order makes consumers deterministic; missing ids omit. */
    return sessionIds.flatMap(
      (sessionId: string): Array<SessionReplaySummary> => {
        const summary: SessionReplaySummary | undefined =
          summariesById.get(sessionId);

        return summary ? [summary] : [];
      },
    );
  }

  /*
   * Session id -> the application that recorded it, project-wide, for the
   * replay links on log, span and exception surfaces (none of which carry
   * the application). One argMax read for a whole page of ids, never one
   * getSessionHeader per row.
   *
   * An id recorded under more than one application is OMITTED, not
   * guessed. sessionId is minted by the browser, so anyone holding one
   * application's ingest key can record under an id another application
   * already uses; answering with either group would point a log line at a
   * recording it may not belong to. getSessionHeader refuses the same id
   * unless the caller names the application, and a telemetry row has none
   * to name.
   *
   * Which is why the label restriction is applied in QUALIFY, AFTER the
   * window has counted every application in the project, and not in the
   * WHERE: filtering first would make an id shared with an application the
   * caller cannot see look unique, and resolve it. The WHERE stays
   * (projectId, sessionId), which the bloom filter of sessionId prunes
   * (RUM_SESSION_ID_INDEX_NAME).
   */
  @CaptureSpan()
  public static async resolveSessions(
    request: SessionReplayResolveRequest,
  ): Promise<Array<SessionReplayResolvedSession>> {
    const sessionIds: Array<string> = validateSessionIdBatch(
      request.sessionIds,
    );

    if (
      request.accessibleRumApplicationIds &&
      request.accessibleRumApplicationIds.length === 0
    ) {
      return [];
    }

    const statement: Statement = SQL`
      SELECT
        sessionId,
        toString(rumApplicationId) AS applicationId,
    `;

    statement.append(
      `    ${toSelectList([
        { alias: "aggStartTime", expression: argMaxDateTime("startTime") },
      ])}`,
    );

    /* One grouped row per application, so this counts applications per id. */
    statement.append(
      ", count() OVER (PARTITION BY sessionId) AS matchedApplicationCount",
    );

    statement.append(SQL`
      FROM ${AnalyticsTableName.RumSession}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }}
        AND sessionId IN (${{
          type: TableColumnType.Text,
          value: new Includes(sessionIds),
        }})
    `);

    statement.append(RETENTION_FILTER);
    statement.append(" GROUP BY projectId, rumApplicationId, sessionId");
    statement.append(" QUALIFY matchedApplicationCount = 1");

    if (request.accessibleRumApplicationIds) {
      statement.append(
        SQL` AND rumApplicationId IN (${{
          type: TableColumnType.ObjectID,
          value: new Includes(request.accessibleRumApplicationIds),
        }})`,
      );
    }

    const excludedRumApplicationIds: Array<ObjectID> =
      request.excludedRumApplicationIds || [];

    if (excludedRumApplicationIds.length > 0) {
      statement.append(
        SQL` AND rumApplicationId NOT IN (${{
          type: TableColumnType.ObjectID,
          value: new IncludesNone(excludedRumApplicationIds),
        }})`,
      );
    }

    /* At most one row per requested id survives QUALIFY. */
    statement.append(
      SQL` LIMIT ${{
        type: TableColumnType.Number,
        value: sessionIds.length,
      }}`,
    );

    statement.append(READ_QUERY_SETTINGS);

    const dbResult: Results = await RumSessionService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const requestedIds: Set<string> = new Set<string>(sessionIds);
    const excludedIds: Set<string> = new Set<string>(
      excludedRumApplicationIds.map((applicationId: ObjectID): string => {
        return applicationId.toString().toLowerCase();
      }),
    );
    const accessibleIds: Set<string> | null =
      request.accessibleRumApplicationIds
        ? new Set<string>(
            request.accessibleRumApplicationIds.map(
              (applicationId: ObjectID): string => {
                return applicationId.toString().toLowerCase();
              },
            ),
          )
        : null;

    /*
     * QUALIFY is authoritative; this repeats it so a driver row that should
     * not have survived can never widen the answer. A second row for an id
     * is the ambiguity QUALIFY exists to refuse, so it refuses the id.
     */
    const resolvedById: Map<string, SessionReplayResolvedSession> = new Map<
      string,
      SessionReplayResolvedSession
    >();
    const refusedIds: Set<string> = new Set<string>();

    for (const row of response.data || []) {
      const sessionId: string = readString(row, "sessionId");
      const applicationId: string = readString(row, "applicationId");

      if (!requestedIds.has(sessionId)) {
        continue;
      }

      if (
        resolvedById.has(sessionId) ||
        readNumber(row, "matchedApplicationCount") !== 1 ||
        !ObjectID.isValidUUID(applicationId) ||
        (accessibleIds !== null &&
          !accessibleIds.has(applicationId.toLowerCase())) ||
        excludedIds.has(applicationId.toLowerCase())
      ) {
        refusedIds.add(sessionId);
        continue;
      }

      const startTime: Date = readDate(row, "aggStartTime");

      resolvedById.set(sessionId, {
        sessionId: sessionId,
        rumApplicationId: applicationId,
        startTime: startTime,
        startTimeUnixMs: startTime.getTime(),
      });
    }

    /* Stable request order; missing and refused ids are simply absent. */
    return sessionIds.flatMap(
      (sessionId: string): Array<SessionReplayResolvedSession> => {
        const resolved: SessionReplayResolvedSession | undefined =
          resolvedById.get(sessionId);

        return resolved && !refusedIds.has(sessionId) ? [resolved] : [];
      },
    );
  }

  /*
   * Session list.
   *
   * projectId / rumApplicationId / startTime go in the WHERE because they
   * are the first three elements of the sort key AND they are part of the
   * ReplacingMergeTree replace key, so they are byte-identical on every
   * duplicate row of a session. Filtering on them before the GROUP BY is
   * therefore both index-friendly and safe.
   *
   * Every filter is judged in HAVING against the argMax'd value. That is
   * not a style choice: a provisional header (written on chunk 0, before
   * anything is known) reports hasError = false and errorCount = 0 for a
   * session the finalizer later marks as errored. A WHERE on those columns
   * alone would match the stale row and the argMax would then report the
   * truth - or, worse, would drop the group entirely.
   *
   * The selective filters - a visitor, a user, a route, one of the
   * application's own signals, "has an error" - ALSO narrow the WHERE to the
   * sessions of which some version matches (getListSemiJoinMatches,
   * SessionHeaderSemiJoin), found by a read their skip indexes prune. That
   * keeps whole sessions and leaves the HAVING to decide, so the list is
   * the same; only the sessions that could never pass are no longer read
   * and aggregated.
   */
  @CaptureSpan()
  public static async listSessions(
    request: SessionReplayListRequest,
  ): Promise<SessionReplayListResult> {
    const limit: number = Math.max(
      1,
      Math.min(request.limit, MAX_SESSION_REPLAY_LIST_LIMIT),
    );

    const sortBy: SessionReplaySortBy = request.sortBy || "startTime";

    if (!SESSION_REPLAY_SORT_BY_VALUES.includes(sortBy)) {
      throw new BadDataException(
        `sortBy must be one of ${SESSION_REPLAY_SORT_BY_VALUES.join(", ")}.`,
      );
    }

    if (request.cursor && request.cursor.sortBy !== sortBy) {
      /*
       * A cursor is a position in ONE ordering. Applying a "most errors"
       * cursor to a "newest" list would silently skip or repeat sessions.
       */
      throw new BadDataException(
        `The cursor belongs to a list sorted by ${request.cursor.sortBy}, not ${sortBy}. Start from the first page.`,
      );
    }

    const rows: Array<JSONObject> = await SessionReplayReadService.readListRows(
      request,
      sortBy,
      limit + 1,
    );

    /*
     * One row over the page size is fetched purely to learn whether a
     * next page exists without a second COUNT query over the same
     * aggregation.
     */
    const hasMore: boolean = rows.length > limit;
    const pageRows: Array<JSONObject> = hasMore ? rows.slice(0, limit) : rows;

    const sessions: Array<SessionReplayListItem> = pageRows.map(
      (row: JSONObject): SessionReplayListItem => {
        const startTime: Date = readDate(row, "aggStartTime");
        const endTime: Date = readDate(row, "aggEndTime");

        const item: SessionReplayListItem = {
          sessionId: readString(row, "sessionId"),
          rumApplicationId: readString(row, "applicationId"),
          startTime: startTime,
          endTime: endTime,
          durationMs: readNumber(row, "aggDurationMs"),
          isFinalized: readBoolean(row, "aggIsFinalized"),
          sealedReason: readString(row, "aggSealedReason"),
          chunkCount: readNumber(row, "aggChunkCount"),
          maxChunkIndex: readNumber(row, "aggMaxChunkIndex"),
          missingChunkCount: readNumber(row, "aggMissingChunkCount"),
          eventCount: readNumber(row, "aggEventCount"),
          payloadBytes: readNumber(row, "aggPayloadBytes"),
          hasError: readBoolean(row, "aggHasError"),
          errorCount: readNumber(row, "aggErrorCount"),
          rageClickCount: readNumber(row, "aggRageClickCount"),
          deadClickCount: readNumber(row, "aggDeadClickCount"),
          errorClickCount: readNumber(row, "aggErrorClickCount"),
          refreshRageCount: readNumber(row, "aggRefreshRageCount"),
          customSignalCount: readNumber(row, "aggCustomSignalCount"),
          customSignalFrustrationCount: readNumber(
            row,
            "aggCustomSignalFrustrationCount",
          ),
          customSignalNames: readStringArray(row, "aggCustomSignalNames"),
          pageCount: readNumber(row, "aggPageCount"),
          triggerReason: readString(row, "aggTriggerReason"),
          entryUrl: readString(row, "aggEntryUrl"),
          exitUrl: readString(row, "aggExitUrl"),
          browserName: readString(row, "aggBrowserName"),
          browserVersion: readString(row, "aggBrowserVersion"),
          osName: readString(row, "aggOsName"),
          deviceType: readString(row, "aggDeviceType"),
          countryCode: readString(row, "aggCountryCode"),
          viewportWidth: readNumber(row, "aggViewportWidth"),
          viewportHeight: readNumber(row, "aggViewportHeight"),
          identifiedUserKey: readString(row, "aggIdentifiedUserKey"),
          visitorId: readString(row, "aggVisitorId"),
          samplePercentageAtCapture: readNumber(row, "aggSamplePercentage"),
          routes: readStringArray(row, "aggRoutes").slice(0, MAX_LIST_ROUTES),
          traceCount: readNumber(row, "aggTraceCount"),
          exceptionGroupCount: readNumber(row, "aggExceptionGroupCount"),
          topExceptionFingerprint: readString(
            row,
            "aggTopExceptionFingerprint",
          ),
          clickCount: readNumber(row, "aggClickCount"),
          activeMs: readNumber(row, "aggActiveMs"),
          firstErrorOffsetMs: readNumber(row, "aggFirstErrorOffsetMs"),
          expiresAtUnixMs: readNumber(row, "aggExpiresAt"),
          tags: readStringMap(row, "aggTags"),
          startTimeUnixMs: startTime.getTime(),
          endTimeUnixMs: endTime.getTime(),
          /* Judged below, only for the page's unfinalized sessions. */
          hasRecordingEnded: false,
        };

        if (request.includeIdentifiedUserLabel) {
          item.identifiedUserLabel = readString(row, "aggIdentifiedUserLabel");
          item.identifiedUserTraits = readStringMap(
            row,
            "aggIdentifiedUserTraits",
          );
        }

        return item;
      },
    );

    /*
     * "Recording now" or "recording ended"? The header cannot say: a
     * provisional header stays unfinalized for the whole idle window
     * after its last tab closed, which is how a closed tab kept its
     * "Recording now" badge for 10-15 minutes. The chunk rows can, so the
     * page's unfinalized sessions - and only those - get ONE follow-up
     * read over the chunk table. A page of finalized sessions (the
     * overwhelming majority of any list older than a few minutes) runs
     * no second query at all.
     *
     * It is a separate statement rather than a JOIN on the list query
     * because the list's own read is a range over the HEADER table's sort
     * key, and joining the chunk table there would aggregate chunk rows
     * for every session in the window before the LIMIT picked a page.
     */
    const unfinalizedSessionIds: Array<string> = sessions
      .filter((session: SessionReplayListItem): boolean => {
        return !session.isFinalized;
      })
      .map((session: SessionReplayListItem): string => {
        return session.sessionId;
      });

    if (unfinalizedSessionIds.length > 0) {
      const endedSessionIds: Set<string> =
        await SessionReplayReadService.readRecordingEndedSessionIds({
          projectId: request.projectId,
          rumApplicationId: request.rumApplicationId,
          sessionIds: unfinalizedSessionIds,
          nowUnixMs: request.nowUnixMs ?? Date.now(),
        });

      for (const session of sessions) {
        session.hasRecordingEnded =
          !session.isFinalized && endedSessionIds.has(session.sessionId);
      }
    }

    const lastSession: SessionReplayListItem | undefined =
      sessions[sessions.length - 1];

    return {
      sessions: sessions,
      nextCursor:
        hasMore && lastSession
          ? {
              sortBy: sortBy,
              sortValue: SessionReplayReadService.getSortValue(
                sortBy,
                lastSession,
              ),
              sessionId: lastSession.sessionId,
            }
          : null,
    };
  }

  /*
   * The list's rows: the page and one more, as buildListStatement's whole
   * statement returns them. readListPageFirst answers nearly every list
   * without aggregating every session in the window, and the whole
   * statement is read when it cannot.
   */
  private static async readListRows(
    request: SessionReplayListRequest,
    sortBy: SessionReplaySortBy,
    pageRows: number,
  ): Promise<Array<JSONObject>> {
    const page: Array<JSONObject> | null =
      await SessionReplayReadService.readListPageFirst(
        request,
        sortBy,
        pageRows,
      );

    if (page) {
      return page;
    }

    const statement: Statement = SessionReplayReadService.buildListStatement(
      request,
      sortBy,
      pageRows,
    );

    statement.append(READ_QUERY_SETTINGS);

    return await SessionReplayReadService.executeListRows(statement);
  }

  /*
   * THE PAGE'S SESSIONS FIRST, THEN ONLY THEIR HEADERS (#12248)
   *
   * The whole statement argMaxes every header column (routes, trace ids,
   * tags and the rest, arrays and maps among them) for every session in the
   * window, to return a page of them. A week of a busy application is over
   * a million sessions: gigabytes of aggregate state and seconds of work,
   * for every page and every 30-second refresh of an open list.
   *
   * So the page's sessions are found first, and the whole statement then
   * groups only theirs (`AND sessionId IN (...)`, which the bloom filter
   * of sessionId prunes, RUM_SESSION_ID_INDEX_NAME):
   *
   *  - The newest sessions of an unfiltered list (the list as it opens)
   *    come first in the sort key. findNewestSessions reads (startTime,
   *    sessionId) newest first and stops after a few granules of each part.
   *  - Any other list reads its own statement selecting only the session
   *    ids and the aggregates its filters and its sort name
   *    (readListSessionIds).
   *
   * Either way, the page is the one the whole statement returns. If that
   * cannot be shown, this returns null and the whole statement is read:
   *
   *  - The narrowed read groups every row of each session that the whole
   *    statement groups, so it returns each session as the whole statement
   *    does.
   *  - Found by the list's own statement, the sessions are the page's. If
   *    one leaves between the two reads (a version written in between), the
   *    page is read whole.
   *  - Found in the sort key, the sessions are the page's when each
   *    session's versions share a start time. That holds while the ingest's
   *    start memo is reachable. A version with another start moves its
   *    session to where its newest version's start says, so the page is
   *    checked.
   *
   *    Every session the key read did not reach has all its rows before the
   *    millisecond the read stopped at (boundaryStartMs). Its newest version
   *    therefore sorts below the page's last row whenever that row starts at
   *    that millisecond or later. A page that cannot be shown so is found
   *    the other way.
   */
  public static async readListPageFirst(
    request: SessionReplayListRequest,
    sortBy: SessionReplaySortBy,
    pageRows: number,
  ): Promise<Array<JSONObject> | null> {
    if (
      sortBy === "startTime" &&
      !SessionReplayReadService.hasListFilters(request)
    ) {
      const newest: NewestSessions | null =
        await SessionReplayReadService.findNewestSessions(request, pageRows);

      if (newest && newest.sessionIds.length === 0) {
        return [];
      }

      if (newest) {
        const rows: Array<JSONObject> =
          await SessionReplayReadService.readListRowsOf(
            request,
            sortBy,
            pageRows,
            newest.sessionIds,
          );

        // Every session the read could list was among them.
        if (newest.boundaryStartMs === null) {
          return rows;
        }

        const last: JSONObject | undefined = rows[pageRows - 1];

        if (
          last &&
          readNumber(last, "aggStartTime") >= newest.boundaryStartMs
        ) {
          return rows;
        }
      }
    }

    const sessionIds: Array<string> =
      await SessionReplayReadService.readListSessionIds(
        request,
        sortBy,
        pageRows,
      );

    if (sessionIds.length === 0) {
      return [];
    }

    const rows: Array<JSONObject> =
      await SessionReplayReadService.readListRowsOf(
        request,
        sortBy,
        pageRows,
        sessionIds,
      );

    const pageSessionIds: Set<string> = new Set<string>(sessionIds);

    const isSamePage: boolean =
      rows.length === sessionIds.length &&
      rows.every((row: JSONObject): boolean => {
        return pageSessionIds.has(readString(row, "sessionId"));
      });

    return isSamePage ? rows : null;
  }

  /*
   * The newest sessions of a window, found in the sort key
   * (buildNewestSessionsStatement): an unfiltered list's page, or the
   * sessions User Flows reads over everyone (#12538). A session's versions
   * can be several rows, so the first read takes a few rows per session
   * sought, and a read that ends before they are known is repeated with
   * more. Null when even the last read cannot tell, and the caller finds
   * them the other way.
   */
  public static async findNewestSessions(
    request: NewestSessionsWindow,
    sessionCount: number,
  ): Promise<NewestSessions | null> {
    let rowLimit: number = sessionCount * NEWEST_SESSION_ROWS_PER_SESSION;

    for (let read: number = 0; read < NEWEST_SESSION_READS; read++) {
      const rows: Array<JSONObject> =
        await SessionReplayReadService.executeListRows(
          SessionReplayReadService.buildNewestSessionsStatement(
            request,
            rowLimit,
          ),
        );

      const newest: NewestSessions | null =
        SessionReplayReadService.pickNewestSessions({
          rows: rows.map((row: JSONObject): NewestSessionRow => {
            return {
              startMs: readNumber(row, "newestStartTime"),
              sessionId: readString(row, "newestSessionId"),
            };
          }),
          pageRows: sessionCount,
          isEveryRow: rows.length < rowLimit,
        });

      if (newest) {
        return newest;
      }

      rowLimit = rowLimit * NEWEST_SESSION_READ_GROWTH;
    }

    return null;
  }

  /*
   * The newest sessions among header rows read newest first, by (startTime,
   * sessionId) descending, where one session's versions may be several
   * rows. They are the first pageRows sessions met, plus any other session
   * first met in the same millisecond as the last of them.
   *
   * That millisecond is boundaryStartMs: every session not among them has
   * all its rows before it. Null when the rows end before that is known and
   * there are more rows to read.
   */
  public static pickNewestSessions(data: {
    rows: Array<NewestSessionRow>;
    pageRows: number;
    // The read returned every row it could, not just as many as it asked for.
    isEveryRow: boolean;
  }): NewestSessions | null {
    const sessionIds: Array<string> = [];
    const seen: Set<string> = new Set<string>();
    let boundaryStartMs: number | null = null;

    for (const row of data.rows) {
      if (boundaryStartMs !== null && row.startMs < boundaryStartMs) {
        return { sessionIds: sessionIds, boundaryStartMs: boundaryStartMs };
      }

      if (!seen.has(row.sessionId)) {
        seen.add(row.sessionId);
        sessionIds.push(row.sessionId);
      }

      if (boundaryStartMs === null && sessionIds.length === data.pageRows) {
        boundaryStartMs = row.startMs;
      }
    }

    if (data.isEveryRow) {
      // Every session the read could list is among them.
      return { sessionIds: sessionIds, boundaryStartMs: null };
    }

    return null;
  }

  /*
   * The newest header rows of an unfiltered list, newest first. The WHERE is
   * the list's own: its window, retention and keyset cursor. User Flows'
   * read over everyone has the same WHERE without a cursor (#12538). Then
   * ORDER BY startTime DESC, sessionId DESC with a LIMIT, which ClickHouse
   * reads newest first and stops early.
   *
   * Not LIMIT 1 BY sessionId and not DISTINCT: either one keeps ClickHouse
   * reading most of the window (2M of 2.8M rows on a week of 1.4M sessions,
   * against 97k), so a session's repeated versions are dropped by
   * pickNewestSessions instead.
   *
   * Past the cursor, a row can only put its session on this page if it
   * comes after the cursor in the list's order: an earlier start, or the
   * cursor's start and a lower id. The HAVING judges the newest version the
   * same way.
   */
  public static buildNewestSessionsStatement(
    request: NewestSessionsWindow,
    rowLimit: number,
  ): Statement {
    const statement: Statement = SQL`
      SELECT
        toFloat64(toUnixTimestamp64Milli(startTime)) AS newestStartTime,
        sessionId AS newestSessionId
      FROM ${AnalyticsTableName.RumSession}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }}
        AND rumApplicationId = ${{
          type: TableColumnType.ObjectID,
          value: request.rumApplicationId,
        }}
        AND startTime >= ${{
          type: TableColumnType.DateTime64,
          value: request.startTime,
        }}
        AND startTime <= ${{
          type: TableColumnType.DateTime64,
          value: request.endTime,
        }}
    `;

    statement.append(RETENTION_FILTER);

    if (request.cursor) {
      const cursorStart: Date = new Date(request.cursor.sortValue);

      statement.append(
        SQL` AND startTime <= ${{
          type: TableColumnType.DateTime64,
          value: cursorStart,
        }} AND (startTime < ${{
          type: TableColumnType.DateTime64,
          value: cursorStart,
        }} OR sessionId < ${{
          type: TableColumnType.Text,
          value: request.cursor.sessionId,
        }})`,
      );
    }

    statement.append(" ORDER BY startTime DESC, sessionId DESC");
    statement.append(
      SQL` LIMIT ${{
        type: TableColumnType.Number,
        value: rowLimit,
      }}`,
    );
    statement.append(READ_QUERY_SETTINGS);

    return statement;
  }

  /*
   * The page's sessions of any list: its own statement, selecting the
   * session ids and only the aggregates its HAVING and ORDER BY name. For
   * most lists that is one or two of the forty. On a week of 1.4M sessions,
   * sorted by errors or narrowed to finalized sessions, it read 350 MB
   * instead of 1.7 GB, in 0.2 s instead of 9-10 s, and held 0.6-0.9 GB
   * instead of 2.1-2.4 GB.
   *
   * It is written out rather than read as a subquery of the whole
   * statement. ClickHouse would trim such a subquery the same way, but on
   * the older analyzer (enable_analyzer = 0), through Distributed tables, a
   * HAVING over an alias that the outer SELECT left out crashed the server
   * (26.7: a segmentation fault in FilterTransform).
   */
  public static async readListSessionIds(
    request: SessionReplayListRequest,
    sortBy: SessionReplaySortBy,
    pageRows: number,
  ): Promise<Array<string>> {
    const statement: Statement = SessionReplayReadService.buildListStatement(
      request,
      sortBy,
      pageRows,
      { isIdsOnly: true },
    );

    statement.append(READ_QUERY_SETTINGS);

    const rows: Array<JSONObject> =
      await SessionReplayReadService.executeListRows(statement);

    return rows.map((row: JSONObject): string => {
      return readString(row, "pageSessionId");
    });
  }

  // The whole statement, narrowed to the sessions given.
  private static async readListRowsOf(
    request: SessionReplayListRequest,
    sortBy: SessionReplaySortBy,
    pageRows: number,
    sessionIds: Array<string>,
  ): Promise<Array<JSONObject>> {
    const statement: Statement = SessionReplayReadService.buildListStatement(
      request,
      sortBy,
      pageRows,
      { sessionIds: sessionIds },
    );

    statement.append(READ_QUERY_SETTINGS);

    return await SessionReplayReadService.executeListRows(statement);
  }

  private static async executeListRows(
    statement: Statement,
  ): Promise<Array<JSONObject>> {
    const dbResult: Results = await RumSessionService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    return response.data || [];
  }

  // Whether the list is narrowed by anything but its window and cursor.
  private static hasListFilters(request: SessionReplayListRequest): boolean {
    const having: Statement = new Statement();

    SessionReplayReadService.appendListHavingFilters(
      having,
      request.filters,
      request.includeIdentifiedUserLabel,
    );

    return (
      having.query.length > 0 ||
      SessionReplayReadService.getListSemiJoinMatches(request.filters).length >
        0
    );
  }

  /*
   * The list's statement: one row per session that started in the window,
   * every header column argMax'd over its versions, the filters judged in
   * HAVING, sorted, and pageRows of them (the page and one more). It has no
   * SETTINGS; the caller appends them.
   *
   * With sessionIds, only those sessions' rows are grouped. That is what a
   * page whose sessions were found first reads (readListPageFirst).
   *
   * With isIdsOnly, it selects the session ids and only the aggregates its
   * HAVING and ORDER BY name: the same sessions, without the routes, trace
   * ids, tags and the rest (readListSessionIds).
   */
  public static buildListStatement(
    request: SessionReplayListRequest,
    sortBy: SessionReplaySortBy,
    pageRows: number,
    options: {
      sessionIds?: Array<string> | undefined;
      isIdsOnly?: boolean | undefined;
    } = {},
  ): Statement {
    const sessionIds: Array<string> | undefined = options.sessionIds;

    /*
     * GROUP BY to LIMIT first: an ids-only statement selects only what
     * these name.
     *
     * An ids-only statement groups by sessionId alone. The WHERE pins
     * projectId and rumApplicationId, so the groups are the same, and a
     * single string key holds a week of 1.4M sessions in 0.9 GB instead of
     * 1.5 GB.
     */
    const grouped: Statement = new Statement();

    grouped.append(
      options.isIdsOnly
        ? " GROUP BY sessionId\n      HAVING 1 = 1"
        : " GROUP BY projectId, rumApplicationId, sessionId\n      HAVING 1 = 1",
    );

    SessionReplayReadService.appendListHavingFilters(
      grouped,
      request.filters,
      request.includeIdentifiedUserLabel,
    );

    const sortExpression: string =
      SessionReplayReadService.getSortExpression(sortBy);

    if (request.cursor) {
      grouped.append(` AND (${sortExpression} < `);
      grouped.append(
        SQL`${{
          type: TableColumnType.Decimal,
          value: request.cursor.sortValue,
        }}`,
      );
      grouped.append(` OR (${sortExpression} = `);
      grouped.append(
        SQL`${{
          type: TableColumnType.Decimal,
          value: request.cursor.sortValue,
        }} AND sessionId < ${{
          type: TableColumnType.Text,
          value: request.cursor.sessionId,
        }}))`,
      );
    }

    grouped.append(` ORDER BY ${sortExpression} DESC, sessionId DESC`);
    grouped.append(
      SQL` LIMIT ${{
        type: TableColumnType.Number,
        value: pageRows,
      }}`,
    );

    const aggregates: Array<AggregatedColumn> = [
      ...HEADER_AGGREGATES,
      ...(request.includeIdentifiedUserLabel ? IDENTITY_AGGREGATES : []),
    ];

    const statement: Statement = options.isIdsOnly
      ? SQL`
      SELECT
        sessionId AS pageSessionId`
      : SQL`
      SELECT
        sessionId,
        toString(rumApplicationId) AS applicationId`;

    /*
     * The aggregates the page's HAVING and ORDER BY name, as whole words.
     * Every alias is a word of letters, digits and underscores, so it is
     * named exactly when the grouped text, split at everything else, has
     * it as a word. Split with a pattern written here rather than a RegExp
     * built from each alias, which PatternsAProjectWritesGuard reads as a
     * pattern from text the code did not write.
     */
    const groupedWords: ReadonlySet<string> = new Set<string>(
      grouped.query.split(/[^A-Za-z0-9_]+/),
    );
    const selected: Array<AggregatedColumn> = options.isIdsOnly
      ? aggregates.filter((column: AggregatedColumn): boolean => {
          return groupedWords.has(column.alias);
        })
      : aggregates;

    if (selected.length > 0) {
      statement.append(`,\n        ${toSelectList(selected)}`);
    }

    statement.append(SQL`
      FROM ${AnalyticsTableName.RumSession}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }}
        AND rumApplicationId = ${{
          type: TableColumnType.ObjectID,
          value: request.rumApplicationId,
        }}
        AND startTime >= ${{
          type: TableColumnType.DateTime64,
          value: request.startTime,
        }}
        AND startTime <= ${{
          type: TableColumnType.DateTime64,
          value: request.endTime,
        }}
    `);

    statement.append(RETENTION_FILTER);

    /*
     * Keyset cursor. The sort key is (projectId, rumApplicationId,
     * startTime, sessionId) and the newest-first list is ordered by the
     * same tuple descending, so the previous page's last startTime is a
     * valid WHERE-level upper bound: it prunes granules instead of paging
     * with OFFSET, which on a wide time window would re-read and
     * re-aggregate everything already returned. The exact ties are
     * removed by the HAVING tiebreak below - the WHERE bound is
     * deliberately inclusive so a row sharing the boundary timestamp is
     * not skipped.
     *
     * The bound is exact while no version of a session starts before its
     * newest. Without its Redis memo the ingest can give a session's
     * versions different starts; a newest version that starts later than
     * an older one is hidden once the cursor passes it, and the older one
     * lists the session again. The finalizer writes at the earliest start
     * any version has, so a finalized session is listed once; a session
     * still recording, or finalized before that (#12524), can be listed
     * twice.
     *
     * Only for the startTime sort: for any other key the cursor value is
     * an aggregate, and a WHERE on startTime would drop sessions that
     * belong on later pages.
     */
    const startTimeAtMost: Date | undefined =
      request.cursor && sortBy === "startTime"
        ? new Date(request.cursor.sortValue)
        : undefined;

    if (startTimeAtMost) {
      statement.append(
        SQL` AND startTime <= ${{
          type: TableColumnType.DateTime64,
          value: startTimeAtMost,
        }}`,
      );
    }

    if (sessionIds) {
      /*
       * The page's sessions, found first (readListPageFirst): every row of
       * each that the read groups, and no other session's. Their HAVING
       * passed, so the semi-join below would keep them all.
       */
      statement.append(
        SQL` AND sessionId IN (${{
          type: TableColumnType.Text,
          value: new Includes(sessionIds),
        }})`,
      );
    } else {
      /*
       * The sessions a selective filter can match at all, read over the
       * same rows - cursor bound included - so the HAVING below still
       * decides.
       */
      appendSessionHeaderSemiJoin(
        statement,
        {
          projectId: request.projectId,
          rumApplicationId: request.rumApplicationId,
          startTime: request.startTime,
          endTime: request.endTime,
          startTimeAtMost: startTimeAtMost,
        },
        SessionReplayReadService.getListSemiJoinMatches(request.filters),
      );
    }

    statement.append(grouped);

    return statement;
  }

  /*
   * The session list rolled up by person: one row per identified user,
   * one per anonymous visitor (a browser the recorder linked with a
   * visitor id), and at most one anonymous bucket (rollupKey '') for
   * sessions an older recorder left with neither key. The bucket is a row
   * like any other - the Dashboard shows it as "unlinked sessions" - so
   * nothing here filters it out.
   *
   * Two levels, and it has to be two. The inner SELECT is the list's own
   * shape - GROUP BY the replace key, argMax(col, version) per session -
   * because until a merge runs a session is physically several
   * ReplacingMergeTree rows (a provisional header, a finalized one, a
   * retry), and a rollup over the raw rows would count one session twice
   * and add its provisional zero to its finalized error count. Only once
   * each session is one row can the outer SELECT group those rows by
   * person and count, sum, and take the newest session's facts.
   *
   * It is its own read rather than a client-side fold of listSessions for
   * the same reason. A keyset page of sessions holds an arbitrary prefix
   * of a person's sessions: their newest three on this page, their older
   * twenty on the next. Grouping such a page gives a row that says "3
   * sessions, no errors" for a person who had 23 and an error in the
   * fourth, and the boundary moves with every page size - a wrong answer
   * that looks like a right one. The rollup has to see every session in
   * the window, so the window is the unit of work here.
   *
   * WHERE is the sort-key prefix plus retention, exactly as the list: the
   * identity keys are argMax'd like every other header column and are
   * only ever named in a SELECT list, never in a WHERE.
   *
   * The keyset cursor lives in the HAVING ONLY. The list can additionally
   * bound startTime in its WHERE because its sort key is a per-session
   * fact; here the sort key is max(startTime) over a person's sessions,
   * and a WHERE bound would cut a person who was on the previous page
   * down to their older sessions - a smaller "last seen" that slips under
   * the cursor and returns them as a phantom row with partial counts.
   * Every page therefore re-aggregates the window, which is what the page
   * cap and the handler's default window bound.
   */
  @CaptureSpan()
  public static async listUsers(
    request: SessionReplayUsersRequest,
  ): Promise<SessionReplayUsersResult> {
    const limit: number = Math.max(
      1,
      Math.min(request.limit, MAX_SESSION_REPLAY_USERS_LIMIT),
    );

    const statement: Statement = SQL`
      SELECT
    `;

    statement.append(
      `    ${USER_ROLLUP_KEY_ALIAS},\n        ${toSelectList(USER_ROLLUP_AGGREGATES)}`,
    );

    if (request.includeIdentifiedUserLabel) {
      statement.append(
        `,\n        ${toSelectList(USER_ROLLUP_IDENTITY_AGGREGATES)}`,
      );
    }

    statement.append(`
      FROM (
        SELECT
          sessionId,
          ${toSelectList(USER_ROLLUP_SESSION_AGGREGATES)},
          ${USER_ROLLUP_KEY_EXPRESSION} AS ${USER_ROLLUP_KEY_ALIAS}`);

    if (request.includeIdentifiedUserLabel) {
      statement.append(`,\n          ${toSelectList(IDENTITY_AGGREGATES)}`);
    }

    statement.append(SQL`
        FROM ${AnalyticsTableName.RumSession}
        WHERE projectId = ${{
          type: TableColumnType.ObjectID,
          value: request.projectId,
        }}
          AND rumApplicationId = ${{
            type: TableColumnType.ObjectID,
            value: request.rumApplicationId,
          }}
          AND startTime >= ${{
            type: TableColumnType.DateTime64,
            value: request.startTime,
          }}
          AND startTime <= ${{
            type: TableColumnType.DateTime64,
            value: request.endTime,
          }}
    `);

    statement.append(RETENTION_FILTER);

    statement.append(`
        GROUP BY projectId, rumApplicationId, sessionId
      )
      GROUP BY ${USER_ROLLUP_KEY_ALIAS}
      HAVING 1 = 1`);

    if (request.cursor) {
      statement.append(" AND (rollupLastSeenUnixMs < ");
      statement.append(
        SQL`${{
          type: TableColumnType.Decimal,
          value: request.cursor.lastSeenUnixMs,
        }}`,
      );
      statement.append(" OR (rollupLastSeenUnixMs = ");
      statement.append(
        SQL`${{
          type: TableColumnType.Decimal,
          value: request.cursor.lastSeenUnixMs,
        }}`,
      );
      /*
       * The alias goes in as trusted SQL, never through the SQL template:
       * a plain string inside it is bound as an Identifier parameter, not
       * spelled into the statement.
       */
      statement.append(` AND ${USER_ROLLUP_KEY_ALIAS} < `);
      statement.append(
        SQL`${{
          type: TableColumnType.Text,
          value: request.cursor.groupKey,
        }}))`,
      );
    }

    statement.append(
      ` ORDER BY rollupLastSeenUnixMs DESC, ${USER_ROLLUP_KEY_ALIAS} DESC`,
    );
    statement.append(
      SQL` LIMIT ${{
        type: TableColumnType.Number,
        value: limit + 1,
      }}`,
    );

    statement.append(READ_QUERY_SETTINGS);

    const dbResult: Results = await RumSessionService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const rows: Array<JSONObject> = response.data || [];

    /* One row over the page size, for the same reason as the list. */
    const hasMore: boolean = rows.length > limit;
    const pageRows: Array<JSONObject> = hasMore ? rows.slice(0, limit) : rows;

    const users: Array<SessionReplayUserRollup> = pageRows.map(
      (row: JSONObject): SessionReplayUserRollup => {
        const groupKey: string = readString(row, USER_ROLLUP_KEY_ALIAS);
        const kind: SessionReplayUserKind = readUserRollupKind(groupKey);

        const user: SessionReplayUserRollup = {
          groupKey: groupKey,
          kind: kind,
          /*
           * The digest is '' for every session of a visitor or anonymous
           * group by construction of the key; the guard keeps the wire
           * promise ("" unless identified) even for a row that is not.
           */
          identifiedUserKey:
            kind === "identified"
              ? readString(row, "rollupIdentifiedUserKey")
              : "",
          visitorId: readString(row, "rollupVisitorId"),
          sessionCount: readNumber(row, "rollupSessionCount"),
          liveSessionCount: readNumber(row, "rollupLiveSessionCount"),
          firstSeenUnixMs: readNumber(row, "rollupFirstSeenUnixMs"),
          lastSeenUnixMs: readNumber(row, "rollupLastSeenUnixMs"),
          totalDurationMs: readNumber(row, "rollupTotalDurationMs"),
          errorCount: readNumber(row, "rollupErrorCount"),
          frustrationCount: readNumber(row, "rollupFrustrationCount"),
          errorSessionCount: readNumber(row, "rollupErrorSessionCount"),
          pageCount: readNumber(row, "rollupPageCount"),
          lastSessionId: readString(row, "rollupLastSessionId"),
          lastEntryUrl: readString(row, "rollupLastEntryUrl"),
          browserName: readString(row, "rollupBrowserName"),
          browserVersion: readString(row, "rollupBrowserVersion"),
          osName: readString(row, "rollupOsName"),
          deviceType: readString(row, "rollupDeviceType"),
          countryCode: readString(row, "rollupCountryCode"),
        };

        if (request.includeIdentifiedUserLabel) {
          user.identifiedUserLabel = readString(
            row,
            "rollupIdentifiedUserLabel",
          );
          user.identifiedUserTraits = readStringMap(
            row,
            "rollupIdentifiedUserTraits",
          );
        }

        return user;
      },
    );

    const lastUser: SessionReplayUserRollup | undefined =
      users[users.length - 1];

    return {
      users: users,
      nextCursor:
        hasMore && lastUser
          ? {
              lastSeenUnixMs: lastUser.lastSeenUnixMs,
              groupKey: lastUser.groupKey,
            }
          : null,
    };
  }

  /*
   * The single header row for one session, de-duplicated the same way the
   * list is.
   *
   * This is also what resolves a sessionId to its owning RUM application
   * for the handler-level authorization check, which is why it is keyed
   * on (projectId, sessionId) and the optional rumApplicationId is a
   * DISAMBIGUATOR, never a substitute for the check: a supplied id only
   * narrows which header row is read, and the handler still authorizes
   * the application that row names.
   */
  @CaptureSpan()
  public static async getSessionHeader(data: {
    projectId: ObjectID;
    sessionId: string;
    /*
     * Which application's recording to read when the same browser-minted
     * sessionId was recorded under more than one application (an
     * appIdentifier rename, two apps on one origin). Without it an
     * ambiguous id is refused.
     */
    rumApplicationId?: ObjectID | undefined;
  }): Promise<SessionReplaySessionHeader | null> {
    const selectList: string = toSelectList([
      ...HEADER_AGGREGATES,
      ...HEADER_DETAIL_AGGREGATES,
    ]);

    const statement: Statement = SQL`
      SELECT
        sessionId,
        toString(projectId) AS headerProjectId,
        toString(rumApplicationId) AS applicationId,
    `;

    statement.append(`    ${selectList}`);

    statement.append(SQL`
      FROM ${AnalyticsTableName.RumSession}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }}
        AND sessionId = ${{
          type: TableColumnType.Text,
          value: data.sessionId,
        }}
    `);

    if (data.rumApplicationId) {
      statement.append(
        SQL` AND rumApplicationId = ${{
          type: TableColumnType.ObjectID,
          value: data.rumApplicationId,
        }}`,
      );
    }

    statement.append(RETENTION_FILTER);

    /*
     * Grouped by the full replace-key identity minus startTime, so one
     * group per (application, session).
     *
     * LIMIT 2, not LIMIT 1. sessionId is minted by the browser and is
     * therefore fully caller-controlled, while the chunk table's replace
     * key is (projectId, sessionId, tabId, chunkIndex) with
     * rumApplicationId a plain column - two applications sharing a
     * sessionId share a key space. Picking the newest group would let
     * anyone who can write to application A resolve a sessionId belonging
     * to application B onto their own application and pass the label
     * check. An ambiguous sessionId is refused outright unless the caller
     * named the application it wants (which is then authorized on its own
     * merits): it is either an attack or a collision, and neither has a
     * single correct recording to return.
     */
    statement.append(
      " GROUP BY projectId, rumApplicationId, sessionId ORDER BY aggStartTime DESC LIMIT 2",
    );

    statement.append(READ_QUERY_SETTINGS);

    const dbResult: Results = await RumSessionService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const rows: Array<JSONObject> = response.data || [];

    if (rows.length > 1) {
      throw new BadDataException(
        "This session id was recorded under more than one application in this project. Open it from the session list of the application you want to watch, which passes rumApplicationId to choose the recording.",
      );
    }

    const row: JSONObject | undefined = rows[0];

    if (!row) {
      return null;
    }

    const startTime: Date = readDate(row, "aggStartTime");
    const endTime: Date = readDate(row, "aggEndTime");

    return {
      sessionId: readString(row, "sessionId"),
      projectId: readString(row, "headerProjectId"),
      rumApplicationId: readString(row, "applicationId"),
      startTime: startTime,
      endTime: endTime,
      durationMs: readNumber(row, "aggDurationMs"),
      isFinalized: readBoolean(row, "aggIsFinalized"),
      sealedReason: readString(row, "aggSealedReason"),
      chunkCount: readNumber(row, "aggChunkCount"),
      maxChunkIndex: readNumber(row, "aggMaxChunkIndex"),
      missingChunkCount: readNumber(row, "aggMissingChunkCount"),
      eventCount: readNumber(row, "aggEventCount"),
      payloadBytes: readNumber(row, "aggPayloadBytes"),
      hasError: readBoolean(row, "aggHasError"),
      errorCount: readNumber(row, "aggErrorCount"),
      rageClickCount: readNumber(row, "aggRageClickCount"),
      deadClickCount: readNumber(row, "aggDeadClickCount"),
      errorClickCount: readNumber(row, "aggErrorClickCount"),
      refreshRageCount: readNumber(row, "aggRefreshRageCount"),
      customSignalCount: readNumber(row, "aggCustomSignalCount"),
      customSignalFrustrationCount: readNumber(
        row,
        "aggCustomSignalFrustrationCount",
      ),
      customSignalNames: readStringArray(row, "aggCustomSignalNames"),
      pageCount: readNumber(row, "aggPageCount"),
      triggerReason: readString(row, "aggTriggerReason"),
      maskingMode: readString(row, "aggMaskingMode"),
      consentState: readString(row, "aggConsentState"),
      recorderKind: readString(row, "aggRecorderKind"),
      recorderVersion: readString(row, "aggRecorderVersion"),
      rrwebVersion: readString(row, "aggRrwebVersion"),
      schemaVersion: readNumber(row, "aggSchemaVersion"),
      wireVersion: readNumber(row, "aggWireVersion"),
      entryUrl: readString(row, "aggEntryUrl"),
      exitUrl: readString(row, "aggExitUrl"),
      routes: readStringArray(row, "aggRoutes"),
      browserName: readString(row, "aggBrowserName"),
      browserVersion: readString(row, "aggBrowserVersion"),
      osName: readString(row, "aggOsName"),
      deviceType: readString(row, "aggDeviceType"),
      countryCode: readString(row, "aggCountryCode"),
      viewportWidth: readNumber(row, "aggViewportWidth"),
      viewportHeight: readNumber(row, "aggViewportHeight"),
      fidelityNotices: readStringArray(row, "aggFidelityNotices"),
      fullSnapshotChunkIndexes: readNumberArray(
        row,
        "aggFullSnapshotChunkIndexes",
      ),
      traceIds: readStringArray(row, "aggTraceIds"),
      exceptionFingerprints: readStringArray(row, "aggExceptionFingerprints"),
      clockSkewMs: readNumber(row, "aggClockSkewMs"),
      startTimeUnixMs: startTime.getTime(),
      endTimeUnixMs: endTime.getTime(),
      clientReportedStartUnixMs: readNumber(row, "aggClientReportedStart"),
      tags: readStringMap(row, "aggTags"),
      expiresAtUnixMs: readNumber(row, "aggExpiresAt"),
      clickCount: readNumber(row, "aggClickCount"),
      customEventCount: readNumber(row, "aggCustomEventCount"),
      activeMs: readNumber(row, "aggActiveMs"),
      firstErrorOffsetMs: readNumber(row, "aggFirstErrorOffsetMs"),
      recorderCapabilities: readRecorderCapabilities(row),
      identifiedUserKey: readString(row, "aggIdentifiedUserKey"),
      visitorId: readString(row, "aggVisitorId"),
      /*
       * Not judged here: see SessionReplaySessionHeader.hasRecordingEnded.
       * getManifest, the read that returns this header to the Dashboard,
       * replaces it for an unfinalized session.
       */
      hasRecordingEnded: false,
    };
  }

  /*
   * The identity columns for one session, pinned to the application the
   * caller was authorized against. This is the ONLY statement outside the
   * identity-gated list projection that names identifiedUserLabel or
   * identifiedUserTraits, and the manifest handler calls it strictly
   * after canReadIdentifiedUserLabel has passed for this application. It
   * is a separate, tiny read rather than two more columns on
   * getSessionHeader because the header is resolved BEFORE the
   * application (and therefore the identity decision) is known.
   *
   * It reads the header's start, and a second either side of it (#12252).
   * Without a start, it probed the session-id bloom index of every granule
   * the application has in retention, on every manifest call, the player's
   * 30 s live polls included. The start is in the sort key, so this reads
   * a granule or two of one day.
   *
   * Bounding it cannot change the answer. The identity columns are argMax
   * over version, so they come from the newest version's row alone, and
   * the header's start is that same row's start: aggStartTime is
   * argMax(startTime, version) too. Older versions at other starts, which
   * a session whose start moved has, are left out, and they never decided
   * the answer. The second either side absorbs the start's rounding to the
   * millisecond.
   */
  @CaptureSpan()
  public static async getSessionIdentity(data: {
    projectId: ObjectID;
    rumApplicationId: ObjectID;
    sessionId: string;
    // The header's start (SessionReplaySessionHeader.startTime).
    startTime: Date;
  }): Promise<SessionReplaySessionIdentity> {
    const statement: Statement = SQL`
      SELECT
    `;

    statement.append(`    ${toSelectList(IDENTITY_AGGREGATES)}`);

    statement.append(SQL`
      FROM ${AnalyticsTableName.RumSession}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }}
        AND rumApplicationId = ${{
          type: TableColumnType.ObjectID,
          value: data.rumApplicationId,
        }}
        AND startTime >= ${{
          type: TableColumnType.DateTime64,
          value: new Date(
            data.startTime.getTime() - SESSION_IDENTITY_START_TOLERANCE_MS,
          ),
        }}
        AND startTime <= ${{
          type: TableColumnType.DateTime64,
          value: new Date(
            data.startTime.getTime() + SESSION_IDENTITY_START_TOLERANCE_MS,
          ),
        }}
        AND sessionId = ${{
          type: TableColumnType.Text,
          value: data.sessionId,
        }}
    `);

    statement.append(RETENTION_FILTER);
    statement.append(
      " GROUP BY projectId, rumApplicationId, sessionId LIMIT 1",
    );
    statement.append(READ_QUERY_SETTINGS);

    const dbResult: Results = await RumSessionService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const row: JSONObject | undefined = (response.data || [])[0];

    if (!row) {
      return { identifiedUserLabel: "", identifiedUserTraits: {} };
    }

    return {
      identifiedUserLabel: readString(row, "aggIdentifiedUserLabel"),
      identifiedUserTraits: readStringMap(row, "aggIdentifiedUserTraits"),
    };
  }

  /*
   * For a sessionId that getSessionHeader could not find: did a header
   * ever exist, and when did (or does) it expire? Runs WITHOUT the
   * retention filter, which is safe only because it returns dates and an
   * application id and never a row's content - it lets the handler say
   * "this recording expired on <date>" instead of "not found".
   *
   * null when no row exists at all (never recorded, or already dropped by
   * the ClickHouse TTL, or erased).
   */
  @CaptureSpan()
  public static async getExpiredSessionInfo(data: {
    projectId: ObjectID;
    sessionId: string;
    rumApplicationId?: ObjectID | undefined;
  }): Promise<SessionReplayExpiredSessionInfo | null> {
    const statement: Statement = SQL`
      SELECT
        toString(rumApplicationId) AS applicationId,
        toFloat64(toUnixTimestamp(max(retentionDate))) * 1000 AS expiresAtUnixMs,
        toFloat64(toUnixTimestamp64Milli(min(startTime))) AS startTimeUnixMs
      FROM ${AnalyticsTableName.RumSession}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }}
        AND sessionId = ${{
          type: TableColumnType.Text,
          value: data.sessionId,
        }}
    `;

    if (data.rumApplicationId) {
      statement.append(
        SQL` AND rumApplicationId = ${{
          type: TableColumnType.ObjectID,
          value: data.rumApplicationId,
        }}`,
      );
    }

    statement.append(
      " GROUP BY rumApplicationId ORDER BY expiresAtUnixMs DESC LIMIT 1",
    );
    statement.append(READ_QUERY_SETTINGS);

    const dbResult: Results = await RumSessionService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const row: JSONObject | undefined = (response.data || [])[0];

    if (!row) {
      return null;
    }

    return {
      rumApplicationId: readString(row, "applicationId"),
      startTime: readDate(row, "startTimeUnixMs"),
      expiresAt: readDate(row, "expiresAtUnixMs"),
    };
  }

  /*
   * Playback manifest: everything the player needs to draw a complete,
   * honest timeline without fetching one payload byte.
   *
   * The `payload` column is deliberately absent from this SELECT. That is
   * the entire performance story of the feature: a 14-chunk session is
   * one 128-row granule of a handful of narrow columns (~2 KB) instead of
   * megabytes of decompressed recording.
   */
  @CaptureSpan()
  public static async getManifest(data: {
    header: SessionReplaySessionHeader;
    projectId: ObjectID;
    /*
     * The application the caller was actually authorized against, always
     * the one resolved from the session header server-side. Every chunk
     * read is pinned to it: the chunk table's replace key does not
     * include rumApplicationId, so (projectId, sessionId) alone is not a
     * tenant-safe key once a sessionId can be reused across
     * applications.
     */
    rumApplicationId: ObjectID;
    sessionId: string;
    /*
     * Server "now" in unix ms for the hasRecordingEnded grace. Absent
     * means Date.now(); a test seam, like listSessions'.
     */
    nowUnixMs?: number | undefined;
  }): Promise<SessionReplayManifest> {
    /*
     * LIMIT 1 BY (tabId, chunkIndex) after ORDER BY ... version DESC
     * keeps exactly the highest-version row per chunk. tabId is part of
     * the group because chunkIndex is minted per tab. Ordering by
     * tabId/chunkIndex first (rather than by version alone) leaves the
     * output already sorted for the caller - LIMIT BY runs after ORDER
     * BY, so the version DESC tiebreak still selects the right row.
     *
     * clickCount and url are narrow columns: the activity lane and the
     * URL bar read them before any chunk is decoded. payloadBytes stays
     * the WIRE size the recorder posted; the stored size is only ever
     * measured by getChunks, which is the read the cap actually bounds.
     */
    const statement: Statement = SQL`
      SELECT
        tabId,
        chunkIndex,
        chunkStartOffsetMs,
        chunkEndOffsetMs,
        eventCount,
        hasFullSnapshot,
        toFloat64(payloadBytes) AS chunkPayloadBytes,
        errorCount,
        rageClickCount,
        deadClickCount,
        errorClickCount,
        refreshRageCount,
        routeCount,
        clickCount,
        customSignalCount,
        customSignalFrustrationCount,
        url
      FROM ${AnalyticsTableName.RumSessionChunk}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }}
        AND rumApplicationId = ${{
          type: TableColumnType.ObjectID,
          value: data.rumApplicationId,
        }}
        AND sessionId = ${{
          type: TableColumnType.Text,
          value: data.sessionId,
        }}
    `;

    statement.append(RETENTION_FILTER);

    statement.append(
      SQL` ORDER BY tabId ASC, chunkIndex ASC, version DESC
           LIMIT 1 BY tabId, chunkIndex
           LIMIT ${{
             type: TableColumnType.Number,
             value: MAX_MANIFEST_ROWS,
           }}`,
    );

    statement.append(READ_QUERY_SETTINGS);

    /*
     * Whether this unfinalized session's recording is already over, read
     * alongside the manifest rather than after it: the player re-fetches
     * the manifest every 30s while a session is not finalized, and this
     * is what lets it stop calling a closed session "Live" once the
     * ended grace has passed, instead of waiting for a finalizer run to
     * seal the header. The same helper, the same grace and the same
     * clock the list uses, so the list badge and the player pill can
     * never disagree about one session.
     *
     * Its own grouped read rather than a fold over the rows below: those
     * rows are capped at MAX_MANIFEST_ROWS in (tabId, chunkIndex) order, so
     * a truncated manifest would lose a tab's newest chunks - exactly the
     * rows that say whether it kept recording after its final chunk. A
     * finalized header is authoritative and runs no second read. The
     * helper never rejects (a failure answers "no facts", which is "not
     * ended"), so it cannot fail the manifest. The manifest statement is
     * issued first.
     *
     * The same one read also answers each tab's own hasRecordingEnded:
     * it is already grouped per tab, because the session rule is per tab.
     */
    const manifestResultPromise: Promise<Results> =
      RumSessionChunkService.executeQuery(statement);

    const tabEndFactsPromise: Promise<Map<string, SessionReplayTabEndFacts>> =
      data.header.isFinalized
        ? Promise.resolve(new Map<string, SessionReplayTabEndFacts>())
        : SessionReplayReadService.readTabEndFactsBySession({
            projectId: data.projectId,
            rumApplicationId: data.rumApplicationId,
            sessionIds: [data.sessionId],
          }).then(
            (
              factsBySessionId: Map<
                string,
                Map<string, SessionReplayTabEndFacts>
              >,
            ): Map<string, SessionReplayTabEndFacts> => {
              return (
                factsBySessionId.get(data.sessionId) ||
                new Map<string, SessionReplayTabEndFacts>()
              );
            },
          );

    const [dbResult, tabEndFactsByTabId]: [
      Results,
      Map<string, SessionReplayTabEndFacts>,
    ] = await Promise.all([manifestResultPromise, tabEndFactsPromise]);

    const hasRecordingEnded: boolean =
      !data.header.isFinalized &&
      hasSessionRecordingEnded(
        Array.from(tabEndFactsByTabId.values()),
        data.nowUnixMs ?? Date.now(),
      );
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const rows: Array<JSONObject> = response.data || [];

    const tabsById: Map<
      string,
      Array<SessionReplayChunkManifestEntry>
    > = new Map<string, Array<SessionReplayChunkManifestEntry>>();

    let liveDurationMs: number = 0;
    let liveEventCount: number = 0;
    let liveMaxChunkIndex: number = 0;

    for (const row of rows) {
      const tabId: string = readString(row, "tabId");

      const entry: SessionReplayChunkManifestEntry = {
        chunkIndex: readNumber(row, "chunkIndex"),
        tabId: tabId,
        chunkStartOffsetMs: readNumber(row, "chunkStartOffsetMs"),
        chunkEndOffsetMs: readNumber(row, "chunkEndOffsetMs"),
        eventCount: readNumber(row, "eventCount"),
        hasFullSnapshot: readBoolean(row, "hasFullSnapshot"),
        payloadBytes: readNumber(row, "chunkPayloadBytes"),
        errorCount: readNumber(row, "errorCount"),
        rageClickCount: readNumber(row, "rageClickCount"),
        deadClickCount: readNumber(row, "deadClickCount"),
        errorClickCount: readNumber(row, "errorClickCount"),
        refreshRageCount: readNumber(row, "refreshRageCount"),
        routeCount: readNumber(row, "routeCount"),
        clickCount: readNumber(row, "clickCount"),
        customSignalCount: readNumber(row, "customSignalCount"),
        customSignalFrustrationCount: readNumber(
          row,
          "customSignalFrustrationCount",
        ),
        url: readString(row, "url"),
      };

      liveDurationMs = Math.max(liveDurationMs, entry.chunkEndOffsetMs);
      liveEventCount += entry.eventCount;
      liveMaxChunkIndex = Math.max(liveMaxChunkIndex, entry.chunkIndex);

      const existing: Array<SessionReplayChunkManifestEntry> | undefined =
        tabsById.get(tabId);

      if (existing) {
        existing.push(entry);
      } else {
        tabsById.set(tabId, [entry]);
      }
    }

    const tabs: Array<SessionReplayManifestTab> = [];

    for (const [tabId, entries] of tabsById) {
      tabs.push({
        tabId: tabId,
        chunks: entries,
        chunkIndexes: entries.map(
          (entry: SessionReplayChunkManifestEntry): number => {
            return entry.chunkIndex;
          },
        ),
        /*
         * Seek anchors come from the chunk rows rather than from the
         * header's fullSnapshotChunkIndexes: the header is only written
         * by the finalizer, so a still-recording session would otherwise
         * have no anchors at all and could not be scrubbed.
         */
        fullSnapshotChunkIndexes: entries
          .filter((entry: SessionReplayChunkManifestEntry): boolean => {
            return entry.hasFullSnapshot;
          })
          .map((entry: SessionReplayChunkManifestEntry): number => {
            return entry.chunkIndex;
          }),
        gaps: ChunkMath.detectGaps(entries),
        maxChunkIndex: entries.reduce(
          (max: number, entry: SessionReplayChunkManifestEntry): number => {
            return Math.max(max, entry.chunkIndex);
          },
          0,
        ),
        totalPayloadBytes: entries.reduce(
          (total: number, entry: SessionReplayChunkManifestEntry): number => {
            return total + entry.payloadBytes;
          },
          0,
        ),
        firstChunkStartOffsetMs: entries.reduce(
          (min: number, entry: SessionReplayChunkManifestEntry): number => {
            return Math.min(min, entry.chunkStartOffsetMs);
          },
          Number.POSITIVE_INFINITY,
        ),
        hasRecordingEnded: SessionReplayReadService.isManifestTabRecordingEnded(
          {
            isSessionFinalized: data.header.isFinalized,
            hasSessionRecordingEnded: hasRecordingEnded,
            tabEndFacts: tabEndFactsByTabId.get(tabId),
          },
        ),
      });
    }

    for (const tab of tabs) {
      if (!Number.isFinite(tab.firstChunkStartOffsetMs)) {
        tab.firstChunkStartOffsetMs = 0;
      }
    }

    return {
      header: SessionReplayReadService.reconcileLiveHeader({
        header: data.header,
        chunkRowCount: rows.length,
        liveDurationMs: liveDurationMs,
        liveEventCount: liveEventCount,
        liveMaxChunkIndex: liveMaxChunkIndex,
        hasRecordingEnded: hasRecordingEnded,
      }),
      tabs: tabs,
      isChunkIndexTruncated: rows.length >= MAX_MANIFEST_ROWS,
    };
  }

  /*
   * A provisional header (isFinalized false) says durationMs 0, chunkCount
   * 0 and eventCount 0 while its chunk rows say otherwise; the manifest
   * has just read every chunk row, so it reports what the rows prove. A
   * finalized header is authoritative and returned untouched.
   *
   * hasRecordingEnded is set on every unfinalized header, including one
   * whose chunk rows have not landed yet: getSessionHeader never judges
   * it, so the manifest is the only place the field is ever true.
   */
  private static reconcileLiveHeader(data: {
    header: SessionReplaySessionHeader;
    chunkRowCount: number;
    liveDurationMs: number;
    liveEventCount: number;
    liveMaxChunkIndex: number;
    hasRecordingEnded: boolean;
  }): SessionReplaySessionHeader {
    if (data.header.isFinalized) {
      return data.header;
    }

    if (data.chunkRowCount === 0) {
      return {
        ...data.header,
        hasRecordingEnded: data.hasRecordingEnded,
      };
    }

    const durationMs: number = Math.max(
      data.header.durationMs,
      data.liveDurationMs,
    );
    const endTimeUnixMs: number = Math.max(
      data.header.endTimeUnixMs,
      data.header.startTimeUnixMs + durationMs,
    );

    return {
      ...data.header,
      durationMs: durationMs,
      endTime: new Date(endTimeUnixMs),
      endTimeUnixMs: endTimeUnixMs,
      chunkCount: Math.max(data.header.chunkCount, data.chunkRowCount),
      eventCount: Math.max(data.header.eventCount, data.liveEventCount),
      maxChunkIndex: Math.max(
        data.header.maxChunkIndex,
        data.liveMaxChunkIndex,
      ),
      hasRecordingEnded: data.hasRecordingEnded,
    };
  }

  /*
   * One manifest tab's hasRecordingEnded (see
   * SessionReplayManifestTab.hasRecordingEnded). A finalized session or one
   * that has ended as a whole ends every tab, including a tab the grouped
   * read has no facts for (its rows can land in the manifest read and not
   * yet in the facts read, or the other way round). Otherwise the tab is
   * judged on its own facts, and no facts is "not known to have ended".
   */
  private static isManifestTabRecordingEnded(data: {
    isSessionFinalized: boolean;
    hasSessionRecordingEnded: boolean;
    tabEndFacts: SessionReplayTabEndFacts | undefined;
  }): boolean {
    if (data.isSessionFinalized || data.hasSessionRecordingEnded) {
      return true;
    }

    if (!data.tabEndFacts) {
      return false;
    }

    return hasTabRecordingEnded(data.tabEndFacts);
  }

  /*
   * Which of these unfinalized sessions have stopped recording, judged by
   * the shared rule (Common/Utils/Rum/SessionReplayRecordingEnded.ts) over
   * the tab end facts readTabEndFactsBySession reads. The list badge's
   * helper; getManifest reads the same facts itself because it also judges
   * each tab, and applies the same rule to the same one read, so the list
   * badge and the player's Live pill can never disagree about a session.
   *
   * Best-effort, like the read: a failure answers "nothing has ended".
   */
  private static async readRecordingEndedSessionIds(data: {
    projectId: ObjectID;
    rumApplicationId: ObjectID;
    sessionIds: Array<string>;
    /* Server unix ms the grace is measured against. */
    nowUnixMs: number;
  }): Promise<Set<string>> {
    const endedSessionIds: Set<string> = new Set<string>();

    const factsBySessionId: Map<
      string,
      Map<string, SessionReplayTabEndFacts>
    > = await SessionReplayReadService.readTabEndFactsBySession({
      projectId: data.projectId,
      rumApplicationId: data.rumApplicationId,
      sessionIds: data.sessionIds,
    });

    for (const [sessionId, tabEndFactsByTabId] of factsBySessionId) {
      if (
        hasSessionRecordingEnded(
          Array.from(tabEndFactsByTabId.values()),
          data.nowUnixMs,
        )
      ) {
        endedSessionIds.add(sessionId);
      }
    }

    return endedSessionIds;
  }

  /*
   * The per-tab end facts of these sessions, keyed by sessionId and then
   * tabId, for the shared rule in
   * Common/Utils/Rum/SessionReplayRecordingEnded.ts. The one read behind
   * the list badge, the player's Live pill and each manifest tab's own
   * hasRecordingEnded.
   *
   * One statement for any number of sessions:
   *
   *   WHERE projectId = ? AND sessionId IN (...) AND rumApplicationId = ?
   *   GROUP BY sessionId, tabId
   *
   * A KEY-RANGE READ. RumSessionChunk is sorted (and primary-keyed) by
   * (projectId, sessionId, tabId, chunkIndex), so projectId plus a
   * sessionId IN list is a prefix of the primary index: ClickHouse reads
   * only the granules of the named sessions - a handful of narrow columns
   * over at most a few hundred rows each - and never the payload column.
   * The GROUP BY follows the same key order. rumApplicationId is a plain
   * column filtered over those granules, and it is not optional: the
   * table's replace key has no application in it, so two applications
   * that share a browser-minted sessionId share one key space, and
   * without the pin one application's closed tab could end another's
   * recording.
   *
   * Grouped per tab, never per session, because the rule is per tab: a
   * session shared by several tabs (or several page loads of a multi-page
   * app) is over only when every one of them is. The five aggregates are
   * maxima, so a redelivered chunk's duplicate row - or a pinned copy -
   * cannot make a live tab look ended and no LIMIT 1 BY is needed. Such a
   * row can carry a NEWER version than the original, which only restarts
   * the grace once; it never shortens it. The retention filter is kept
   * like on every other replay read.
   *
   * The grace. Every tab having ended is not enough on its own: in a
   * multi-page app, page A's final chunk lands while page B - a new tab id
   * under the same session - has not stored its first chunk yet, and for
   * that moment the only tab the rows know about has ended. So the rule
   * also wants the newest stored chunk of the session to be at least
   * SESSION_REPLAY_ENDED_FINALIZE_GRACE_MS older than nowUnixMs, the same
   * grace the finalizer waits on, measured on the same server clock (the
   * rows' version against this process's Date.now()). The list, the player
   * and the finalizer therefore call a session ended at the same moment,
   * give or take the finalizer's one-minute schedule, and none of them
   * depends on Redis for it. The grace is judged by the callers; this read
   * only returns the facts it is judged on.
   *
   * Best-effort. Never rejects: a failure logs a warning and answers an
   * empty map, which every caller reads as "nothing has ended" - what the
   * Dashboard showed before this existed; neither the list nor the
   * manifest may fail because of it. A session with no chunk rows is
   * absent from the map, and no tabs is "not known", never "ended".
   */
  private static async readTabEndFactsBySession(data: {
    projectId: ObjectID;
    rumApplicationId: ObjectID;
    sessionIds: Array<string>;
  }): Promise<Map<string, Map<string, SessionReplayTabEndFacts>>> {
    const factsBySessionId: Map<
      string,
      Map<string, SessionReplayTabEndFacts>
    > = new Map<string, Map<string, SessionReplayTabEndFacts>>();

    const sessionIds: Array<string> = Array.from(
      new Set<string>(
        data.sessionIds.filter((sessionId: string): boolean => {
          return sessionId.length > 0;
        }),
      ),
    );

    if (sessionIds.length === 0) {
      return factsBySessionId;
    }

    const statement: Statement = SQL`
      SELECT
        sessionId,
        tabId,
    `;

    statement.append(`    ${toSelectList(TAB_END_FACT_AGGREGATES)}`);

    statement.append(SQL`
      FROM ${AnalyticsTableName.RumSessionChunk}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }}
        AND sessionId IN (${{
          type: TableColumnType.Text,
          value: new Includes(sessionIds),
        }})
        AND rumApplicationId = ${{
          type: TableColumnType.ObjectID,
          value: data.rumApplicationId,
        }}
    `);

    statement.append(RETENTION_FILTER);
    statement.append(" GROUP BY sessionId, tabId");
    statement.append(READ_QUERY_SETTINGS);

    let rows: Array<JSONObject>;

    try {
      const dbResult: Results =
        await RumSessionChunkService.executeQuery(statement);
      const response: DbJSONResponse = await dbResult.json<{
        data?: Array<JSONObject>;
      }>();

      rows = response.data || [];
    } catch (err: unknown) {
      logger.warn(
        "SessionReplayReadService: could not read chunk rows to tell whether unfinalized sessions have ended; reporting them as still recording",
      );
      logger.warn(err);

      return factsBySessionId;
    }

    const requested: Set<string> = new Set<string>(sessionIds);

    for (const row of rows) {
      const sessionId: string = readString(row, "sessionId");

      /* Defensive: a row for a session nobody asked about decides nothing. */
      if (!requested.has(sessionId)) {
        continue;
      }

      const tabId: string = readString(row, "tabId");
      const facts: SessionReplayTabEndFacts = readTabEndFacts(row);

      let tabEndFactsByTabId:
        | Map<string, SessionReplayTabEndFacts>
        | undefined = factsBySessionId.get(sessionId);

      if (!tabEndFactsByTabId) {
        tabEndFactsByTabId = new Map<string, SessionReplayTabEndFacts>();
        factsBySessionId.set(sessionId, tabEndFactsByTabId);
      }

      const existing: SessionReplayTabEndFacts | undefined =
        tabEndFactsByTabId.get(tabId);

      tabEndFactsByTabId.set(
        tabId,
        existing ? foldTabEndFacts(existing, facts) : facts,
      );
    }

    return factsBySessionId;
  }

  /*
   * The payload read. The only query in the system that names the
   * `payload` column.
   *
   * The byte cap is measured on `length(payload)` - the DECOMPRESSED
   * stored JSON that is actually returned - in the SAME statement that
   * ships the bytes, so the column is decompressed once per page rather
   * than once for a pre-check and again for the read. `payloadBytes` is
   * the post-gzip WIRE size the recorder uploaded; rrweb JSON gzips
   * 10-20x, so a cap on it bounds a number an order of magnitude smaller
   * than the response and therefore bounds nothing useful.
   *
   * Prefix semantics rather than refusal. A page that does not fit is
   * answered with the longest prefix of whole chunks that does, and ALWAYS
   * with at least the first chunk: the ingest cap
   * (SESSION_REPLAY_MAX_DECOMPRESSED_FRAME_BYTES) already bounds a single
   * frame, so a lone chunk can never exceed what the ingest let in, and a
   * single oversized snapshot that could never be served would dead-end
   * playback at that chunk forever. The player plans pages against the
   * wire size it has, requests, and reads back whichever chunks arrived.
   *
   * Both caps are enforced here rather than only at the route so no
   * future caller can reach the payload column without them.
   */
  @CaptureSpan()
  public static async getChunks(data: {
    projectId: ObjectID;
    rumApplicationId: ObjectID;
    sessionId: string;
    tabId: string;
    chunkIndexes: Array<number>;
  }): Promise<SessionReplayChunkReadResult> {
    if (data.chunkIndexes.length === 0) {
      return { chunks: [], omittedChunkIndexes: [] };
    }

    if (data.chunkIndexes.length > MAX_SESSION_REPLAY_CHUNKS_PER_READ) {
      throw new BadDataException(
        `A maximum of ${MAX_SESSION_REPLAY_CHUNKS_PER_READ} chunks may be requested at a time.`,
      );
    }

    /*
     * Innermost: the de-duplicated rows. A retried delivery is two
     * physically present rows on a ReplacingMergeTree until a merge runs.
     * Feeding both to the player would replay the same mutations twice,
     * which rrweb resolves against node ids and would either throw or
     * render a DOM that never existed.
     *
     * Middle: a running total of stored bytes in chunk order. Outermost:
     * a row is SERVED when the total up to and including it is under the
     * cap, or when it is the first row; a row that is not served keeps
     * its index (so the caller can name what was omitted) but ships an
     * empty payload, so the bytes crossing the wire are bounded inside
     * ClickHouse and never in the application.
     *
     * The outer projection is aliased servedPayload rather than payload:
     * an alias that names the column its own expression reads is a
     * cyclic alias to ClickHouse.
     */
    const statement: Statement = SQL`
      SELECT
        chunkIndex,
        if(isServed, payload, '') AS servedPayload,
        isServed
      FROM (
        SELECT
          chunkIndex,
          payload,
          (sum(length(payload)) OVER (ORDER BY chunkIndex ASC ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) <= ${{
            type: TableColumnType.Decimal,
            value: MAX_SESSION_REPLAY_READ_BYTES,
          }}
            OR row_number() OVER (ORDER BY chunkIndex ASC) = 1) AS isServed
        FROM (
          SELECT
            chunkIndex,
            payload
          FROM ${AnalyticsTableName.RumSessionChunk}
          WHERE projectId = ${{
            type: TableColumnType.ObjectID,
            value: data.projectId,
          }}
            AND rumApplicationId = ${{
              type: TableColumnType.ObjectID,
              value: data.rumApplicationId,
            }}
            AND sessionId = ${{
              type: TableColumnType.Text,
              value: data.sessionId,
            }}
            AND tabId = ${{
              type: TableColumnType.Text,
              value: data.tabId,
            }}
            AND chunkIndex IN (${{
              type: TableColumnType.Number,
              value: new Includes(data.chunkIndexes),
            }})
    `;

    statement.append(RETENTION_FILTER);

    statement.append(
      " ORDER BY chunkIndex ASC, version DESC LIMIT 1 BY chunkIndex\n        )\n      )\n      ORDER BY chunkIndex ASC",
    );

    statement.append(READ_QUERY_SETTINGS);

    const dbResult: Results =
      await RumSessionChunkService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    /*
     * The cap is re-applied to the bytes actually being handed back, not
     * only to what ClickHouse computed: any future change to how stored
     * size is derived would otherwise silently unbound the response. The
     * prefix is also re-established here - a served row behind an
     * unserved one would be a hole the player cannot play across, so the
     * served set stops at the first omission.
     */
    let totalReturnedBytes: number = 0;
    const chunks: Array<SessionReplayChunkPayload> = [];
    const omittedChunkIndexes: Array<number> = [];

    const chunkRows: Array<JSONObject> = response.data || [];

    for (const row of chunkRows) {
      const chunkIndex: number = readNumber(row, "chunkIndex");
      const payload: string = readString(row, "servedPayload");
      const isServed: boolean =
        row["isServed"] === undefined ? true : readBoolean(row, "isServed");

      const payloadBytes: number = Buffer.byteLength(payload, "utf8");

      const fits: boolean =
        chunks.length === 0 ||
        totalReturnedBytes + payloadBytes <= MAX_SESSION_REPLAY_READ_BYTES;

      if (!isServed || !fits || omittedChunkIndexes.length > 0) {
        omittedChunkIndexes.push(chunkIndex);
        continue;
      }

      totalReturnedBytes += payloadBytes;

      chunks.push({
        chunkIndex: chunkIndex,
        payload: payload,
      });
    }

    return { chunks: chunks, omittedChunkIndexes: omittedChunkIndexes };
  }

  /*
   * Sessions that observed a given exception fingerprint.
   *
   * Two sources, one header query. The header's exceptionFingerprints
   * array is written by the finalizer, so for the first 10+ minutes after
   * the error - the whole incident, from the reporter's point of view -
   * the session's header knows nothing about it. The exception instance
   * table, however, carries the session id of the page that threw, from
   * the moment the exception is ingested. Those ids are looked up first
   * (cheap: bloom-indexed fingerprint, bounded window) and OR-ed into the
   * header predicate, so a live session is found as soon as its error is.
   *
   * hasAny() appears twice on purpose. In the WHERE it is a bloom-pruned
   * pre-filter over physical rows; a group survives it if ANY of its rows
   * carries the fingerprint, which necessarily includes the case where
   * the winning (highest version) row does - so the pre-filter cannot
   * drop a true match. The HAVING then re-checks the argMax'd array so a
   * fingerprint present only on a superseded row does not produce a false
   * positive.
   *
   * Typed RUM and fully unscoped legacy lookups are windowed in WHERE for
   * partition pruning. Scoped non-RUM and ID-only type-unknown lookups apply
   * the window in QUALIFY: their instance-proven session ids must first be
   * checked across every retained application in the project so a duplicate
   * id cannot be hidden outside the caller's time or authorization scope.
   */
  @CaptureSpan()
  public static async getSessionsForException(data: {
    projectId: ObjectID;
    exceptionFingerprint: string;
    /*
     * The fingerprints of the exceptions merged into it
     * (TelemetryExceptionService.getGroupFingerprintsOfFingerprint): their
     * occurrences count on it, so a session that threw one of them threw
     * it. None, and the lookup is the exception's own fingerprint alone,
     * exactly as before any merge.
     */
    mergedExceptionFingerprints?: Array<string> | undefined;
    /*
     * Exception fingerprints are unique per primary entity, not per project.
     * Keep this optional for older callers, but exception pages should always
     * provide it so neither the live side index nor finalized headers can mix
     * identically fingerprinted groups from different services.
     */
    primaryEntityId?: ObjectID | undefined;
    /*
     * Identifies the owning entity table. ID-only is accepted as a rolling
     * compatibility mode and uses the conservative scoped-unknown branch.
     */
    primaryEntityType?: ServiceType | undefined;
    /*
     * null means "no label restriction". An EMPTY array means the caller
     * can reach no applications at all and must get no rows - the two are
     * not the same and collapsing them would leak every session in the
     * project.
     */
    accessibleRumApplicationIds: Array<ObjectID> | null;
    /*
     * Applications whose sessions are never returned, whatever
     * accessibleRumApplicationIds says (a block with labels).
     */
    excludedRumApplicationIds?: Array<ObjectID> | undefined;
    startTime?: Date | undefined;
    endTime?: Date | undefined;
    /* Pin to the one session the caller already knows threw. */
    sessionId?: string | undefined;
    limit: number;
  }): Promise<Array<SessionReplayExceptionSession>> {
    const hasPrimaryEntityId: boolean = data.primaryEntityId !== undefined;
    const hasPrimaryEntityType: boolean = data.primaryEntityType !== undefined;

    if (!hasPrimaryEntityId && hasPrimaryEntityType) {
      throw new BadDataException("primaryEntityId is required with its type");
    }

    if (
      data.primaryEntityType !== undefined &&
      !Object.values(ServiceType).includes(data.primaryEntityType)
    ) {
      throw new BadDataException("primaryEntityType is not valid");
    }

    if (
      data.accessibleRumApplicationIds &&
      data.accessibleRumApplicationIds.length === 0
    ) {
      return [];
    }

    const limit: number = Math.max(
      1,
      Math.min(data.limit, MAX_SESSION_REPLAY_FOR_EXCEPTION_LIMIT),
    );

    const endTime: Date = data.endTime || OneUptimeDate.getCurrentDate();
    const startTime: Date =
      data.startTime ||
      OneUptimeDate.addRemoveDurationInDays(
        endTime,
        -DEFAULT_SESSION_REPLAY_FOR_EXCEPTION_WINDOW_DAYS,
      );

    // Its own fingerprint, then those of the exceptions merged into it.
    const exceptionFingerprints: Array<string> = toExceptionGroupFingerprints(
      data.exceptionFingerprint,
      data.mergedExceptionFingerprints || [],
    );

    const instanceSessionIds: Array<string> =
      await SessionReplayReadService.getSessionIdsForExceptionInstances({
        projectId: data.projectId,
        exceptionFingerprints,
        primaryEntityId: data.primaryEntityId,
        primaryEntityType: data.primaryEntityType,
        startTime: startTime,
        endTime: endTime,
        sessionId: data.sessionId,
      });

    const isScopedRumException: boolean =
      data.primaryEntityType === ServiceType.RealUserMonitor;
    const isScopedNonRumOrUnknownException: boolean =
      hasPrimaryEntityId && !isScopedRumException;

    /*
     * A finalized replay header has only a flat fingerprint list. For a
     * non-RUM or legacy type-unknown entity that list cannot prove ownership,
     * so only the scoped instance side index may admit a session. Failure or
     * an empty lookup must therefore fail closed.
     */
    if (isScopedNonRumOrUnknownException && instanceSessionIds.length === 0) {
      return [];
    }

    const selectList: string = toSelectList([
      { alias: "aggStartTime", expression: argMaxDateTime("startTime") },
      { alias: "aggEndTime", expression: argMaxDateTime("endTime") },
      { alias: "aggDurationMs", expression: LIVE_DURATION_EXPRESSION },
      { alias: "aggHasError", expression: argMaxColumn("hasError") },
      { alias: "aggErrorCount", expression: argMaxNumeric("errorCount") },
      /*
       * The frustration counters and masking mode feed the "Watch what the
       * user saw" card: the signals line ("2 rage clicks before the error")
       * and the up-front masking disclosure both come from here. Omitting
       * them renders the card with empty signals and "unknown" masking.
       */
      {
        alias: "aggRageClickCount",
        expression: argMaxNumeric("rageClickCount"),
      },
      {
        alias: "aggDeadClickCount",
        expression: argMaxNumeric("deadClickCount"),
      },
      {
        alias: "aggErrorClickCount",
        expression: argMaxNumeric("errorClickCount"),
      },
      {
        alias: "aggRefreshRageCount",
        expression: argMaxNumeric("refreshRageCount"),
      },
      { alias: "aggMaskingMode", expression: argMaxColumn("maskingMode") },
      { alias: "aggTriggerReason", expression: argMaxColumn("triggerReason") },
      { alias: "aggEntryUrl", expression: argMaxColumn("entryUrl") },
      { alias: "aggBrowserName", expression: argMaxColumn("browserName") },
      { alias: "aggOsName", expression: argMaxColumn("osName") },
      { alias: "aggDeviceType", expression: argMaxColumn("deviceType") },
      { alias: "aggIsFinalized", expression: argMaxColumn("isFinalized") },
      {
        alias: "aggExceptionFingerprints",
        expression: argMaxColumn("exceptionFingerprints"),
      },
    ]);

    const statement: Statement = SQL`
      SELECT
        sessionId,
        toString(rumApplicationId) AS applicationId,
    `;

    statement.append(`    ${selectList}`);

    if (isScopedNonRumOrUnknownException) {
      /* One grouped row per application makes this a cross-app collision count. */
      statement.append(
        ", count() OVER (PARTITION BY sessionId) AS matchedApplicationCount",
      );
    }

    statement.append(SQL`
      FROM ${AnalyticsTableName.RumSession}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }}
    `);

    /*
     * For non-RUM and legacy type-unknown exceptions, authorization belongs
     * in QUALIFY after the window has counted inaccessible applications too.
     * Applying it here would make an ambiguous id appear unique.
     */
    if (!isScopedNonRumOrUnknownException && data.accessibleRumApplicationIds) {
      statement.append(
        SQL` AND rumApplicationId IN (${{
          type: TableColumnType.ObjectID,
          value: new Includes(data.accessibleRumApplicationIds),
        }})`,
      );
    }

    const excludedRumApplicationIds: Array<ObjectID> =
      data.excludedRumApplicationIds || [];

    if (
      !isScopedNonRumOrUnknownException &&
      excludedRumApplicationIds.length > 0
    ) {
      statement.append(
        SQL` AND rumApplicationId NOT IN (${{
          type: TableColumnType.ObjectID,
          value: new IncludesNone(excludedRumApplicationIds),
        }})`,
      );
    }

    if (!isScopedNonRumOrUnknownException) {
      statement.append(
        SQL` AND startTime >= ${{
          type: TableColumnType.DateTime64,
          value: startTime,
        }} AND startTime <= ${{
          type: TableColumnType.DateTime64,
          value: endTime,
        }}`,
      );
    }

    statement.append(RETENTION_FILTER);

    if (data.sessionId) {
      statement.append(
        SQL` AND sessionId = ${{
          type: TableColumnType.Text,
          value: data.sessionId,
        }}`,
      );
    }

    if (isScopedRumException && data.primaryEntityId) {
      /* Both finalized fingerprints and instance-proven ids stay in this RUM app. */
      statement.append(
        SQL` AND rumApplicationId = ${{
          type: TableColumnType.ObjectID,
          value: data.primaryEntityId,
        }}`,
      );
    }

    statement.append(" AND (");

    if (isScopedNonRumOrUnknownException) {
      statement.append(
        SQL`sessionId IN (${{
          type: TableColumnType.Text,
          value: new Includes(instanceSessionIds),
        }})`,
      );
    } else {
      statement.append(
        SessionReplayReadService.hasAnyExceptionFingerprint(
          "exceptionFingerprints",
          exceptionFingerprints,
        ),
      );
    }

    if (!isScopedNonRumOrUnknownException && instanceSessionIds.length > 0) {
      statement.append(
        SQL` OR sessionId IN (${{
          type: TableColumnType.Text,
          value: new Includes(instanceSessionIds),
        }})`,
      );
    }

    statement.append(")");

    statement.append(" GROUP BY projectId, rumApplicationId, sessionId");

    if (isScopedNonRumOrUnknownException) {
      /*
       * Windowing happens over every application before either the time
       * window or accessible-app filter is applied. QUALIFY also precedes
       * ORDER/LIMIT, so a second application can never be sorted away.
       */
      statement.append(" QUALIFY matchedApplicationCount = 1");
      statement.append(
        SQL` AND aggStartTime >= ${{
          type: TableColumnType.BigNumber,
          value: startTime.getTime(),
        }} AND aggStartTime <= ${{
          type: TableColumnType.BigNumber,
          value: endTime.getTime(),
        }}`,
      );

      if (data.accessibleRumApplicationIds) {
        statement.append(
          SQL` AND rumApplicationId IN (${{
            type: TableColumnType.ObjectID,
            value: new Includes(data.accessibleRumApplicationIds),
          }})`,
        );
      }

      if (excludedRumApplicationIds.length > 0) {
        statement.append(
          SQL` AND rumApplicationId NOT IN (${{
            type: TableColumnType.ObjectID,
            value: new IncludesNone(excludedRumApplicationIds),
          }})`,
        );
      }
    } else {
      statement.append(" HAVING (");
      statement.append(
        SessionReplayReadService.hasAnyExceptionFingerprint(
          "aggExceptionFingerprints",
          exceptionFingerprints,
        ),
      );
      if (instanceSessionIds.length > 0) {
        statement.append(
          SQL` OR sessionId IN (${{
            type: TableColumnType.Text,
            value: new Includes(instanceSessionIds),
          }})`,
        );
      }

      statement.append(")");
    }

    statement.append(
      SQL` ORDER BY aggStartTime DESC
           LIMIT ${{
             type: TableColumnType.Number,
             value: limit,
           }}`,
    );

    statement.append(READ_QUERY_SETTINGS);

    const dbResult: Results = await RumSessionService.executeQuery(statement);
    const response: DbJSONResponse = await dbResult.json<{
      data?: Array<JSONObject>;
    }>();

    const excludedIds: Set<string> = new Set<string>(
      excludedRumApplicationIds.map((applicationId: ObjectID): string => {
        return applicationId.toString().toLowerCase();
      }),
    );

    const responseRows: Array<JSONObject> = (response.data || []).filter(
      (row: JSONObject): boolean => {
        /*
         * QUALIFY is authoritative. Its count was computed over every app
         * before ORDER/LIMIT, so retaining only count=1 is also a fail-closed
         * guard if a changed driver ever returns a row that should not survive.
         * The exclusion is repeated the same way.
         */
        return (
          (!isScopedNonRumOrUnknownException ||
            readNumber(row, "matchedApplicationCount") === 1) &&
          !excludedIds.has(readString(row, "applicationId").toLowerCase())
        );
      },
    );

    return responseRows.map(
      (row: JSONObject): SessionReplayExceptionSession => {
        return {
          sessionId: readString(row, "sessionId"),
          rumApplicationId: readString(row, "applicationId"),
          startTime: readDate(row, "aggStartTime"),
          endTime: readDate(row, "aggEndTime"),
          durationMs: readNumber(row, "aggDurationMs"),
          hasError: readBoolean(row, "aggHasError"),
          errorCount: readNumber(row, "aggErrorCount"),
          rageClickCount: readNumber(row, "aggRageClickCount"),
          deadClickCount: readNumber(row, "aggDeadClickCount"),
          errorClickCount: readNumber(row, "aggErrorClickCount"),
          refreshRageCount: readNumber(row, "aggRefreshRageCount"),
          maskingMode: readString(row, "aggMaskingMode"),
          triggerReason: readString(row, "aggTriggerReason"),
          entryUrl: readString(row, "aggEntryUrl"),
          browserName: readString(row, "aggBrowserName"),
          osName: readString(row, "aggOsName"),
          deviceType: readString(row, "aggDeviceType"),
          isFinalized: readBoolean(row, "aggIsFinalized"),
        };
      },
    );
  }

  /*
   * `hasAny(<column>, ...)` over an exception's fingerprints: its own alone,
   * as the one-element array it was before any merge, or its group's.
   */
  private static hasAnyExceptionFingerprint(
    column: "exceptionFingerprints" | "aggExceptionFingerprints",
    fingerprints: Array<string>,
  ): Statement {
    const statement: Statement = new Statement([`hasAny(${column}, `], []);

    statement.append(
      fingerprints.length === 1
        ? SQL`[${{
            type: TableColumnType.Text,
            value: fingerprints[0]!,
          }}])`
        : SQL`${{
            type: TableColumnType.ArrayText,
            value: fingerprints,
          }})`,
    );

    return statement;
  }

  /*
   * Session ids of the pages that threw this exception, from the
   * exception instance table. The instance's `time` sits inside its
   * session, so a session that started inside the window threw inside
   * [startTime, endTime + max session length].
   *
   * Best-effort for fully unscoped legacy and typed RUM lookups: there it only
   * ADDS live sessions, so a failure degrades to finalized headers. Scoped
   * non-RUM and ID-only lookups rely on it as their sole entity-ownership
   * proof and therefore fail closed.
   *
   * A caller-pinned sessionId narrows the lookup rather than bypassing it,
   * so the pin can never assert that a session threw something the
   * instance table has no record of it throwing.
   */
  private static async getSessionIdsForExceptionInstances(data: {
    projectId: ObjectID;
    // The exception's own fingerprint first, then those merged into it.
    exceptionFingerprints: Array<string>;
    primaryEntityId?: ObjectID | undefined;
    primaryEntityType?: ServiceType | undefined;
    startTime: Date;
    endTime: Date;
    sessionId?: string | undefined;
  }): Promise<Array<string>> {
    const statement: Statement = SQL`
      SELECT DISTINCT sessionId
      FROM ${AnalyticsTableName.ExceptionInstance}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }}
        AND `;

    /*
     * The exception's own fingerprint alone, as before any merge, or any of
     * its group's.
     */
    statement.append(
      data.exceptionFingerprints.length === 1
        ? SQL`fingerprint = ${{
            type: TableColumnType.Text,
            value: data.exceptionFingerprints[0]!,
          }}`
        : SQL`fingerprint IN (${{
            type: TableColumnType.Text,
            value: new Includes(data.exceptionFingerprints),
          }})`,
    );

    statement.append(SQL`
        AND sessionId != ''
        AND time >= ${{
          type: TableColumnType.DateTime64,
          value: data.startTime,
        }}
        AND time <= ${{
          type: TableColumnType.DateTime64,
          value: new Date(
            data.endTime.getTime() + SESSION_REPLAY_MAX_SESSION_MS,
          ),
        }}
    `);

    /*
     * One crash, counted once (ExceptionInstanceService, #9923): a repeat
     * names the session that delivered it, not the one the crash ended.
     */
    statement.append(` AND ${EXCEPTION_ORIGINALS_SQL}`);

    if (data.primaryEntityId) {
      statement.append(
        SQL` AND primaryEntityId = ${{
          type: TableColumnType.ObjectID,
          value: data.primaryEntityId,
        }}`,
      );
    }

    // Written so idx_service_type skips the granules of other types (#12641).
    if (data.primaryEntityType === ServiceType.OpenTelemetry) {
      /* NULL/empty is the historical discriminator for an OTel service. */
      statement.append(" AND ");
      statement.append(primaryEntityTypeIsServiceOrUntyped());
    } else if (data.primaryEntityType) {
      statement.append(" AND ");
      statement.append(primaryEntityTypeIs(data.primaryEntityType));
    }

    /*
     * A pinned sessionId narrows this lookup; it does NOT replace it.
     *
     * Returning the pinned id unchecked made the caller's statement read
     * `sessionId = X AND (hasAny(fingerprints, [f]) OR sessionId IN (X))`,
     * whose second arm is trivially true - so the fingerprint constrained
     * nothing and the "Watch what the user saw" card would present any
     * accessible session as having observed this exception, on nothing but
     * a stale occurrence row. Asking the instance table whether THAT
     * session threw THIS fingerprint keeps the pin's real purpose (a live
     * session whose header has no fingerprints yet) while keeping the
     * claim true. A failure here answers [] and the header's mandatory
     * hasAny() predicate decides alone - fail closed.
     */
    if (data.sessionId) {
      statement.append(
        SQL` AND sessionId = ${{
          type: TableColumnType.Text,
          value: data.sessionId,
        }}`,
      );
    }

    statement.append(SQL`
      ORDER BY sessionId ASC
      LIMIT ${{
        type: TableColumnType.Number,
        value: MAX_EXCEPTION_INSTANCE_SESSION_IDS,
      }}
    `);

    statement.append(READ_QUERY_SETTINGS);

    try {
      const dbResult: Results =
        await ExceptionInstanceService.executeQuery(statement);
      const response: DbJSONResponse = await dbResult.json<{
        data?: Array<JSONObject>;
      }>();

      return (response.data || [])
        .map((row: JSONObject): string => {
          return readString(row, "sessionId");
        })
        .filter((sessionId: string): boolean => {
          return sessionId.length > 0;
        });
    } catch (err: unknown) {
      logger.warn(
        "SessionReplayReadService: could not look up exception instances by session; scoped non-RUM lookups fail closed and other lookups answer from finalized headers only",
      );
      logger.warn(err);

      return [];
    }
  }

  /*
   * Recording activity for one application over the last 24 hours, for
   * the health surface. No GROUP BY and no payload: uniqExact over the
   * sort-key range for the counts, and an ORDER BY startTime DESC LIMIT 1
   * (read in sort-key order, stops after one granule) for the most recent
   * start, which is NOT bounded to 24h so "the most recent was 3 days
   * ago" can be said when today is quiet.
   *
   * "Playable" is counted by subtraction: a session is unplayable only
   * when its FINALIZED row says it holds no chunks or was sealed as
   * recording-lost. Every other session - live, or finalized with footage
   * - can be watched. Counted that way because a finalized session still
   * has its provisional row on disk until a merge runs, and that row
   * would otherwise count a lost recording as live.
   *
   * ClickHouse trouble answers null (the UI says "unknown"), never 0:
   * "no sessions" and "could not count" are different diagnoses.
   */
  @CaptureSpan()
  public static async getApplicationActivitySummary(data: {
    projectId: ObjectID;
    rumApplicationId: ObjectID;
    nowUnixMs?: number | undefined;
  }): Promise<SessionReplayApplicationActivitySummary> {
    const nowUnixMs: number = data.nowUnixMs ?? Date.now();
    const cacheKey: string = `${data.projectId.toString()}:${data.rumApplicationId.toString()}`;

    const cached: ActivitySummaryCacheEntry | undefined =
      activitySummaryCache.get(cacheKey);

    if (cached && cached.expiresAt > nowUnixMs) {
      return cached.summary;
    }

    const summary: SessionReplayApplicationActivitySummary =
      await SessionReplayReadService.readApplicationActivitySummary({
        projectId: data.projectId,
        rumApplicationId: data.rumApplicationId,
        nowUnixMs: nowUnixMs,
      });

    /*
     * Coarse LRU: evict the oldest entry when full and the key is new, so
     * a burst of distinct applications cannot grow the map without bound.
     */
    if (
      activitySummaryCache.size >= MAX_ACTIVITY_SUMMARY_CACHE_ENTRIES &&
      !activitySummaryCache.has(cacheKey)
    ) {
      const oldest: string | undefined = activitySummaryCache.oldestKey();

      if (oldest !== undefined) {
        activitySummaryCache.delete(oldest);
      }
    }

    activitySummaryCache.delete(cacheKey);
    activitySummaryCache.set(cacheKey, {
      summary: summary,
      expiresAt: nowUnixMs + SESSION_REPLAY_ACTIVITY_SUMMARY_CACHE_TTL_MS,
    });

    return summary;
  }

  private static async readApplicationActivitySummary(data: {
    projectId: ObjectID;
    rumApplicationId: ObjectID;
    nowUnixMs: number;
  }): Promise<SessionReplayApplicationActivitySummary> {
    const countsStatement: Statement = SQL`
      SELECT
        toFloat64(uniqExact(sessionId)) AS sessionCount,
        toFloat64(uniqExactIf(sessionId, isFinalized AND (chunkCount = 0 OR sealedReason = ${{
          type: TableColumnType.Text,
          value: SessionReplaySealedReason.RecordingLost,
        }}))) AS unplayableCount
      FROM ${AnalyticsTableName.RumSession}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }}
        AND rumApplicationId = ${{
          type: TableColumnType.ObjectID,
          value: data.rumApplicationId,
        }}
        AND startTime >= ${{
          type: TableColumnType.DateTime64,
          value: new Date(data.nowUnixMs - 24 * 60 * 60 * 1000),
        }}
    `;

    countsStatement.append(RETENTION_FILTER);
    countsStatement.append(READ_QUERY_SETTINGS);

    const lastStartStatement: Statement = SQL`
      SELECT
        toFloat64(toUnixTimestamp64Milli(startTime)) AS lastStartUnixMs,
        /*
         * The newest session's recorder capabilities, read off the same row
         * that answers "when did recording last start". Named directly (not
         * through the argMax alias set) because this statement has no GROUP
         * BY: it is one row, read in sort-key order, LIMIT 1.
         */
        attributes AS aggAttributes
      FROM ${AnalyticsTableName.RumSession}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }}
        AND rumApplicationId = ${{
          type: TableColumnType.ObjectID,
          value: data.rumApplicationId,
        }}
    `;

    lastStartStatement.append(RETENTION_FILTER);
    lastStartStatement.append(" ORDER BY startTime DESC LIMIT 1");
    lastStartStatement.append(READ_QUERY_SETTINGS);

    try {
      const [countsResult, lastStartResult]: [Results, Results] =
        await Promise.all([
          RumSessionService.executeQuery(countsStatement),
          RumSessionService.executeQuery(lastStartStatement),
        ]);

      const countsResponse: DbJSONResponse = await countsResult.json<{
        data?: Array<JSONObject>;
      }>();
      const lastStartResponse: DbJSONResponse = await lastStartResult.json<{
        data?: Array<JSONObject>;
      }>();

      const countsRow: JSONObject | undefined = (countsResponse.data || [])[0];
      const lastStartRow: JSONObject | undefined = (lastStartResponse.data ||
        [])[0];

      const sessionCount: number = countsRow
        ? readNumber(countsRow, "sessionCount")
        : 0;
      const unplayableCount: number = countsRow
        ? readNumber(countsRow, "unplayableCount")
        : 0;

      const lastStartUnixMs: number = lastStartRow
        ? readNumber(lastStartRow, "lastStartUnixMs")
        : 0;

      /*
       * An empty list means "the newest session declared none" (an old
       * recorder artifact), which is not the same as "we could not tell" -
       * but the health copy renders both as "not reported yet", and
       * claiming a recorder has NO capabilities would be a stronger
       * statement than the row supports. So an empty list answers null and
       * only a non-empty one is reported.
       */
      const recorderCapabilities: Array<string> = lastStartRow
        ? readRecorderCapabilities(lastStartRow)
        : [];

      return {
        sessionsLast24h: sessionCount,
        playableSessionsLast24h: Math.max(0, sessionCount - unplayableCount),
        lastSessionStartedAt:
          lastStartUnixMs > 0 ? new Date(lastStartUnixMs) : null,
        recorderCapabilities:
          recorderCapabilities.length > 0 ? recorderCapabilities : null,
      };
    } catch (err: unknown) {
      logger.warn(
        "SessionReplayReadService: could not read the application activity summary",
      );
      logger.warn(err);

      return {
        sessionsLast24h: null,
        playableSessionsLast24h: null,
        lastSessionStartedAt: null,
        recorderCapabilities: null,
      };
    }
  }

  /* The HAVING/ORDER BY expression for a sort key. */
  private static getSortExpression(sortBy: SessionReplaySortBy): string {
    switch (sortBy) {
      case "durationMs":
        return "aggDurationMs";
      case "errorCount":
        return "aggErrorCount";
      case "frustration":
        return FRUSTRATION_TOTAL_EXPRESSION;
      case "startTime":
      default:
        return "aggStartTime";
    }
  }

  /* The cursor value of a row under a sort key: what the expression above yields. */
  private static getSortValue(
    sortBy: SessionReplaySortBy,
    item: SessionReplayListItem,
  ): number {
    switch (sortBy) {
      case "durationMs":
        return item.durationMs;
      case "errorCount":
        return item.errorCount;
      case "frustration":
        return (
          item.rageClickCount +
          item.deadClickCount +
          item.errorClickCount +
          item.refreshRageCount +
          item.customSignalFrustrationCount
        );
      case "startTime":
      default:
        return item.startTime.getTime();
    }
  }

  /*
   * The list filters that also narrow the WHERE to the sessions some
   * version of which matches (SessionHeaderSemiJoin), each in its raw form
   * over one version. appendListHavingFilters keeps every one of them, over
   * the newest version, and decides.
   *
   * Only the selective ones whose skip index or column makes that read
   * cheap. hasError only when true: every provisional header says false,
   * so "no error" matches nearly every session. The rest - the IN lists
   * over low-cardinality columns, durations, tags, URL prefixes and the
   * free-text search - are left to the HAVING alone.
   */
  public static getListSemiJoinMatches(
    filters: SessionReplayListFilters,
  ): Array<SessionHeaderMatch> {
    const matches: Array<SessionHeaderMatch> = [];

    if (filters.visitorId) {
      matches.push({
        kind: "equals",
        column: "visitorId",
        value: filters.visitorId,
      });
    }

    if (filters.identifiedUserKeys && filters.identifiedUserKeys.length > 0) {
      matches.push({
        kind: "userKeys",
        identifiedUserKeys: filters.identifiedUserKeys,
      });
    }

    if (filters.route) {
      matches.push({ kind: "has", column: "routes", value: filters.route });
    }

    if (filters.customSignalName) {
      matches.push({
        kind: "has",
        column: "customSignalNames",
        value: filters.customSignalName,
      });
    }

    if (filters.hasError === true) {
      matches.push({ kind: "hasError" });
    }

    return matches;
  }

  /*
   * Every list predicate, in cost order: booleans and equality over
   * aliases first, IN lists next, array membership after, and the
   * substring predicates (tags, urlPrefix, search) LAST. ClickHouse
   * evaluates HAVING per group after aggregation, so the order does not
   * change what is scanned, but a cheap predicate that fails first spares
   * the string work for every group it eliminates.
   */
  private static appendListHavingFilters(
    statement: Statement,
    filters: SessionReplayListFilters,
    includeIdentifiedUserLabel: boolean,
  ): void {
    if (filters.hasError !== undefined) {
      statement.append(
        SQL` AND aggHasError = ${{
          type: TableColumnType.Boolean,
          value: filters.hasError,
        }}`,
      );
    }

    if (filters.hasFrustration !== undefined) {
      /*
       * Over the argMax aliases, like every HAVING predicate here — the
       * raw columns would sum across ReplacingMergeTree versions.
       *
       * `!== undefined` rather than `=== true`, so `false` means "sessions
       * with NO frustration signals" instead of being silently dropped. The
       * route admits any boolean, and hasError / isFinalized beside it both
       * honour false, so accepting the value and ignoring it returned the
       * whole unfiltered list with a 200 and no indication why.
       */
      statement.append(
        filters.hasFrustration
          ? ` AND ${FRUSTRATION_TOTAL_EXPRESSION} > 0`
          : ` AND ${FRUSTRATION_TOTAL_EXPRESSION} = 0`,
      );
    }

    if (filters.isFinalized !== undefined) {
      statement.append(
        SQL` AND aggIsFinalized = ${{
          type: TableColumnType.Boolean,
          value: filters.isFinalized,
        }}`,
      );
    }

    if (filters.hasIdentifiedUser !== undefined) {
      /*
       * The digest column, not the label: it is under the ordinary session
       * ACL, and "did somebody identify" discloses nothing about who.
       */
      statement.append(
        filters.hasIdentifiedUser
          ? " AND aggIdentifiedUserKey != ''"
          : " AND aggIdentifiedUserKey = ''",
      );
    }

    if (filters.isPlayable !== undefined) {
      /*
       * A live session is playable (its chunks are being written); a
       * finalized one only when the finalizer counted chunks and did not
       * seal it as lost.
       */
      const playable: string = `((aggIsFinalized = 0 OR aggChunkCount > 0) AND aggSealedReason != '${SessionReplaySealedReason.RecordingLost}')`;

      statement.append(
        filters.isPlayable ? ` AND ${playable}` : ` AND NOT ${playable}`,
      );
    }

    if (filters.hasTraces !== undefined) {
      statement.append(
        filters.hasTraces ? " AND aggTraceCount > 0" : " AND aggTraceCount = 0",
      );
    }

    if (filters.triggerReasons && filters.triggerReasons.length > 0) {
      statement.append(
        SQL` AND aggTriggerReason IN (${{
          type: TableColumnType.Text,
          value: new Includes(filters.triggerReasons),
        }})`,
      );
    }

    if (filters.browserNames && filters.browserNames.length > 0) {
      statement.append(
        SQL` AND aggBrowserName IN (${{
          type: TableColumnType.Text,
          value: new Includes(filters.browserNames),
        }})`,
      );
    }

    if (filters.osNames && filters.osNames.length > 0) {
      statement.append(
        SQL` AND aggOsName IN (${{
          type: TableColumnType.Text,
          value: new Includes(filters.osNames),
        }})`,
      );
    }

    if (filters.deviceTypes && filters.deviceTypes.length > 0) {
      statement.append(
        SQL` AND aggDeviceType IN (${{
          type: TableColumnType.Text,
          value: new Includes(filters.deviceTypes),
        }})`,
      );
    }

    if (filters.countryCodes && filters.countryCodes.length > 0) {
      statement.append(
        SQL` AND aggCountryCode IN (${{
          type: TableColumnType.Text,
          value: new Includes(filters.countryCodes),
        }})`,
      );
    }

    if (filters.identifiedUserKeys && filters.identifiedUserKeys.length > 0) {
      statement
        .append(" AND aggIdentifiedUserKey")
        .append(matchUserKeys(filters.identifiedUserKeys));
    }

    if (filters.visitorId) {
      /*
       * Over the argMax alias like the digest above: the raw column would
       * match a superseded header version, and a provisional header
       * written before the recorder's first meta chunk carries no id.
       */
      statement.append(
        SQL` AND aggVisitorId = ${{
          type: TableColumnType.Text,
          value: filters.visitorId,
        }}`,
      );
    }

    if (filters.route) {
      /*
       * `has`, not a Search/LIKE: exact membership is the cheap array
       * path. Over the argMax alias, never the raw column.
       */
      statement.append(" AND has(aggRoutes, ");
      statement.append(
        SQL`${{
          type: TableColumnType.Text,
          value: filters.route,
        }})`,
      );
    }

    if (filters.customSignalName) {
      /*
       * Exact membership, like route: the names are the application's own
       * and the list offers them from its settings, so there is nothing to
       * search. Over the argMax alias, never the raw column.
       */
      statement.append(" AND has(aggCustomSignalNames, ");
      statement.append(
        SQL`${{
          type: TableColumnType.Text,
          value: filters.customSignalName,
        }})`,
      );
    }

    if (
      filters.minDurationMs !== undefined &&
      Number.isFinite(filters.minDurationMs)
    ) {
      statement.append(
        SQL` AND aggDurationMs >= ${{
          type: TableColumnType.Decimal,
          value: filters.minDurationMs,
        }}`,
      );
    }

    if (filters.tags) {
      /*
       * Every pair must match. mapContains first so an absent key never
       * matches the empty string a Map subscript returns for it. Bounded
       * by the number of tags a session can even carry.
       */
      const pairs: Array<[string, string]> = Object.entries(filters.tags)
        .filter(([key, value]: [string, string]): boolean => {
          return key.length > 0 && typeof value === "string";
        })
        .slice(0, SESSION_REPLAY_MAX_TAG_KEYS);

      for (const [key, value] of pairs) {
        statement.append(" AND mapContains(aggTags, ");
        statement.append(
          SQL`${{
            type: TableColumnType.Text,
            value: key,
          }}) AND aggTags[${{
            type: TableColumnType.Text,
            value: key,
          }}] = ${{
            type: TableColumnType.Text,
            value: value,
          }}`,
        );
      }
    }

    if (filters.urlPrefix) {
      /*
       * "sessions that touched /checkout/*": a prefix over every route the
       * session visited and over the entry URL, which for a pre-migration
       * session is the only URL the header holds.
       *
       * The stored values are scrubbed ABSOLUTE urls (https://host/path),
       * but the filter a human types is a PATH - the search box routes any
       * value beginning with "/" here, and the docs promise `url:/checkout`
       * outright. Matching only the full string meant that documented
       * search never matched anything, in any project, with no error to
       * say so. So the path of each route and of the entry URL is matched
       * as well as the whole URL: an absolute prefix still matches on the
       * first arm, a path prefix on the second. ClickHouse's path() returns
       * the path component without host or query, which is exactly the
       * shape the recorder's route list is scrubbed down to.
       *
       * A hash router's page is the route in the fragment, which path()
       * stops before: "https://shop.example.com/#/orders/42" has the path
       * "/". The third arm matches the route's path, which is the page
       * User Flows keys such a URL by, so `url:/orders` and a User Flows
       * row's "show sessions" both find it.
       *
       * One page can be written several ways: "/caf%c3%a9", "/caf%C3%A9",
       * "/cafe%CC%81". The scrubber stores one spelling, a User Flows key's,
       * but a session recorded before it holds whichever the browser had.
       * So a prefix with more than one spelling (an escape or a character
       * beyond ASCII) is also matched in one spelling against each stored
       * path and hash route that has an escape (AnalyticsDatabase/
       * PathSpelling, the reads' side of UrlScrubber.normalizePathSpelling).
       * A prefix in plain ASCII has one spelling, and is matched as written.
       */
      const prefix: string = filters.urlPrefix;
      const prefixParameter: { type: TableColumnType; value: string } = {
        type: TableColumnType.Text,
        value: prefix,
      };

      const matchesSpellings: boolean = hasPathSpellings(prefix);

      const appendSpellingArm: (path: string) => void = (
        path: string,
      ): void => {
        statement.append(`startsWith(${pathSpellingSql(path)}, `);
        statement.append(pathSpellingOfValue(prefix));
        statement.append(")");
      };

      const appendUrlArms: (url: string) => void = (url: string): void => {
        statement.append(`startsWith(${url}, `);
        statement.append(SQL`${prefixParameter}`);
        statement.append(`) OR startsWith(path(${url}), `);
        statement.append(SQL`${prefixParameter}`);
        statement.append(`) OR startsWith(${toHashRoutePathSql(url)}, `);
        statement.append(SQL`${prefixParameter}`);
        statement.append(")");

        if (matchesSpellings) {
          statement.append(` OR (position(${url}, '%') > 0 AND (`);
          appendSpellingArm(`path(${url})`);
          statement.append(" OR ");
          appendSpellingArm(toHashRoutePathSql(url));
          statement.append("))");
        }
      };

      statement.append(" AND (arrayExists(r -> ");
      appendUrlArms("r");
      statement.append(", aggRoutes) OR ");
      appendUrlArms("aggEntryUrl");
      statement.append(")");
    }

    if (filters.search) {
      SessionReplayReadService.appendSearchPredicate(
        statement,
        filters.search,
        includeIdentifiedUserLabel,
      );
    }
  }

  /*
   * Free-text search, last of the predicates because it is the only one
   * that does substring work per group. The identified user label is
   * searched ONLY when the caller may read it: without that gate a caller
   * denied the label could ask "is jane@example.com here" and read every
   * other field of the answer.
   */
  private static appendSearchPredicate(
    statement: Statement,
    search: string,
    includeIdentifiedUserLabel: boolean,
  ): void {
    const term: string = search
      .trim()
      .substring(0, SESSION_REPLAY_LIST_SEARCH_MAX_LENGTH);

    if (!term) {
      return;
    }

    const textParameter: { type: TableColumnType; value: string } = {
      type: TableColumnType.Text,
      value: term,
    };

    statement.append(" AND (startsWith(sessionId, ");
    statement.append(SQL`${textParameter})`);
    statement.append(" OR positionCaseInsensitiveUTF8(aggEntryUrl, ");
    statement.append(SQL`${textParameter}) > 0`);
    statement.append(" OR positionCaseInsensitiveUTF8(aggExitUrl, ");
    statement.append(SQL`${textParameter}) > 0`);
    statement.append(" OR arrayExists(r -> positionCaseInsensitiveUTF8(r, ");
    statement.append(SQL`${textParameter}) > 0, aggRoutes)`);
    statement.append(` OR has(${argMaxColumn("traceIds")}, `);
    statement.append(SQL`${textParameter})`);

    if (includeIdentifiedUserLabel) {
      statement.append(
        " OR positionCaseInsensitiveUTF8(aggIdentifiedUserLabel, ",
      );
      statement.append(SQL`${textParameter}) > 0`);
    }

    statement.append(")");
  }
}
