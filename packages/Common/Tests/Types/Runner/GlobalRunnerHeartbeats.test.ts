import { describe, expect, test } from "@jest/globals";
import { BUNDLED_GLOBAL_RUNNER_ID } from "../../../Types/Runner/BundledGlobalRunner";
import GlobalRunnerHeartbeatsUtil, {
  GlobalRunnerHeartbeat,
  GlobalRunnerHeartbeats,
} from "../../../Types/Runner/GlobalRunnerHeartbeats";
import { RUNNER_ALIVE_WINDOW_IN_MINUTES } from "../../../Types/Runner/RunnerLiveStatus";

/*
 * Whether the global Runners heartbeat, as the master admins are told
 * (#12963): which are silent now (OneUptime Health), and whether one
 * heartbeats (the setup checklist).
 */

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

const minutesAgo: (minutes: number) => string = (minutes: number): string => {
  return new Date(NOW.getTime() - minutes * 60 * 1000).toISOString();
};

// The cutoff with no gap in what OneUptime received: the window ago.
const SILENT_BEFORE: string = minutesAgo(RUNNER_ALIVE_WINDOW_IN_MINUTES);

const runner: (data: {
  id?: string;
  name?: string;
  lastAlive: string | null;
}) => GlobalRunnerHeartbeat = (data: {
  id?: string;
  name?: string;
  lastAlive: string | null;
}): GlobalRunnerHeartbeat => {
  return {
    id: data.id || "runner-1",
    name: data.name === undefined ? "Runner One" : data.name,
    lastAlive: data.lastAlive,
  };
};

const heartbeats: (
  runners: Array<GlobalRunnerHeartbeat>,
  silentBefore?: string,
) => GlobalRunnerHeartbeats = (
  runners: Array<GlobalRunnerHeartbeat>,
  silentBefore?: string,
): GlobalRunnerHeartbeats => {
  return { runners: runners, silentBefore: silentBefore || SILENT_BEFORE };
};

describe("GlobalRunnerHeartbeatsUtil.getSilent", () => {
  test("a global Runner that heartbeated a minute ago is not silent", () => {
    expect(
      GlobalRunnerHeartbeatsUtil.getSilent(
        heartbeats([runner({ lastAlive: minutesAgo(1) })]),
      ),
    ).toEqual([]);
  });

  test("one whose last heartbeat is older than the alive window is silent", () => {
    const silent: GlobalRunnerHeartbeat = runner({ lastAlive: minutesAgo(6) });

    expect(GlobalRunnerHeartbeatsUtil.getSilent(heartbeats([silent]))).toEqual([
      silent,
    ]);
  });

  test("a last heartbeat right at the cutoff is silence", () => {
    expect(
      GlobalRunnerHeartbeatsUtil.getSilent(
        heartbeats([runner({ lastAlive: SILENT_BEFORE })]),
      ),
    ).toHaveLength(1);
  });

  test("one that never heartbeated is not silent: nobody started it yet", () => {
    expect(
      GlobalRunnerHeartbeatsUtil.getSilent(
        heartbeats([runner({ lastAlive: null })]),
      ),
    ).toEqual([]);
  });

  /*
   * ReceivingCoverage moves the cutoff back by the minutes OneUptime was
   * not receiving: a Runner is not silent for OneUptime's own downtime.
   */
  test("silence is counted from the cutoff it is given, not from now", () => {
    expect(
      GlobalRunnerHeartbeatsUtil.getSilent(
        heartbeats([runner({ lastAlive: minutesAgo(20) })], minutesAgo(30)),
      ),
    ).toEqual([]);
  });

  test("the one silent longest comes first", () => {
    const recent: GlobalRunnerHeartbeat = runner({
      id: "recent",
      lastAlive: minutesAgo(10),
    });
    const longest: GlobalRunnerHeartbeat = runner({
      id: "longest",
      lastAlive: minutesAgo(90),
    });

    expect(
      GlobalRunnerHeartbeatsUtil.getSilent(heartbeats([recent, longest])).map(
        (one: GlobalRunnerHeartbeat): string => {
          return one.id;
        },
      ),
    ).toEqual(["longest", "recent"]);
  });

  test("nothing is said when they were not read, or the cutoff does not read", () => {
    expect(GlobalRunnerHeartbeatsUtil.getSilent(null)).toEqual([]);
    expect(GlobalRunnerHeartbeatsUtil.getSilent(undefined)).toEqual([]);
    expect(
      GlobalRunnerHeartbeatsUtil.getSilent(
        heartbeats([runner({ lastAlive: minutesAgo(60) })], "not a time"),
      ),
    ).toEqual([]);
  });

  test("a last heartbeat that does not read is not called silent", () => {
    expect(
      GlobalRunnerHeartbeatsUtil.getSilent(
        heartbeats([runner({ lastAlive: "not a time" })]),
      ),
    ).toEqual([]);
  });
});

describe("GlobalRunnerHeartbeatsUtil.isAnyHeartbeating", () => {
  test("true while one heartbeats within the alive window", () => {
    expect(
      GlobalRunnerHeartbeatsUtil.isAnyHeartbeating(
        heartbeats([
          runner({ id: "silent", lastAlive: minutesAgo(30) }),
          runner({ id: "alive", lastAlive: minutesAgo(1) }),
        ]),
      ),
    ).toBe(true);
  });

  test("false while all are silent, never heartbeated, or none is listed", () => {
    expect(
      GlobalRunnerHeartbeatsUtil.isAnyHeartbeating(
        heartbeats([
          runner({ id: "silent", lastAlive: minutesAgo(30) }),
          runner({ id: "new", lastAlive: null }),
        ]),
      ),
    ).toBe(false);
    expect(GlobalRunnerHeartbeatsUtil.isAnyHeartbeating(heartbeats([]))).toBe(
      false,
    );
  });

  test("false when they were not read: never said to heartbeat unread", () => {
    expect(GlobalRunnerHeartbeatsUtil.isAnyHeartbeating(null)).toBe(false);
    expect(
      GlobalRunnerHeartbeatsUtil.isAnyHeartbeating(
        heartbeats([runner({ lastAlive: minutesAgo(1) })], "not a time"),
      ),
    ).toBe(false);
  });
});

describe("GlobalRunnerHeartbeatsUtil.isBundled and getName", () => {
  test("the install's own global Runner is told apart by its fixed ID", () => {
    expect(
      GlobalRunnerHeartbeatsUtil.isBundled({ id: BUNDLED_GLOBAL_RUNNER_ID }),
    ).toBe(true);
    expect(GlobalRunnerHeartbeatsUtil.isBundled({ id: "runner-1" })).toBe(
      false,
    );
  });

  test("a Runner is called by its name, or by its ID when it has none", () => {
    expect(
      GlobalRunnerHeartbeatsUtil.getName(
        runner({ name: "eu-west", lastAlive: null }),
      ),
    ).toBe("eu-west");
    expect(
      GlobalRunnerHeartbeatsUtil.getName(
        runner({ id: "runner-7", name: "  ", lastAlive: null }),
      ),
    ).toBe("runner-7");
  });
});
