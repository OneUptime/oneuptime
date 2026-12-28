import {
  SESSION_REPLAY_APP_IDENTIFIER_HEADER,
  SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER,
  SESSION_REPLAY_RECORDER_KIND_HEADER,
  SESSION_REPLAY_USER_REF_HEADER,
  SessionReplayDirective,
  SessionReplayRecorderKind,
} from "./SessionReplay";

/*
 * Who may keep an answer of GET /session-replay/v1/config, and for how long.
 *
 * The loader asks for the policy on every full page load, and a multi-page
 * site loads a page every few seconds per visitor: nearly every answer is
 * the one the same browser got a moment before. One answer may be kept by
 * the browser that asked, for a minute, when all of these hold:
 *
 *  - The web loader asked. The mobile recorders refresh their policy on a
 *    clock of their own and ask past any cache when the app comes back.
 *  - The page named no visitor (no user-ref header). Targeting is a
 *    one-shot answer to "record this user's NEXT session": a kept
 *    isTargeted false would swallow the reload a support agent asks for,
 *    and a kept true would record every reload instead of one.
 *  - Replay is on for the application (directive "continue"). An answer
 *    that says stop - switched off, budget spent, policy unavailable, no
 *    recorder built - is never kept, so the page load after the cause
 *    clears records.
 *  - The answer names the recorder by its content hash. That URL serves
 *    those bytes or nothing, so a kept answer cannot pair an old integrity
 *    hash with new bytes, as the mutable latest/recorder.js URL would. After
 *    an upgrade a kept answer names the previous build, which the server no
 *    longer has: the loader then asks again past the cache, once.
 *
 * A minute, and not the five the endpoint once answered: a policy change
 * (a stricter masking mode, a page rule) reaches new page loads within this
 * plus the server's own 60-second policy cache. A recorder already running
 * keeps the policy its page loaded with either way, and the chunk answer's
 * directive still stops it within one upload when replay is switched off.
 *
 * Private, so no shared cache keeps it: the answer belongs to one
 * application's token. Vary names every request header an answer depends
 * on, for the browser's cache and for any cache that ignores `private`.
 */
export const SESSION_REPLAY_CONFIG_MAX_AGE_SECONDS: number = 60;

export const SESSION_REPLAY_CONFIG_CACHE_CONTROL: string = `private, max-age=${SESSION_REPLAY_CONFIG_MAX_AGE_SECONDS}`;

export const SESSION_REPLAY_CONFIG_NO_STORE: string = "no-store";

export const SESSION_REPLAY_CONFIG_VARY: string = [
  "Origin",
  "x-oneuptime-token",
  "x-oneuptime-service-token",
  "x-oneuptime-ingestion-key",
  SESSION_REPLAY_APP_IDENTIFIER_HEADER,
  SESSION_REPLAY_USER_REF_HEADER,
  SESSION_REPLAY_RECORDER_KIND_HEADER,
  SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER,
].join(", ");

export interface SessionReplayConfigAnswer {
  recorderKind: SessionReplayRecorderKind;
  // The request carried a user-ref header.
  hasUserRef: boolean;
  enabled: boolean;
  directive: SessionReplayDirective;
  isTargeted: boolean;
  recorderArtifactHash: string | null | undefined;
}

// The Cache-Control header for one answer of the config endpoint.
export function getSessionReplayConfigCacheControl(
  answer: SessionReplayConfigAnswer,
): string {
  const isKept: boolean =
    answer.recorderKind === "dom" &&
    !answer.hasUserRef &&
    answer.enabled &&
    answer.directive === "continue" &&
    !answer.isTargeted &&
    Boolean(answer.recorderArtifactHash);

  return isKept
    ? SESSION_REPLAY_CONFIG_CACHE_CONTROL
    : SESSION_REPLAY_CONFIG_NO_STORE;
}
