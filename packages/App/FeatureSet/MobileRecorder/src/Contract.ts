/*
 * Build-time copy of the pure session-replay wire contract. This package is
 * installed in customer React Native applications and must not pull the
 * OneUptime monorepo's Common package into their bundle. Contract-parity
 * tests compare these additive constants with Common in the repository.
 */

export const SESSION_REPLAY_WIRE_VERSION: number = 1;
export const SESSION_REPLAY_SCHEMA_VERSION: number = 1;
/*
 * octet-stream, not a vendor type: a web application firewall on the OWASP
 * Core Rule Set (Azure Front Door among them) refuses a Content-Type that
 * is not on its allowlist, and octet-stream is on it and never parsed. The
 * server accepts both. See Common/Types/Rum/SessionReplay.
 */
export const SESSION_REPLAY_CONTENT_TYPE: string = "application/octet-stream";
export const SESSION_REPLAY_LEGACY_CONTENT_TYPE: string =
  "application/vnd.oneuptime.session-replay.v1";

/*
 * Copy of Common/Utils/Rum/SessionReplayWireEncoding, which explains why a
 * frame's envelope line has its `%`, `&` and `http/` escaped and a space
 * before its newline: a firewall's request-smuggling rule (CRS 921110)
 * would otherwise read a trait value or a URL plus that newline as an HTTP
 * request line.
 */
export const SESSION_REPLAY_ENVELOPE_TERMINATOR: string = " \n";

const ESCAPED_SEQUENCES: RegExp = /[%&]|(http)\//gi;

export function escapeSessionReplayJson(json: string): string {
  return json.replace(
    ESCAPED_SEQUENCES,
    (match: string, http: string | undefined): string => {
      if (http !== undefined) {
        return `${http}\\/`;
      }

      return match === "%" ? "\\u0025" : "\\u0026";
    },
  );
}

export function encodeSessionReplayEnvelopeLine(envelope: unknown): string {
  return (
    escapeSessionReplayJson(JSON.stringify(envelope)) +
    SESSION_REPLAY_ENVELOPE_TERMINATOR
  );
}

export const SESSION_REPLAY_APP_IDENTIFIER_HEADER: string =
  "x-oneuptime-app-identifier";
export const SESSION_REPLAY_RECORDER_KIND_HEADER: string =
  "x-oneuptime-replay-recorder-kind";
export const SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER: string =
  "x-oneuptime-mobile-app-identifier";
export const SESSION_REPLAY_USER_REF_HEADER: string = "x-oneuptime-user-ref";
export const SESSION_REPLAY_MAX_USER_REF_LENGTH: number = 512;
export const AUTH_TOKEN_HEADER: string = "x-oneuptime-token";

export const CONFIG_PATH: string = "/telemetry/session-replay/v1/config";
export const CHUNK_PATH: string = "/telemetry/session-replay/v1/chunk";
export const SESSION_REPLAY_FLUSH_INTERVAL_MS: number = 15_000;
export const SESSION_REPLAY_FLUSH_BYTES: number = 256 * 1024;
export const SESSION_REPLAY_CHECKOUT_INTERVAL_MS: number = 60_000;
export const SESSION_REPLAY_ROLLING_BUFFER_MS: number = 60_000;
export const SESSION_REPLAY_ROLLING_BUFFER_BYTES: number = 2 * 1024 * 1024;
export const SESSION_REPLAY_IDLE_ROLLOVER_MS: number = 30 * 60_000;
/*
 * How long the recorder keeps capturing with nobody using the app (Common's
 * SESSION_REPLAY_IDLE_PAUSE_MS). After this long without a touch it stops
 * capturing altogether - no view-tree sample, no checkout, no chunk - and
 * the next touch, or the app coming back to the foreground, resumes the
 * same session on a fresh snapshot, as long as that comes inside
 * SESSION_REPLAY_IDLE_ROLLOVER_MS.
 */
export const SESSION_REPLAY_IDLE_PAUSE_MS: number = 5 * 60_000;
export const SESSION_REPLAY_MAX_SESSION_MS: number = 4 * 60 * 60_000;
export const SESSION_REPLAY_MAX_DECOMPRESSED_FRAME_BYTES: number =
  8 * 1024 * 1024;
export const MAX_SESSION_REPLAY_CHUNK_BYTES: number = 2 * 1024 * 1024;
export const MAX_SESSION_REPLAY_CHUNKS_PER_REQUEST: number = 8;
export const MAX_SESSION_REPLAY_CHUNKS_PER_SESSION: number = 480;
/*
 * Offline mode: how long a chunk may wait on the device for a connection.
 * The server allows exactly this much upload delay when it places a late
 * recording on its timeline (Common's SESSION_REPLAY_MAX_OFFLINE_DELAY_MS).
 */
export const SESSION_REPLAY_MAX_OFFLINE_DELAY_MS: number =
  3 * 24 * 60 * 60 * 1000;
export const MOBILE_CAPTURE_INTERVAL_MS: number = 500;
type MobileRecorderKind = "rn-view-tree";
export const MOBILE_RECORDER_KIND: MobileRecorderKind = "rn-view-tree";
export const SYNTHETIC_RRWEB_VERSION: string = "synthetic-1";

declare const __ONEUPTIME_MOBILE_RECORDER_VERSION__: string;

export const RECORDER_VERSION: string =
  typeof __ONEUPTIME_MOBILE_RECORDER_VERSION__ === "string"
    ? __ONEUPTIME_MOBILE_RECORDER_VERSION__
    : "0.0.0-dev";

export const SESSION_REPLAY_MOBILE_RECORDER_CAPABILITIES: ReadonlyArray<string> =
  [
    "mobile-view-tree",
    "mobile-touch-events",
    "custom-events",
    "traits",
    "tags",
    "visibility",
    "visitor-id",
    "route-events",
    "js-errors",
  ];

export enum SessionReplayMaskingMode {
  MaskSensitiveInputsOnly = "MaskSensitiveInputsOnly",
  MaskInputsOnly = "MaskInputsOnly",
  MaskAllText = "MaskAllText",
}

export enum SessionReplayConsentMode {
  RequireExplicit = "RequireExplicit",
  NotRequired = "NotRequired",
}

export enum SessionReplayCaptureTrigger {
  Always = "Always",
  OnErrorOrFrustration = "OnErrorOrFrustration",
}

export enum SessionReplayTriggerReason {
  Error = "error",
  Frustration = "frustration",
  Sampled = "sampled",
  Manual = "manual",
  Performance = "performance",
}

export enum SessionReplayFidelityNotice {
  MobileImagesOpaque = "mobile-images-opaque",
  MobileWebViewOpaque = "mobile-webview-opaque",
  MobileCanvasOpaque = "mobile-canvas-opaque",
  MobileAnimationSampled = "mobile-animation-sampled",
  BufferOverflow = "buffer-overflow",
  SnapshotTooLarge = "snapshot-too-large",
}

/*
 * Frustration signals (issue #6443), copied from Common's
 * Types/Rum/SessionReplayFrustrationSignals: what the config response
 * carries about the application's rules and its signals of its own, and
 * how a chunk counts the signals it saw. ContractParity holds every type
 * and number here identical to Common's.
 *
 * This recorder detects the application's own tap, page, event and error
 * signals. The built-in rules (rage, dead and error clicks, refresh rage)
 * and click signals are about a mouse on a web page, and only the browser
 * recorder detects them.
 */
export type SessionReplayCustomSignalTrigger =
  | "click"
  | "tap"
  | "page"
  | "event"
  | "error";

export interface SessionReplayRageClickRule {
  isEnabled: boolean;
  clickCount: number;
  windowMs: number;
  radiusPx: number;
  ignoreSelectors: Array<string>;
}

export interface SessionReplayDeadClickRule {
  isEnabled: boolean;
  timeoutMs: number;
  ignoreSelectors: Array<string>;
}

export interface SessionReplayErrorClickRule {
  isEnabled: boolean;
  windowMs: number;
}

export interface SessionReplayRefreshRageRule {
  isEnabled: boolean;
  reloadCount: number;
  windowSeconds: number;
}

export interface SessionReplayCustomSignalConfig {
  name: string;
  trigger: SessionReplayCustomSignalTrigger;
  match: string;
  isFrustration: boolean;
}

export interface SessionReplayFrustrationSignalsConfig {
  rageClick: SessionReplayRageClickRule;
  deadClick: SessionReplayDeadClickRule;
  errorClick: SessionReplayErrorClickRule;
  refreshRage: SessionReplayRefreshRageRule;
  customSignals: Array<SessionReplayCustomSignalConfig>;
}

export interface SessionReplayCustomSignalCount {
  name: string;
  count: number;
  frustrationCount: number;
}

export const SESSION_REPLAY_MAX_CUSTOM_SIGNALS: number = 20;
export const SESSION_REPLAY_MAX_CUSTOM_SIGNAL_NAME_LENGTH: number = 40;
export const SESSION_REPLAY_MAX_CUSTOM_SIGNAL_MATCH_LENGTH: number = 200;
export const SESSION_REPLAY_MAX_CUSTOM_SIGNAL_EVENT_NAME_LENGTH: number = 64;
/* The same signal is not counted twice within a second. */
export const SESSION_REPLAY_CUSTOM_SIGNAL_COOLDOWN_MS: number = 1000;
/* How many signal markers one chunk holds. */
export const SESSION_REPLAY_MAX_CUSTOM_SIGNAL_EVENTS_PER_CHUNK: number = 50;

export type SessionReplayConsentState = "Granted" | "NotRequired" | "Unknown";
export type SessionReplayDirective = "continue" | "stop" | "throttle";
export type SessionReplayPayloadEncoding = "gzip" | "identity";
export type SessionReplayRecorderKind = "dom" | "rn-view-tree";

export interface SessionReplayConfigResponse {
  enabled: boolean;
  recorderVersion: string;
  maskingMode: SessionReplayMaskingMode;
  captureTrigger: string;
  consentMode: SessionReplayConsentMode;
  samplePercentage: number;
  maskSelectors: Array<string>;
  blockSelectors: Array<string>;
  urlAllowlist: Array<string>;
  recordCanvas: boolean;
  captureUserIdentity: boolean;
  ignoreErrorPatterns: Array<string>;
  respectDoNotTrack: boolean;
  configEpoch: number;
  directive: SessionReplayDirective;
  isTargeted?: boolean;
  disabledReason?: string;
  disabledDetail?: string;
  /*
   * Beside enabled:true, in disabledDetail's words: why no session is
   * recorded while the app sends its product analytics events alone
   * (Common's SessionReplayConfigResponse, issues #20436 and #20653).
   */
  sessionReplayDisabledDetail?: string;
  /* When the spent budget that either of them names clears. */
  budgetResetsAt?: string;
  debug?: boolean;
  frustrationSignals?: SessionReplayFrustrationSignalsConfig;
  /*
   * Product analytics events (Common's SessionReplayConfigResponse
   * .productAnalytics, issue #6629): absent reads as off.
   */
  productAnalytics?: {
    enabled: boolean;
    userPropertyKeys: Array<string>;
  };
  /*
   * Readable event properties (Common's SessionReplayConfigResponse
   * .readableEventPropertyKeys, issue #7501): the property keys whose short
   * token values stay as written. Absent reads as none.
   */
  readableEventPropertyKeys?: Array<string>;
}

export interface SessionReplaySignalCounts {
  errorCount: number;
  rageClickCount: number;
  deadClickCount: number;
  errorClickCount: number;
  refreshRageCount: number;
  routeCount: number;
  clickCount?: number;
  customEventCount?: number;
  customSignals?: Array<SessionReplayCustomSignalCount>;
}

/* The counts a chunk adds one to at a time. */
export type SessionReplayNumericSignalKey = Exclude<
  keyof SessionReplaySignalCounts,
  "customSignals"
>;

export interface SessionReplayChunkMeta {
  entryUrl: string;
  browserName: string;
  browserVersion: string;
  osName: string;
  deviceType: string;
  viewportWidth: number;
  viewportHeight: number;
  identifiedUserRef?: string;
  visitorId?: string;
  identifiedUserTraits?: Record<string, string>;
  tags?: Record<string, string>;
}

export interface SessionReplayChunkEnvelope {
  v: number;
  appIdentifier: string;
  sessionId: string;
  tabId: string;
  chunkIndex: number;
  sessionStartUnixMs: number;
  clientSendUnixMs: number;
  chunkStartOffsetMs: number;
  chunkEndOffsetMs: number;
  eventCount: number;
  hasFullSnapshot: boolean;
  isFinal: boolean;
  recorderKind: SessionReplayRecorderKind;
  schemaVersion: number;
  rrwebVersion: string;
  recorderVersion: string;
  maskingMode: SessionReplayMaskingMode;
  consentState: SessionReplayConsentState;
  triggerReason: SessionReplayTriggerReason;
  payloadEncoding: SessionReplayPayloadEncoding;
  payloadBytes: number;
  url: string;
  routes?: Array<string>;
  signals: SessionReplaySignalCounts;
  fidelityNotices: Array<string>;
  droppedEvents: number;
  flushFailures: number;
  meta?: SessionReplayChunkMeta;
  capabilities?: Array<string>;
}

export interface SessionReplayChunkResponse {
  directive: SessionReplayDirective;
  configEpoch: number;
  retryAfterSeconds?: number;
  reason?: string;
}

export enum RrwebEventType {
  DomContentLoaded = 0,
  Load = 1,
  FullSnapshot = 2,
  IncrementalSnapshot = 3,
  Meta = 4,
  Custom = 5,
}

export enum RrwebIncrementalSource {
  Mutation = 0,
  MouseMove = 1,
  MouseInteraction = 2,
  Scroll = 3,
  ViewportResize = 4,
  Input = 5,
  TouchMove = 6,
}

export enum RrwebMouseInteractionType {
  TouchStart = 7,
  TouchEnd = 9,
}

export interface RrwebEvent<TData = unknown> {
  type: RrwebEventType;
  data: TData;
  timestamp: number;
}

export const ROUTE_CUSTOM_EVENT_TAG: string = "oneuptime.route";
export const ERROR_CUSTOM_EVENT_TAG: string = "oneuptime.error";
export const CUSTOM_EVENT_TAG: string = "oneuptime.custom";
export const IDENTIFY_CUSTOM_EVENT_TAG: string = "oneuptime.identify";
export const TAGS_CUSTOM_EVENT_TAG: string = "oneuptime.tags";
export const VISIBILITY_CUSTOM_EVENT_TAG: string = "oneuptime.visibility";
export const TOUCH_CUSTOM_EVENT_TAG: string = "oneuptime.touch";
export const SESSION_ROTATED_CUSTOM_EVENT_TAG: string =
  "oneuptime.session-rotated";

/*
 * A signal of the application's own (Common's
 * SessionReplayCustomEventTag.CustomSignal and its payload). Carries the
 * signal's name, never what it matched: not the error's text, not the
 * route.
 */
export const CUSTOM_SIGNAL_CUSTOM_EVENT_TAG: string = "oneuptime.signal";

export interface SessionReplayCustomSignalPayload {
  name: string;
  trigger: SessionReplayCustomSignalTrigger;
  isFrustration: boolean;
  atUnixMs: number;
  /*
   * Present for click signals, and for a tap signal whose touch was
   * recorded. Viewport coordinates, never content.
   */
  x?: number;
  y?: number;
}

/*
 * The idle pause's two markers, copied from Common's
 * SessionReplayCustomEvents with their payloads. The player draws the
 * stretch between them as unrecorded rather than as footage of a screen
 * that sat still, so nothing at all is recorded between the two.
 */
export const IDLE_PAUSED_CUSTOM_EVENT_TAG: string = "oneuptime.idle-paused";
export const IDLE_RESUMED_CUSTOM_EVENT_TAG: string = "oneuptime.idle-resumed";

/* The last thing in the stream before an idle pause. */
export interface SessionReplayIdlePausedPayload {
  /* The last input before the pause: where the user actually stopped. */
  idleSinceUnixMs: number;
  /* When capture stopped. */
  pausedAtUnixMs: number;
  /*
   * "page" when a web page paused recording itself (the browser recorder's
   * OneUptimeReplay.pause(), issue #6834). This recorder has no such call
   * and never sets it: every pause it marks is one nobody used the app for.
   */
  reason?: "page";
}

/*
 * The first marker after an idle pause, directly behind the fresh snapshot
 * that resumed capture. Carries the pause's start too, so the unrecorded
 * stretch can be drawn from this marker alone.
 */
export interface SessionReplayIdleResumedPayload {
  pausedAtUnixMs: number;
  resumedAtUnixMs: number;
  /*
   * The reason of the pause this ends, as its paused marker gave it
   * (issue #7498). Never set here, as reason is never set on a paused
   * marker of this recorder's.
   */
  reason?: "page";
}
