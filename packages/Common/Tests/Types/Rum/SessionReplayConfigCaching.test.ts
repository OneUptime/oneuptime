import { describe, expect, test } from "@jest/globals";
import {
  SESSION_REPLAY_CONFIG_CACHE_CONTROL,
  SESSION_REPLAY_CONFIG_MAX_AGE_SECONDS,
  SESSION_REPLAY_CONFIG_NO_STORE,
  SESSION_REPLAY_CONFIG_VARY,
  SessionReplayConfigAnswer,
  getSessionReplayConfigCacheControl,
} from "../../../Types/Rum/SessionReplayConfigCaching";
import {
  SESSION_REPLAY_APP_IDENTIFIER_HEADER,
  SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER,
  SESSION_REPLAY_RECORDER_KIND_HEADER,
  SESSION_REPLAY_USER_REF_HEADER,
} from "../../../Types/Rum/SessionReplay";

/*
 * Which answers of GET /session-replay/v1/config a browser may keep (issue
 * #12450): a live answer to a web page that names no visitor and names its
 * recorder by content hash, for a minute, and nothing else.
 */

/* The one answer that may be kept; each case below changes one thing. */
const KEPT: SessionReplayConfigAnswer = {
  recorderKind: "dom",
  hasUserRef: false,
  enabled: true,
  directive: "continue",
  isTargeted: false,
  recorderArtifactHash: "AbCdEf0123456789",
};

describe("the config answer a browser may keep", () => {
  test("is kept privately, for a minute", () => {
    expect(SESSION_REPLAY_CONFIG_MAX_AGE_SECONDS).toBe(60);
    expect(SESSION_REPLAY_CONFIG_CACHE_CONTROL).toBe("private, max-age=60");
    expect(getSessionReplayConfigCacheControl(KEPT)).toBe(
      "private, max-age=60",
    );
  });

  test.each<[string, Partial<SessionReplayConfigAnswer>]>([
    /*
     * Targeting answers "record this user's NEXT session" once: a kept
     * false would swallow the reload a support agent asks for, and a kept
     * true would record every reload.
     */
    ["a fetch that names a visitor", { hasUserRef: true }],
    ["a targeted answer", { isTargeted: true }],
    /* The mobile recorders refresh on their own clock, past any cache. */
    [
      "an answer to the React Native recorder",
      { recorderKind: "rn-view-tree" },
    ],
    /* Any answer that says stop must not outlive its cause. */
    ["an application that is switched off", { enabled: false }],
    ["a stop directive", { directive: "stop" }],
    ["a throttle directive", { directive: "throttle" }],
    /*
     * Without a content hash the loader injects the mutable
     * latest/recorder.js with this answer's SRI hash: a kept answer would
     * pair an old hash with new bytes after an upgrade.
     */
    ["an answer without a content hash", { recorderArtifactHash: null }],
    ["an answer with an empty content hash", { recorderArtifactHash: "" }],
    [
      "an answer with no content hash field",
      { recorderArtifactHash: undefined },
    ],
  ])(
    "is never %s",
    (_label: string, change: Partial<SessionReplayConfigAnswer>) => {
      expect(getSessionReplayConfigCacheControl({ ...KEPT, ...change })).toBe(
        SESSION_REPLAY_CONFIG_NO_STORE,
      );
      expect(SESSION_REPLAY_CONFIG_NO_STORE).toBe("no-store");
    },
  );

  test("varies on every request header an answer depends on", () => {
    expect(SESSION_REPLAY_CONFIG_VARY.split(", ")).toEqual([
      "Origin",
      "x-oneuptime-token",
      "x-oneuptime-service-token",
      "x-oneuptime-ingestion-key",
      SESSION_REPLAY_APP_IDENTIFIER_HEADER,
      SESSION_REPLAY_USER_REF_HEADER,
      SESSION_REPLAY_RECORDER_KIND_HEADER,
      SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER,
    ]);

    /*
     * The user-ref header above all: an anonymous answer kept by the
     * browser must never be reused for a fetch that names a visitor.
     */
    expect(SESSION_REPLAY_CONFIG_VARY).toContain("x-oneuptime-user-ref");
  });
});
