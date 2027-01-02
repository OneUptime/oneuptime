import { record } from "rrweb";
import {
  SESSION_REPLAY_CHECKOUT_INTERVAL_MS,
  SESSION_REPLAY_FLUSH_INTERVAL_MS,
  SESSION_REPLAY_IDLE_PAUSE_MS,
  SESSION_REPLAY_IDLE_ROLLOVER_MS,
  SESSION_REPLAY_INPUT_SAMPLING,
  SESSION_REPLAY_KEEPALIVE_MAX_BYTES,
  SESSION_REPLAY_MAX_CAPTURE_REASON_LENGTH,
  SESSION_REPLAY_MAX_CUSTOM_EVENTS_PER_CHUNK,
  SESSION_REPLAY_MAX_CUSTOM_EVENT_NAME_LENGTH,
  SESSION_REPLAY_MAX_CUSTOM_EVENT_PROPERTY_KEYS,
  SESSION_REPLAY_MAX_TAG_KEYS,
  SESSION_REPLAY_MAX_TAG_KEY_LENGTH,
  SESSION_REPLAY_MAX_TAG_VALUE_LENGTH,
  SESSION_REPLAY_MAX_TRAIT_KEYS,
  SESSION_REPLAY_MAX_TRAIT_KEY_LENGTH,
  SESSION_REPLAY_MAX_TRAIT_VALUE_LENGTH,
  SESSION_REPLAY_MOUSEMOVE_SAMPLE_MS,
  SESSION_REPLAY_SCHEMA_VERSION,
  SESSION_REPLAY_SCROLL_SAMPLE_MS,
  SESSION_REPLAY_WIRE_VERSION,
  SessionReplayChunkEnvelope,
  SessionReplayChunkMeta,
  SessionReplayConfigResponse,
  SessionReplayConsentState,
  SessionReplayDirective,
  SessionReplayDisabledReason,
  SessionReplayFidelityNotice,
} from "Common/Types/Rum/SessionReplay";
import SessionReplayCaptureTrigger from "Common/Types/Rum/SessionReplayCaptureTrigger";
import {
  SessionReplayClickPayload,
  SessionReplayCustomDroppedPayload,
  SessionReplayCustomEventTag,
  SessionReplayCustomPayload,
  SessionReplayCustomSignalPayload,
  SessionReplayIdentifyPayload,
  SessionReplayIdlePausedPayload,
  SessionReplayIdleResumedPayload,
  SessionReplayPauseReason,
  SessionReplaySessionRotatedPayload,
  SessionReplayTagsPayload,
  SessionReplayVisibilityPayload,
  SessionReplayVisibilityState,
} from "Common/Types/Rum/SessionReplayCustomEvents";
import SessionReplayTriggerReason from "Common/Types/Rum/SessionReplayTriggerReason";
import {
  SESSION_REPLAY_MAX_CUSTOM_SIGNAL_EVENTS_PER_CHUNK,
  SessionReplayCustomSignalConfig,
  SessionReplayRefreshRageRule,
} from "Common/Types/Rum/SessionReplayFrustrationSignals";
import { isSessionReplayPageRecorded } from "Common/Types/Rum/SessionReplayPageRules";
import { maskSessionReplayProperties } from "Common/Types/Rum/SessionReplayReadableProperties";
import CommonMasking from "Common/Utils/Rum/Masking";
import SessionIdentity, {
  SessionIdentifyDecision,
  SessionRotationDecision,
  SessionRotationReason,
} from "Common/Utils/Rum/SessionIdentity";
import {
  SessionReplayStringMapLimits,
  mergeSessionReplayStringMaps,
  sanitizeSessionReplayStringMap,
} from "Common/Utils/Rum/SessionReplayStringMap";
import SessionReplayWireEncoding from "Common/Utils/Rum/SessionReplayWireEncoding";
import SessionSampling from "Common/Utils/Rum/SessionSampling";
import UrlScrubber from "Common/Utils/Rum/UrlScrubber";
import Chunker, {
  PendingChunk,
  SplitCloseResult,
  utf8ByteLength,
} from "./Chunker";
import ClickRecorder from "./ClickRecorder";
import Config, {
  RECORDER_VERSION,
  RRWEB_VERSION,
  RecorderInitOptions,
  getChunkUrl,
  getRecorderCapabilities,
} from "./Config";
import Consent from "./Consent";
import ConsoleRecorder, { RecordedConsoleEntry } from "./ConsoleRecorder";
import { debugLog, debugWarn } from "./Debug";
import { EarlyErrorRecord } from "./EarlyErrors";
import ErrorRecorder, {
  CompiledIgnorePatterns,
  RecordedError,
} from "./ErrorRecorder";
import { ExtendedReplayConfig, readExtendedConfig } from "./ExtendedConfig";
import FrustrationDetector, { FrustrationSignal } from "./FrustrationDetector";
import CustomSignalDetector, { CustomSignalHit } from "./CustomSignalDetector";
import Masking, { MaskInputOptionsShape } from "./Masking";
import NetworkRecorder, { RecordedRequest } from "./NetworkRecorder";
import OfflineStore from "./OfflineStore";
import {
  applyPageMasking,
  applyUsableSelectors,
  readPageMaskingOptions,
} from "./PageMasking";
import PerformanceRecorder, { PerformanceIssue } from "./PerformanceRecorder";
import RollingBuffer, { BufferedEvent } from "./RollingBuffer";
import RouteRecorder, { RecordedRoute } from "./RouteRecorder";
import SessionId, { SessionIdentityState } from "./SessionId";
import Transport, { TerminalChunk } from "./Transport";

/*
 * The recorder: everything above is wired together here.
 *
 * Two design rules run through this file and explain most of its shape.
 *
 * 1. NEITHER "unload" NOR "beforeunload" IS EVER REGISTERED. Both disqualify
 *    the customer's page from the back/forward cache, which would mean a RUM
 *    vendor measurably degrading its own customer's Core Web Vitals in order
 *    to collect data about them. Terminal flushes hang off visibilitychange
 *    and pagehide instead, and a page restored from the back/forward cache
 *    is picked up on pageshow (event.persisted). There is a source-level
 *    test asserting the two strings never appear.
 *
 * 2. The recorder always RECORDS into a bounded ring buffer, and separately
 *    decides whether it may UPLOAD. Consent, sampling and the trigger all
 *    gate upload only, so the seconds leading up to an error survive a
 *    cookie banner without anything leaving the device.
 */

/* rrweb EventType values referenced here. */
const EVENT_TYPE_DOM_CONTENT_LOADED: number = 0;
const EVENT_TYPE_LOAD: number = 1;
const EVENT_TYPE_FULL_SNAPSHOT: number = 2;
const EVENT_TYPE_INCREMENTAL: number = 3;
const EVENT_TYPE_META: number = 4;

/* rrweb IncrementalSource values referenced here. */
const SOURCE_MUTATION: number = 0;
const SOURCE_MOUSE_MOVE: number = 1;
const SOURCE_MOUSE_INTERACTION: number = 2;
const SOURCE_INPUT: number = 5;
const SOURCE_TOUCH_MOVE: number = 6;
const SOURCE_DRAG: number = 12;

/*
 * The rrweb sources that only a person produces: the pointer moving, a
 * button or a finger going down and up, a finger moving, a drag (which
 * fires no mousemove while it lasts).
 *
 * Every OTHER source used to count as well, and most of them a page
 * produces on its own: a carousel scrolls itself, a framework writes an
 * input's value, CSS-in-JS inserts rules, an animation sets style
 * properties, a canvas redraws, a video loops. On such a page the idle
 * clocks never ran, so neither the idle pause nor the 30-minute rollover
 * ever came. What a person does through those channels - scrolling,
 * typing - starts with a key, the wheel or a touch, and USER_INPUT_EVENTS
 * hears those directly.
 */
const USER_INPUT_SOURCES: ReadonlySet<number> = new Set<number>([
  SOURCE_MOUSE_MOVE,
  SOURCE_MOUSE_INTERACTION,
  SOURCE_TOUCH_MOVE,
  SOURCE_DRAG,
]);

/*
 * DOM events that mean a person is at the page, listened for on the
 * document itself (capture phase, passive, never cancelled).
 *
 * rrweb records none of keydown and wheel, so a user writing in a
 * rich-text editor - whose keystrokes reach the recording only as DOM
 * mutations - or zooming a map with the wheel looked exactly like nobody
 * at all. And while the recorder is paused rrweb is not running, so these
 * are also how the recorder hears the user come back.
 */
const USER_INPUT_EVENTS: ReadonlyArray<string> = [
  "keydown",
  "mousedown",
  "mousemove",
  "wheel",
  "touchstart",
  "touchmove",
];

export const BFCACHE_CUSTOM_EVENT_TAG: string =
  SessionReplayCustomEventTag.BfcacheRestore;

/*
 * Emitted as the first thing in a rolled-over session, carrying the id it
 * replaced and why.
 *
 * SessionId.resolveSession has always computed previousSessionId and
 * rotationReason, but the chunk envelope has no field for either, so the one
 * diagnostic they exist for - telling "the user went to lunch" from "the
 * recorder lost its state" across two adjacent sessions - was unreachable
 * server-side. A custom rrweb event puts it in the payload, which needs no
 * wire-version bump; the envelope fields remain the better home once Common's
 * shared type can be changed.
 */
export const SESSION_ROTATED_CUSTOM_EVENT_TAG: string =
  SessionReplayCustomEventTag.SessionRotated;

/*
 * Another tab rotated the shared session and this tab adopted its id. Not a
 * member of SessionRotationReason (that enum describes why a NEW id was
 * minted); reported through the same custom event so the two sessions can
 * still be lined up server-side.
 */
export const SESSION_ADOPTED_ROTATION_REASON: string = "adopted";

/*
 * Disclosed once rrweb's own error handler has fired this many times. One
 * error is a hiccup the fresh checkout below papers over; several mean the
 * mutation observer or the serializer is failing on this page and the
 * replay will freeze or skip, which the viewer must be told rather than
 * shown a recording that claims full fidelity.
 */
export const RECORDER_ERROR_NOTICE: string = "recorder-error";
const RRWEB_ERROR_NOTICE_THRESHOLD: number = 3;

/*
 * After an rrweb error the node ids may no longer describe the DOM, so a
 * fresh checkout is taken - but at most this often, because a page that
 * throws on every mutation would otherwise snapshot on every mutation.
 */
const RRWEB_ERROR_CHECKOUT_INTERVAL_MS: number = 60 * 1000;

/*
 * Custom events raised before rrweb has taken its first snapshot are held
 * here and replayed right after it. rrweb refuses addCustomEvent until
 * init() has run, and on a page still parsing that is deferred to the load
 * event - which is exactly when a startup crash, the first route and the
 * first requests happen. Bounded so a page that never finishes loading
 * cannot grow it without limit.
 */
const MAX_PENDING_CUSTOM_EVENTS: number = 200;

/*
 * What a keepalive request may carry for the PAYLOAD. The browser caps a
 * keepalive body at 64 KB; the transport enforces 56 KB on the whole frame,
 * and the envelope line is under 8 KB by the server's own rule, so a payload
 * cut at this size always fits one frame. Also the open-chunk size past
 * which a HIDDEN tab flushes early through the ordinary path, so that by the
 * time pagehide arrives there is rarely more than this left to send.
 */
const KEEPALIVE_PAYLOAD_BUDGET_BYTES: number =
  SESSION_REPLAY_KEEPALIVE_MAX_BYTES - 8 * 1024;

/*
 * What each EXTRA frame of a terminal request costs beyond its payload: the
 * room for one envelope that KEEPALIVE_PAYLOAD_BUDGET_BYTES leaves under the
 * quota. The payload budget already pays for the sealing frame's envelope;
 * every older piece that rides beside it brings an envelope of its own (up
 * to MAX_ENVELOPE_JSON_BYTES, and the first piece of a tab carries the meta
 * and the capabilities), so the chunker charges each one this much before
 * it mints an index for it. Counting payloads alone let a split whose
 * payloads fit mint pieces whose frames did not, and the transport had to
 * leave a minted index out of the request.
 */
const KEEPALIVE_FRAME_OVERHEAD_BYTES: number =
  SESSION_REPLAY_KEEPALIVE_MAX_BYTES - KEEPALIVE_PAYLOAD_BUDGET_BYTES;

/*
 * What the envelope JSON may weigh.
 *
 * The ingest parser refuses a frame whose envelope JSON exceeds 8 KB before
 * it parses anything (SessionReplayEnvelopeParser.MAX_ENVELOPE_JSON_BYTES),
 * and the refusal costs the WHOLE frame: chunk 0 - the one carrying the
 * opening snapshot, the meta and the capabilities - answers 400, the
 * transport counts it as a per-chunk refusal, and the session has no header
 * row at all. The documented maxima can reach it on their own: 20 tags at
 * 32+128 plus 20 traits at 40+200 is 9.5 KB of meta before a single trace id.
 *
 * 7 KB rather than 8: the transport rewrites payloadEncoding, payloadBytes
 * and flushFailures on the way out, so what is measured here is not
 * byte-identical to what is posted. Anything over sheds optional fields
 * rather than losing the frame (fitEnvelope). What is measured is the
 * encoded line (SessionReplayWireEncoding.encodeEnvelopeLine), escapes and
 * terminator included, because that is what the parser counts.
 */
const MAX_ENVELOPE_JSON_BYTES: number = 7 * 1024;

const TRAIT_LIMITS: SessionReplayStringMapLimits = {
  maxKeys: SESSION_REPLAY_MAX_TRAIT_KEYS,
  maxKeyLength: SESSION_REPLAY_MAX_TRAIT_KEY_LENGTH,
  maxValueLength: SESSION_REPLAY_MAX_TRAIT_VALUE_LENGTH,
};

const TAG_LIMITS: SessionReplayStringMapLimits = {
  maxKeys: SESSION_REPLAY_MAX_TAG_KEYS,
  maxKeyLength: SESSION_REPLAY_MAX_TAG_KEY_LENGTH,
  maxValueLength: SESSION_REPLAY_MAX_TAG_VALUE_LENGTH,
};

/* track() properties share the trait caps for key and value length. */
const CUSTOM_EVENT_PROPERTY_LIMITS: SessionReplayStringMapLimits = {
  maxKeys: SESSION_REPLAY_MAX_CUSTOM_EVENT_PROPERTY_KEYS,
  maxKeyLength: SESSION_REPLAY_MAX_TRAIT_KEY_LENGTH,
  maxValueLength: SESSION_REPLAY_MAX_TRAIT_VALUE_LENGTH,
};

/*
 * Where the recorder is in its life. "not-sampled" is a terminal state of
 * its own because it is the one the most support tickets are about: the
 * recorder loaded, decided not to record, and will decide the same on every
 * reload of the same session.
 */
export type RecorderState =
  | "not-started"
  | "recording"
  | "uploading"
  /*
   * Nobody has touched the page for SESSION_REPLAY_IDLE_PAUSE_MS: nothing is
   * captured until the next input, which resumes the same session.
   */
  | "paused"
  | "not-sampled"
  | "stopped";

/* Why a recorder stopped. Stable strings: getDiagnostics() reports them. */
export type RecorderStopReason =
  | "api"
  | "server-directive"
  | "transport-failure"
  | "chunk-cap";

/*
 * What start() decided, as a stable word. Distinct from RecorderState in
 * that it never changes afterwards: it is the answer to "what happened when
 * the page loaded", which a support ticket needs long after the state moved
 * on.
 */
export type RecorderStartDecision =
  | "not-started"
  | "not-sampled"
  | "recording-and-uploading"
  | "recording-into-memory";

/*
 * Every gate between "recording" and "uploading", answered so that a
 * customer reading getDiagnostics() sees WHY nothing is being sent rather
 * than only that nothing is.
 */
export interface RecorderDecisions {
  isSampled: boolean;
  captureTrigger: string;
  consentMode: string;
  consentState: SessionReplayConsentState;
  uploadsAllowed: boolean;
  uploadBlockedBy: "consent" | "transport" | null;
  lastDirective: SessionReplayDirective | null;
  lastDirectiveReason: string | null;
  startDecision: RecorderStartDecision;

  /*
   * Offline mode: whether uploads are waiting for the network, and how many
   * chunks are queued for when it returns. "It records but nothing arrives"
   * on a flaky connection is answered here rather than by a network tab
   * full of failed requests.
   */
  offline: boolean;
  queuedChunks: number;
}

export type SessionChangeListener = (sessionId: string, tabId: string) => void;

/*
 * Re-scanning the document for sensitive fields is a full querySelectorAll,
 * so it is rate limited. 1s is short enough that a dynamically inserted
 * password field is marked long before a user can type into it, and long
 * enough that a page mutating continuously does not pay for a scan per batch.
 */
const SENSITIVE_RESCAN_INTERVAL_MS: number = 1000;

/*
 * User-agent patterns, hoisted to module scope. Named constants rather than
 * inline literals so the matching order is readable in one place, and so the
 * regexes are compiled once instead of on every chunk-0 envelope.
 */
const BROWSER_NAME_PATTERNS: Array<{ name: string; pattern: RegExp }> = [
  { name: "Edge", pattern: /Edg\// },
  { name: "Opera", pattern: /OPR\/|Opera/ },
  { name: "Firefox", pattern: /Firefox\// },
  { name: "Chrome", pattern: /Chrome\// },
  { name: "Safari", pattern: /Safari\// },
];

const BROWSER_VERSION_PATTERNS: Array<RegExp> = [
  /Edg\/([0-9.]+)/,
  /OPR\/([0-9.]+)/,
  /Firefox\/([0-9.]+)/,
  /Chrome\/([0-9.]+)/,
  /Version\/([0-9.]+).*Safari/,
];

const OS_NAME_PATTERNS: Array<{ name: string; pattern: RegExp }> = [
  { name: "Windows", pattern: /Windows/ },
  { name: "Android", pattern: /Android/ },
  { name: "iOS", pattern: /iPhone|iPad|iPod/ },
  { name: "macOS", pattern: /Mac OS X/ },
  { name: "Linux", pattern: /Linux/ },
];

const TABLET_PATTERN: RegExp = /iPad|Tablet/;
const MOBILE_PATTERN: RegExp = /Mobi|Android|iPhone/;

interface RrwebEvent {
  type: number;
  timestamp: number;
  data: Record<string, unknown>;
}

export interface RecorderRuntimeOptions {
  initOptions: RecorderInitOptions;
  config: SessionReplayConfigResponse;

  /*
   * Errors the loader stub's pre-load buffer caught before this module
   * existed. Replayed through the ErrorRecorder's masking path at start,
   * so a startup crash still triggers capture.
   */
  earlyErrors?: Array<EarlyErrorRecord>;

  /*
   * Told whenever this recorder starts on a session id other than the one
   * it had: rotation, adoption of another tab's session, a re-grant after
   * revoke. The public onSessionChange() is built on it.
   */
  onSessionChange?: SessionChangeListener;

  /* Overridable for tests; production always uses the real globals. */
  windowRef?: Window;
  documentRef?: Document;
}

interface PendingCustomEvent {
  tag: string;
  payload: unknown;
}

export default class Recorder {
  private readonly initOptions: RecorderInitOptions;
  private readonly config: SessionReplayConfigResponse;
  private readonly windowRef: Window;
  private readonly documentRef: Document;

  private readonly masking: Masking;
  private readonly consent: Consent;
  private readonly buffer: RollingBuffer;
  private readonly transport: Transport;

  /*
   * Mutable: both are replaced wholesale when the session rolls over. A
   * rotated session is a different recording with its own start time and its
   * own chunk sequence, so it needs a fresh Chunker rather than a reset one.
   * A bfcache restore changes only identity.tabId and starts the chunker's
   * sequence over (onBfcacheRestore): the same session, a new tab.
   */
  private identity: SessionIdentityState;
  private chunker: Chunker;

  private readonly errorRecorder: ErrorRecorder;
  private readonly networkRecorder: NetworkRecorder;
  private readonly performanceRecorder: PerformanceRecorder;

  /*
   * The artifact-normalised view of the config fields the loader passes
   * through unvalidated. Resolved once; see ExtendedConfig.ts.
   */
  private readonly extendedConfig: ExtendedReplayConfig;
  private readonly consoleRecorder: ConsoleRecorder;
  private readonly routeRecorder: RouteRecorder;
  private readonly frustrationDetector: FrustrationDetector;
  private readonly customSignalDetector: CustomSignalDetector;
  private readonly clickRecorder: ClickRecorder;

  private stopRrweb: (() => void) | null = null;
  private flushTimer: ReturnType<typeof setInterval> | null = null;
  private unsubscribeSessionChanges: (() => void) | null = null;

  private started: boolean = false;
  private stopped: boolean = false;
  private stopReason: RecorderStopReason | null = null;
  private startDecision: RecorderStartDecision = "not-started";
  private isSampled: boolean = false;

  /* Upload has begun. Set by the first trigger that survives every gate. */
  private uploading: boolean = false;
  private triggerReason: SessionReplayTriggerReason | null = null;

  /*
   * Set for the duration of a terminal close() so the chunk sink knows to use
   * the synchronous keepalive path. A flag rather than a parameter because
   * the sink is called from deep inside the chunker.
   */
  private isTerminalFlush: boolean = false;

  /*
   * The pieces a terminal flush produced, collected while isTerminalFlush is
   * set and posted as ONE keepalive request. Posting each piece as it closed
   * issued one keepalive fetch per piece against a quota the browser counts
   * per ORIGIN (64 KB combined), so the later requests - which is where the
   * sealing piece is - were the ones the browser rejected.
   */
  private terminalChunks: Array<TerminalChunk> = [];

  /*
   * This session's final chunk has been handed to the transport: the
   * (session, tab) is SEALED, and nothing more may be posted under it.
   *
   * Set once the sealing close has returned (sealCurrentSession,
   * flushTerminal(true), shutdown), so the pieces of the sealing flush
   * itself pass the guard in onChunkClosed. Cleared only by something that
   * legitimately opens a new recording: switchSession (a rotation, an
   * adoption, a consent re-grant - a new session id and a new chunk
   * sequence), revokeConsent, and a bfcache restore - which never reopens
   * the sealed tab, but moves the recorder onto a NEW tab id with a chunk
   * sequence of its own (onBfcacheRestore), so the sealed (session, tab)
   * stays ended.
   *
   * It used to gate only a second FINAL chunk. On a visible tab that is
   * closed the browser fires pagehide BEFORE visibilitychange(hidden), so
   * the hidden handler posted one more, non-final chunk - carrying the
   * visibility event it had just recorded - behind the seal, and the server
   * could no longer tell a closed tab from one still recording.
   */
  private hasSentFinalChunk: boolean = false;
  private lastSensitiveScanAtMs: number = 0;
  private droppedEvents: number = 0;

  /*
   * The user THIS PAGE said the session belongs to - through identify() or
   * the userRef init option - or null when it has said nothing.
   *
   * Not the whole answer to "whose session is this": an earlier page of
   * the session, or another tab of it, may have identified it, and that
   * is remembered in storage (SessionId.readStoredUserRef). See
   * getSessionUserRef, which every reader goes through. Only this page's
   * own reference is carried into a session this tab starts itself (an
   * idle or duration rollover, a consent re-grant): the page knows who is
   * signed in on it, whereas a reference it merely inherited belonged to
   * the session that just ended.
   */
  private userRef: string | null = null;

  /*
   * The per-browser anonymous visitor id (SessionId.resolveVisitorId),
   * repeated on every meta-bearing chunk so the dashboard can group this
   * browser's sessions even when the page never calls identify(). Empty
   * only while THIS tab's consent is withdrawn: nothing may be written to
   * the visitor's storage while consent is withdrawn, so it is not
   * re-minted until a grant mints the fresh session it belongs to.
   *
   * A copy of storage, never the source of truth. localStorage is one
   * store for every tab of the origin, so a sibling tab's revokeConsent()
   * removes the stored id under this one; syncVisitorIdWithStorage
   * re-reads it on every flush tick and storage event so a withdrawn id
   * is never stamped on a session recorded after the withdrawal.
   */
  private visitorId: string = "";

  /*
   * identify() traits and setTags() tags, already sanitised and masked.
   * Both ride the chunk meta; metaDirty asks the next flushed chunk to
   * carry meta even though it is neither chunk 0 nor final, which is how an
   * identify() after login reaches the header at all.
   */
  private traits: Record<string, string> | null = null;
  private tags: Record<string, string> = {};
  private metaDirty: boolean = false;

  /* Per-chunk window for track() events, mirroring ClickRecorder's. */
  private customEventsInChunk: number = 0;
  private customEventsDroppedInChunk: number = 0;

  /*
   * Per-chunk window for the application's own signals: past
   * SESSION_REPLAY_MAX_CUSTOM_SIGNAL_EVENTS_PER_CHUNK a chunk neither marks
   * nor counts another, so the count on the session is the markers on its
   * timeline.
   */
  private customSignalsInChunk: number = 0;

  /*
   * rrweb's first FullSnapshot has been seen on this page. Until then
   * addCustomEvent throws, so custom events wait in pendingCustomEvents.
   */
  private hasSeenFullSnapshot: boolean = false;
  private pendingCustomEvents: Array<PendingCustomEvent> = [];

  private rrwebErrorCount: number = 0;
  private lastRrwebErrorCheckoutAtMs: number = 0;

  /* document.visibilityState === "hidden", tracked for the early flush. */
  private isHidden: boolean = false;

  private lastDirective: SessionReplayDirective | null = null;
  private lastDirectiveReason: string | null = null;

  private readonly sessionChangeListener: SessionChangeListener | null;

  /*
   * Last time the END USER did something, and the last value written through
   * to storage.
   *
   * The flush timer used to call SessionId.touch(Date.now()) every 15 s
   * unconditionally, which bumped lastActivityUnixMs even for a completely
   * idle tab - so the idle rollover could never fire while the recorder was
   * alive. Activity is now sourced from rrweb's own interaction events and
   * only written through when it actually advanced.
   */
  private lastUserActivityUnixMs: number = 0;
  private lastTouchedUnixMs: number = 0;

  /*
   * The idle rollover ended this tab's session and nobody has come back
   * since.
   *
   * The rollover used to start the next session the moment it sealed the
   * last one - on a tab nobody was looking at. That session opened on a
   * snapshot, sat through the whole idle window and was sealed in turn, so
   * a tab left open all day filed a new "session" every half hour: one
   * still frame each, listed as half an hour long (#4207). Now the tab
   * waits. Nothing is uploaded and no id goes on the page's requests until
   * the user does something, and THAT starts the next session
   * (wakeFromIdle) - as does a return from the back/forward cache, an
   * explicit captureSession(), or a sibling tab that already started one.
   */
  private sealedForIdle: boolean = false;
  private wakeFromIdleScheduled: boolean = false;

  /*
   * Nobody has touched the page for SESSION_REPLAY_IDLE_PAUSE_MS, so the
   * recorder has stopped capturing: rrweb is not running, nothing is
   * recorded or uploaded, no session id goes on the page's requests, and
   * the console, network, error and route recorders neither record nor
   * spend their caps. The session itself is still open. The next input
   * resumes it on a fresh snapshot (resumeFromIdlePause) - unless the idle
   * window ran out meanwhile, and then the session ended and that input
   * starts the next one (sealedForIdle, which a paused tab reaches without
   * ever capturing again).
   *
   * It exists because a tab left alone used to go on recording everything
   * its page did by itself for the whole half hour before the rollover,
   * with a full snapshot every minute, and the session's duration ran on
   * through all of it (#4208).
   */
  private pausedForIdle: boolean = false;

  /*
   * Capture is held for the page: it paused recording (pause()) and has not
   * resumed it (resume()), or the replay policy's page rules keep the page
   * now at the address out of recordings (issue #7502), or both. It is the
   * idle pause above, held by the page instead of by the clock: capture
   * stops the same way and resumes the same way, on a fresh snapshot in the
   * same session - but nothing the visitor does resumes it, and neither does
   * captureSession(). Only what held it lets go: resume(), or the policy on
   * a page it records - and only once nothing else holds it.
   *
   * For a page that must not be recorded in places: OneUptime's Dashboard
   * records only its first-run pages, and pauses on every other one (issue
   * #6834). While this is set pausedForIdle is set too, so everything that
   * stands still during an idle pause stands still here.
   */
  private pausedByPage: boolean = false;

  // The page's own pause(), not yet resumed.
  private pageAskedPause: boolean = false;

  /*
   * The replay policy keeps the page now at the address out of recordings
   * (Record only these pages, Never record these pages: issue #7502). Set
   * the moment the address changes to such a page, inside the history call
   * - before the router draws it - and at start on one. Its address is then
   * named nowhere: not as the entry, not as a route, not as the page a chunk
   * was sent from (RouteRecorder.allowsPage). The page's own resume() does
   * not let go of it.
   */
  private policyHolds: boolean = false;
  private resumeFromIdlePauseScheduled: boolean = false;
  private idlePausedAtUnixMs: number = 0;

  /*
   * The pause put its marker in an uploading stream, so the resume owes
   * that stream the matching idle-resumed marker. A pause the recording
   * never contained (a recorder holding its pre-roll in memory, a sealed
   * tab) is not answered: a resume marker pointing back at a pause no
   * chunk holds would draw a stretch the player cannot place.
   */
  private idlePauseMarkerSent: boolean = false;

  /*
   * The reason the pause in progress gave on its paused marker: "page" for
   * the page's pause(), none for an idle one. The resumed marker says it
   * again, so the player can say whose pause it was from that marker alone
   * (issue #7498). A page that holds an idle pause already under way keeps
   * the idle one's: the stretch began because nobody was there.
   */
  private idlePauseReason: SessionReplayPauseReason | undefined = undefined;

  /*
   * The visibility state the stream last reported. Visibility changes
   * while paused are not recorded, so a tab hidden before the pause and
   * shown again during it would otherwise read as hidden for the rest of
   * the recording - the player draws a background-tab stretch from a
   * hidden marker to the next visible one, or to the end.
   */
  private lastRecordedVisibility: SessionReplayVisibilityState | null = null;

  /*
   * Scrubbed URL this recorder started on. Set once in start() so the
   * envelope's meta.entryUrl stays the ENTRY url even on the final chunk,
   * which is also built from meta.
   */
  private entryUrl: string = "";

  /* Drained into the ErrorRecorder once, at the end of start(). */
  private earlyErrors: Array<EarlyErrorRecord>;

  public constructor(options: RecorderRuntimeOptions) {
    this.earlyErrors = options.earlyErrors || [];
    this.initOptions = options.initOptions;
    this.windowRef = options.windowRef || window;
    this.documentRef = options.documentRef || document;

    /*
     * The page may ask for more masking than the policy gives - MaskAllText,
     * more blocked elements - never for less (PageMasking.ts). Applied to
     * the config itself, so everything downstream reads the masking that is
     * actually in force. So is what a selector this browser cannot read hides.
     */
    this.config = applyUsableSelectors(
      applyPageMasking(options.config, readPageMaskingOptions(this.windowRef)),
    );
    this.sessionChangeListener = options.onSessionChange || null;

    if (this.initOptions.userRef !== undefined) {
      this.userRef = this.initOptions.userRef;
    }

    this.extendedConfig = readExtendedConfig(this.config);

    this.masking = new Masking(
      this.config.maskingMode,
      this.config.maskSelectors,
      record.mirror,
    );

    this.consent = new Consent(this.config.consentMode);

    this.buffer = new RollingBuffer();

    /*
     * The tab id is minted fresh on every init BEFORE the session is
     * resolved, because a duplicated tab must not inherit the copied
     * sessionStorage value and the chunk counter is scoped to it.
     */
    const tabId: string = SessionId.rotateTabId();

    this.identity = SessionId.resolveSession(Date.now(), tabId);

    /*
     * Resolved beside the session but not tied to it: the same id is
     * repeated across every session this browser profile ever records,
     * which is what makes the sessions of one anonymous visitor groupable.
     */
    this.visitorId = SessionId.resolveVisitorId();

    /*
     * A reference supplied at load time identifies the session this page
     * is joining, exactly like an identify() call - so a page that loads
     * already signed in as someone other than the user the session
     * belongs to starts a session of its own. Before the chunker, which is
     * bound to the session's start time.
     */
    this.applyLoadTimeUserRef(Date.now());

    this.chunker = this.createChunker();

    const chunkUrl: string = getChunkUrl(this.initOptions);

    this.transport = new Transport({
      url: chunkUrl,
      headers: Config.getIngestHeaders(this.initOptions),

      /*
       * Offline mode's durable queue, scoped to this application's endpoint
       * so a second application on the same origin never uploads - or is
       * handed - another's chunks. A page can opt out; its outages are then
       * survived in memory only, and a tab closed while offline loses what
       * it had queued.
       */
      offlineStore:
        this.initOptions.offlineStorage === false
          ? null
          : new OfflineStore(`${chunkUrl}#${this.initOptions.appIdentifier}`),
      onDirective: (
        directive: SessionReplayDirective,
        reason: string | null,
      ): void => {
        this.onDirective(directive, reason);
      },
      onPermanentFailure: (reason: string): void => {
        this.onPermanentFailure(reason);
      },
      onChunkTooLarge: (): void => {
        /*
         * The chunk could not be posted at all, so the viewer is told on the
         * next one: a snapshot the player is warned about is strictly better
         * than a hole nothing reports.
         */
        this.chunker.addFidelityNotice(
          SessionReplayFidelityNotice.SnapshotTooLarge,
        );
      },
    });

    /*
     * Error signals of the application's own are matched against the raw
     * text of uncaught errors and console.error, so those two recorders get
     * a hook for it - only when there is one to look for.
     */
    const hasErrorSignals: boolean =
      this.extendedConfig.frustrationSignals.customSignals.some(
        (signal: SessionReplayCustomSignalConfig): boolean => {
          return signal.trigger === "error";
        },
      );

    const compiledIgnorePatterns: CompiledIgnorePatterns =
      ErrorRecorder.compileIgnorePatterns(
        this.config.ignoreErrorPatterns || [],
      );

    if (compiledIgnorePatterns.discardedCount > 0) {
      this.chunker.addFidelityNotice(
        SessionReplayFidelityNotice.IgnorePatternsDiscarded,
      );
    }

    this.errorRecorder = new ErrorRecorder({
      emitCustomEvent: (tag: string, payload: unknown): void => {
        this.emitCustomEvent(tag, payload);
      },
      maskMessage: (message: string): string => {
        return this.masking.maskConsoleArgument(message);
      },
      scrubUrl: (url: string): string => {
        return this.scrubUrl(url);
      },
      ignorePatterns: compiledIgnorePatterns.patterns,
      ...(hasErrorSignals && {
        onErrorText: (atUnixMs: number, rawMessage: string): void => {
          this.customSignalDetector.notifyErrorText(rawMessage, atUnixMs);
        },
      }),
      onCapReached: (): void => {
        this.onSignalCapReached();
      },
      isSuspended: (): boolean => {
        return this.pausedForIdle;
      },
      onError: (
        atUnixMs: number,
        _error: RecordedError,
        isTriggerWorthy: boolean,
      ): void => {
        this.chunker.countSignal("errorCount");

        /*
         * Recorded but not necessarily uploaded-over: stackless
         * cross-origin "Script error." noise and pattern-ignored errors
         * must not convert error-triggered capture into always-on upload.
         * That includes the FRUSTRATION door — notifyError feeds the
         * error-click detector, whose signal triggers an upload too, so an
         * ignored error thrown from a third-party tag's click handler
         * would otherwise re-open the exact hole the suppression closes.
         */
        if (isTriggerWorthy) {
          this.frustrationDetector.notifyError(atUnixMs);
          this.trigger(SessionReplayTriggerReason.Error);
        }
      },
    });

    this.networkRecorder = new NetworkRecorder({
      emitCustomEvent: (tag: string, payload: unknown): void => {
        this.emitCustomEvent(tag, payload);
      },
      scrubUrl: (url: string): string => {
        return this.scrubUrl(url);
      },
      isSelfRequest: (url: string): boolean => {
        return url.indexOf(this.initOptions.host) === 0;
      },
      onActivity: (atUnixMs: number): void => {
        this.frustrationDetector.notifyActivity(atUnixMs);
      },
      onCapReached: (): void => {
        this.onSignalCapReached();
      },
      isSuspended: (): boolean => {
        return this.pausedForIdle;
      },
      onRequestComplete: (
        atUnixMs: number,
        request: RecordedRequest,
        traceId: string | null,
      ): void => {
        if (traceId) {
          this.chunker.addTraceId(traceId);
        }

        /*
         * A 5xx is a server-side failure the user experienced, which is
         * exactly the class of session worth having a recording of - even
         * though no JavaScript error was thrown.
         */
        if (request.status >= 500) {
          this.trigger(SessionReplayTriggerReason.Error);
          return;
        }

        /*
         * The request that SUCCEEDED slowly is the performance trigger's
         * half; url is already scrubbed by the NetworkRecorder. Failed
         * requests stay the error path's business (above), a request the
         * page itself cancelled was never slow in any sense the user felt,
         * and a 4xx is the page's own mistake rather than a slow success -
         * so none of them count, and one request never counts as two kinds
         * of bad.
         */
        if (!request.isError && !request.aborted && request.status < 400) {
          this.performanceRecorder.noteRequest(
            atUnixMs,
            request.durationMs,
            request.url,
          );
        }
      },
      tracePropagationOrigins: this.extendedConfig.tracePropagationOrigins,
      sameOriginTracePropagation:
        this.extendedConfig.sameOriginTracePropagation,

      /*
       * Read at request time. Only a session that is UPLOADING puts its id
       * on the page's requests: nothing before consent (RequireExplicit),
       * after revokeConsent() (identity still holds the withdrawn id then,
       * so consent is checked here rather than trusted), after stop(),
       * before an OnErrorOrFrustration trigger, or for a session rotated
       * onto an unsampled id - an id with no recording behind it would be
       * an orphan on every backend span and a stable identifier sent for
       * nothing. Nor once the idle rollover sealed the session: a
       * background poll on an abandoned tab is no part of a recording that
       * ended at the user's last activity - nor while it is paused for
       * idle, when nothing of the recording describes the moment such a
       * request is made. The visitor id is never propagated.
       */
      getSessionIdForPropagation: (): string | null => {
        return !this.stopped &&
          this.uploading &&
          !this.sealedForIdle &&
          !this.pausedForIdle &&
          this.consent.isUploadAllowed()
          ? this.identity.sessionId
          : null;
      },
    });

    this.performanceRecorder = new PerformanceRecorder({
      emitCustomEvent: (tag: string, payload: unknown): void => {
        this.emitCustomEvent(tag, payload);
      },
      onIssue: (_atUnixMs: number, _issue: PerformanceIssue): void => {
        this.trigger(SessionReplayTriggerReason.Performance);
      },
      lcpBudgetMs: this.extendedConfig.lcpBudgetMs,
      longTaskBudgetMs: this.extendedConfig.longTaskBudgetMs,
      slowRequestBudgetMs: this.extendedConfig.slowRequestBudgetMs,
      captureWebVitals: this.extendedConfig.captureWebVitals,
      getCurrentUrl: (): string => {
        return this.routeRecorder.getCurrentUrl();
      },
      /*
       * Built exactly as a click's selector is, blocked regions included:
       * the INP target must not describe what rrweb refuses to record.
       */
      describeTarget: (target: Element): string => {
        return this.clickRecorder.describeTarget(target);
      },
    });

    this.consoleRecorder = new ConsoleRecorder({
      emitCustomEvent: (tag: string, payload: unknown): void => {
        this.emitCustomEvent(tag, payload);
      },
      maskArgument: (value: string): string => {
        return this.masking.maskConsoleArgument(value);
      },
      ...(hasErrorSignals && {
        onErrorText: (atUnixMs: number, rawText: string): void => {
          this.customSignalDetector.notifyErrorText(rawText, atUnixMs);
        },
      }),
      onCapReached: (): void => {
        this.onSignalCapReached();
      },
      isSuspended: (): boolean => {
        return this.pausedForIdle;
      },
      onConsole: (_atUnixMs: number, _entry: RecordedConsoleEntry): void => {
        /*
         * Deliberately not a trigger. console.error is used for expected,
         * handled conditions on a great many sites; treating it as a failure
         * would upload most sessions and quietly undo the central bet.
         */
      },
    });

    this.routeRecorder = new RouteRecorder({
      emitCustomEvent: (tag: string, payload: unknown): void => {
        this.emitCustomEvent(tag, payload);
      },
      scrubUrl: (url: string): string => {
        return this.scrubUrl(url);
      },
      onCapReached: (): void => {
        this.onSignalCapReached();
      },
      isSuspended: (): boolean => {
        return this.pausedForIdle;
      },
      allowsPage: (kind: RecordedRoute["kind"]): boolean => {
        return this.allowsPage(kind);
      },
      onRouteChange: (atUnixMs: number, route: RecordedRoute): void => {
        this.chunker.countSignal("routeCount");
        /*
         * The destination, already scrubbed by RouteRecorder. This is what
         * turns the session header's routes[] column from "the URL of
         * whichever chunk happened to be first" into the list of pages the
         * user actually visited.
         */
        this.chunker.addRoute(route.to);
        this.frustrationDetector.notifyActivity(atUnixMs);
        /*
         * Matched on the page's own path, read now that it has changed: a
         * page signal is about the address the visitor is on, and only its
         * name is recorded.
         */
        this.customSignalDetector.notifyPage(
          CustomSignalDetector.pagePathsOf(this.windowRef.location),
          atUnixMs,
        );
        /* A new view: INP is measured per route, not per document. */
        this.performanceRecorder.noteRouteChange(route.from, route.to);
      },
      requestFullSnapshot: (): void => {
        this.takeFullSnapshot();
      },
    });

    this.frustrationDetector = new FrustrationDetector({
      emitCustomEvent: (tag: string, payload: unknown): void => {
        this.emitCustomEvent(tag, payload);
      },
      onSignal: (signal: FrustrationSignal): void => {
        this.onFrustrationSignal(signal);
      },
      /* The application's rules (its Frustration Signals page). */
      rules: this.extendedConfig.frustrationSignals,
    });

    this.customSignalDetector = new CustomSignalDetector({
      signals: this.extendedConfig.frustrationSignals.customSignals,
      onSignal: (hit: CustomSignalHit): void => {
        this.onCustomSignal(hit);
      },
    });

    this.clickRecorder = new ClickRecorder({
      emitCustomEvent: (tag: string, payload: unknown): void => {
        this.emitCustomEvent(tag, payload);
      },
      masking: this.masking,

      /*
       * The same list rrweb gets as blockSelector. Without it the click
       * label was the one thing that could carry text out of a region the
       * customer excluded from recording entirely.
       */
      blockSelectors: this.config.blockSelectors,
      onClick: (atUnixMs: number, _click: SessionReplayClickPayload): void => {
        // Not counted on a recording that holds none of the page it was on.
        if (!this.pausedByPage) {
          this.chunker.countSignal("clickCount");
        }

        this.noteUserActivity(atUnixMs);
      },
    });

    this.userInputListener = (): void => {
      this.noteUserActivity(Date.now());
    };

    this.visibilityListener = (): void => {
      const hidden: boolean = this.documentRef.visibilityState === "hidden";

      this.isHidden = hidden;

      /*
       * Disclosed in-band so the player can draw "tab in background" bands
       * and the inactivity map can tell a user who left from a page that
       * stalled.
       */
      const visibility: SessionReplayVisibilityPayload = {
        state: hidden ? "hidden" : "visible",
        atUnixMs: Date.now(),
      };

      this.emitVisibility(visibility);

      if (hidden) {
        this.onHidden();
      }
    };

    this.pageHideListener = (_event: PageTransitionEvent): void => {
      /*
       * EVERY pagehide seals this tab, persisted or not.
       *
       * persisted === true means the page is going into the back/forward
       * cache and MAY come back. It used to flush without isFinal to keep
       * the tab open for that return - but most cached pages never return:
       * the user closes the browser, and the browser evicts the cached
       * document without firing anything at all. That tab's last chunk
       * then stayed non-final forever, and because the server only calls a
       * session ended once EVERY tab has ended, one ordinary link click
       * away from a cache-eligible page kept the whole session "Recording
       * now" until the idle finalizer ran - the very bug the per-tab rule
       * exists to fix.
       *
       * A page that does come back is not reopened under the sealed tab: it
       * records on as a NEW tab (onBfcacheRestore), which is how the server
       * already sees a page reloaded or navigated back to without the cache.
       */
      this.flushTerminal(true);
    };

    this.pageShowListener = (event: PageTransitionEvent): void => {
      if (event.persisted !== true) {
        return;
      }

      this.onBfcacheRestore(event.timeStamp);
    };

    this.focusInListener = (event: Event): void => {
      const target: EventTarget | null = event.target;

      if (target && target instanceof Element) {
        this.masking.markIfSensitive(target);
      }
    };
  }

  /*
   * A Chunker is bound to one session's start time, so rotation builds a new
   * one rather than resetting the old one. The sink and the truncation
   * callback are re-created with it; both only ever touch `this`, so they
   * stay correct across rotations.
   */
  private createChunker(): Chunker {
    return new Chunker({
      sessionStartUnixMs: this.identity.sessionStartUnixMs,
      sink: (chunk: PendingChunk): void => {
        this.onChunkClosed(chunk);
      },
      onTruncated: (): void => {
        /*
         * The session hit the per-session chunk cap and has just sent its
         * disclosure chunk. Keeping rrweb running past this point costs the
         * customer's page CPU and memory to produce events that will never be
         * uploaded and nobody will ever watch. The disclosure chunk WAS the
         * final chunk, so there is nothing left to seal.
         */
        this.shutdown("chunk-cap", false);
      },
    });
  }

  /*
   * A per-session cap on console lines, errors, requests or routes was hit.
   * The module already put an in-band marker in the stream; the notice on
   * the envelope is what tells the viewer, before decoding anything, that
   * the rail is incomplete from here on.
   */
  private onSignalCapReached(): void {
    this.chunker.addFidelityNotice(
      SessionReplayFidelityNotice.SignalCapReached,
    );
  }

  private readonly visibilityListener: () => void;
  private readonly userInputListener: () => void;
  private readonly pageHideListener: (event: PageTransitionEvent) => void;
  private readonly pageShowListener: (event: PageTransitionEvent) => void;
  private readonly focusInListener: (event: Event) => void;

  /*
   * Offline mode. Recording never depends on the network; these only tell
   * the transport when to upload what it queued (online) and to have its
   * offline store open before a pagehide needs to write to it (offline).
   */
  private readonly onlineListener: () => void = (): void => {
    debugLog("browser-online", "Back online.", {
      queuedChunks: this.transport.getQueueDepth(),
    });

    this.transport.resume();
  };

  private readonly offlineListener: () => void = (): void => {
    debugLog("browser-offline", "Offline; recording continues.", {});

    this.transport.prepareForOffline();
  };

  public start(): void {
    if (this.started || this.stopped) {
      return;
    }

    const isSampled: boolean = SessionSampling.isSampled(
      this.identity.sessionId,
      this.config.samplePercentage,
    );

    this.isSampled = isSampled;

    /*
     * In Always mode the sample percentage is the ONLY thing that decides
     * whether a session is uploaded, so an unsampled session has no reachable
     * trigger. Not starting rrweb at all is both cheaper for the customer's
     * page and strictly better for their end user: nothing is recorded, so
     * there is no buffer of page content to leak.
     */
    if (
      this.config.captureTrigger === SessionReplayCaptureTrigger.Always &&
      !isSampled
    ) {
      this.startDecision = "not-sampled";
      this.stopped = true;

      const {
        sessionReplayDisabledDetail: disabledDetail,
        budgetResetsAt,
      }: ExtendedReplayConfig = this.extendedConfig;

      if (disabledDetail) {
        /*
         * No draw: the server lets no session of this application be
         * recorded now. What an earlier page kept offline stays there until
         * a page opens that may record: sent now, it would be refused and
         * lost.
         */
        debugWarn(
          "config-disabled",
          "The server says replay is off here. Only product analytics events are sent.",
          {
            disabledReason: budgetResetsAt
              ? SessionReplayDisabledReason.BudgetExhausted
              : SessionReplayDisabledReason.NotEnabledForApplication,
            disabledDetail: disabledDetail,
            budgetResetsAt: budgetResetsAt ?? "not-reported",
          },
        );
      } else {
        /*
         * The hardest no-op in the package to diagnose from outside: no
         * listener is installed, no chunk is built, no request is made, and
         * it looks exactly like a broken script tag. Sampling is
         * deterministic in the session id, so this is not bad luck the
         * customer can reload their way out of - the same session will never
         * be sampled.
         */
        debugWarn(
          "not-sampled",
          "Not selected by the sample percentage. Nothing is recorded.",
          {
            samplePercentage: this.config.samplePercentage,
            sessionId: this.identity.sessionId,
          },
        );

        /*
         * Nothing is recorded on THIS page, but an earlier, sampled page may
         * have been closed offline with a recording still queued. Uploading
         * it does not depend on this page's draw.
         */
        this.restoreOfflineChunks();
      }

      return;
    }

    this.started = true;
    this.isHidden = this.documentRef.visibilityState === "hidden";

    /*
     * The replay policy's page rules (issue #7502): a page they keep out of
     * recordings starts held, as one the page paused before the recorder
     * started does - everything armed, nothing observed - and its address
     * is named nowhere. Asked as an address change is (allowsPage): nothing
     * held yet, so the page is either recorded or held from here.
     */
    this.allowsPage("replaceState");

    /*
     * Captured once, here. Everything downstream that says "where did this
     * recording begin" reads it, and the answer has to KEEP being true after
     * the page navigates - which is why it is not re-read from
     * location.href, and why rotateSession re-captures it for the new
     * session rather than sharing this one.
     *
     * It also seeds routes[] with the landing page. Without it a session
     * that never navigates would report an empty route list while pageCount
     * said 0 - technically consistent, and useless for "which pages did this
     * person see".
     */
    this.beginAtCurrentPage();

    /*
     * A page load is itself activity. Without this seed a tab that loads and
     * is then never touched would be judged idle from epoch 0 and roll over
     * on its very first flush tick.
     */
    this.lastUserActivityUnixMs = Date.now();
    this.lastTouchedUnixMs = this.lastUserActivityUnixMs;

    /*
     * Marked BEFORE rrweb takes its first snapshot: a field must already be
     * in the sticky set when a show-password toggle can fire, not once rrweb
     * happens to call maskInputFn on it.
     */
    this.masking.markSensitiveFieldsIn(this.documentRef);

    this.detectFidelityNotices();

    const refreshRage: SessionReplayRefreshRageRule =
      this.extendedConfig.frustrationSignals.refreshRage;

    /*
     * Logged whether or not the rule is on, so switching it back on judges
     * the loads that came before as well.
     */
    const refreshRageCount: number = SessionId.recordPageLoad(
      this.windowRef.location.href,
      Date.now(),
      refreshRage.windowSeconds * 1000,
    );

    this.errorRecorder.start(this.windowRef);
    this.networkRecorder.start(this.windowRef);
    this.performanceRecorder.start(this.windowRef);
    this.consoleRecorder.start();
    this.routeRecorder.start(this.windowRef, !this.policyHolds);
    this.frustrationDetector.start(this.documentRef);
    this.customSignalDetector.start(this.documentRef);
    this.clickRecorder.start(this.documentRef);

    /*
     * Another tab rotating the shared session is learned about the moment
     * it happens, not on the next 15 s tick: the storage event fires in
     * every OTHER tab when the session key changes, which is exactly the tab
     * that must stop posting under an id its sibling just sealed. The same
     * subscription fires when a sibling removes the visitor id (its
     * revokeConsent), and the same path - maybeRotateSession, through
     * syncVisitorIdWithStorage - is what stops this tab stamping the
     * withdrawn id on anything it records from then on.
     */
    this.unsubscribeSessionChanges = SessionId.subscribeToSessionChanges(
      (): void => {
        this.maybeRotateSession(Date.now());
      },
      this.windowRef,
    );

    this.documentRef.addEventListener(
      "visibilitychange",
      this.visibilityListener,
    );

    /*
     * pagehide and visibilitychange ONLY. See the class comment: unload and
     * beforeunload would cost the customer their bfcache eligibility.
     */
    this.windowRef.addEventListener(
      "pagehide",
      this.pageHideListener as EventListener,
    );
    this.windowRef.addEventListener(
      "pageshow",
      this.pageShowListener as EventListener,
    );
    this.documentRef.addEventListener("focusin", this.focusInListener, {
      capture: true,
      passive: true,
    });

    /*
     * Passive and capture-phase: the recorder only notes THAT the user did
     * something, never what, and must never be the listener that delays a
     * scroll or a keystroke on the customer's page.
     */
    for (const type of USER_INPUT_EVENTS) {
      this.documentRef.addEventListener(type, this.userInputListener, {
        capture: true,
        passive: true,
      });
    }

    this.windowRef.addEventListener("online", this.onlineListener);
    this.windowRef.addEventListener("offline", this.offlineListener);

    /*
     * The page paused recording before the recorder started (a pause()
     * queued while the artifact loaded): everything above is armed, and
     * nothing is observed - no snapshot of a page it asked not to have
     * recorded - until resume() starts rrweb on what is on screen then.
     */
    if (this.pausedByPage) {
      this.pausedForIdle = true;
      this.idlePausedAtUnixMs = Date.now();
      this.idlePauseMarkerSent = false;
      this.idlePauseReason = "page";
    } else {
      this.startRrweb();
    }

    this.flushTimer = setInterval((): void => {
      this.onFlushTimer();
    }, SESSION_REPLAY_FLUSH_INTERVAL_MS);

    /*
     * A deterministically sampled session uploads from its first event, with
     * no failure required. Decided from the session id alone so the ingest
     * gate reaches the same answer.
     */
    if (isSampled) {
      this.trigger(SessionReplayTriggerReason.Sampled);
    }

    if (
      refreshRage.isEnabled &&
      SessionId.isRefreshRage(refreshRageCount, refreshRage.reloadCount)
    ) {
      this.frustrationDetector.reportRefreshRage(refreshRageCount, Date.now());
    }

    /* The page this load landed on, for the application's page signals. */
    this.customSignalDetector.notifyPage(
      CustomSignalDetector.pagePathsOf(this.windowRef.location),
      Date.now(),
    );

    /*
     * The single most useful line in this whole file.
     *
     * Under the default policy - OnErrorOrFrustration with a 0% sample - a
     * perfectly healthy recorder makes exactly ONE request per page load
     * (the config fetch) and never posts a chunk unless something goes
     * wrong. That is the entire design, and from a Network tab it is
     * indistinguishable from an installation that does not work, which is
     * why "I see no data going to OneUptime" is the most common report
     * against a recorder that is behaving perfectly.
     */
    debugLog(
      "recording",
      this.uploading
        ? "Recording and uploading."
        : "Recording into memory. Nothing uploads until a trigger fires - call OneUptimeReplay.captureSession() to force one.",
      {
        sessionId: this.identity.sessionId,
        tabId: this.identity.tabId,
        captureTrigger: this.config.captureTrigger,
        samplePercentage: this.config.samplePercentage,
        isSampled: isSampled,
        consentMode: this.config.consentMode,
        consentState: this.consent.getState(),
        uploading: this.uploading,
        isTargeted: this.extendedConfig.isTargeted,
      },
    );

    /*
     * A dashboard user asked for this end user's next session by name.
     * Same reason as an explicit captureSession() call - a human decided -
     * so it shares the Manual label. It is a TRIGGER, not an override:
     * consent and the transport kill switch still gate the upload.
     */
    if (this.extendedConfig.isTargeted) {
      this.trigger(SessionReplayTriggerReason.Manual);
    }

    this.replayEarlyErrors();

    this.startDecision = this.uploading
      ? "recording-and-uploading"
      : "recording-into-memory";

    this.restoreOfflineChunks();
  }

  /*
   * Offline mode: upload what an earlier page of this application recorded
   * and could not send before it was closed. Only once uploading is allowed
   * - those chunks are end-user content like any other, and a consent the
   * page has not (yet) given this time is not a consent to send them - so a
   * RequireExplicit page does this from grantConsent() instead.
   */
  private restoreOfflineChunks(): void {
    if (!this.consent.isUploadAllowed()) {
      return;
    }

    void this.transport.restorePersisted().catch((): void => {
      /* Best effort; never an unhandled rejection on the host page. */
    });
  }

  /*
   * Replay whatever the loader stub's pre-load buffer caught, through the
   * SAME masking, scrubbing, counting and trigger path a live error takes
   * — which is the entire reason the stub buffers raw records instead of
   * acting on them: the stub has no masking code and must never decide
   * what leaves the page. Runs at the very end of start(), so a trigger
   * fired by a replayed startup crash finds a fully armed recorder with
   * rrweb's first snapshot already in the buffer.
   */
  private replayEarlyErrors(): void {
    const records: Array<EarlyErrorRecord> = this.earlyErrors;
    this.earlyErrors = [];

    for (const record of records) {
      const error: RecordedError = {
        kind: record.kind,
        message: record.message,
        ...(record.source !== undefined ? { source: record.source } : {}),
        ...(record.lineNumber !== undefined
          ? { lineNumber: record.lineNumber }
          : {}),
        ...(record.columnNumber !== undefined
          ? { columnNumber: record.columnNumber }
          : {}),
        ...(record.stack !== undefined ? { stack: record.stack } : {}),
      };

      this.errorRecorder.record(error, record.atUnixMs);
    }
  }

  private startRrweb(): void {
    const maskingOptions: {
      maskAllInputs: boolean;
      maskInputOptions: Readonly<MaskInputOptionsShape>;
      maskTextClass: string;
      maskTextSelector: string;
      ignoreClass: string;
    } = this.masking.getRrwebMaskingOptions();

    const stop: (() => void) | undefined = record<RrwebEvent>({
      emit: (event: RrwebEvent, isCheckout?: boolean): void => {
        this.onRrwebEvent(event, isCheckout === true);
      },

      /*
       * One seek anchor per minute. Independent of the flush interval on
       * purpose - the chunk boundary follows the isCheckout flag rather than
       * a matching timer, which is the only construction that guarantees a
       * chunk opens on a snapshot.
       */
      checkoutEveryNms: SESSION_REPLAY_CHECKOUT_INTERVAL_MS,

      maskAllInputs: maskingOptions.maskAllInputs,
      maskInputOptions: maskingOptions.maskInputOptions,
      maskTextClass: maskingOptions.maskTextClass,
      ignoreClass: maskingOptions.ignoreClass,

      /*
       * An empty selector string is not the same as no selector: rrweb hands
       * it to querySelector, which throws on "". In MaskAllText mode this is
       * "*", which is how rrweb 2.1.1 expresses mask-every-text-node - there
       * is no maskAllText option. See Masking.getMaskTextSelector.
       */
      ...(maskingOptions.maskTextSelector
        ? { maskTextSelector: maskingOptions.maskTextSelector }
        : {}),
      ...(this.config.blockSelectors.length > 0
        ? { blockSelector: this.config.blockSelectors.join(",") }
        : {}),

      maskInputFn: this.masking.maskInput,
      maskTextFn: this.masking.maskText,

      blockClass: "oneuptime-block",

      inlineStylesheet: true,

      /*
       * inlineImages and collectFonts would multiply the payload by a large
       * factor for marginal fidelity, and inlined images can carry end-user
       * content (an uploaded avatar, a generated document preview).
       */
      inlineImages: false,
      collectFonts: false,

      recordCanvas: this.config.recordCanvas,

      /*
       * Cross-origin iframes require injecting the recorder into the child
       * frame. Keeping a payment provider's frame a black box is a feature,
       * not a gap.
       */
      recordCrossOriginIframes: false,

      slimDOMOptions: {
        script: true,
        comment: true,
        headFavicon: true,
        headWhitespace: true,
        headMetaSocial: true,
        headMetaRobots: true,
        headMetaHttpEquiv: true,
        headMetaVerification: true,
      },

      /*
       * The cadences come from the shared constants rather than being
       * written here, because the player has to know them: the stage
       * draws its cursor transition to be exactly one mousemove sample
       * long (advertised as the "mousemove-50ms" capability on chunk 0),
       * and a number typed here would drift from it unnoticed. rrweb keeps
       * one position per mousemove window (trailing edge dropped) and one
       * scroll sample per window (leading and trailing), so both are a
       * hard ceiling on the event rate, not an average.
       *
       * Input sampling listens to every input event so typing plays back
       * as typing; "last" only heard change events, and a typed value
       * appeared as one snap on blur or Enter. Masked fields still cost a
       * single event per typing run: the mask is constant-width and rrweb
       * drops a repeated identical value before it reaches emit. The 250 ms
       * timestamp quantisation in sanitiseEvent is what keeps the
       * per-keystroke events free of the inter-keystroke timing channel.
       */
      sampling: {
        mousemove: SESSION_REPLAY_MOUSEMOVE_SAMPLE_MS,
        mouseInteraction: true,
        scroll: SESSION_REPLAY_SCROLL_SAMPLE_MS,
        input: SESSION_REPLAY_INPUT_SAMPLING,
      },

      /*
       * An exception thrown inside rrweb must not surface on the customer's
       * page. Returning true tells rrweb we have handled it; the recording
       * degrades instead of the host application breaking - but no longer
       * silently, see onRrwebError.
       */
      errorHandler: (error: unknown): boolean => {
        this.onRrwebError(error);
        return true;
      },
    });

    if (stop === undefined) {
      /*
       * rrweb declines to start rather than throwing (no document, an
       * environment it cannot serialise). Nothing downstream works after
       * this: no snapshot, no events, no chunks, no custom events.
       */
      debugWarn(
        "rrweb-did-not-start",
        "rrweb declined to start; no DOM will be captured.",
      );
    }

    this.stopRrweb = stop === undefined ? null : stop;
  }

  /*
   * rrweb's own errorHandler. Used to swallow every failure with no counter
   * and no notice, so a mutation observer or serializer failure produced a
   * replay that froze mid-session while the envelope claimed full fidelity,
   * and support could not tell a frozen page from a broken recorder.
   *
   * Now: counted, named once in the diagnostics (the error's NAME only,
   * never its message, which can quote page content), a fresh checkout
   * scheduled so playback can recover past the point the node ids went
   * stale, and a fidelity notice once it is clearly not a one-off.
   */
  private onRrwebError(error: unknown): void {
    this.rrwebErrorCount++;

    if (this.rrwebErrorCount === 1) {
      debugWarn(
        "rrweb-error",
        "rrweb reported an internal error; the recording may skip or freeze around this point.",
        { name: Recorder.errorName(error) },
      );
    }

    if (this.rrwebErrorCount === RRWEB_ERROR_NOTICE_THRESHOLD) {
      this.chunker.addFidelityNotice(RECORDER_ERROR_NOTICE);
    }

    const now: number = Date.now();

    if (
      now - this.lastRrwebErrorCheckoutAtMs >=
      RRWEB_ERROR_CHECKOUT_INTERVAL_MS
    ) {
      this.lastRrwebErrorCheckoutAtMs = now;

      /*
       * Deferred: the handler runs inside rrweb's own observer callback,
       * and asking it to snapshot from in there would re-enter the code
       * that just failed.
       */
      setTimeout((): void => {
        this.takeFullSnapshot();
      }, 0);
    }
  }

  private static errorName(error: unknown): string {
    if (error && typeof error === "object") {
      const name: unknown = (error as Record<string, unknown>)["name"];

      if (typeof name === "string" && name) {
        return name;
      }
    }

    return "Error";
  }

  public getRrwebErrorCount(): number {
    return this.rrwebErrorCount;
  }

  /*
   * The hot path. Order matters: sanitise before anything else sees the
   * event, so nothing downstream - not the buffer, not a test double, not a
   * future plugin - can observe unmasked content.
   */
  private onRrwebEvent(event: RrwebEvent, isCheckout: boolean): void {
    if (this.stopped) {
      return;
    }

    /*
     * DomContentLoaded / Load carry nothing the player uses, and on a page
     * still parsing they arrive BEFORE the first snapshot - where the
     * chunker would take them for content and deny chunk 0 its seek anchor.
     * Not counted as dropped: nothing replayable was lost.
     */
    if (
      event &&
      (event.type === EVENT_TYPE_DOM_CONTENT_LOADED ||
        event.type === EVENT_TYPE_LOAD)
    ) {
      return;
    }

    const sanitised: RrwebEvent | null = this.sanitiseEvent(event);

    if (!sanitised) {
      this.droppedEvents++;
      return;
    }

    this.notifyDetectorsOf(sanitised);

    let json: string = "";

    try {
      /*
       * `%`, `&` and `http/` go out escaped so a web application firewall
       * cannot decode a line break out of the payload, or find an HTTP
       * version in it, and read the chunk as a smuggled request line. Done
       * here, once, rather than in the transport, so every byte count
       * below is the wire's.
       */
      json = SessionReplayWireEncoding.escapeJson(JSON.stringify(sanitised));
    } catch {
      /*
       * A non-serialisable event cannot be uploaded, and guessing at a
       * repair would put unvalidated content on the wire.
       */
      this.droppedEvents++;
      return;
    }

    const buffered: BufferedEvent = {
      json: json,

      /*
       * UTF-8 bytes, not UTF-16 code units. Every downstream limit - the
       * chunk flush threshold, the 2 MiB request cap, the keepalive quota -
       * is counted in bytes, so a non-ASCII page's nominal 256 KB chunk used
       * to be up to 3x that on the wire.
       */
      bytes: utf8ByteLength(json),
      timestampMs:
        typeof sanitised.timestamp === "number"
          ? sanitised.timestamp
          : Date.now(),
      isCheckout: isCheckout,
      type: sanitised.type,
    };

    /*
     * The first snapshot is the moment rrweb starts accepting custom
     * events; everything queued before it goes in now, directly behind it,
     * so a startup crash caught by the loader lands in the stream after all.
     * Flushed AFTER this event is routed so the snapshot precedes them.
     */
    const isFirstSnapshot: boolean =
      !this.hasSeenFullSnapshot && sanitised.type === EVENT_TYPE_FULL_SNAPSHOT;

    if (isFirstSnapshot) {
      this.hasSeenFullSnapshot = true;
    }

    if (this.uploading && this.hasSentFinalChunk) {
      /*
       * Recorded after this tab's session was sealed: on a closed tab that
       * is the visibility event the browser dispatches after pagehide, and
       * whatever rrweb's observers report while the document is torn down.
       * Feeding the chunker would let a size or checkout boundary close a
       * chunk behind the seal, so the event goes nowhere. Counted, so that
       * if the page ever comes back (a bfcache restore, which records on as
       * a new tab) the next chunk discloses the loss rather than hiding it.
       *
       * Not after an idle seal: nothing is lost there. The session is over,
       * and the next one opens on a snapshot of its own.
       */
      if (!this.sealedForIdle) {
        this.droppedEvents++;
      }
    } else if (this.uploading) {
      this.chunker.add(buffered);

      /*
       * A hidden tab may be about to go away, and a terminal flush can
       * only carry a keepalive-sized body. Flushing early through the
       * ordinary path while the page is still alive keeps what is left for
       * pagehide small enough to send in one keepalive request.
       */
      if (
        this.isHidden &&
        this.chunker.getOpenByteSize() >= KEEPALIVE_PAYLOAD_BUDGET_BYTES
      ) {
        this.chunker.close(false);
      }
    } else {
      this.buffer.push(buffered);

      if (this.buffer.hasOverflowed()) {
        this.chunker.addFidelityNotice(
          SessionReplayFidelityNotice.BufferOverflow,
        );
      }

      /*
       * The buffer lost incremental events to its byte cap and asks for a
       * new checkout, so the damaged segment becomes evictable whole and
       * the pre-roll is intact again from the next snapshot on.
       */
      if (this.buffer.needsFreshCheckout()) {
        this.scheduleFreshCheckout();
      }
    }

    if (isFirstSnapshot) {
      /*
       * Deferred a tick: rrweb emits the snapshot from inside init() and
       * only THEN marks itself as recording, so a custom event pushed from
       * here, synchronously, would still be refused.
       */
      setTimeout((): void => {
        this.flushPendingCustomEvents();
      }, 0);
    }
  }

  private sanitiseEvent(event: RrwebEvent): RrwebEvent | null {
    if (!event || typeof event.type !== "number") {
      return null;
    }

    const data: Record<string, unknown> =
      event.data && typeof event.data === "object" ? event.data : {};

    if (event.type === EVENT_TYPE_META) {
      const href: unknown = data["href"];

      if (typeof href === "string") {
        data["href"] = this.scrubUrl(href);
      }

      return event;
    }

    if (event.type === EVENT_TYPE_FULL_SNAPSHOT) {
      /*
       * A fresh snapshot means the DOM may be entirely new, so anything
       * sensitive in it has to be marked before the next mutation arrives.
       * The snapshot's own attributes (alt, title, aria-label, hrefs, the
       * value of an emptied field...) go through the masking walk here:
       * rrweb has no hook for them.
       */
      this.rescanSensitiveFields(true);
      this.masking.sanitiseEventData(data);
      return event;
    }

    if (event.type !== EVENT_TYPE_INCREMENTAL) {
      return event;
    }

    const source: unknown = data["source"];

    if (source === SOURCE_MUTATION) {
      this.sanitiseMutation(data);
      this.masking.sanitiseEventData(data);
      this.rescanSensitiveFields(false);
      return event;
    }

    if (source === SOURCE_INPUT) {
      /*
       * A masked field still leaks inter-keystroke timing, which is a
       * published side channel for inferring what was typed. Quantising the
       * timestamp removes the signal; 250 ms buckets keep playback looking
       * like typing.
       */
      event.timestamp = CommonMasking.quantiseTimestamp(event.timestamp);
      return event;
    }

    return event;
  }

  /*
   * Strip attribute mutations that would expose a sticky sensitive field.
   *
   * This is where the show-password toggle is neutralised: rrweb has no hook
   * for filtering an attribute mutation, so the suppression has to happen on
   * the emitted event, resolving the mutation's node id back through rrweb's
   * own mirror.
   */
  private sanitiseMutation(data: Record<string, unknown>): void {
    const attributes: unknown = data["attributes"];

    if (!Array.isArray(attributes) || attributes.length === 0) {
      return;
    }

    const kept: Array<unknown> = [];

    for (const entry of attributes) {
      if (!entry || typeof entry !== "object") {
        continue;
      }

      const mutation: Record<string, unknown> = entry as Record<
        string,
        unknown
      >;
      const id: unknown = mutation["id"];
      const values: unknown = mutation["attributes"];

      if (typeof id !== "number" || !values || typeof values !== "object") {
        kept.push(entry);
        continue;
      }

      const node: Node | null = this.getNodeById(id);

      const sanitised: Record<string, unknown> | null =
        this.masking.sanitiseAttributeMutation(
          node,
          values as Record<string, unknown>,
        );

      if (sanitised === null) {
        continue;
      }

      mutation["attributes"] = sanitised;
      kept.push(mutation);
    }

    data["attributes"] = kept;
  }

  private getNodeById(id: number): Node | null {
    try {
      const mirror: { getNode: (nodeId: number) => Node | null } =
        record.mirror;

      return mirror.getNode(id);
    } catch {
      return null;
    }
  }

  private rescanSensitiveFields(force: boolean): void {
    const now: number = Date.now();

    if (
      !force &&
      now - this.lastSensitiveScanAtMs < SENSITIVE_RESCAN_INTERVAL_MS
    ) {
      return;
    }

    this.lastSensitiveScanAtMs = now;
    this.masking.markSensitiveFieldsIn(this.documentRef);
  }

  private notifyDetectorsOf(event: RrwebEvent): void {
    if (event.type !== EVENT_TYPE_INCREMENTAL) {
      return;
    }

    /*
     * Only the sources a person produces (USER_INPUT_SOURCES). Mutation is
     * the clearest case of the rest - a page with a carousel or a polling
     * widget mutates forever with nobody at the keyboard - but a scroll,
     * an input value, a style change or a canvas frame can all come from
     * the page alone too, and counting them kept the idle clocks from ever
     * running. Keys, the wheel and touches reach noteUserActivity through
     * USER_INPUT_EVENTS instead.
     */
    const source: unknown = event.data["source"];

    if (typeof source === "number" && USER_INPUT_SOURCES.has(source)) {
      this.noteUserActivity(
        typeof event.timestamp === "number" ? event.timestamp : Date.now(),
      );
      return;
    }

    if (source !== SOURCE_MUTATION) {
      return;
    }

    /*
     * rrweb's mutation observer doubles as the dead-click detector's "did the
     * page do anything" source, which is why the detector does not install a
     * second document-wide MutationObserver of its own.
     */
    this.frustrationDetector.notifyActivity(
      typeof event.timestamp === "number" ? event.timestamp : Date.now(),
    );
  }

  /*
   * The end user did something: the idle rollover's clock, and on a tab the
   * rollover sealed, the cue to start the next session.
   *
   * It can also be the first thing after a session that has ALREADY gone
   * idle without the flush tick noticing yet - the user back within one
   * tick of the window closing, or a laptop woken from sleep whose mouse
   * moved before its timers caught up. That activity is the next session's.
   * The expired one is sealed here, at the activity before, so neither this
   * event nor the absence before it lands in the session that ended.
   */
  private noteUserActivity(atUnixMs: number): void {
    const previousUnixMs: number = this.lastUserActivityUnixMs;

    /*
     * Never backwards. The click recorder dates a click when it sees it,
     * and rrweb then reports the same click - and batches mouse moves - with
     * timestamps that can be a little earlier.
     */
    if (atUnixMs > previousUnixMs) {
      this.lastUserActivityUnixMs = atUnixMs;

      if (
        !this.sealedForIdle &&
        this.started &&
        !this.stopped &&
        previousUnixMs > 0 &&
        atUnixMs - previousUnixMs >= SESSION_REPLAY_IDLE_ROLLOVER_MS &&
        SessionId.isActivityAfterIdleExpiry(atUnixMs)
      ) {
        this.sealForIdle(previousUnixMs);
      }
    }

    /*
     * Paused by the page: the visitor is using it, on a part it does not
     * record. Their input keeps the session alive (above) and wakes nothing.
     */
    if (this.pausedByPage) {
      return;
    }

    if (this.sealedForIdle) {
      this.scheduleWakeFromIdle();
    } else if (this.pausedForIdle) {
      this.scheduleResumeFromIdlePause();
    }
  }

  /*
   * Deferred a tick, like the wake from an idle seal: resuming takes a full
   * snapshot, and the input that asked for it is still being dispatched -
   * the page's own handlers run first, so the snapshot shows what that
   * input did. Coalesced: the mouse coming back is dozens of events.
   */
  private scheduleResumeFromIdlePause(): void {
    if (this.resumeFromIdlePauseScheduled) {
      return;
    }

    this.resumeFromIdlePauseScheduled = true;

    setTimeout((): void => {
      this.resumeFromIdlePauseScheduled = false;
      this.resumeFromIdlePause();
    }, 0);
  }

  /*
   * Stop capturing: nobody has touched the page for the pause window.
   *
   * In this order. The page's web vitals as a hidden tab would report them,
   * then the idle-paused marker - both while rrweb can still put them in
   * the stream - then the open chunk goes out through the ordinary path
   * (the page is alive), and only then does rrweb stop. So the last thing
   * the recording holds before the stretch nobody recorded says so, and
   * the session ends there if the user never comes back: every seal dates
   * itself no later than the footage (getRecordingEndUnixMs).
   *
   * A recorder holding its pre-roll in memory has nothing to mark and
   * nothing to send; its buffer is dropped instead, because a trigger once
   * the user is back must not upload minutes-old footage in front of a
   * snapshot taken after an unrecorded gap.
   */
  private maybePauseForIdle(nowUnixMs: number): void {
    if (this.pausedForIdle || this.stopped || !this.started) {
      return;
    }

    if (
      this.lastUserActivityUnixMs <= 0 ||
      nowUnixMs - this.lastUserActivityUnixMs < SESSION_REPLAY_IDLE_PAUSE_MS
    ) {
      return;
    }

    const idleSinceUnixMs: number = this.lastUserActivityUnixMs;

    this.pauseCapture(nowUnixMs, idleSinceUnixMs, false);

    debugLog(
      "recording-paused-idle",
      "Nobody has touched the page for 5 minutes, so recording paused. Nothing is captured or uploaded until the next key, click, scroll or touch.",
      {
        sessionId: this.identity.sessionId,
        idleForMs: Math.max(0, nowUnixMs - idleSinceUnixMs),
      },
    );
  }

  /*
   * The steps of a pause, shared by the idle pause and the page's pause().
   * The paused marker says which it was (`reason`), so the player can tell
   * a page that paused itself from a visitor who walked away.
   */
  private pauseCapture(
    nowUnixMs: number,
    idleSinceUnixMs: number,
    isPageAsking: boolean,
  ): void {
    const canMark: boolean =
      this.uploading && !this.hasSentFinalChunk && !this.sealedForIdle;

    if (canMark) {
      this.performanceRecorder.finaliseVitalsNow();

      const paused: SessionReplayIdlePausedPayload = {
        idleSinceUnixMs: idleSinceUnixMs,
        pausedAtUnixMs: nowUnixMs,
      };

      if (isPageAsking) {
        paused.reason = "page";
      }

      this.emitCustomEvent(SessionReplayCustomEventTag.IdlePaused, paused);
      this.chunker.close(false);
    }

    this.pausedForIdle = true;
    this.idlePausedAtUnixMs = nowUnixMs;
    this.idlePauseMarkerSent = canMark;
    this.idlePauseReason = isPageAsking ? "page" : undefined;
    this.buffer.clear();
    this.pendingCustomEvents = [];
    this.stopObservingPage();
  }

  /*
   * The page asks for recording to pause: what is on screen from now on is
   * not to be recorded. The open chunk goes out with a paused marker at its
   * end, rrweb stops, and nothing - no DOM, input, request, console line,
   * error, click or signal - is captured until resume(). The session stays
   * open; the visitor's input keeps it alive and resumes nothing.
   *
   * Before start() it is remembered, and start() begins paused: everything
   * is armed, nothing observed (see start()). A recorder already paused for
   * idle simply becomes held by the page as well.
   */
  public pause(): void {
    if (this.stopped || this.pageAskedPause) {
      return;
    }

    this.pageAskedPause = true;

    debugLog("recording-paused-page", "The page paused recording.", {
      sessionId: this.identity.sessionId,
    });

    this.hold();
  }

  /*
   * Hold capture for the page: the page's pause(), or the replay policy on
   * a page it keeps out. Holding what is already held changes nothing.
   */
  private hold(): void {
    if (this.pausedByPage) {
      return;
    }

    this.pausedByPage = true;

    if (!this.started || this.pausedForIdle) {
      return;
    }

    const nowUnixMs: number = Date.now();

    this.pauseCapture(nowUnixMs, nowUnixMs, true);
  }

  /*
   * The page lets recording go on: the same session, opening on a fresh
   * snapshot of what is on screen now, with the resumed marker behind it -
   * exactly as an idle pause ends. A session that ended while it was paused
   * (the idle window ran out) starts the next one instead, as the visitor's
   * return after an idle seal does.
   */
  public resume(): void {
    if (!this.pageAskedPause) {
      return;
    }

    this.pageAskedPause = false;

    debugLog("recording-resumed-page", "The page resumed recording.", {
      sessionId: this.identity.sessionId,
    });

    this.release();
  }

  /*
   * Let capture go on, once nothing holds it: a page the replay policy keeps
   * out stays unrecorded whatever the page's resume() says, and the page's
   * own pause() outlasts the policy.
   */
  private release(): void {
    if (this.pageAskedPause || this.policyHolds || !this.pausedByPage) {
      return;
    }

    this.pausedByPage = false;

    if (this.stopped || !this.started) {
      return;
    }

    if (this.sealedForIdle) {
      this.wakeFromIdle();
      return;
    }

    this.resumeFromIdlePause();
  }

  // May a recording hold the page now at the address (issue #7502)?
  private isPageRecorded(): boolean {
    return isSessionReplayPageRecorded(
      this.extendedConfig.pageRules,
      CustomSignalDetector.pagePathsOf(this.windowRef.location),
    );
  }

  /*
   * The address changed (RouteRecorder asks before it reads it): may the
   * recording name the page now there?
   *
   * Not when the replay policy keeps it out. Capture is held there and then,
   * inside the history call or the popstate listener that told us - so
   * rrweb stops before the router draws the page, and what it was about to
   * observe of it is dropped with it.
   *
   * Not yet when the policy records it but held the page before: the router
   * has not drawn it yet, and the snapshot capture goes on with must be of
   * this page, not of the one the policy kept out (schedulePolicyRelease).
   */
  private allowsPage(kind: RecordedRoute["kind"]): boolean {
    if (this.isPageRecorded()) {
      if (this.policyHolds) {
        this.schedulePolicyRelease(kind);
        return false;
      }

      return true;
    }

    if (!this.policyHolds) {
      this.policyHolds = true;

      debugLog(
        "recording-paused-page-rule",
        "The replay policy does not record this page; recording paused.",
        { sessionId: this.identity.sessionId },
      );

      this.hold();
    }

    return false;
  }

  /*
   * Recording goes on, on a page the policy records, once the router has
   * drawn it: after the next frame, then one task, as the route's own
   * snapshot waits (RouteRecorder.deferSnapshot) - and only if the page is
   * still one it records then. The route to it is recorded behind the
   * fresh snapshot, from the last page the recording held. A burst of
   * address changes schedules one release each; the first to find the
   * page recorded lets go, and the others find nothing held.
   */
  private schedulePolicyRelease(kind: RecordedRoute["kind"]): void {
    const releaseNow: () => void = (): void => {
      setTimeout((): void => {
        if (!this.policyHolds || this.stopped || !this.isPageRecorded()) {
          return;
        }

        this.policyHolds = false;
        this.release();

        // A session that began on a page the policy kept out begins here.
        if (!this.entryUrl) {
          this.entryUrl = this.scrubUrl(this.windowRef.location.href);
        }

        this.routeRecorder.handle(kind, this.windowRef, true);
      }, 0);
    };

    try {
      this.windowRef.requestAnimationFrame(releaseNow);
    } catch {
      releaseNow();
    }
  }

  /*
   * Where a new recording begins: chunk 0 carries it as meta.entryUrl, and
   * routes[] starts with it. Nothing while the replay policy keeps the page
   * out of recordings: the first page it records begins the recording then
   * (schedulePolicyRelease).
   */
  private beginAtCurrentPage(): void {
    this.entryUrl = this.policyHolds
      ? ""
      : this.scrubUrl(this.windowRef.location.href);

    if (this.entryUrl) {
      this.chunker.addRoute(this.entryUrl);
    }
  }

  public isPausedByPage(): boolean {
    return this.pausedByPage;
  }

  /*
   * The user is back inside the idle window: the same session, the same
   * tab, the next chunk index, opening on a fresh snapshot - rrweb starting
   * takes one - with the idle-resumed marker straight behind it, so the
   * player can tell the stretch it skips from footage in which nothing
   * happened.
   *
   * Not on a tab sealed for idle: there the session ended, and the wake
   * (wakeFromIdle) starts the next one, through switchSession, which
   * resumes capture itself.
   */
  private resumeFromIdlePause(): void {
    if (!this.pausedForIdle || this.stopped || !this.started) {
      return;
    }

    if (this.sealedForIdle) {
      return;
    }

    const nowUnixMs: number = Date.now();
    const pausedAtUnixMs: number = this.idlePausedAtUnixMs;
    const owesResumeMarker: boolean = this.idlePauseMarkerSent;
    const pauseReason: SessionReplayPauseReason | undefined =
      this.idlePauseReason;

    this.resumeObservingPage();

    if (owesResumeMarker && this.uploading && !this.hasSentFinalChunk) {
      const resumed: SessionReplayIdleResumedPayload = {
        pausedAtUnixMs: pausedAtUnixMs,
        resumedAtUnixMs: Math.max(pausedAtUnixMs, nowUnixMs),
      };

      if (pauseReason) {
        resumed.reason = pauseReason;
      }

      this.emitCustomEvent(SessionReplayCustomEventTag.IdleResumed, resumed);

      /*
       * Input only reaches a visible page, so a stream that last said
       * "hidden" is told otherwise here rather than at the next tab switch.
       */
      if (this.lastRecordedVisibility === "hidden" && !this.isHidden) {
        this.emitVisibility({ state: "visible", atUnixMs: nowUnixMs });
      }
    }

    debugLog("recording-resumed", "The user is back; recording resumed.", {
      sessionId: this.identity.sessionId,
      pausedForMs: Math.max(0, nowUnixMs - pausedAtUnixMs),
    });
  }

  /*
   * rrweb off and on. Stopping it is the point of the pause - an
   * unattended tab whose page mutates on its own otherwise pays for every
   * mutation and for a full serialisation every minute, for nothing - and
   * starting it again takes the full snapshot the next footage opens on.
   */
  private stopObservingPage(): void {
    if (!this.stopRrweb) {
      return;
    }

    try {
      this.stopRrweb();
    } catch {
      /* rrweb's teardown must not throw into the host page. */
    }

    this.stopRrweb = null;
  }

  /*
   * Returns true when it started rrweb - and so already took the snapshot
   * a caller opening a new recording would otherwise ask for.
   */
  private resumeObservingPage(): boolean {
    /*
     * Held by the page: a rotation, an adopted sibling session or a page
     * back from the back/forward cache changes which session the footage
     * belongs to, but still records none of it until resume(). rrweb is
     * not running, so the snapshot a caller takes instead does nothing.
     */
    if (!this.pausedForIdle || this.pausedByPage) {
      return false;
    }

    this.pausedForIdle = false;
    this.idlePauseMarkerSent = false;
    this.idlePauseReason = undefined;

    if (this.stopRrweb) {
      return false;
    }

    this.startRrweb();

    return this.stopRrweb !== null;
  }

  /*
   * Every visibility marker goes through here, so the resume knows what the
   * stream last said.
   */
  private emitVisibility(visibility: SessionReplayVisibilityPayload): void {
    if (this.pausedForIdle || this.stopped) {
      return;
    }

    this.lastRecordedVisibility = visibility.state;
    this.emitCustomEvent(SessionReplayCustomEventTag.Visibility, visibility);
  }

  /*
   * Deferred a tick rather than run here: activity is reported from inside
   * rrweb's emit callback, and starting a session takes a full snapshot,
   * which must not re-enter rrweb from within its own emit. The event that
   * woke the tab is not lost to anything that matters - it happened before
   * the new session's first snapshot, so that snapshot shows its result.
   */
  private scheduleWakeFromIdle(): void {
    if (this.wakeFromIdleScheduled) {
      return;
    }

    this.wakeFromIdleScheduled = true;

    setTimeout((): void => {
      this.wakeFromIdleScheduled = false;
      this.wakeFromIdle();
    }, 0);
  }

  /*
   * Start the next session on a tab the idle rollover sealed.
   *
   * Through maybeRotateSession, told the user is back: storage holds either
   * the session this tab sealed, which is idle and rotates, or one a sibling
   * tab already started, which is adopted - so one browser does not mint two
   * sessions for one return. Should storage instead hold this tab's own id
   * as a LIVE session (a sibling still running an older recorder touched it
   * after the seal), this tab's part of it is sealed and stays sealed, so it
   * records on as a new tab, as a page restored from the back/forward cache
   * does.
   */
  private wakeFromIdle(): void {
    if (!this.sealedForIdle || this.stopped || !this.started) {
      return;
    }

    const now: number = Date.now();

    this.maybeRotateSession(now, true);

    if (!this.sealedForIdle || this.consent.isRevoked()) {
      return;
    }

    if (SessionId.readStoredSessionId() !== this.identity.sessionId) {
      return;
    }

    const tabId: string = SessionId.rotateTabId();

    SessionId.resetChunkIndex(tabId);

    this.identity = { ...this.identity, tabId: tabId };
    this.customEventsInChunk = 0;
    this.customEventsDroppedInChunk = 0;
    this.customSignalsInChunk = 0;

    this.recordOnInSameSession(now);
  }

  private onFrustrationSignal(signal: FrustrationSignal): void {
    /*
     * A rage or dead click on a part of the page the page asked not to be
     * recorded: not counted against a recording that holds none of it.
     */
    if (this.pausedByPage) {
      return;
    }

    if (signal.kind === "rage-click") {
      this.chunker.countSignal("rageClickCount");
    } else if (signal.kind === "dead-click") {
      this.chunker.countSignal("deadClickCount");
    } else if (signal.kind === "error-click") {
      this.chunker.countSignal("errorClickCount");
    } else {
      this.chunker.countSignal("refreshRageCount");
    }

    this.trigger(SessionReplayTriggerReason.Frustration);
  }

  /*
   * One of the application's own signals. Marked on the timeline and
   * counted on the chunk like the built-in four; one that counts as
   * frustration also starts an upload under "On error or frustration",
   * exactly as a rage click does. Nothing while paused for idle, like
   * track(): a background error on an unattended tab is not something the
   * visitor went through.
   */
  private onCustomSignal(hit: CustomSignalHit): void {
    if (this.stopped || this.pausedForIdle) {
      return;
    }

    if (
      this.customSignalsInChunk >=
      SESSION_REPLAY_MAX_CUSTOM_SIGNAL_EVENTS_PER_CHUNK
    ) {
      return;
    }

    this.customSignalsInChunk++;

    const payload: SessionReplayCustomSignalPayload = {
      name: hit.name,
      trigger: hit.trigger,
      isFrustration: hit.isFrustration,
      atUnixMs: hit.atUnixMs,
    };

    if (hit.x !== undefined && hit.y !== undefined) {
      payload.x = hit.x;
      payload.y = hit.y;
    }

    this.emitCustomEvent(SessionReplayCustomEventTag.CustomSignal, payload);
    this.chunker.countCustomSignal(hit.name, hit.isFrustration);

    if (hit.isFrustration) {
      this.trigger(SessionReplayTriggerReason.Frustration);
    }
  }

  /*
   * Something worth keeping happened. The first reason wins: a session that
   * rage-clicked and then threw is more usefully labelled by what happened
   * first, and re-labelling would make the reason non-deterministic across
   * chunks.
   */
  public trigger(reason: SessionReplayTriggerReason): void {
    if (this.stopped) {
      return;
    }

    /*
     * Nobody is at the page. A background poll's 5xx or a long task on an
     * unattended tab says nothing about what the user went through, and
     * labelling the session with it - or starting an upload of footage
     * that ended minutes before it - would. A person asking (Manual) still
     * counts; captureSession() resumes capture before it gets here.
     */
    /*
     * The sample draw is not something that happened on the page: it is
     * decided from the session id, when a session starts. A session that
     * starts while the page holds recording paused - a recorder started
     * after a queued pause(), a page back from the back/forward cache on a
     * new session - is still a sampled one, and uploads once resumed.
     */
    if (
      this.pausedForIdle &&
      reason !== SessionReplayTriggerReason.Manual &&
      reason !== SessionReplayTriggerReason.Sampled
    ) {
      return;
    }

    if (this.triggerReason === null) {
      this.triggerReason = reason;

      debugLog(
        "trigger",
        "A capture trigger fired; this session may upload now.",
        { reason: reason, sessionId: this.identity.sessionId },
      );
    }

    this.startUploadingIfAllowed();
  }

  private startUploadingIfAllowed(): void {
    if (this.uploading || this.triggerReason === null) {
      return;
    }

    /*
     * The only id this tab holds is the session that ended. A trigger on an
     * abandoned tab - an error a background poll threw - starts nothing;
     * the next session begins uploading when the user comes back, and
     * switchSession forgets the trigger along with the rest of the old one.
     */
    if (this.sealedForIdle) {
      return;
    }

    if (!this.consent.isUploadAllowed()) {
      /*
       * A trigger fired and the recording is being held rather than sent.
       * Under RequireExplicit this is a page that never called
       * grantConsent(), which records forever and uploads nothing - correct,
       * and until now completely invisible.
       */
      debugWarn(
        "upload-blocked-consent",
        "Triggered, but consent was never granted. Call OneUptimeReplay.grantConsent().",
        {
          consentMode: this.config.consentMode,
          consentState: this.consent.getState(),
          isRevoked: this.consent.isRevoked(),
        },
      );

      return;
    }

    if (this.transport.isDisabled()) {
      debugWarn(
        "upload-blocked-transport",
        "Triggered, but uploading is already disabled for this page.",
        { reason: this.transport.getDisabledReason() },
      );

      return;
    }

    this.uploading = true;

    debugLog(
      "upload-started",
      "Uploading; the buffered pre-roll is being flushed.",
      {
        sessionId: this.identity.sessionId,
        triggerReason: this.triggerReason,
      },
    );

    /*
     * The pre-roll becomes the front of the upload. Flushed immediately
     * rather than waiting out the interval: the whole point of holding it was
     * to have it when something went wrong, and it is most useful in the
     * seconds right after.
     */
    this.chunker.addMany(this.buffer.drain());

    if (this.chunker.hasOpenFullSnapshot()) {
      this.chunker.close(false);
      return;
    }

    /*
     * No snapshot at the front of the pre-roll. Either rrweb has not taken
     * its first one yet (a page still parsing defers it to the load event),
     * in which case there is nothing to flush and chunk 0 will open on that
     * snapshot when it comes - or the buffer holds footage that lost its
     * anchor. Closing that as chunk 0 would ship a recording nothing can
     * seek into; a checkout first gives the session an anchor immediately
     * behind whatever pre-roll survived.
     */
    if (this.chunker.getOpenEventCount() > 0) {
      this.takeFullSnapshot();
      this.chunker.close(false);
    }
  }

  private onFlushTimer(): void {
    const now: number = Date.now();

    this.writeThroughActivity();

    if (this.maybeRotateSession(now)) {
      /*
       * Rotation already sealed the outgoing session with a final chunk and
       * opened a new one. Closing again here would emit an empty chunk into
       * a session that is one event old.
       *
       * Or it sealed the session as idle, and the tab waits for the user -
       * which it must do without observing the page: a tab whose timers
       * were frozen (a laptop asleep) reaches the idle seal without having
       * paused first.
       */
      this.maybePauseForIdle(now);
      return;
    }

    /*
     * Closes the open chunk itself when it pauses, so what follows has
     * nothing left to flush.
     */
    this.maybePauseForIdle(now);

    if (!this.uploading || this.pausedForIdle) {
      return;
    }

    /*
     * A sealed tab has nothing left to flush and must not start a chunk
     * behind its final one. The rotation check above still ran: a rotation
     * is the legitimate way for a tab that is somehow still alive to begin
     * a NEW recording, and it clears the seal as it does.
     */
    if (this.hasSentFinalChunk) {
      return;
    }

    this.chunker.close(false);
  }

  /*
   * Persist real user activity, and only real user activity.
   *
   * Writing on every tick regardless (which is what SessionId.touch(now())
   * did) made lastActivityUnixMs a heartbeat rather than an activity
   * timestamp, so SessionIdentity could never see an idle gap. Skipping the
   * write when nothing advanced also keeps an idle tab from doing a
   * localStorage write every 15 seconds.
   */
  private writeThroughActivity(): void {
    if (this.lastUserActivityUnixMs <= this.lastTouchedUnixMs) {
      return;
    }

    /*
     * Nothing is written to the visitor's storage while consent is
     * withdrawn. revokeConsent() cleared the record on purpose; touching it
     * back into existence 15 seconds later would re-create the identifier
     * the withdrawal removed.
     */
    if (this.consent.isRevoked()) {
      return;
    }

    /*
     * Activity the stored session had already gone idle before belongs to
     * the NEXT session. Written through, it revived the expired one - the
     * rotation that runs straight after this in the same tick then read
     * fresh activity and kept the session going, with the whole absence
     * (a lunch break, a night with the laptop shut) as a dead zone in the
     * middle of it. Left unwritten, that rotation sees the expiry and starts
     * the new session, which writes its own activity.
     */
    if (
      this.sealedForIdle ||
      SessionId.isActivityAfterIdleExpiry(this.lastUserActivityUnixMs)
    ) {
      return;
    }

    SessionId.touch(this.lastUserActivityUnixMs);
    this.lastTouchedUnixMs = this.lastUserActivityUnixMs;
  }

  /*
   * Enforce the idle rollover and the duration cap on a LIVE recorder.
   *
   * Both decisions live in Common/Utils/Rum/SessionIdentity, but until now
   * they were only ever consulted at construction and on a bfcache restore,
   * so neither could fire in a tab that simply stayed open. Returns true when
   * the session was rotated - or sealed as idle, which leaves this tab just
   * as finished with the session it held.
   *
   * isUserBack: the caller knows the user is here (wakeFromIdle). An idle
   * session then rotates at once instead of being sealed to wait for them.
   */
  private maybeRotateSession(
    nowUnixMs: number,
    isUserBack: boolean = false,
  ): boolean {
    if (this.stopped || !this.started) {
      return false;
    }

    /*
     * BEFORE the consent check below, which returns early: a revoked tab
     * must still let go of an id a sibling's grant just re-minted, and a
     * consented tab must learn that a sibling revoked. Either way the
     * in-memory id follows storage, never the other way round.
     */
    this.syncVisitorIdWithStorage();

    /*
     * A withdrawn consent has no session to roll over. SessionId.clearAll()
     * emptied the store, so shouldRotate() reads "no session at all" and
     * answers New - and rotating would MINT one: a fresh id written to the
     * visitor's localStorage, a session-change callback telling the host
     * page's OpenTelemetry resource to tag its traces with an id that will
     * never have a recording, and an upload-blocked-consent warning on a tab
     * the user deliberately opted out of. grantConsent() is the one place a
     * post-revoke session is minted.
     */
    if (this.consent.isRevoked()) {
      return false;
    }

    /*
     * Another tab may already have moved the shared session on. Adopting
     * its id comes BEFORE asking whether to rotate: the sibling's rotation
     * wrote fresh activity, so shouldRotate would answer "no" and this tab
     * would keep posting under an id the sibling just sealed - a "final"
     * session that keeps growing, and the other tab's footage in a session
     * of its own.
     *
     * The outgoing session is sealed BEFORE storage is consulted, because
     * both syncWithStorage and resolveSession reset this tab's chunk
     * counter as a side effect of moving it onto the new id - and a final
     * chunk minted after that reset would take index 0 away from the new
     * session's first chunk. A stored id that differs from ours means one
     * of the two rotations below is certain, so sealing early never
     * orphans a session.
     */
    const storedSessionId: string | null = SessionId.readStoredSessionId();

    if (
      storedSessionId !== null &&
      storedSessionId !== this.identity.sessionId
    ) {
      /*
       * A sibling moved the session on while nobody is at THIS tab. Its
       * part of the old session ends - where its footage ended - and it
       * waits, as an idle-sealed tab does: adopting now would start
       * recording the new session on a page nobody is looking at. The
       * user's return here adopts it (wakeFromIdle).
       */
      if (this.pausedForIdle && !isUserBack) {
        this.sealForIdle(this.getRecordingEndUnixMs(nowUnixMs));
        return true;
      }

      this.sealCurrentSession();

      const adopted: SessionIdentityState | null = SessionId.syncWithStorage(
        this.identity.sessionId,
        nowUnixMs,
        this.identity.tabId,
      );

      if (adopted) {
        this.switchSession(nowUnixMs, adopted, SESSION_ADOPTED_ROTATION_REASON);
        return true;
      }
    }

    const decision: SessionRotationDecision = SessionId.shouldRotate(nowUnixMs);

    if (!decision.shouldRotate) {
      return false;
    }

    /*
     * Idle, and nobody has come back: the session ENDED, at its last
     * activity. It is sealed there and this tab waits for the user rather
     * than starting a session nobody is in (see sealedForIdle). A user who
     * is already back - activity this tab saw after the session expired,
     * such as the first mouse move after a laptop wakes - starts the next
     * one now.
     */
    if (
      decision.reason === SessionRotationReason.Idle &&
      !isUserBack &&
      !SessionId.isActivityAfterIdleExpiry(this.lastUserActivityUnixMs)
    ) {
      this.sealForIdle(this.lastUserActivityUnixMs);
      return true;
    }

    /*
     * Any other rollover - the duration cap, a store that lost the
     * session - on a tab paused for idle: the same as above. The session
     * ends at its footage and the next one waits for someone to be in it.
     */
    if (this.pausedForIdle && !isUserBack) {
      this.sealForIdle(this.getRecordingEndUnixMs(nowUnixMs));
      return true;
    }

    this.rotateSession(nowUnixMs, decision.reason);

    return true;
  }

  /*
   * End this tab's session as idle: sealed at the moment the user left, and
   * the tab left waiting for them (see sealedForIdle).
   */
  private sealForIdle(endedAtUnixMs: number): void {
    if (!this.sealedForIdle) {
      debugLog(
        "session-ended-idle",
        "Nothing happened for the idle window, so the session ended at the last activity. The next one starts when the user comes back.",
        {
          sessionId: this.identity.sessionId,
          idleForMs: Math.max(0, Date.now() - endedAtUnixMs),
        },
      );
    }

    this.sealedForIdle = true;
    this.sealCurrentSession(endedAtUnixMs);
  }

  /*
   * Keep this tab's visitor id in step with the one in storage.
   *
   * localStorage is one store for every tab of the origin, and the id was
   * read from it once, at construction. A sibling tab's revokeConsent()
   * removes it (SessionId.clearAll), and until this existed the other tabs
   * kept stamping the copy they held on every later meta-bearing chunk -
   * so the sessions recorded AFTER the withdrawal were filed under the
   * withdrawn id, linked to exactly the recordings the user asked us to
   * forget. The revoking tab's later grant then minted a second id, and
   * one browser was two visitors from then on.
   *
   * Runs from maybeRotateSession, so on every flush tick and on every
   * storage event: the gap is one tick, not the rest of the page's life.
   *
   * When storage and this tab disagree, one of three things:
   *   - This tab is revoked: the id goes, and NOTHING is written. Whatever
   *     a sibling minted is theirs; grantConsent() reads it back if the
   *     user opts in again here.
   *   - Storage holds an id: adopt it. A sibling's grant minted it, and
   *     minting another would split the browser across two visitor rows.
   *   - Storage holds none: a sibling revoked and nobody has re-minted.
   *     This tab is still consented, so it mints - an id unrelated to the
   *     withdrawn one - and the sibling's later grant reads THIS id back
   *     instead of minting a third.
   *
   * The outgoing session is sealed under the id it was recorded with
   * BEFORE the new one is taken. Meta rides the final chunk too, and the
   * header keeps the LAST visitor id it is sent (the read side takes an
   * argMax), so a final chunk stamped with the new id would file the
   * pre-revoke session under the post-revoke identity - the very link
   * this exists to cut. Sealing early is safe for the reason
   * maybeRotateSession gives: the visitor key only changes under a live
   * tab together with the session key (clearAll removes both, a grant
   * writes both), so a stored session that is missing or not ours means
   * one of the rotations that follow is certain. Should storage somehow
   * still hold OUR session, nothing is sealed - a final chunk with no
   * rotation behind it would leave a "final" session that keeps growing.
   */
  private syncVisitorIdWithStorage(): void {
    const storedVisitorId: string = SessionId.readVisitorId() ?? "";

    if (storedVisitorId === this.visitorId) {
      return;
    }

    if (this.consent.isRevoked()) {
      this.visitorId = "";
      return;
    }

    if (SessionId.readStoredSessionId() !== this.identity.sessionId) {
      this.sealCurrentSession();
    }

    this.visitorId =
      storedVisitorId.length > 0
        ? storedVisitorId
        : SessionId.resolveVisitorId();
  }

  private rotateSession(
    nowUnixMs: number,
    reason: SessionRotationReason | undefined,
  ): void {
    /* Before resolveSession resets the chunk counter; see maybeRotateSession. */
    this.sealCurrentSession();

    /*
     * Compare-and-set on the stored record: if another tab won the race to
     * rotate between our decision and this write, its id is adopted rather
     * than a third one minted for the same person.
     */
    const next: SessionIdentityState = SessionId.resolveSession(
      nowUnixMs,
      this.identity.tabId,
      this.identity.sessionId,
    );

    this.switchSession(
      nowUnixMs,
      next,
      String(next.rotationReason || reason || SessionRotationReason.New),
    );
  }

  /*
   * Seal the outgoing session, once, while its chunker still knows its own
   * start offset. close(true) emits a final chunk even with nothing
   * buffered, which is what tells the server this session ended rather than
   * leaving it to expire as idle-timeout ten minutes later. Through the
   * ORDINARY send, not the keepalive one: the page is alive, and the
   * keepalive path can only carry 56 KB.
   */
  private sealCurrentSession(endedAtUnixMs?: number): void {
    if (!this.uploading || this.hasSentFinalChunk) {
      return;
    }

    /*
     * Marked sealed AFTER the close, so the final chunk itself is not
     * refused by onChunkClosed's guard; in a finally, so a close that throws
     * still cannot seal twice.
     */
    try {
      this.chunker.close(
        true,
        endedAtUnixMs === undefined
          ? this.getRecordingEndUnixMs(Date.now())
          : endedAtUnixMs,
      );
    } finally {
      this.hasSentFinalChunk = true;
    }
  }

  /*
   * When this tab's part of the session really ended, for a seal: now -
   * unless the user has been gone for the whole idle window, and then the
   * moment they left. A seal that late is the recorder noticing the
   * absence, not anything the user did, and the seal's time is the
   * session's end: dated now, every abandoned session was listed as half an
   * hour longer than anything the player could show (#4207). Between the
   * two (someone reading without touching anything) the page was in front
   * of them, so the seal stays at now.
   *
   * And while paused for idle, at the last activity too, whenever the seal
   * comes - the tab closed, stop() called, the window running out: nothing
   * was recorded after the pause, so nothing after it may be counted. The
   * chunker never dates a seal before the chunk ahead of it, so in practice
   * that is the idle-paused marker, where the footage ends.
   */
  private getRecordingEndUnixMs(nowUnixMs: number): number {
    if (
      this.lastUserActivityUnixMs > 0 &&
      (this.pausedForIdle ||
        nowUnixMs - this.lastUserActivityUnixMs >=
          SESSION_REPLAY_IDLE_ROLLOVER_MS)
    ) {
      return Math.min(this.lastUserActivityUnixMs, nowUnixMs);
    }

    return nowUnixMs;
  }

  /*
   * Move this recorder onto a different session id: seal the outgoing
   * session, reset everything that is per session, and open the new one on
   * a snapshot of its own. Shared by the idle/duration rollover, adoption
   * of a sibling tab's session, the bfcache restore and a consent re-grant.
   */
  private switchSession(
    nowUnixMs: number,
    next: SessionIdentityState,
    rotationReason: string,
  ): void {
    const previousSessionId: string = this.identity.sessionId;

    this.sealCurrentSession();

    /*
     * Nothing buffered under the old id may be attributed to the new one, and
     * nothing already queued in the transport belongs to the new session
     * either - but the queue is left alone deliberately, because those chunks
     * carry the OLD session id in their envelopes and are still valid.
     */
    this.buffer.clear();

    this.uploading = false;
    this.triggerReason = null;
    this.hasSentFinalChunk = false;
    this.sealedForIdle = false;
    /* A new stream: nothing in it has said hidden yet. */
    this.lastRecordedVisibility = null;
    this.droppedEvents = 0;
    this.customEventsInChunk = 0;
    this.customEventsDroppedInChunk = 0;
    this.customSignalsInChunk = 0;

    this.identity = next;
    this.adoptSessionUser();
    this.chunker = this.createChunker();
    this.detectFidelityNotices();

    /*
     * The ROTATED session began here, not where the page originally loaded.
     *
     * entryUrl is captured once in start() so the final chunk cannot
     * overwrite the session header with the exit url - but a rollover mints
     * a genuinely new session, and carrying the original page load's URL
     * into it would report every rotated session as starting on a page its
     * user left hours ago. The new chunker is re-seeded for the same reason:
     * its routes list starts empty.
     */
    this.beginAtCurrentPage();

    this.lastUserActivityUnixMs = nowUnixMs;
    this.lastTouchedUnixMs = nowUnixMs;

    /*
     * Every per-session cap starts over. The rotated session must be able
     * to earn its own triggers and fill its own rail: without this, a SPA
     * that burned the console, error, route, request or longtask budget in
     * session 1 had those signals permanently dead for every later session
     * on the same page load.
     */
    this.performanceRecorder.resetForNewSession();
    this.errorRecorder.resetForNewSession();
    this.consoleRecorder.resetForNewSession();
    this.routeRecorder.resetForNewSession();
    this.networkRecorder.resetForNewSession();
    this.clickRecorder.resetForNewSession();

    debugLog(
      "session-rotated",
      "The session rolled over; a new recording starts here.",
      {
        previousSessionId: previousSessionId,
        sessionId: this.identity.sessionId,
        rotationReason: rotationReason,
      },
    );

    this.isSampled = SessionSampling.isSampled(
      this.identity.sessionId,
      this.config.samplePercentage,
    );

    /*
     * The snapshot FIRST, then the rotation marker, then the trigger. The
     * new session's chunk 0 is whatever the buffer holds when the trigger
     * drains it, and it is only a seek anchor if the snapshot leads. The
     * old order (marker, trigger, snapshot) shipped a one-event chunk 0 with
     * no DOM in it for every rotated session.
     *
     * A tab paused for idle starts observing the page again here - this
     * runs because the user is back - and rrweb starting takes that
     * snapshot itself.
     */
    if (!this.resumeObservingPage()) {
      this.takeFullSnapshot();
    }

    const rotated: SessionReplaySessionRotatedPayload = {
      previousSessionId: previousSessionId,
      rotationReason: rotationReason as SessionRotationReason,
      rotatedAtUnixMs: nowUnixMs,
    };

    this.emitCustomEvent(SESSION_ROTATED_CUSTOM_EVENT_TAG, rotated);

    this.notifySessionChange();

    /*
     * Sampling is a pure function of the session id, so a new id is a new
     * draw. Re-evaluated rather than inherited: carrying the old verdict
     * would make the recorder and the ingest gate disagree about the new
     * session, which is silent data loss.
     */
    if (this.isSampled) {
      this.trigger(SessionReplayTriggerReason.Sampled);
    }

    if (this.extendedConfig.isTargeted) {
      this.trigger(SessionReplayTriggerReason.Manual);
    }
  }

  private notifySessionChange(): void {
    if (!this.sessionChangeListener) {
      return;
    }

    try {
      this.sessionChangeListener(this.identity.sessionId, this.identity.tabId);
    } catch {
      /* A host-page listener that throws must not break the recorder. */
    }
  }

  /*
   * The page went to the background - which on Chrome is also the FIRST
   * half of every same-tab navigation: visibilitychange(hidden) and
   * pagehide are dispatched in the same synchronous unload sequence.
   *
   * That is why the open chunk goes out on the keepalive path here, not
   * final (the tab may well come back, and sealing a live session on every
   * tab switch made the server believe a session was over while its chunks
   * kept arriving). Handing it to the ordinary gzip path instead lost it
   * outright on a navigation: Transport.send awaits CompressionStream
   * before it issues any fetch, so the request was never made - while its
   * chunk index had already been minted, leaving the player a missing chunk
   * and a recording that ends up to 15 s early, on precisely the sessions
   * that end at a link click, a form submit or a reload.
   *
   * Above the keepalive budget the ordinary path is still the only one that
   * can carry the chunk at all, so an oversized chunk keeps it and takes
   * its chances with a tab that stays alive. Every event added while hidden
   * flushes early at the same budget (see onRrwebEvent), so this is the
   * chunk that grew large while the tab was VISIBLE.
   *
   * And nothing at all once the tab is sealed. Closing a VISIBLE tab fires
   * pagehide first and visibilitychange(hidden) second (the HTML spec's
   * unload order), so by the time this runs pagehide has already sent the
   * final chunk - and posting what was recorded since (the visibility
   * event, at least) put a non-final chunk BEHIND the seal on every closed
   * tab.
   */
  private onHidden(): void {
    if (this.stopped || !this.uploading || this.hasSentFinalChunk) {
      return;
    }

    /*
     * Offline, the terminal path stores what it is given rather than posting
     * it, so the keepalive budget does not apply: the open chunk goes to the
     * offline store whole, now, while the page is still alive to write it -
     * a hidden tab is exactly the tab a mobile browser discards next.
     */
    if (
      this.transport.isOffline() ||
      this.chunker.getOpenByteSize() <= KEEPALIVE_PAYLOAD_BUDGET_BYTES
    ) {
      this.flushTerminal(false);
      return;
    }

    this.chunker.close(false);
  }

  /*
   * Terminal flush: pagehide, and a hidden tab whose open chunk still fits
   * the keepalive budget. Synchronous by construction - the chunk is closed
   * inside the event handler and posted with fetch(keepalive), because a
   * promise chain started here may never resume on a page the browser is
   * discarding. Cut into keepalive-sized pieces so a large open chunk is
   * sent in parts rather than dropped whole, and the pieces are handed to
   * the transport TOGETHER: they share one request, because the keepalive
   * quota is combined per origin and one fetch per piece is how the sealing
   * piece gets refused.
   */
  private flushTerminal(isFinal: boolean): void {
    if (this.stopped || !this.uploading) {
      return;
    }

    /*
     * A sealed tab sends nothing more, final or not: a second final would
     * be a duplicate, and a non-final one (a hidden handler running after
     * pagehide) would be a chunk behind the seal. See hasSentFinalChunk.
     */
    if (this.hasSentFinalChunk) {
      return;
    }

    this.isTerminalFlush = true;
    this.terminalChunks = [];

    const droppedBefore: number = this.chunker.getDroppedEventCount();

    let split: SplitCloseResult = { emptiedSealEvents: 0, emptiedSealBytes: 0 };

    try {
      /*
       * Now, unless the recorder is paused for idle: then the seal is dated
       * at the footage, not at the moment the page finally went away.
       */
      const endedAtUnixMs: number = this.getRecordingEndUnixMs(Date.now());

      if (this.transport.isOffline()) {
        /*
         * Offline mode: nothing is posted, the transport stores it, so there
         * is no keepalive request to fit and no reason to drop the oldest
         * events. The open chunk is closed whole.
         */
        this.chunker.close(isFinal, endedAtUnixMs);
      } else {
        /*
         * Per PIECE and in TOTAL: the browser counts the keepalive quota
         * across every in-flight request to an origin, so what the page can
         * still send is one request's worth however it is cut up. Anything
         * older than that is dropped here, counted, and reported on the
         * envelope as droppedEvents - not minted a chunk index and handed to
         * a request the browser will refuse. Every piece beside the sealing
         * one is charged its envelope as well, so what is minted is what
         * fits.
         */
        split = this.chunker.closeSplit(
          isFinal,
          KEEPALIVE_PAYLOAD_BUDGET_BYTES,
          KEEPALIVE_PAYLOAD_BUDGET_BYTES,
          KEEPALIVE_FRAME_OVERHEAD_BYTES,
          endedAtUnixMs,
        );
      }
    } finally {
      this.isTerminalFlush = false;

      /*
       * Sealed once the split has been minted, and not before: its pieces
       * must pass onChunkClosed's guard. Everything after this point - the
       * hidden handler that runs next on a closed tab, the flush timer,
       * rrweb's last mutations - is refused.
       */
      if (isFinal) {
        this.hasSentFinalChunk = true;
      }
    }

    /*
     * Two different losses, reported apart. The OLDEST pieces the budget
     * could not carry are final-flush-truncated, as they always were. The
     * newest footage sealed empty - one event too large for any request -
     * is the loss final-chunk-too-large (sealed: true) has always named,
     * and is reported under that code whether the chunker emptied the seal
     * (the ordinary case now) or the transport had to (its backstop, for a
     * frame pushed over by its envelope); only one of the two ever does for
     * one flush. maxBytes is the payload budget it was measured against.
     */
    const droppedEvents: number =
      this.chunker.getDroppedEventCount() -
      droppedBefore -
      split.emptiedSealEvents;

    if (droppedEvents > 0) {
      debugWarn(
        "final-flush-truncated",
        "More was open than one keepalive request may carry; the oldest events were dropped.",
        {
          droppedEvents: droppedEvents,
          budgetBytes: KEEPALIVE_PAYLOAD_BUDGET_BYTES,
        },
      );
    }

    if (split.emptiedSealEvents > 0) {
      debugWarn(
        "final-chunk-too-large",
        "The final chunk was over the keepalive quota; its events were dropped and an empty final chunk sealed the session in its place.",
        {
          bytes: split.emptiedSealBytes,
          maxBytes: KEEPALIVE_PAYLOAD_BUDGET_BYTES,
          droppedEvents: split.emptiedSealEvents,
          droppedChunks: 0,
          sealed: true,
        },
      );
    }

    const chunks: Array<TerminalChunk> = this.terminalChunks;

    this.terminalChunks = [];

    if (chunks.length > 0) {
      this.transport.sendTerminal(chunks);
    }
  }

  /*
   * The same session, a new tab - the tab id and its counter already
   * changed by the caller. switchSession does all of this for a rotated
   * session; here the chunker is kept (its session start, and the fidelity
   * notices that still describe this page) and only its sequence starts
   * over with the index.
   */
  private recordOnInSameSession(nowUnixMs: number): void {
    this.hasSentFinalChunk = false;
    this.sealedForIdle = false;
    this.lastRecordedVisibility = null;
    this.chunker.beginNewTab();

    /*
     * Where THIS tab began, like any page load: chunk 0 carries it as
     * meta.entryUrl, and routes[] starts with it.
     */
    this.beginAtCurrentPage();

    /* Returning is activity; written through on the next tick. */
    this.lastUserActivityUnixMs = nowUnixMs;

    /* Paused for idle until now: rrweb starting takes the snapshot. */
    if (!this.resumeObservingPage()) {
      this.takeFullSnapshot();
    }

    this.notifySessionChange();
  }

  /*
   * The page came back from the back/forward cache with its JavaScript
   * state intact but an unknown amount of wall-clock time elapsed. The
   * session may have aged out, the URL may have changed, and rrweb's node
   * ids no longer describe what is on screen.
   *
   * It records on as a NEW TAB: a fresh tab id, a chunk sequence starting
   * at 0 whose chunk 0 opens on a full snapshot and carries the meta, as a
   * reloaded page's would. The pagehide that sent it into the cache SEALED
   * the old tab (see pageHideListener), and the old tab must stay sealed:
   * the server calls a tab ended on "a final chunk, and nothing started
   * after it", so reopening it would bring back the very ambiguity the seal
   * exists to remove, and a page that is never restored - the common case -
   * could not have waited for it. So the old (session, tab) is never
   * written to again: every chunk minted from here on is minted under the
   * new tab id, whose counter is new; the transport's retry queue was
   * emptied into the sealing request, and a post still in flight from
   * before the cache carries an index BELOW the seal, which the server
   * reads as footage before the end, not after it.
   *
   * Order is load-bearing:
   *
   *   1. The old tab is sealed if somehow it is not (a pageshow with no
   *      pagehide before it), through the ordinary path - the page is alive.
   *   2. The tab id and its counter change while the seal still stands, so
   *      nothing can be minted under the old id in between and nothing is
   *      minted under the new one before it has a sequence.
   *   3. The session is re-evaluated with the seal STILL standing. A
   *      rotation seals the outgoing session first (sealCurrentSession),
   *      and with the seal lifted that would put an empty final chunk 0 on
   *      the new tab before it recorded anything. switchSession lifts the
   *      seal itself, as it does for every rotation. (A recorder that was
   *      not uploading has no seal to keep standing, and nothing to seal:
   *      sealCurrentSession does nothing for it either way.)
   *   4. Only then is the seal lifted, the snapshot taken, and the restore
   *      disclosed - snapshot FIRST, so chunk 0 is a seek anchor rather
   *      than a marker followed by a snapshot mid-chunk.
   *   5. The restored page's own web vitals start after the marker, in the
   *      new tab: to the visitor a restore is a new page view, and the
   *      web-vitals library reports one set of vitals for each.
   *
   * pageShowTimeStamp is the pageshow event's timeStamp: when the restore
   * began, on the performance clock the vitals are measured on.
   */
  private onBfcacheRestore(pageShowTimeStamp: number): void {
    if (this.stopped || !this.started) {
      return;
    }

    const now: number = Date.now();

    this.isHidden = this.documentRef.visibilityState === "hidden";

    /* 1. */
    this.sealCurrentSession();

    /*
     * Sealing can be what trips the chunk cap, whose disclosure chunk shuts
     * the recorder down; a stopped recorder starts no tab.
     */
    if (this.stopped) {
      return;
    }

    /* 2. */
    const tabId: string = SessionId.rotateTabId();

    SessionId.resetChunkIndex(tabId);

    this.identity = { ...this.identity, tabId: tabId };
    this.customEventsInChunk = 0;
    this.customEventsDroppedInChunk = 0;
    this.customSignalsInChunk = 0;

    /*
     * 3. A session that changed while the page was away is a different
     * recording - and this used to STOP the recorder for the rest of the
     * page's life, so a user coming Back after lunch got no recording at
     * all. Now it rotates (or adopts a sibling tab's session) exactly as the
     * flush timer would, onto the new tab id. Coming back IS the user
     * returning, so an idle session rotates here rather than being sealed
     * to wait for them.
     */
    const rotated: boolean = this.maybeRotateSession(now, true);

    if (!rotated) {
      /* 4. */
      this.recordOnInSameSession(now);
    }

    this.chunker.addFidelityNotice(SessionReplayFidelityNotice.BfcacheRestore);
    this.emitCustomEvent(BFCACHE_CUSTOM_EVENT_TAG, {
      restoredAtUnixMs: now,
    });

    /* 5. Before the route check, so a URL change splits the restored view. */
    this.performanceRecorder.noteBfcacheRestore(pageShowTimeStamp);

    this.routeRecorder.handle("popstate", this.windowRef);
  }

  private onChunkClosed(chunk: PendingChunk): void {
    if (!this.consent.isUploadAllowed()) {
      /*
       * A fully built chunk, discarded. Not re-queued, not counted in
       * droppedEvents, and the chunker has already reset its per-chunk
       * signals - so from the outside this is simply a gap.
       *
       * Defensive rather than routine: every path that closes a chunk is
       * already gated on this.uploading, which can only be set after
       * isUploadAllowed() returned true, and the one public way to withdraw
       * consent (revokeConsent) stops the recorder outright. So this fires
       * only if a future change lets consent flip underneath a live
       * recorder - and a chunk of end-user content vanishing silently is
       * exactly the failure that would be worth knowing about if it did.
       */
      debugWarn(
        "chunk-discarded-consent",
        "A chunk was built but consent does not allow uploading; discarded.",
        {
          eventCount: chunk.eventCount,
          consentState: this.consent.getState(),
        },
      );

      return;
    }

    /*
     * Nothing is posted behind a seal: the one place every close path meets,
     * checked BEFORE a chunk index is minted, so a refused chunk leaves no
     * hole in the sequence. The call sites (onHidden, flushTerminal, the
     * flush timer, onRrwebEvent) already stop short of closing a chunk on a
     * sealed tab; this is what keeps a future path from reopening the bug
     * where the server saw a chunk start after the final one and could no
     * longer tell that the tab had been closed. The pieces of the sealing
     * flush itself pass, because the seal is only marked once that close
     * has returned. No diagnostics code of its own: it is unreachable today,
     * and the events are disclosed through droppedEvents if the page ever
     * records on (a rotation, or a bfcache restore as a new tab).
     */
    if (this.hasSentFinalChunk) {
      this.droppedEvents += chunk.eventCount;
      return;
    }

    const chunkIndex: number = SessionId.getNextChunkIndex(this.identity.tabId);
    const envelope: SessionReplayChunkEnvelope = this.buildEnvelope(
      chunk,
      chunkIndex,
    );

    /*
     * The chunk boundary for the per-chunk caps. The chunker has already
     * detached the closed chunk, so a dropped-marker emitted here lands at
     * the very start of the next one - at the boundary it describes.
     */
    this.clickRecorder.startNewChunk();
    this.startNewCustomEventWindow();

    if (this.isTerminalFlush) {
      this.terminalChunks.push({ envelope: envelope, payload: chunk.payload });
      return;
    }

    void this.transport.send(envelope, chunk.payload);
  }

  private startNewCustomEventWindow(): void {
    if (this.customEventsDroppedInChunk > 0) {
      const marker: SessionReplayCustomDroppedPayload = {
        count: this.customEventsDroppedInChunk,
      };

      this.emitCustomEvent(SessionReplayCustomEventTag.CustomDropped, marker);
    }

    this.customEventsInChunk = 0;
    this.customEventsDroppedInChunk = 0;
    this.customSignalsInChunk = 0;
  }

  private buildEnvelope(
    chunk: PendingChunk,
    chunkIndex: number,
  ): SessionReplayChunkEnvelope {
    const envelope: SessionReplayChunkEnvelope = {
      v: SESSION_REPLAY_WIRE_VERSION,
      appIdentifier: this.initOptions.appIdentifier,
      sessionId: this.identity.sessionId,
      tabId: this.identity.tabId,
      chunkIndex: chunkIndex,
      sessionStartUnixMs: this.identity.sessionStartUnixMs,
      clientSendUnixMs: Date.now(),
      chunkStartOffsetMs: chunk.chunkStartOffsetMs,
      chunkEndOffsetMs: chunk.chunkEndOffsetMs,
      eventCount: chunk.eventCount,
      hasFullSnapshot: chunk.hasFullSnapshot,
      isFinal: chunk.isFinal,
      recorderKind: "dom",
      schemaVersion: SESSION_REPLAY_SCHEMA_VERSION,
      rrwebVersion: RRWEB_VERSION,
      recorderVersion: RECORDER_VERSION,
      maskingMode: this.config.maskingMode,
      consentState: this.consent.getState(),
      triggerReason: this.triggerReason || SessionReplayTriggerReason.Manual,

      /* Overwritten by the transport once the payload is actually encoded. */
      payloadEncoding: "identity",
      payloadBytes: chunk.rawBytes,

      url: this.routeRecorder.getCurrentUrl(),
      routes: chunk.routes,
      signals: chunk.signals,
      fidelityNotices: chunk.fidelityNotices,
      droppedEvents:
        this.droppedEvents +
        this.buffer.getDroppedEventCount() +
        this.chunker.getDroppedEventCount(),
      flushFailures: this.transport.getFlushFailureCount(),
    };

    /*
     * snapshotPart is deliberately never set any more. The chunker no longer
     * cuts an oversized snapshot into fragments, because nothing on the
     * receiving side ever reassembled them - see Chunker.emitOversizedEvent.
     * The wire field stays on SessionReplayChunkEnvelope so the server can
     * still recognise, and refuse cleanly, a frame from a recorder built
     * before this.
     */

    if (chunk.traceIds.length > 0) {
      envelope.traceIds = chunk.traceIds;
    }

    /*
     * Device metadata rides on the first chunk and the last one - and on
     * the next chunk after identify() / setTags() changed it (metaDirty),
     * which is how a user identified after login reaches the session header
     * at all. Repeating it on every frame would be pure waste.
     */
    if (chunkIndex === 0 || chunk.isFinal || this.metaDirty) {
      envelope.meta = this.buildMeta();
      this.metaDirty = false;
    }

    /*
     * What this build can capture, on chunk 0 only. Purely informational:
     * it lets the player say "this recording predates click labels" rather
     * than show an empty tab for an artifact cached before they existed.
     */
    if (chunkIndex === 0) {
      envelope.capabilities = this.getCapabilities();
    }

    this.fitEnvelope(envelope);

    return envelope;
  }

  /*
   * Keep the envelope JSON under the server's ceiling by shedding optional
   * fields, least valuable first: the trace ids (the requests they point at
   * are in the payload in-band anyway), then the routes (routeCount still
   * reports how many there were, and the scalar url still says where the
   * chunk was flushed from), then the identified user's traits, then the
   * tags. Everything shed is named in the diagnostics: a customer whose
   * tags stopped appearing must be able to find out why.
   *
   * Nothing load-bearing is ever shed - ids, indexes, offsets, versions,
   * the masking mode and the consent state all stay - so a trimmed envelope
   * is a complete one with less on it. meta.visitorId stays too: at 32
   * bytes it cannot be what put the envelope over, and it is the only
   * thing that links this browser's sessions to each other, so shedding it
   * would save nothing and cost the grouping.
   */
  private fitEnvelope(envelope: SessionReplayChunkEnvelope): void {
    if (Recorder.envelopeBytes(envelope) <= MAX_ENVELOPE_JSON_BYTES) {
      return;
    }

    const shed: Array<string> = [];

    if (envelope.traceIds) {
      delete envelope.traceIds;
      shed.push("traceIds");
    }

    if (
      Recorder.envelopeBytes(envelope) > MAX_ENVELOPE_JSON_BYTES &&
      envelope.routes
    ) {
      delete envelope.routes;
      shed.push("routes");
    }

    if (
      Recorder.envelopeBytes(envelope) > MAX_ENVELOPE_JSON_BYTES &&
      envelope.meta &&
      envelope.meta.identifiedUserTraits
    ) {
      delete envelope.meta.identifiedUserTraits;
      shed.push("traits");
    }

    if (
      Recorder.envelopeBytes(envelope) > MAX_ENVELOPE_JSON_BYTES &&
      envelope.meta &&
      envelope.meta.tags
    ) {
      delete envelope.meta.tags;
      shed.push("tags");
    }

    /*
     * The application's own signal counts, only past everything above:
     * twenty names of forty characters fit with room to spare, so this is
     * for names written almost entirely in escaped characters. Their
     * markers are still in the payload.
     */
    if (
      Recorder.envelopeBytes(envelope) > MAX_ENVELOPE_JSON_BYTES &&
      envelope.signals.customSignals
    ) {
      delete envelope.signals.customSignals;
      shed.push("customSignals");
    }

    if (
      Recorder.envelopeBytes(envelope) > MAX_ENVELOPE_JSON_BYTES &&
      envelope.fidelityNotices.length > 0
    ) {
      /*
       * Emptied rather than removed: the field is required on the wire, and
       * an empty list is the honest "nothing disclosed on this frame".
       */
      envelope.fidelityNotices = [];
      shed.push("fidelityNotices");
    }

    debugWarn(
      "envelope-trimmed",
      "The chunk envelope was over the server's size limit; optional fields were dropped.",
      {
        chunkIndex: envelope.chunkIndex,
        shed: shed.join(","),
        bytes: Recorder.envelopeBytes(envelope),
        maxBytes: MAX_ENVELOPE_JSON_BYTES,
      },
    );
  }

  /*
   * The envelope's weight as it goes on the wire: the line the transport
   * writes, not JSON.stringify. Every `%` and `&` is six bytes there, so
   * measuring the plain JSON could let an envelope the parser refuses past
   * this check.
   */
  private static envelopeBytes(envelope: SessionReplayChunkEnvelope): number {
    return utf8ByteLength(
      SessionReplayWireEncoding.encodeEnvelopeLine(envelope),
    );
  }

  public getCapabilities(): Array<string> {
    return getRecorderCapabilities({
      captureWebVitals: this.extendedConfig.captureWebVitals,
    });
  }

  private buildMeta(): SessionReplayChunkMeta {
    const userAgent: string = this.windowRef.navigator
      ? this.windowRef.navigator.userAgent || ""
      : "";

    const meta: SessionReplayChunkMeta = {
      /*
       * The URL this recording STARTED on, captured once in start().
       *
       * This used to read location.href at build time, and meta rides both
       * chunk 0 AND the final chunk - so on any page that navigates, the
       * final chunk overwrote the session header's entryUrl with the EXIT
       * url, and a session that began on "/" was filed as beginning wherever
       * the user happened to stop.
       */
      entryUrl: this.entryUrl,
      browserName: Recorder.getBrowserName(userAgent),
      browserVersion: Recorder.getBrowserVersion(userAgent),
      osName: Recorder.getOsName(userAgent),
      deviceType: Recorder.getDeviceType(userAgent),
      viewportWidth: this.windowRef.innerWidth || 0,
      viewportHeight: this.windowRef.innerHeight || 0,
    };

    /*
     * Only sent when the application has user-identity capture switched on.
     * Otherwise the server never receives the raw reference at all, so there
     * is nothing to leak from the wider session-metadata ACL.
     *
     * The SESSION's user, not just this page's: a page that never called
     * identify() - the login page a sign-in redirect lands on, a link
     * opened in a new tab - still names the person an earlier page of the
     * same session identified (#4206).
     */
    const sessionUserRef: string | null = this.config.captureUserIdentity
      ? this.getSessionUserRef()
      : null;

    if (sessionUserRef) {
      meta.identifiedUserRef = sessionUserRef;

      /*
       * Traits describe the identified person, so they follow the same
       * switch as the reference itself and never leave the page without it.
       * Only this page's own, which describe the user this page named; a
       * page that inherited the user sends none, and the server keeps the
       * traits the identifying page sent.
       */
      if (
        this.userRef !== null &&
        this.traits &&
        Object.keys(this.traits).length > 0
      ) {
        meta.identifiedUserTraits = { ...this.traits };
      }
    }

    if (Object.keys(this.tags).length > 0) {
      meta.tags = { ...this.tags };
    }

    /*
     * OUTSIDE the identity switch, like the tags. This is a random token
     * the recorder minted, not a reference the host page supplied: it links
     * this browser's recordings to each other, it does not name anyone, and
     * so it follows the consent rules of the session id (cleared on revoke,
     * never written while revoked) rather than the identity ACL that gates
     * identifiedUserRef. Sent on every meta-bearing chunk, so a lost chunk 0
     * does not lose the link.
     */
    if (this.visitorId) {
      meta.visitorId = this.visitorId;
    }

    /*
     * The page's own app version (the appVersion init option, issue #6625),
     * so Product Analytics breaks this session down by release. Left off
     * when the page set none, so a chunk carries what it always carried.
     */
    if (this.initOptions.appVersion) {
      meta.appVersion = this.initOptions.appVersion;
    }

    return meta;
  }

  private emitCustomEvent(tag: string, payload: unknown): void {
    if (this.stopped) {
      return;
    }

    /*
     * Dropped, not queued: nothing is recorded while paused for idle, and
     * a marker held until the resume would be stamped then - a request or
     * a tab switch from twenty minutes earlier, drawn after the user came
     * back.
     */
    if (this.pausedForIdle) {
      return;
    }

    /*
     * rrweb refuses custom events until its first snapshot, which on a page
     * still parsing is deferred to the load event. Everything raised before
     * then - a startup crash, the first route, the first requests - is held
     * and replayed directly behind that snapshot instead of being lost.
     */
    if (!this.stopRrweb || !this.hasSeenFullSnapshot) {
      this.queueCustomEvent(tag, payload);
      return;
    }

    /*
     * Anything still waiting goes first, so the stream keeps the order the
     * events happened in. Self-draining: if the deferred flush after the
     * first snapshot found rrweb not yet ready, the next event drains it.
     */
    if (this.pendingCustomEvents.length > 0 && !this.isFlushingPending) {
      this.flushPendingCustomEvents();
    }

    try {
      record.addCustomEvent(tag, payload);
    } catch {
      /*
       * Still possible if rrweb's own state disagrees with ours; queued
       * rather than thrown into whatever host-page callback we are inside.
       */
      this.queueCustomEvent(tag, payload);
    }
  }

  private isFlushingPending: boolean = false;

  private queueCustomEvent(tag: string, payload: unknown): void {
    if (this.pendingCustomEvents.length >= MAX_PENDING_CUSTOM_EVENTS) {
      this.droppedEvents++;
      return;
    }

    this.pendingCustomEvents.push({ tag: tag, payload: payload });
  }

  private flushPendingCustomEvents(): void {
    if (this.isFlushingPending || !this.stopRrweb || this.stopped) {
      return;
    }

    const pending: Array<PendingCustomEvent> = this.pendingCustomEvents;

    this.pendingCustomEvents = [];
    this.isFlushingPending = true;

    try {
      for (const event of pending) {
        this.emitCustomEvent(event.tag, event.payload);
      }
    } finally {
      this.isFlushingPending = false;
    }
  }

  public getPendingCustomEventCount(): number {
    return this.pendingCustomEvents.length;
  }

  private takeFullSnapshot(): void {
    if (!this.stopRrweb) {
      return;
    }

    try {
      record.takeFullSnapshot(true);
    } catch {
      /* See emitCustomEvent. */
    }
  }

  private freshCheckoutScheduled: boolean = false;

  /*
   * A checkout requested from INSIDE rrweb's emit callback is deferred a
   * tick: asking rrweb to snapshot while it is delivering an event re-enters
   * its serializer. Coalesced so a burst of events after an overflow asks
   * once.
   */
  private scheduleFreshCheckout(): void {
    if (this.freshCheckoutScheduled) {
      return;
    }

    this.freshCheckoutScheduled = true;

    setTimeout((): void => {
      this.freshCheckoutScheduled = false;

      if (!this.stopped && this.buffer.needsFreshCheckout()) {
        this.takeFullSnapshot();
      }
    }, 0);
  }

  /*
   * Everything the recorder knows it could not capture, declared up front so
   * the player can say "this region was not recorded" instead of showing a
   * blank rectangle. In a tool that presents evidence, an unexplained gap is
   * worse than an acknowledged one.
   */
  private detectFidelityNotices(): void {
    try {
      if (
        !this.config.recordCanvas &&
        this.documentRef.querySelector("canvas")
      ) {
        this.chunker.addFidelityNotice(
          SessionReplayFidelityNotice.CanvasNotRecorded,
        );
      }

      if (this.documentRef.querySelector("video, audio")) {
        this.chunker.addFidelityNotice(
          SessionReplayFidelityNotice.MediaNotReplayable,
        );
      }

      if (Recorder.hasCrossOriginIframe(this.documentRef)) {
        this.chunker.addFidelityNotice(
          SessionReplayFidelityNotice.CrossOriginIframe,
        );
      }

      if (Recorder.hasInaccessibleStylesheet(this.documentRef)) {
        this.chunker.addFidelityNotice(
          SessionReplayFidelityNotice.StylesheetInaccessible,
        );
      }

      const adopted: unknown = (
        this.documentRef as unknown as Record<string, unknown>
      )["adoptedStyleSheets"];

      if (Array.isArray(adopted) && adopted.length > 0) {
        this.chunker.addFidelityNotice(
          SessionReplayFidelityNotice.AdoptedStylesheet,
        );
      }

      const fonts: unknown = (
        this.documentRef as unknown as Record<string, unknown>
      )["fonts"];

      if (fonts && typeof fonts === "object") {
        const size: unknown = (fonts as Record<string, unknown>)["size"];

        if (typeof size === "number" && size > 0) {
          this.chunker.addFidelityNotice(
            SessionReplayFidelityNotice.FontsOmitted,
          );
        }
      }
    } catch {
      /* Probing must never break startup. */
    }
  }

  private static hasCrossOriginIframe(documentRef: Document): boolean {
    const iframes: NodeListOf<HTMLIFrameElement> =
      documentRef.querySelectorAll("iframe");

    for (let i: number = 0; i < iframes.length; i++) {
      const iframe: HTMLIFrameElement | null = iframes.item(i);

      if (!iframe) {
        continue;
      }

      const src: string = iframe.getAttribute("src") || "";

      if (!src || src.indexOf("//") === -1) {
        continue;
      }

      try {
        const url: URL = new URL(src, documentRef.location.href);

        if (url.origin !== documentRef.location.origin) {
          return true;
        }
      } catch {
        continue;
      }
    }

    return false;
  }

  /*
   * A cross-origin stylesheet served without CORS throws on cssRules, so
   * rrweb cannot inline it and keeps only its <link href>. The player
   * loads it from that address (REPLAY_DOCUMENT_CSP in the Dashboard's
   * ReplayStage.tsx lets it through), which works only while the address
   * still answers the viewer's browser - it may need the end user's
   * sign-in, refuse other origins, or be gone by then. The notice is raised
   * anyway, because the sheet itself is not in the recording: a viewer
   * looking at an unstyled region learns why from a capture note instead of
   * taking it for what the user saw.
   */
  private static hasInaccessibleStylesheet(documentRef: Document): boolean {
    const sheets: StyleSheetList = documentRef.styleSheets;

    for (let i: number = 0; i < sheets.length; i++) {
      const sheet: CSSStyleSheet | null = sheets.item(i);

      if (!sheet) {
        continue;
      }

      try {
        void sheet.cssRules;
      } catch {
        return true;
      }
    }

    return false;
  }

  private onDirective(
    directive: SessionReplayDirective,
    reason: string | null,
  ): void {
    this.lastDirective = directive;
    this.lastDirectiveReason = reason;

    if (directive === "stop") {
      /*
       * The server has switched this project or application off. Stopping
       * here is what makes "I turned this off" take effect inside one chunk
       * window instead of waiting out the config cache. Nothing is sealed:
       * the server that said stop would refuse the final chunk anyway.
       */
      debugWarn(
        "recorder-stopped-by-server",
        "The server told this recorder to stop. Recording has ended.",
        { reason: reason || "not-reported" },
      );

      this.shutdown("server-directive", false);
      return;
    }

    if (directive === "throttle") {
      /*
       * Recognised, deliberately not acted on beyond the transport's own
       * Retry-After handling - but no longer invisible. A throttled recorder
       * looks exactly like a broken one from the network tab.
       */
      debugWarn(
        "recorder-throttled-by-server",
        "The server asked this recorder to slow down.",
        { reason: reason || "not-reported" },
      );
    }
  }

  private onPermanentFailure(reason: string): void {
    /*
     * The circuit breaker tripped. Release the buffer as well as stopping:
     * holding end-user content we will never upload is pure liability.
     *
     * The reason used to be an unused parameter, which meant a wrong
     * ingestion token could shut the whole recorder down with nothing
     * printed anywhere at all.
     */
    debugWarn(
      "recorder-stopped-transport",
      "Uploading failed for good. Recording has stopped.",
      { reason: reason },
    );

    this.buffer.clear();
    this.shutdown("transport-failure", false);
  }

  public grantConsent(): void {
    const wasRevoked: boolean = this.consent.isRevoked();

    this.consent.grant();

    /*
     * A grant after a revoke is a NEW consent: the withdrawn session's id
     * was cleared, so the recording continues under a fresh identity with
     * nothing from before the revoke attached to it - a new session, a new
     * chunk sequence, a snapshot of its own, and a new sampling draw.
     */
    if (wasRevoked && !this.stopped) {
      /*
       * A NEW anonymous identity as well, never the withdrawn one: the
       * revoke removed the stored id, so this mints - or adopts the id a
       * still-consented sibling tab minted when it learned of the revoke
       * (syncVisitorIdWithStorage), so one browser stays one visitor
       * rather than splitting across two. A re-granted user is grouped
       * with what they record from here on, not with the sessions they
       * asked us to forget. Done for a not-yet-started recorder too -
       * a banner that fires reject-then-accept before start() - because
       * the constructor's id was cleared by that revoke and start() never
       * resolves identity again.
       */
      this.visitorId = SessionId.resolveVisitorId();
    }

    if (wasRevoked && this.started && !this.stopped) {
      this.switchSession(
        Date.now(),
        SessionId.resolveSession(Date.now(), this.identity.tabId),
        SessionRotationReason.New,
      );
    } else if (wasRevoked && !this.started && !this.stopped) {
      /*
       * The same banner, both answers queued before start(): there is no
       * session to seal and nothing recorded yet, but the constructor's id
       * is the WITHDRAWN one - the revoke removed it from storage, and
       * start() never resolves identity again. Left alone, chunk 0 would
       * upload under it and the page's requests would carry it until the
       * first flush tick noticed the empty store. So a fresh identity
       * here, and a chunker bound to its start time, as switchSession
       * would build.
       */
      this.identity = SessionId.resolveSession(Date.now(), this.identity.tabId);
      this.adoptSessionUser();
      this.chunker = this.createChunker();
      this.detectFidelityNotices();
    }

    /*
     * Under RequireExplicit an identify() made before the banner was
     * answered was kept in memory only (rememberSessionUser); this is the
     * moment the other pages of the session may learn whose it is.
     */
    this.rememberSessionUser();

    this.startUploadingIfAllowed();

    if (this.started) {
      this.restoreOfflineChunks();
    }
  }

  public revokeConsent(): void {
    this.consent.revoke();

    /*
     * Everything held locally goes, including the session identity: a user
     * who withdraws consent must not be re-linked to the same session id if
     * they come back.
     *
     * The transport's retry queue counts as "held locally". It can hold up to
     * MAX_SESSION_REPLAY_CHUNKS_PER_REQUEST fully serialised chunks of page
     * content, and revoke does not go through Transport.disable(), so without
     * this the contract "revokeConsent() drops the buffer" held for the ring
     * buffer and not for the part that had already been handed on. The open
     * chunk is dropped with them.
     *
     * Recording itself continues into the ring buffer - consent gates
     * UPLOAD - so a later grantConsent() can pick up from a fresh session
     * instead of finding a recorder that stopped for good.
     */
    this.buffer.clear();
    this.transport.discardQueue();
    SessionId.clearAll();

    /*
     * Forgotten with the session, and NOT re-minted here: nothing may be
     * written to the visitor's storage while consent is withdrawn (see
     * maybeRotateSession for the same rule on the session id). Meta built
     * from here on simply carries no visitor id until grantConsent() mints
     * a fresh one alongside the fresh session.
     */
    this.visitorId = "";

    this.chunker = this.createChunker();
    this.detectFidelityNotices();
    this.uploading = false;
    this.triggerReason = null;
    this.hasSentFinalChunk = false;

    /* No session is left to have ended idle; a grant starts a fresh one. */
    this.sealedForIdle = false;

    /*
     * Nor one that owes the matching resume marker: the stream that held
     * the pause marker was just withdrawn. Still paused, if it was - the
     * next input resumes capture into the ring buffer, as ever.
     */
    this.idlePauseMarkerSent = false;
  }

  /*
   * identify(userRef, traits). The reference is what it always was; the
   * traits are stringified, capped and masked here, and both ride the
   * chunk meta - on chunk 0 and the final chunk as before, and on the NEXT
   * flushed chunk when this is called after chunk 0 already went, which
   * is the normal SPA login flow and used to lose the identity entirely.
   * The in-band marker never carries the reference or the traits.
   */
  public identify(
    userRef: string,
    traits?: Record<string, string | number | boolean>,
  ): void {
    if (typeof userRef !== "string" || !userRef.trim()) {
      return;
    }

    /*
     * Traits describe one person. Calling identify() again for the same
     * person without traits keeps the ones already given; naming someone
     * else without traits must not leave the previous person's attached
     * to them.
     */
    const isSamePersonAsPage: boolean =
      this.userRef !== null &&
      SessionIdentity.isSameUserRef(this.userRef, userRef);

    const nextTraits: Record<string, string> | null =
      traits !== undefined
        ? this.maskStringMap(
            sanitizeSessionReplayStringMap(traits, TRAIT_LIMITS),
          )
        : isSamePersonAsPage
          ? this.traits
          : null;

    /*
     * Whose the session is decides what this call does (#4206). An
     * anonymous session becomes this user's, from its start - the pages
     * before the sign-in are part of the same visit. A session that
     * already belongs to someone else - one person signed out and another
     * signed in, in this tab or in another tab of the same session - ends,
     * and this user's activity starts a session of its own: a recording
     * is one person's. Only with identity capture on, because with it off
     * the reference never leaves the page and the server could not tell
     * the two people apart anyway.
     */
    const decision: SessionIdentifyDecision = this.config.captureUserIdentity
      ? SessionIdentity.decideIdentify(this.getSessionUserRef(), userRef)
      : SessionIdentifyDecision.Attach;

    if (
      decision === SessionIdentifyDecision.SwitchUser &&
      !this.stopped &&
      !this.consent.isRevoked()
    ) {
      this.startSessionForNewUser(userRef, nextTraits);
    } else {
      this.userRef = userRef;
      this.traits = nextTraits;
      this.rememberSessionUser();
    }

    this.metaDirty = true;

    const marker: SessionReplayIdentifyPayload = {
      hasTraits: this.traits !== null && Object.keys(this.traits).length > 0,
    };

    this.emitCustomEvent(SessionReplayCustomEventTag.Identify, marker);
  }

  /*
   * Who the current session belongs to: the user this page named, or else
   * the one an earlier page or another tab of the same session stored for
   * it, or null. Read from storage every time rather than cached, so a
   * sibling tab's identification is seen on this tab's very next chunk.
   * Nothing is read with identity capture off (nothing is ever stored
   * then) or while consent is withdrawn (the record was cleared with the
   * session).
   */
  private getSessionUserRef(): string | null {
    if (this.userRef !== null) {
      return this.userRef;
    }

    if (!this.config.captureUserIdentity || this.consent.isRevoked()) {
      return null;
    }

    return SessionId.readStoredUserRef(this.identity.sessionId);
  }

  /*
   * Remember for every page and tab of this session that it is this
   * page's user's. Not with identity capture off, not after stop(), and
   * only while uploading is allowed: never while consent is withdrawn
   * (nothing is written to the visitor's storage then), and under
   * RequireExplicit not before the grant - the reference is a person's,
   * unlike the random ids, and the page has not been told it may record
   * them yet. grantConsent() writes it then.
   */
  private rememberSessionUser(): void {
    if (
      this.userRef === null ||
      !this.config.captureUserIdentity ||
      !this.consent.isUploadAllowed() ||
      this.stopped
    ) {
      return;
    }

    SessionId.writeStoredUserRef(this.identity.sessionId, this.userRef);
  }

  /*
   * This tab just moved onto a session (switchSession, a pre-start grant).
   * If that session already belongs to someone - another tab identified
   * it, or signed a different user in and started it - that is whose it
   * is: the other tab's word is the newer one, and this page's own
   * reference (and the traits describing that person) stop applying here.
   * If nobody has identified it, this page's own user is carried into it.
   */
  private adoptSessionUser(): void {
    if (!this.config.captureUserIdentity) {
      return;
    }

    const storedUserRef: string | null = SessionId.readStoredUserRef(
      this.identity.sessionId,
    );

    if (storedUserRef === null) {
      this.rememberSessionUser();
      return;
    }

    if (
      this.userRef !== null &&
      !SessionIdentity.isSameUserRef(this.userRef, storedUserRef)
    ) {
      this.userRef = null;
      this.traits = null;
    }
  }

  /*
   * The userRef init option is an identify() made at load time, before
   * anything has been recorded: if the session this page resolved belongs
   * to someone else, the page joins a new session instead (nothing to
   * seal - this tab has not recorded a thing under the old one).
   */
  private applyLoadTimeUserRef(nowUnixMs: number): void {
    if (this.userRef === null || !this.config.captureUserIdentity) {
      return;
    }

    if (
      SessionIdentity.decideIdentify(
        SessionId.readStoredUserRef(this.identity.sessionId),
        this.userRef,
      ) === SessionIdentifyDecision.SwitchUser
    ) {
      this.identity = SessionId.startNewSession({
        nowUnixMs: nowUnixMs,
        tabId: this.identity.tabId,
        previousSessionId: this.identity.sessionId,
        rotationReason: SessionRotationReason.IdentityChange,
      });
    }

    this.rememberSessionUser();
  }

  /*
   * A different user signed in: the session that belonged to the previous
   * one ends here, under their name, and a new one starts for this user.
   *
   * The outgoing session is sealed BEFORE the reference changes, because
   * meta rides the final chunk and the header keeps the person it names:
   * sealed after, the previous user's recording would end filed under the
   * new user. Whatever is still in the ring buffer (a session that had not
   * started uploading) is the previous person's footage and is dropped by
   * switchSession rather than carried over.
   *
   * Every other tab of the session adopts the new id on its next tick or
   * storage event, and with it the new user (adoptSessionUser).
   */
  private startSessionForNewUser(
    userRef: string,
    traits: Record<string, string> | null,
  ): void {
    const now: number = Date.now();
    const previousSessionId: string = this.identity.sessionId;

    if (this.started) {
      this.sealCurrentSession();
    }

    this.userRef = userRef;
    this.traits = traits;

    const next: SessionIdentityState = SessionId.startNewSession({
      nowUnixMs: now,
      tabId: this.identity.tabId,
      previousSessionId: previousSessionId,
      rotationReason: SessionRotationReason.IdentityChange,
    });

    if (this.started) {
      this.switchSession(now, next, SessionRotationReason.IdentityChange);
      return;
    }

    /*
     * Not started yet - a queued identify() applied before start(). Nothing
     * has been recorded or sealed, so the recorder simply begins on the
     * new session, with a chunker bound to its start, as grantConsent()'s
     * pre-start branch does.
     */
    this.identity = next;
    this.rememberSessionUser();
    this.chunker = this.createChunker();
    this.detectFidelityNotices();

    debugLog(
      "session-rotated",
      "The session rolled over; a new recording starts here.",
      {
        previousSessionId: previousSessionId,
        sessionId: this.identity.sessionId,
        rotationReason: SessionRotationReason.IdentityChange,
      },
    );
  }

  public hasTraits(): boolean {
    return this.traits !== null && Object.keys(this.traits).length > 0;
  }

  /*
   * track(name, properties): a business event from the host page, as an
   * in-band marker the rail and timeline can show. Capped per chunk with
   * one disclosure per chunk past the cap, counted on the envelope so the
   * list can say "12 custom events" without decoding anything.
   */
  public track(
    name: string,
    properties?: Record<string, string | number | boolean>,
  ): void {
    if (this.stopped || typeof name !== "string" || !name.trim()) {
      return;
    }

    /*
     * Nothing is recorded while paused for idle, and that includes a
     * business event the page raises in the background: counted here it
     * would be a number on the session with no row behind it.
     */
    if (this.pausedForIdle) {
      return;
    }

    if (
      this.customEventsInChunk >= SESSION_REPLAY_MAX_CUSTOM_EVENTS_PER_CHUNK
    ) {
      this.customEventsDroppedInChunk++;

      /* A signal the event names is the application's, not track()'s cap. */
      this.customSignalDetector.notifyEvent(name, Date.now());
      return;
    }

    this.customEventsInChunk++;

    const payload: SessionReplayCustomPayload = {
      name: name.trim().slice(0, SESSION_REPLAY_MAX_CUSTOM_EVENT_NAME_LENGTH),
    };

    if (properties !== undefined) {
      const sanitised: Record<string, string> = this.maskStringMap(
        sanitizeSessionReplayStringMap(
          properties,
          CUSTOM_EVENT_PROPERTY_LIMITS,
        ),
        this.extendedConfig.readableEventPropertyKeys,
      );

      if (Object.keys(sanitised).length > 0) {
        payload.properties = sanitised;
      }
    }

    this.chunker.countSignal("customEventCount");
    this.emitCustomEvent(SessionReplayCustomEventTag.Custom, payload);

    /* After the event, so its marker follows the event it names. */
    this.customSignalDetector.notifyEvent(name, Date.now());
  }

  /*
   * captureSession(reason): the explicit trigger, with the page's own word
   * for why, recorded as a custom event so the rail can show it at the
   * moment it was asked for.
   */
  public captureSession(reason?: string): void {
    /*
     * The page paused recording: what is on screen now is what it asked
     * not to be recorded, so there is nothing here to capture.
     */
    if (this.pausedByPage) {
      return;
    }

    /*
     * An explicit ask for a recording, on a tab whose session ended idle,
     * starts the next session first - so the marker below lands in it
     * rather than behind the seal of the one that ended.
     */
    if (this.sealedForIdle) {
      this.wakeFromIdle();
    } else if (this.pausedForIdle) {
      /*
       * Likewise on a tab paused for idle: the page asked for this moment
       * to be recorded, so capture resumes - on a snapshot of what is on
       * screen now - and the marker lands in it. Not user activity, so the
       * next tick pauses again unless someone is actually there.
       */
      this.resumeFromIdlePause();
    }

    if (typeof reason === "string" && reason.trim()) {
      this.track("captureSession", {
        reason: reason
          .trim()
          .slice(0, SESSION_REPLAY_MAX_CAPTURE_REASON_LENGTH),
      });
    }

    this.trigger(SessionReplayTriggerReason.Manual);
  }

  /* Replace the session's tag map. */
  public setTags(tags: Record<string, string | number | boolean>): void {
    this.applyTags(sanitizeSessionReplayStringMap(tags, TAG_LIMITS));
  }

  /* Add or overwrite one tag, keeping the rest. */
  public addTag(key: string, value: string | number | boolean): void {
    if (typeof key !== "string" || !key) {
      return;
    }

    const patch: Record<string, string | number | boolean> = {};

    patch[key] = value;

    this.applyTags(mergeSessionReplayStringMaps(this.tags, patch, TAG_LIMITS));
  }

  private applyTags(next: Record<string, string> | null): void {
    if (!next) {
      return;
    }

    if (Recorder.areStringMapsEqual(this.tags, next)) {
      return;
    }

    this.tags = next;
    this.metaDirty = true;

    const payload: SessionReplayTagsPayload = { tags: { ...next } };

    this.emitCustomEvent(SessionReplayCustomEventTag.Tags, payload);
  }

  public getTags(): Record<string, string> {
    return { ...this.tags };
  }

  private static areStringMapsEqual(
    left: Record<string, string>,
    right: Record<string, string>,
  ): boolean {
    const leftKeys: Array<string> = Object.keys(left);
    const rightKeys: Array<string> = Object.keys(right);

    if (leftKeys.length !== rightKeys.length) {
      return false;
    }

    return leftKeys.every((key: string): boolean => {
      return (
        Object.prototype.hasOwnProperty.call(right, key) &&
        left[key] === right[key]
      );
    });
  }

  /*
   * Values the host page hands us are page content by another route, so
   * under MaskAllText they get the text mask exactly as a console argument
   * does. Keys are the page's own vocabulary ("plan", "tenant") and stay.
   *
   * An event's properties are handed the application's readable event
   * properties (issue #7501): a listed key keeps its value as written while
   * the value is a short token; anything else under it is masked. Traits
   * never are: they describe a person, and keep the mask.
   */
  private maskStringMap(
    map: Record<string, string>,
    readableKeys: Array<string> = [],
  ): Record<string, string> {
    return maskSessionReplayProperties(
      map,
      readableKeys,
      (value: string): string => {
        return this.masking.maskConsoleArgument(value);
      },
    );
  }

  public getSessionId(): string {
    return this.identity.sessionId;
  }

  /*
   * The session product analytics files an event under (ProductAnalytics.ts).
   * A recorder that runs keeps its session itself - idle and duration
   * rollover, other tabs' rotations. One the replay sample left out stops
   * at start() and keeps nothing, so the event itself keeps the shared
   * session alive here, and rolls it over when it went idle, as a running
   * recorder would have.
   */
  public getAnalyticsSessionId(nowUnixMs: number): string {
    if (this.startDecision === "not-sampled" && !this.consent.isRevoked()) {
      this.identity = SessionId.resolveSession(
        nowUnixMs,
        this.identity.tabId,
        this.identity.sessionId,
      );
    }

    return this.identity.sessionId;
  }

  /* What a replay chunk would say about consent: "Granted", "NotRequired" or "Unknown". */
  public getConsentState(): SessionReplayConsentState {
    return this.consent.getState();
  }

  /*
   * Who the session's events belong to, for product analytics: the user
   * the session belongs to and the traits this page gave, only while the
   * application captures identity - as on a replay chunk.
   */
  public getAnalyticsIdentity(): {
    userRef: string;
    traits: Record<string, string> | null;
  } {
    if (!this.config.captureUserIdentity || this.consent.isRevoked()) {
      return { userRef: "", traits: null };
    }

    return { userRef: this.getSessionUserRef() || "", traits: this.traits };
  }

  /*
   * A track() call's properties and a metric() point's attributes, masked
   * as the replay masks an event's properties: the readable ones kept.
   */
  public maskAnalyticsProperties(
    map: Record<string, string>,
  ): Record<string, string> {
    return this.maskStringMap(
      map,
      this.extendedConfig.readableEventPropertyKeys,
    );
  }

  public getTabId(): string {
    return this.identity.tabId;
  }

  /* "" between revokeConsent() and the next grantConsent(); see visitorId. */
  public getVisitorId(): string {
    return this.visitorId;
  }

  public isUploading(): boolean {
    return this.uploading;
  }

  public getTriggerReason(): SessionReplayTriggerReason | null {
    return this.triggerReason;
  }

  public isStopped(): boolean {
    return this.stopped;
  }

  public getStopReason(): RecorderStopReason | null {
    return this.stopReason;
  }

  public getState(): RecorderState {
    if (this.startDecision === "not-sampled") {
      return "not-sampled";
    }

    if (this.stopped) {
      return "stopped";
    }

    if (!this.started) {
      return "not-started";
    }

    if (this.pausedForIdle) {
      return "paused";
    }

    return this.uploading ? "uploading" : "recording";
  }

  public isPausedForIdle(): boolean {
    return this.pausedForIdle;
  }

  /*
   * Every gate between recording and uploading, answered. This is what a
   * support ticket needs: not "is it uploading" but "which gate is closed".
   */
  public getDecisions(): RecorderDecisions {
    const consentAllows: boolean = this.consent.isUploadAllowed();
    const transportAllows: boolean = !this.transport.isDisabled();

    let uploadBlockedBy: "consent" | "transport" | null = null;

    if (!consentAllows) {
      uploadBlockedBy = "consent";
    } else if (!transportAllows) {
      uploadBlockedBy = "transport";
    }

    return {
      isSampled: this.isSampled,
      captureTrigger: this.config.captureTrigger,
      consentMode: this.config.consentMode,
      consentState: this.consent.getState(),
      /* A stopped recorder uploads nothing whatever the gates say. */
      uploadsAllowed: consentAllows && transportAllows && !this.stopped,
      uploadBlockedBy: uploadBlockedBy,
      lastDirective: this.lastDirective,
      lastDirectiveReason: this.lastDirectiveReason,
      startDecision: this.startDecision,
      offline: this.transport.isOffline(),
      queuedChunks: this.transport.getQueueDepth(),
    };
  }

  /*
   * The documented stop, for the host page: seal the session so the server
   * knows it ended here, then tear down. What was already handed to the
   * transport still goes out - the page asked to stop recording, not to
   * destroy what it recorded. Internal stops (a server directive, the
   * breaker, the chunk cap) come through shutdown() and discard instead.
   */
  public stop(): void {
    this.shutdown("api", true);
  }

  private shutdown(reason: RecorderStopReason, seal: boolean): void {
    if (this.stopped) {
      return;
    }

    /*
     * Sealed BEFORE stopped is set, through the ordinary path: the page is
     * alive. stop() used to throw the open chunk away and never seal, so a
     * customer's logout call lost up to 15 s of footage and left the session
     * to expire as idle-timeout ten minutes later.
     */
    if (seal && this.uploading && !this.hasSentFinalChunk) {
      try {
        this.clickRecorder.stop(this.documentRef);
        this.chunker.close(true, this.getRecordingEndUnixMs(Date.now()));
      } catch {
        /* Sealing is best effort; the teardown below must still run. */
      } finally {
        /* After the close, for the reason sealCurrentSession gives. */
        this.hasSentFinalChunk = true;
      }
    }

    this.stopped = true;
    this.stopReason = reason;

    debugLog("recorder-stopped", "Recording has stopped.", {
      sessionId: this.identity.sessionId,
      reason: reason,
      uploaded: this.uploading,
      droppedEvents: this.droppedEvents,
      droppedChunks: this.transport.getDroppedChunkCount(),
      flushFailures: this.transport.getFlushFailureCount(),
    });

    if (this.flushTimer !== null) {
      clearInterval(this.flushTimer);
      this.flushTimer = null;
    }

    if (this.unsubscribeSessionChanges) {
      this.unsubscribeSessionChanges();
      this.unsubscribeSessionChanges = null;
    }

    if (this.stopRrweb) {
      try {
        this.stopRrweb();
      } catch {
        /* rrweb's teardown must not throw into the host page. */
      }

      this.stopRrweb = null;
    }

    this.errorRecorder.stop(this.windowRef);
    this.networkRecorder.stop(this.windowRef);
    this.performanceRecorder.stop();
    this.consoleRecorder.stop();
    this.routeRecorder.stop(this.windowRef);
    this.frustrationDetector.stop(this.documentRef);
    this.customSignalDetector.stop(this.documentRef);
    this.clickRecorder.stop(this.documentRef);

    this.documentRef.removeEventListener(
      "visibilitychange",
      this.visibilityListener,
    );
    this.windowRef.removeEventListener(
      "pagehide",
      this.pageHideListener as EventListener,
    );
    this.windowRef.removeEventListener(
      "pageshow",
      this.pageShowListener as EventListener,
    );
    this.documentRef.removeEventListener("focusin", this.focusInListener, true);

    for (const type of USER_INPUT_EVENTS) {
      this.documentRef.removeEventListener(type, this.userInputListener, true);
    }

    this.windowRef.removeEventListener("online", this.onlineListener);
    this.windowRef.removeEventListener("offline", this.offlineListener);

    this.pendingCustomEvents = [];

    /*
     * The ring buffer holds end-user content nothing will ever send: gone
     * in every case. The transport's queue goes too, EXCEPT after a seal:
     * those chunks are the recording the page just asked to finish - and
     * except at the chunk cap, whose disclosure chunk was the session's
     * final one. Discarding there threw away every chunk still waiting out
     * an outage, which in offline mode can be the whole session.
     */
    this.buffer.clear();

    if (!seal && reason !== "chunk-cap") {
      this.transport.discardQueue();
    }
  }

  private scrubUrl(url: string): string {
    return UrlScrubber.scrub(url, this.config.urlAllowlist);
  }

  /*
   * Deliberately tiny UA parsing rather than a UA library: the recorder
   * budget is ~50 KB gzip and the server can always re-derive more detail
   * from the request's own User-Agent header.
   */
  public static getBrowserName(userAgent: string): string {
    /*
     * Order matters: Edge and Opera both advertise Chrome, and Chrome
     * advertises Safari.
     */
    for (const candidate of BROWSER_NAME_PATTERNS) {
      if (candidate.pattern.test(userAgent)) {
        return candidate.name;
      }
    }

    return "Unknown";
  }

  public static getBrowserVersion(userAgent: string): string {
    for (const pattern of BROWSER_VERSION_PATTERNS) {
      const match: RegExpExecArray | null = pattern.exec(userAgent);
      const version: string | undefined = match ? match[1] : undefined;

      if (version !== undefined) {
        return version;
      }
    }

    return "";
  }

  public static getOsName(userAgent: string): string {
    for (const candidate of OS_NAME_PATTERNS) {
      if (candidate.pattern.test(userAgent)) {
        return candidate.name;
      }
    }

    return "Unknown";
  }

  public static getDeviceType(userAgent: string): string {
    if (TABLET_PATTERN.test(userAgent)) {
      return "tablet";
    }

    if (MOBILE_PATTERN.test(userAgent)) {
      return "mobile";
    }

    return "desktop";
  }
}
