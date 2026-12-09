import { describe, expect, test } from "@jest/globals";
import { BUNDLED_GLOBAL_RUNNER_ID } from "../../../Types/Runner/BundledGlobalRunner";
import GlobalRunnerHeartbeatsUtil, {
  GlobalRunnerHeartbeat,
  GlobalRunnerHeartbeats,
  GlobalRunnersOutage,
} from "../../../Types/Runner/GlobalRunnerHeartbeats";
import { RUNNER_ALIVE_WINDOW_IN_MINUTES } from "../../../Types/Runner/RunnerLiveStatus";

/*
 * Whether the global Runners heartbeat, as the master admins are told
 * (#12963): which are silent now (OneUptime Health), whether one heartbeats
 * (the setup checklist), and which are marked offline (the Outage
 * Notifications).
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
  markedOfflineAt?: string | null;
}) => GlobalRunnerHeartbeat = (data: {
  id?: string;
  name?: string;
  lastAlive: string | null;
  markedOfflineAt?: string | null;
}): GlobalRunnerHeartbeat => {
  return {
    id: data.id || "runner-1",
    name: data.name === undefined ? "Runner One" : data.name,
    lastAlive: data.lastAlive,
    markedOfflineAt: data.markedOfflineAt ?? null,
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

describe("GlobalRunnerHeartbeatsUtil.isBundled, getName and getLabel", () => {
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

  /*
   * The install's own is called "Global Runner": an Outage Notification
   * never says "Global Runner Global Runner".
   */
  test("an Outage Notification says Global Runner once", () => {
    expect(
      GlobalRunnerHeartbeatsUtil.getLabel(
        runner({ name: "eu-west", lastAlive: null }),
      ),
    ).toBe("Global Runner eu-west");
    expect(
      GlobalRunnerHeartbeatsUtil.getLabel(
        runner({ name: "Global Runner", lastAlive: null }),
      ),
    ).toBe("Global Runner");
    expect(
      GlobalRunnerHeartbeatsUtil.getLabel(
        runner({ name: "EU runner", lastAlive: null }),
      ),
    ).toBe("EU runner");
  });
});

describe("GlobalRunnerHeartbeatsUtil.getOutage", () => {
  test("working while no global Runner is marked offline", () => {
    expect(
      GlobalRunnerHeartbeatsUtil.getOutage([
        runner({ lastAlive: minutesAgo(1) }),
      ]),
    ).toEqual({ isFailing: false, offline: [], total: 1 });
  });

  test("failing while one is marked offline, and the others are counted", () => {
    const marked: GlobalRunnerHeartbeat = runner({
      id: "marked",
      lastAlive: minutesAgo(7),
      markedOfflineAt: minutesAgo(1),
    });
    const outage: GlobalRunnersOutage | null =
      GlobalRunnerHeartbeatsUtil.getOutage([
        marked,
        runner({ id: "alive", lastAlive: minutesAgo(1) }),
      ]);

    expect(outage).toEqual({ isFailing: true, offline: [marked], total: 2 });
  });

  /*
   * The mark is the signal, not the heartbeat: Runner:UpdateLiveStatus
   * makes none in the grace after OneUptime's own downtime, and keeps it
   * until the Runner is back for minutes, so the Outage Notifications
   * neither cry wolf nor flap.
   */
  test("a silent Runner that is not marked yet is not an outage yet", () => {
    expect(
      GlobalRunnerHeartbeatsUtil.getOutage([
        runner({ lastAlive: minutesAgo(30), markedOfflineAt: null }),
      ])?.isFailing,
    ).toBe(false);
  });

  test("nothing to say while no global Runner ever heartbeated, or none was read", () => {
    expect(
      GlobalRunnerHeartbeatsUtil.getOutage([runner({ lastAlive: null })]),
    ).toBeNull();
    expect(GlobalRunnerHeartbeatsUtil.getOutage([])).toBeNull();
    expect(GlobalRunnerHeartbeatsUtil.getOutage(null)).toBeNull();
  });

  test("the ones marked offline are listed silent longest first", () => {
    const outage: GlobalRunnersOutage | null =
      GlobalRunnerHeartbeatsUtil.getOutage([
        runner({
          id: "recent",
          lastAlive: minutesAgo(8),
          markedOfflineAt: minutesAgo(2),
        }),
        runner({
          id: "longest",
          lastAlive: minutesAgo(120),
          markedOfflineAt: minutesAgo(114),
        }),
      ]);

    expect(
      outage?.offline.map((one: GlobalRunnerHeartbeat): string => {
        return one.id;
      }),
    ).toEqual(["longest", "recent"]);
  });
});

describe("GlobalRunnerHeartbeatsUtil.getOutageText", () => {
  const SERVER: string = "oneuptime.acme.io";

  const offline: (
    runners: Array<GlobalRunnerHeartbeat>,
    total?: number,
  ) => GlobalRunnersOutage = (
    runners: Array<GlobalRunnerHeartbeat>,
    total?: number,
  ): GlobalRunnersOutage => {
    return {
      isFailing: true,
      offline: runners,
      total: total ?? runners.length,
    };
  };

  const textOf: (
    outage: GlobalRunnersOutage,
    isFailing?: boolean,
  ) => { title: string; body: string } = (
    outage: GlobalRunnersOutage,
    isFailing?: boolean,
  ): { title: string; body: string } => {
    return GlobalRunnerHeartbeatsUtil.getOutageText({
      isFailing: isFailing ?? true,
      server: SERVER,
      outage: outage,
    });
  };

  test("the install's own, the only one, offline: the steps wait and then fail", () => {
    const text: { title: string; body: string } = textOf(
      offline([
        runner({
          id: BUNDLED_GLOBAL_RUNNER_ID,
          name: "Global Runner",
          lastAlive: minutesAgo(12),
        }),
      ]),
    );

    expect(text.title).toBe("Global Runner of oneuptime.acme.io is offline");
    expect(text.body).toBe(
      "Global Runner of oneuptime.acme.io is offline: runbook steps that use global Runners wait and then fail. See OneUptime Health in the Admin Dashboard.",
    );
  });

  test("one offline while others heartbeat: the steps run on those", () => {
    const text: { title: string; body: string } = textOf(
      offline([runner({ name: "eu-west", lastAlive: minutesAgo(180) })], 3),
    );

    expect(text.title).toBe(
      "Global Runner eu-west of oneuptime.acme.io is offline",
    );
    expect(text.body).toBe(
      "Global Runner eu-west of oneuptime.acme.io is offline: runbook steps run on the other global Runners. See OneUptime Health in the Admin Dashboard.",
    );
  });

  test("several offline are counted; OneUptime Health names each", () => {
    const text: { title: string; body: string } = textOf(
      offline([
        runner({ id: "a", name: "A", lastAlive: minutesAgo(60) }),
        runner({ id: "b", name: "B", lastAlive: minutesAgo(30) }),
      ]),
    );

    expect(text.title).toBe(
      "2 global Runners of oneuptime.acme.io are offline",
    );
    expect(text.body).toBe(
      "2 global Runners of oneuptime.acme.io are offline: runbook steps that use global Runners wait and then fail. See OneUptime Health in the Admin Dashboard.",
    );
  });

  test("the recovery notice says none is offline", () => {
    expect(textOf({ isFailing: false, offline: [], total: 1 }, false)).toEqual({
      title: "Global Runners of oneuptime.acme.io heartbeat again",
      body: "Global Runners of oneuptime.acme.io heartbeat again: none is offline.",
    });
  });

  test("each fits in one SMS", () => {
    const texts: Array<{ title: string; body: string }> = [
      textOf(offline([runner({ name: "Global Runner", lastAlive: null })])),
      textOf(offline([runner({ name: "eu-west-1", lastAlive: null })], 4)),
      textOf(
        offline([
          runner({ id: "a", lastAlive: null }),
          runner({ id: "b", lastAlive: null }),
          runner({ id: "c", lastAlive: null }),
        ]),
      ),
      textOf({ isFailing: false, offline: [], total: 1 }, false),
    ];

    for (const text of texts) {
      expect(text.body.length).toBeLessThanOrEqual(160);
    }
  });
});
