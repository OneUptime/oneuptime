import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import * as React from "react";
import SessionReplayPlayer, {
  LIVE_MANIFEST_POLL_MS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SessionReplay/SessionReplayPlayer";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";
import {
  advance,
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";
import { Deferred, deferred } from "./TimeRangeZoomPageHarness";

/*
 * #12692: THE SESSION REPLAY PLAYER READS A LIVE SESSION'S MANIFEST AGAIN
 * ONLY WHILE ITS TAB IS SHOWN.
 *
 * A session that is still recording - or has ended but is not finalized
 * yet, 10 to 15 minutes - has its manifest read again every 30 seconds, for
 * the footage recorded since and the finalized header. The poll ran on a
 * setInterval of its own, 120 reads an hour in a tab left hidden, each one
 * a manifest request the server answers by listing the session's chunks.
 * It now runs on useVisibilityAwareInterval. Drawn for real, with only the
 * API and rrweb stood in for, the player reads:
 *
 *   - nothing while its tab is hidden; once when it is shown again, and 30
 *     seconds after that;
 *   - nothing more while a refresh outlasts the 30 seconds;
 *   - nothing again once the session is finalized;
 *
 * and every refresh names the view the first read opened, so the server
 * writes no second audit row.
 */

/*
 * The player starts downloading rrweb when it is drawn, beside the manifest.
 * rrweb is the Dashboard's alone, and the Common Test job installs Common's
 * packages only: where it is missing, the download fails, the player shows
 * that the replay engine could not be downloaded, and it polls nothing. A
 * stand-in, then, whose Replayer is never built here: no tab has a chunk.
 */
jest.mock(
  "rrweb",
  () => {
    return {
      Replayer: class {},
    };
  },
  { virtual: true },
);

const PROJECT_ID: ObjectID = new ObjectID(
  "7d3f1a2b-4c5d-4e6f-8a9b-0c1d2e3f4a5b",
);
const APP_ID: ObjectID = new ObjectID("0193c0de-1111-4aaa-8bbb-000000000001");
const SESSION_ID: string = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
const VIEW_ID: string = "0193c0de-3333-4aaa-8bbb-000000000003";

const MINUTE_MS: number = 60 * 1000;

/*
 * The manifest of a session whose footage has not been flushed yet: no tab
 * has a chunk, so no engine is built and nothing but the manifest is read.
 */
function manifest(options: { isFinalized: boolean }): JSONObject {
  return {
    viewId: VIEW_ID,
    isChunkIndexTruncated: false,
    tabs: [],
    header: {
      sessionId: SESSION_ID,
      rumApplicationId: APP_ID.toString(),
      isFinalized: options.isFinalized,
      hasRecordingEnded: false,
    },
  };
}

function answer(options: { isFinalized: boolean }): HTTPResponse<JSONObject> {
  return new HTTPResponse<JSONObject>(200, manifest(options), {});
}

let postSpy: ReturnType<typeof jest.spyOn>;

// Every manifest request, with its body.
function manifestRequests(): Array<JSONObject> {
  return postSpy.mock.calls
    .map((call: Array<unknown>): { url: unknown; data: JSONObject } => {
      return call[0] as { url: unknown; data: JSONObject };
    })
    .filter((request: { url: unknown; data: JSONObject }): boolean => {
      return String(request.url).includes("/session-replay/manifest");
    })
    .map((request: { url: unknown; data: JSONObject }): JSONObject => {
      return request.data;
    });
}

// The reads again of a manifest already open: the poll's.
function refreshes(): number {
  return manifestRequests().filter((body: JSONObject): boolean => {
    return body["isRefresh"] === true;
  }).length;
}

async function draw(): Promise<void> {
  await act(async () => {
    render(
      <SessionReplayPlayer rumApplicationId={APP_ID} sessionId={SESSION_ID} />,
    );
  });

  // The manifest has landed: the player is drawn, live.
  expect(await screen.findByTestId("replay-player")).toHaveAttribute(
    "data-replay-live",
    "true",
  );
}

beforeEach(() => {
  jest.useFakeTimers();
  tickOnTheInterval();

  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  jest.spyOn(ModelAPI, "getList").mockResolvedValue({
    data: [],
    count: 0,
    skip: 0,
    limit: 10,
  } as never);

  postSpy = jest.spyOn(API, "post").mockImplementation((async () => {
    return answer({ isFinalized: false });
  }) as never);
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
  resetTabVisibility();
});

describe("SessionReplayPlayer's live manifest poll", () => {
  test("reads the manifest again every 30 seconds while the session is live, naming the view it opened", async () => {
    await draw();

    expect(manifestRequests()).toHaveLength(1);
    expect(refreshes()).toBe(0);

    await advance(LIVE_MANIFEST_POLL_MS - 1_000);
    expect(refreshes()).toBe(0);
    await advance(1_000);
    expect(refreshes()).toBe(1);

    await advance(LIVE_MANIFEST_POLL_MS);
    expect(refreshes()).toBe(2);

    for (const body of manifestRequests().slice(1)) {
      expect(body["viewId"]).toBe(VIEW_ID);
      expect(body["sessionId"]).toBe(SESSION_ID);
    }
  });

  test("hidden for an hour it reads nothing; shown again, once at once, and again 30 seconds later", async () => {
    await draw();

    await setTabVisibility("hidden");
    await advance(60 * MINUTE_MS);
    expect(refreshes()).toBe(0);

    await setTabVisibility("visible");
    expect(refreshes()).toBe(1);

    await advance(LIVE_MANIFEST_POLL_MS - 1_000);
    expect(refreshes()).toBe(1);
    await advance(1_000);
    expect(refreshes()).toBe(2);
  });

  test("a refresh that outlasts the 30 seconds is left to land: no refresh starts on top of it", async () => {
    await draw();

    const held: Deferred<HTTPResponse<JSONObject>> =
      deferred<HTTPResponse<JSONObject>>();
    postSpy.mockImplementation((() => {
      return held.promise;
    }) as never);

    await advance(LIVE_MANIFEST_POLL_MS);
    expect(refreshes()).toBe(1);

    // Two minutes go by while it runs: not a refresh among them.
    await advance(2 * MINUTE_MS);
    expect(refreshes()).toBe(1);

    postSpy.mockImplementation((async () => {
      return answer({ isFinalized: false });
    }) as never);
    await act(async () => {
      held.resolve(answer({ isFinalized: false }));
    });

    // The next 30 seconds read once more, not the four it skipped.
    await advance(LIVE_MANIFEST_POLL_MS);
    expect(refreshes()).toBe(2);
  });

  test("once a refresh brings the finalized header, the manifest is read no more", async () => {
    await draw();

    postSpy.mockImplementation((async () => {
      return answer({ isFinalized: true });
    }) as never);

    await advance(LIVE_MANIFEST_POLL_MS);
    expect(refreshes()).toBe(1);
    expect(screen.getByTestId("replay-player")).toHaveAttribute(
      "data-replay-live",
      "false",
    );

    await advance(60 * MINUTE_MS);
    expect(refreshes()).toBe(1);
  });
});
