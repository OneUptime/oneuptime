import { SessionReplayConfigResponse } from "Common/Types/Rum/SessionReplay";
import SessionReplayConsentMode from "Common/Types/Rum/SessionReplayConsentMode";
import {
  PRODUCT_ANALYTICS_EVENTS_PATH,
  ProductAnalyticsRecorderConfig,
  readProductAnalyticsRecorderConfig,
} from "Common/Types/Rum/ProductAnalyticsEvents";
import Config, { RECORDER_VERSION, RecorderInitOptions } from "./Config";
import Consent from "./Consent";
import {
  DebugRecord,
  debugLog,
  debugWarn,
  getDebugRecords,
  setEnabled,
} from "./Debug";
import {
  EarlyErrorBuffer,
  EarlyErrorRecord,
  installEarlyErrorBuffer,
} from "./EarlyErrors";
import Recorder, {
  RecorderDecisions,
  RecorderState,
  RecorderStopReason,
  SessionChangeListener,
} from "./Recorder";
import ProductAnalytics, {
  ProductAnalyticsStopReason,
} from "./ProductAnalytics";
import {
  COMMAND_QUEUE_GLOBAL,
  PRERENDERING_CHANGE_EVENT,
  forgetVisitor,
  isPrerendering,
  watchForWithdrawal,
} from "./Withdrawal";

/*
 * Entry point for the mutable `latest` artifact, bundled as an IIFE under the global
 * OneUptimeReplay.
 *
 * The loader stub (src/Loader.ts) is what a customer's page actually
 * references. It fetches the policy, honours enabled / consent / DNT / GPC,
 * and only then loads this file - which is why a bad masking release can be
 * rolled back by replacing the current bytes and SRI instead of waiting out
 * a browser cache.
 *
 * This file can also be loaded directly by a customer self-hosting the
 * bundle, in which case start() does the config fetch itself.
 */

/*
 * COMMAND_QUEUE_GLOBAL is the array of commands queued by the page before the
 * artifact finished loading. The pattern every analytics snippet uses, and it
 * matters here: the host page's consent banner may resolve before a ~50 KB
 * script does, and dropping that grant would mean recording a session we are
 * never allowed to upload.
 *
 * Entries are arrays: [command, ...arguments], e.g. ["identify", ref,
 * traits], ["track", name, properties], ["metric", name, value,
 * attributes], ["setTags", tags], ["addTag", key, value],
 * ["captureSession", reason], ["onSessionChange", callback].
 *
 * The queue stays LIVE after the drain: bootstrap() replaces its push() with
 * one that applies each entry immediately (installLiveCommandQueue). A
 * consent banner resolves seconds or minutes after a script that loads in
 * under a second, and the docs tell customers to push the decision rather
 * than wait for the global - so a queue nobody reads again after load is a
 * RequireExplicit session that records forever and uploads nothing.
 */

/* Set by the loader so a directly loaded artifact does not double-start. */
const BOOTSTRAP_FLAG_GLOBAL: string = "__ONEUPTIME_SESSION_REPLAY_STARTED__";

export type SessionReplayTraits = Record<string, string | number | boolean>;

export interface SessionReplayApi {
  version: string;

  /*
   * Called by the loader with an already-validated policy, plus whatever
   * errors its pre-load buffer caught while the artifact was downloading.
   * The third argument is optional so an OLDER cached stub calling a
   * newer artifact (or vice versa) keeps working — additive-only is the
   * rule for this contract.
   */
  bootstrap: (
    initOptions: RecorderInitOptions,
    config: SessionReplayConfigResponse,
    earlyErrors?: Array<EarlyErrorRecord>,
  ) => void;

  /* Self-service entry point for a page that hosts the bundle itself. */
  start: (initOptions?: RecorderInitOptions) => Promise<void>;

  /* Force an upload of this session; the reason lands on the timeline. */
  captureSession: (reason?: string) => void;
  grantConsent: () => void;
  revokeConsent: () => void;

  /*
   * Who this session belongs to. Traits (plan, role, tenant) are capped,
   * stringified and masked before they leave the page, and neither the
   * reference nor the traits is sent unless the application has
   * user-identity capture switched on.
   */
  identify: (userRef: string, traits?: SessionReplayTraits) => void;

  /*
   * A business event ("checkout_failed") with optional properties: a
   * marker in the recording, and - with product analytics on - an event
   * the application's Events, Funnels and Retention pages count, from
   * every session, recorded or not.
   */
  track: (name: string, properties?: SessionReplayTraits) => void;

  /*
   * A number the application measured ("cart.value", 42.5), with optional
   * attributes: a point in the metric store under the RUM application, for
   * charts, dashboards and Metrics monitors. Needs product analytics on.
   */
  metric: (
    name: string,
    value: number,
    attributes?: SessionReplayTraits,
  ) => void;

  /* Per-session tags, searchable from the session list. */
  setTags: (tags: SessionReplayTraits) => void;
  addTag: (key: string, value: string | number | boolean) => void;

  /*
   * Be told the session id - immediately if one exists, and again on every
   * rotation. This is what puts session.id on the page's own OpenTelemetry
   * resource so its traces and logs can be joined to the recording.
   */
  onSessionChange: (listener: SessionChangeListener) => () => void;

  stop: () => void;

  /*
   * Hold recording while the page shows what it does not want recorded,
   * and let it go on again: the same session, on a fresh snapshot. The
   * visitor's input does not resume it; only resume() does.
   */
  pause: () => void;
  resume: () => void;

  getSessionId: () => string | null;

  /*
   * The anonymous visitor id: one random id per browser profile that every
   * session recorded here carries, so the dashboard can group them even
   * when the page never calls identify(). Not an identity and not gated by
   * user-identity capture. "" before start, after stop, and while consent
   * is withdrawn.
   */
  getVisitorId: () => string;

  /*
   * Turn the console diagnostics on or off for this page only. The
   * localStorage switch in Debug.ts is the one to reach for when the
   * problem is that the recorder never starts, because this call needs an
   * artifact that already loaded.
   */
  setDebug: (enabled: boolean) => void;

  /*
   * Everything the recorder decided, whether or not diagnostics were on.
   *
   * This is the call a support ticket asks for: the ring is filled
   * unconditionally, and it includes the LOADER's records - the ones from
   * before this bundle existed - because both bundles share one timeline.
   */
  getDiagnostics: () => SessionReplayDiagnostics;
}

/*
 * Why bootstrap() did or did not build a recorder. Stable words: the
 * dashboard's installation test and support both read them.
 */
export type SessionReplayBootstrapDecision =
  | "not-started"
  | "started"
  | "privacy-signal"
  | "directive-stop"
  | "already-started"
  | "cancelled-before-start";

/* Shape of getDiagnostics(). Additive-only, like everything else here. */
export interface SessionReplayDiagnostics {
  version: string;
  sessionId: string | null;
  tabId: string | null;

  /*
   * Null until a recorder exists; "" while consent is withdrawn, because
   * the recorder holds no id then and mints none until the next grant.
   */
  visitorId: string | null;

  /*
   * True only while the recorder is actually recording (into memory or
   * uploading). It used to be "a recorder object exists", which answered
   * true for a recorder that had stopped on a directive, a breaker trip, the
   * chunk cap or an unsampled draw - sending every diagnosis the wrong way.
   */
  isRecording: boolean;
  isUploading: boolean;
  state: RecorderState | "none";
  stopReason: RecorderStopReason | null;
  bootstrapDecision: SessionReplayBootstrapDecision;
  triggerReason: string | null;

  /* Null until a recorder exists; every gate answered once it does. */
  decisions: RecorderDecisions | null;
  tags: Record<string, string>;
  hasTraits: boolean;
  capabilities: Array<string>;

  /*
   * Product analytics events (src/ProductAnalytics.ts): "off" when the
   * application has them off or nothing runs, "on" while they are sent,
   * else why they stopped; what is held to be sent, and how many events
   * were dropped because too many were held.
   */
  productAnalytics: {
    state: "off" | "on" | ProductAnalyticsStopReason;
    pending: number;
    dropped: number;
  };

  records: Array<DebugRecord>;
}

let activeRecorder: Recorder | null = null;

/*
 * The one that stop() ended. It still uploads what was waiting for the
 * connection, so a consent that is withdrawn then is withdrawn from it.
 */
let stoppedRecorder: Recorder | null = null;
let bootstrapDecision: SessionReplayBootstrapDecision = "not-started";

/* Product analytics events, beside the recorder; null while they are off. */
let activeAnalytics: ProductAnalytics | null = null;

/*
 * True while bootstrap() waits for a prerendered page to be opened. A call
 * the page makes meanwhile is queued (queueUntilOpened), as if the artifact
 * had not arrived yet.
 */
let waitingToBeOpened: boolean = false;

/*
 * Kept here rather than on the recorder so a listener registered before
 * the artifact loaded (through the command queue) survives into the
 * recorder, and one registered after a rotation still fires on the next.
 */
const sessionChangeListeners: Set<SessionChangeListener> =
  new Set<SessionChangeListener>();

function markStarted(): boolean {
  const globalRecord: Record<string, unknown> = globalThis as unknown as Record<
    string,
    unknown
  >;

  if (globalRecord[BOOTSTRAP_FLAG_GLOBAL] === true) {
    return false;
  }

  globalRecord[BOOTSTRAP_FLAG_GLOBAL] = true;

  return true;
}

/*
 * While a prerendered page waits to be opened there is no recorder, and a
 * call the page makes on the API is queued exactly as one it pushes onto the
 * queue, rather than dropped as a call with no recorder running: a page that
 * identifies its user or grants consent as it loads does so before anybody
 * opens it. True when the call was queued.
 */
function queueUntilOpened(entry: Array<unknown>): boolean {
  if (!waitingToBeOpened) {
    return false;
  }

  const globalRecord: Record<string, unknown> = globalThis as unknown as Record<
    string,
    unknown
  >;

  if (globalRecord[COMMAND_QUEUE_GLOBAL] === undefined) {
    globalRecord[COMMAND_QUEUE_GLOBAL] = [];
  }

  const queue: unknown = globalRecord[COMMAND_QUEUE_GLOBAL];

  if (!Array.isArray(queue)) {
    /* The drain reports a queue that is not an array. */
    return false;
  }

  queue.push(entry);

  return true;
}

function notifySessionChange(sessionId: string, tabId: string): void {
  for (const listener of Array.from(sessionChangeListeners)) {
    try {
      listener(sessionId, tabId);
    } catch {
      /* A host-page listener that throws must not break the recorder. */
    }
  }
}

export function bootstrap(
  initOptions: RecorderInitOptions,
  config: SessionReplayConfigResponse,
  earlyErrors?: Array<EarlyErrorRecord>,
): void {
  if (initOptions.debug === true) {
    setEnabled(true, "init-options");
  }

  if (activeRecorder || waitingToBeOpened) {
    debugWarn(
      "bootstrap-already-running",
      "bootstrap() called again while a recorder is running; ignored.",
    );

    return;
  }

  if (!markStarted()) {
    /*
     * Two copies of the snippet, or a stub and a self-hosted artifact on the
     * same page. Both would record the same session twice.
     */
    debugWarn(
      "bootstrap-already-started",
      "Already started on this page; ignoring a second start.",
    );

    bootstrapDecision = "already-started";
    return;
  }

  debugLog("bootstrap", "Artifact bootstrapping.", {
    recorderVersion: RECORDER_VERSION,
    earlyErrors: earlyErrors ? earlyErrors.length : 0,
  });

  /*
   * Re-checked here even though the loader already checked. The artifact may
   * be loaded directly, and a privacy signal that is only honoured on one of
   * two entry paths is not honoured. The page's preference is passed RAW:
   * an explicit value wins, and with none the server policy decides.
   */
  if (
    !Consent.isRecordingPermitted(
      initOptions.respectDoNotTrack,
      config.respectDoNotTrack,
    )
  ) {
    debugWarn(
      "privacy-signal",
      "Do Not Track or Global Privacy Control is set. Nothing is recorded.",
    );

    bootstrapDecision = "privacy-signal";
    watchForWithdrawal();
    return;
  }

  if (config.directive === "stop") {
    debugWarn(
      "directive-stop",
      "The policy carries a stop directive. Nothing is recorded.",
    );

    bootstrapDecision = "directive-stop";
    watchForWithdrawal();
    return;
  }

  /*
   * A prerendered page runs its scripts - the loader and this artifact
   * included - before anybody opens it, and many such pages are never
   * opened. Recording one made a session nobody visited: a snapshot of a
   * page no one saw, uploaded and listed, and a session id in the visitor's
   * storage. So the recorder is built only once the page is opened, from
   * what the visitor sees then. Until then the page's calls are queued and
   * the errors it throws are kept, to be applied and replayed in order.
   */
  if (isPrerendering()) {
    waitingToBeOpened = true;

    const unopenedErrors: EarlyErrorBuffer = installEarlyErrorBuffer();

    debugLog(
      "prerender-wait",
      "The browser is prerendering this page. Recording starts once it is opened.",
    );

    document.addEventListener(
      PRERENDERING_CHANGE_EVENT,
      (): void => {
        waitingToBeOpened = false;

        startRecorder(
          initOptions,
          config,
          (earlyErrors || []).concat(unopenedErrors.drain()),
        );
      },
      { once: true },
    );

    return;
  }

  startRecorder(initOptions, config, earlyErrors);
}

/* Builds the recorder and starts it: the end of bootstrap(). */
function startRecorder(
  initOptions: RecorderInitOptions,
  config: SessionReplayConfigResponse,
  earlyErrors?: Array<EarlyErrorRecord>,
): void {
  activeRecorder = new Recorder({
    initOptions: initOptions,
    config: config,
    onSessionChange: notifySessionChange,
    ...(earlyErrors && earlyErrors.length > 0
      ? { earlyErrors: earlyErrors }
      : {}),
  });

  /*
   * Commands that only SET STATE are applied BEFORE start(). Consent
   * decisions, because replayEarlyErrors() runs at the end of start() and
   * can dispatch the session's first upload, and a revokeConsent the page
   * already issued must win over that upload, not chase it. Identity and
   * tags, because chunk 0 is often closed inside start() itself and is the
   * one chunk guaranteed to carry meta - applying identify() after it
   * means the header learns the user from a later chunk instead. Only
   * actions stay queued: captureSession() pre-start would arm a trigger on
   * a recorder with no snapshot yet, and track() has no stream to land in.
   */
  drainCommandQueue(PRE_START_COMMANDS);

  if (!activeRecorder) {
    /* Revoked or stopped before it ever started. Nothing may upload. */
    debugWarn(
      "bootstrap-cancelled",
      "A queued revokeConsent() or stop() ran before start().",
    );

    bootstrapDecision = "cancelled-before-start";
    watchForWithdrawal();
    return;
  }

  activeRecorder.start();
  bootstrapDecision = "started";

  startProductAnalytics(initOptions, config);

  notifySessionChange(activeRecorder.getSessionId(), activeRecorder.getTabId());

  drainCommandQueue();
}

/*
 * Product analytics events (src/ProductAnalytics.ts), when the application
 * has them on: from a recorder that runs and from one the replay sample left
 * out alike, never from one stopped for any other reason.
 */
function startProductAnalytics(
  initOptions: RecorderInitOptions,
  config: SessionReplayConfigResponse,
): void {
  const recorder: Recorder | null = activeRecorder;
  const analyticsConfig: ProductAnalyticsRecorderConfig =
    readProductAnalyticsRecorderConfig(config.productAnalytics);

  if (
    !recorder ||
    activeAnalytics ||
    !analyticsConfig.enabled ||
    recorder.getState() === "stopped"
  ) {
    return;
  }

  const userAgent: string =
    typeof navigator !== "undefined" ? navigator.userAgent || "" : "";

  activeAnalytics = new ProductAnalytics(
    {
      url: `${initOptions.host}${PRODUCT_ANALYTICS_EVENTS_PATH}`,
      headers: Config.getIngestHeaders(initOptions),
      getSessionId: (nowUnixMs: number): string => {
        return recorder.getAnalyticsSessionId(nowUnixMs);
      },
      getVisitorId: (): string => {
        return recorder.getVisitorId();
      },
      getConsentState: (): string => {
        return recorder.getConsentState();
      },
      requiresConsent:
        config.consentMode === SessionReplayConsentMode.RequireExplicit,
      getIdentity: (): {
        userRef: string;
        traits: Record<string, string> | null;
      } => {
        return recorder.getAnalyticsIdentity();
      },
      maskProperties: (map: Record<string, string>): Record<string, string> => {
        return recorder.maskAnalyticsProperties(map);
      },
      context: {
        deviceType: Recorder.getDeviceType(userAgent),
        browserName: Recorder.getBrowserName(userAgent),
        osName: Recorder.getOsName(userAgent),
        /* The page's own (the appVersion init option, issue #6625), or "". */
        appVersion: initOptions.appVersion || "",
      },
    },
    analyticsConfig,
  );

  activeAnalytics.start();
}

export async function start(initOptions?: RecorderInitOptions): Promise<void> {
  const options: RecorderInitOptions | null =
    initOptions === undefined ? Config.readInitOptions() : initOptions;

  if (!options) {
    /*
     * The self-hosted entry point. The loader stub prints an unconditional
     * console.warn for this same condition and this path had nothing at all,
     * so a customer who bundles the artifact themselves got total silence
     * from the one failure that WAS instrumented.
     */
    debugWarn(
      "init-options-missing",
      "start() found no init options. Nothing will be recorded.",
    );

    watchForWithdrawal();
    return;
  }

  const config: SessionReplayConfigResponse | null =
    await Config.fetchConfig(options);

  /* No config, no recording. The fail-closed rule, restated at the edge. */
  if (!config) {
    debugWarn(
      "start-stopped",
      "No usable policy. start() will not record anything.",
    );

    watchForWithdrawal();
    return;
  }

  bootstrap(options, config);
}

export function captureSession(reason?: string): void {
  if (!activeRecorder) {
    if (queueUntilOpened(["captureSession", reason])) {
      return;
    }

    debugWarn(
      "api-no-recorder",
      "captureSession() called with no recorder running.",
    );

    return;
  }

  debugLog("api-capture-session", "captureSession() called.", {
    hasReason: typeof reason === "string" && reason.length > 0,
  });

  activeRecorder.captureSession(
    typeof reason === "string" ? reason : undefined,
  );
}

export function grantConsent(): void {
  if (!activeRecorder) {
    if (queueUntilOpened(["grantConsent"])) {
      return;
    }

    debugWarn(
      "api-no-recorder",
      "grantConsent() called with no recorder running.",
    );

    return;
  }

  debugLog("api-grant-consent", "grantConsent() called.");

  activeRecorder.grantConsent();

  if (activeAnalytics) {
    activeAnalytics.onConsentGranted();
  }
}

export function revokeConsent(): void {
  if (!activeRecorder && queueUntilOpened(["revokeConsent"])) {
    return;
  }

  debugLog("api-revoke-consent", "revokeConsent() called.");

  /*
   * The recorder stays: it keeps recording into memory under a withdrawn
   * consent (nothing uploads), so a later grantConsent() continues on a
   * fresh session instead of hitting "no recorder running" for the rest
   * of the page's life.
   */
  const recorder: Recorder | null = activeRecorder || stoppedRecorder;

  if (recorder) {
    recorder.revokeConsent();
  } else {
    forgetVisitor();
  }

  /* Product analytics drops what it held, and holds nothing until a grant. */
  if (activeAnalytics) {
    activeAnalytics.forget();
  }
}

/*
 * The four state-setting calls report a missing recorder the same way
 * captureSession and grantConsent do. They used to no-op in silence, so a
 * customer whose identify() ran before the artifact loaded (or after stop())
 * saw "Identity hidden" in the dashboard, nothing in getDiagnostics().records
 * and no line anywhere naming the cause - while the troubleshooting docs
 * promise exactly this code for it.
 */
function warnNoRecorder(call: string): void {
  debugWarn("api-no-recorder", `${call} called with no recorder running.`, {
    call: call,
  });
}

export function identify(userRef: string, traits?: SessionReplayTraits): void {
  if (!activeRecorder) {
    if (!queueUntilOpened(["identify", userRef, traits])) {
      warnNoRecorder("identify()");
    }

    return;
  }

  activeRecorder.identify(userRef, traits);
}

export function track(name: string, properties?: SessionReplayTraits): void {
  if (!activeRecorder) {
    if (!queueUntilOpened(["track", name, properties])) {
      warnNoRecorder("track()");
    }

    return;
  }

  activeRecorder.track(name, properties);

  if (activeAnalytics) {
    activeAnalytics.track(name, properties);
  }
}

export function metric(
  name: string,
  value: number,
  attributes?: SessionReplayTraits,
): void {
  if (!activeRecorder) {
    if (!queueUntilOpened(["metric", name, value, attributes])) {
      warnNoRecorder("metric()");
    }

    return;
  }

  if (!activeAnalytics) {
    debugWarn(
      "metric-analytics-off",
      "metric() needs product analytics on for this application. Nothing was sent.",
    );

    return;
  }

  activeAnalytics.metric(name, value, attributes);
}

export function setTags(tags: SessionReplayTraits): void {
  if (!activeRecorder) {
    if (!queueUntilOpened(["setTags", tags])) {
      warnNoRecorder("setTags()");
    }

    return;
  }

  activeRecorder.setTags(tags);
}

export function addTag(key: string, value: string | number | boolean): void {
  if (!activeRecorder) {
    if (!queueUntilOpened(["addTag", key, value])) {
      warnNoRecorder("addTag()");
    }

    return;
  }

  activeRecorder.addTag(key, value);
}

export function onSessionChange(listener: SessionChangeListener): () => void {
  if (typeof listener !== "function") {
    return (): void => {
      /* Nothing registered. */
    };
  }

  sessionChangeListeners.add(listener);

  if (activeRecorder && !activeRecorder.isStopped()) {
    try {
      listener(activeRecorder.getSessionId(), activeRecorder.getTabId());
    } catch {
      /* See notifySessionChange. */
    }
  }

  return (): void => {
    sessionChangeListeners.delete(listener);
  };
}

export function setDebug(enabled: boolean): void {
  setEnabled(enabled === true, "api");
}

export function getDiagnostics(): SessionReplayDiagnostics {
  const state: RecorderState | "none" = activeRecorder
    ? activeRecorder.getState()
    : "none";

  return {
    version: RECORDER_VERSION,
    sessionId: activeRecorder ? activeRecorder.getSessionId() : null,
    tabId: activeRecorder ? activeRecorder.getTabId() : null,
    visitorId: activeRecorder ? activeRecorder.getVisitorId() : null,
    isRecording: state === "recording" || state === "uploading",
    isUploading: activeRecorder ? activeRecorder.isUploading() : false,
    state: state,
    stopReason: activeRecorder ? activeRecorder.getStopReason() : null,
    bootstrapDecision: bootstrapDecision,
    triggerReason: activeRecorder ? activeRecorder.getTriggerReason() : null,
    decisions: activeRecorder ? activeRecorder.getDecisions() : null,
    tags: activeRecorder ? activeRecorder.getTags() : {},
    hasTraits: activeRecorder ? activeRecorder.hasTraits() : false,
    capabilities: activeRecorder ? activeRecorder.getCapabilities() : [],
    productAnalytics: activeAnalytics
      ? {
          state: activeAnalytics.getStopReason() || "on",
          pending: activeAnalytics.getPendingCount(),
          dropped: activeAnalytics.getDroppedEventCount(),
        }
      : { state: "off", pending: 0, dropped: 0 },
    records: getDebugRecords(),
  };
}

export function stop(): void {
  if (activeRecorder) {
    debugLog("api-stop", "stop() called.");

    activeRecorder.stop();
    stoppedRecorder = activeRecorder;
    activeRecorder = null;

    if (activeAnalytics) {
      activeAnalytics.stop();
      activeAnalytics = null;
    }
  } else {
    queueUntilOpened(["stop"]);
  }
}

/*
 * The page pauses recording: nothing on screen is captured from here until
 * resume(), and the visitor's own input does not resume it. A page that
 * records only some of its parts pauses on the others - OneUptime's
 * Dashboard records its first-run pages only (issue #6834). Queued like
 * the consent decisions, so a pause() pushed while the artifact loads
 * means the recorder starts paused and never snapshots that page.
 */
export function pause(): void {
  if (!activeRecorder) {
    if (!queueUntilOpened(["pause"])) {
      warnNoRecorder("pause()");
    }

    return;
  }

  activeRecorder.pause();
}

// Recording goes on: the same session, on a fresh snapshot of the page now.
export function resume(): void {
  if (!activeRecorder) {
    if (!queueUntilOpened(["resume"])) {
      warnNoRecorder("resume()");
    }

    return;
  }

  activeRecorder.resume();
}

export function getSessionId(): string | null {
  return activeRecorder && !activeRecorder.isStopped()
    ? activeRecorder.getSessionId()
    : null;
}

/*
 * Mirrors getSessionId() - nothing for a recorder that never ran or has
 * stopped - but answers "" rather than null: the id is a string on the
 * wire and inside the recorder, where "" already means "no visitor id
 * right now" (consent withdrawn), and one empty value is easier for a host
 * page to key its own analytics on than two.
 */
export function getVisitorId(): string {
  return activeRecorder && !activeRecorder.isStopped()
    ? activeRecorder.getVisitorId()
    : "";
}

export const version: string = RECORDER_VERSION;

/*
 * The commands that may (and must) run before the recorder starts: they
 * decide WHETHER anything records or uploads at all, or set state chunk 0
 * should carry, and all are safe on a not-yet-started recorder. Everything
 * else waits until after start().
 */
const PRE_START_COMMANDS: ReadonlyArray<string> = [
  "grantConsent",
  "revokeConsent",
  "stop",
  "pause",
  "resume",
  "identify",
  "setTags",
  "addTag",
];

function isTraits(value: unknown): value is SessionReplayTraits {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function isTagValue(value: unknown): value is string | number | boolean {
  return (
    typeof value === "string" ||
    typeof value === "number" ||
    typeof value === "boolean"
  );
}

/*
 * Apply commands the page queued before this bundle arrived. Unknown command
 * names are ignored rather than thrown on: the page may have been written
 * against a newer recorder than the one the config pinned.
 *
 * With `only`, just the named commands are consumed and everything else
 * stays queued for a later full drain.
 */
function drainCommandQueue(only?: ReadonlyArray<string>): void {
  const globalRecord: Record<string, unknown> = globalThis as unknown as Record<
    string,
    unknown
  >;

  const queue: unknown = globalRecord[COMMAND_QUEUE_GLOBAL];

  if (!Array.isArray(queue)) {
    /*
     * Reported on the FULL drain only. bootstrap() drains twice - the
     * pre-start commands before start(), then everything after - and
     * warning on both put the same line in the console twice for one page
     * load, which reads like two different faults.
     */
    if (queue !== undefined) {
      if (!only) {
        debugWarn(
          "command-queue-not-an-array",
          `window.${COMMAND_QUEUE_GLOBAL} is not an array; queued commands ignored.`,
          { type: typeof queue },
        );
      }

      return;
    }

    /*
     * No queue on the page at all - the common case, because most pages
     * queue nothing before the artifact arrives. One is created anyway, and
     * created LIVE, because the documented banner snippet is
     * `(window.OneUptimeReplayQueue = window.OneUptimeReplayQueue || []).push(...)`:
     * with no array waiting for it, that creates a fresh plain one and the
     * grant it carries would never be applied by anybody.
     */
    if (!only) {
      const created: Array<unknown> = [];

      globalRecord[COMMAND_QUEUE_GLOBAL] = created;
      installLiveCommandQueue(created);
    }

    return;
  }

  const remainder: Array<unknown> = [];

  for (const entry of queue) {
    if (!Array.isArray(entry)) {
      continue;
    }

    if (only) {
      const command: unknown = entry[0];

      if (typeof command !== "string" || !only.includes(command)) {
        remainder.push(entry);
        continue;
      }
    }

    applyCommand(entry);
  }

  globalRecord[COMMAND_QUEUE_GLOBAL] = remainder;

  /*
   * The FULL drain is the last one bootstrap() does, so from here the queue
   * has to keep working by itself - see installLiveCommandQueue.
   */
  if (!only) {
    installLiveCommandQueue(remainder);
  }
}

/* Apply one [command, ...arguments] entry. */
function applyCommand(entry: Array<unknown>): void {
  const command: unknown = entry[0];
  const first: unknown = entry[1];
  const second: unknown = entry[2];

  if (command === "captureSession") {
    captureSession(typeof first === "string" ? first : undefined);
  } else if (command === "grantConsent") {
    grantConsent();
  } else if (command === "revokeConsent") {
    revokeConsent();
  } else if (command === "identify" && typeof first === "string") {
    identify(first, isTraits(second) ? second : undefined);
  } else if (command === "track" && typeof first === "string") {
    track(first, isTraits(second) ? second : undefined);
  } else if (command === "metric" && typeof first === "string") {
    metric(
      first,
      second as number,
      isTraits(entry[3]) ? (entry[3] as SessionReplayTraits) : undefined,
    );
  } else if (command === "setTags" && isTraits(first)) {
    setTags(first);
  } else if (
    command === "addTag" &&
    typeof first === "string" &&
    isTagValue(second)
  ) {
    addTag(first, second);
  } else if (command === "onSessionChange" && typeof first === "function") {
    onSessionChange(first as SessionChangeListener);
  } else if (command === "stop") {
    stop();
  } else if (command === "pause") {
    pause();
  } else if (command === "resume") {
    resume();
  } else {
    /*
     * Unknown names are ignored rather than thrown on - the page may have
     * been written against a newer recorder than the config pinned - but
     * ignoring them SILENTLY is how a misspelt "grantconsent" becomes a
     * session that records forever and uploads nothing.
     */
    debugWarn(
      "command-queue-unknown-command",
      "A queued command was not recognised and was dropped.",
      { command: typeof command === "string" ? command : typeof command },
    );
  }
}

/*
 * Turn the drained queue into a LIVE one: push() applies the entry there and
 * then, exactly as the analytics snippet pattern (and our own docs) promise -
 * "they are applied as soon as it arrives". The array is kept, and pushed
 * entries are still appended to it, so anything the page queued before the
 * artifact loaded reads back the way it always did.
 *
 * Guarded against a double install (bootstrap drains once at the end, but a
 * page may load two copies of the snippet) with a marker on the function
 * itself rather than on the array, so a page that replaces the whole global
 * with a fresh array simply gets the plain-array behaviour back.
 */
const LIVE_QUEUE_MARKER: string = "__oneuptimeLive";

function installLiveCommandQueue(queue: Array<unknown>): void {
  const push: unknown = queue.push;

  if (
    typeof push === "function" &&
    (push as unknown as Record<string, unknown>)[LIVE_QUEUE_MARKER] === true
  ) {
    return;
  }

  const livePush: (...entries: Array<unknown>) => number = (
    ...entries: Array<unknown>
  ): number => {
    for (const entry of entries) {
      Array.prototype.push.call(queue, entry);

      if (!Array.isArray(entry)) {
        continue;
      }

      try {
        applyCommand(entry);
      } catch (error: unknown) {
        /*
         * A command that throws must not throw out of the page's own
         * push() - but it must not vanish either: a grantConsent() that
         * failed is the difference between a session that uploads and one
         * that never does.
         */
        debugWarn(
          "command-queue-command-failed",
          "A queued command threw while being applied.",
          {
            command: typeof entry[0] === "string" ? entry[0] : typeof entry[0],
            error: error instanceof Error ? error.name : typeof error,
          },
        );
      }
    }

    return queue.length;
  };

  (livePush as unknown as Record<string, unknown>)[LIVE_QUEUE_MARKER] = true;

  /*
   * defineProperty rather than assignment: Array.prototype.push is not
   * enumerable, and an enumerable own "push" on the queue would show up in
   * anything the page does with Object.keys or a deep comparison of it.
   */
  Object.defineProperty(queue, "push", {
    value: livePush,
    writable: true,
    enumerable: false,
    configurable: true,
  });
}
