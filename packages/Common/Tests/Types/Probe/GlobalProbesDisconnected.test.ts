import { describe, expect, test } from "@jest/globals";
import GlobalProbesDisconnectedUtil, {
  DisconnectedGlobalProbe,
  GLOBAL_PROBE_LEFT_BEHIND_AFTER_MS,
  GlobalProbesDisconnected,
  GlobalProbesStoppedNotice,
} from "../../../Types/Probe/GlobalProbesDisconnected";

/*
 * A global probe that stopped reporting while another still reports, as
 * the master admins are told of it (#12953): which are said to have
 * stopped, what each leaves of its monitors, what the Outage Notifications
 * tell against what they told, and their words.
 */

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

const minutesAgo: (minutes: number) => string = (minutes: number): string => {
  return new Date(NOW.getTime() - minutes * 60 * 1000).toISOString();
};

const PROBE_1: string = "11111111-1111-4111-8111-111111111111";
const PROBE_2: string = "22222222-2222-4222-8222-222222222222";
const PROBE_3: string = "33333333-3333-4333-8333-333333333333";
const PROBE_4: string = "44444444-4444-4444-8444-444444444444";

const stopped: (data: {
  id: string;
  name?: string;
  lastAlive?: string;
  monitors?: number;
  unchecked?: number;
}) => DisconnectedGlobalProbe = (data: {
  id: string;
  name?: string;
  lastAlive?: string;
  monitors?: number;
  unchecked?: number;
}): DisconnectedGlobalProbe => {
  return {
    id: data.id,
    name: data.name === undefined ? "Probe-2" : data.name,
    lastAlive: data.lastAlive || minutesAgo(6),
    monitors: data.monitors ?? 15,
    unchecked: data.unchecked ?? 12,
  };
};

// Probe-1 reports; those given stopped.
const facts: (
  disconnected: Array<DisconnectedGlobalProbe>,
  reporting?: Array<{ id: string; name: string }>,
) => GlobalProbesDisconnected = (
  disconnected: Array<DisconnectedGlobalProbe>,
  reporting?: Array<{ id: string; name: string }>,
): GlobalProbesDisconnected => {
  return {
    disconnected: disconnected,
    reporting: reporting || [{ id: PROBE_1, name: "Probe-1" }],
  };
};

describe("which global probes are said to have stopped", () => {
  test("each Disconnected one while another reports, the one stopped longest first", () => {
    const later: DisconnectedGlobalProbe = stopped({
      id: PROBE_2,
      lastAlive: minutesAgo(6),
    });
    const earlier: DisconnectedGlobalProbe = stopped({
      id: PROBE_3,
      name: "Probe-3",
      lastAlive: minutesAgo(90),
    });

    expect(
      GlobalProbesDisconnectedUtil.getStopped(facts([later, earlier])),
    ).toEqual([earlier, later]);
    expect(
      GlobalProbesDisconnectedUtil.isFailing(facts([later, earlier])),
    ).toBe(true);
  });

  test("none while none reports: the setup checklist and the existing notification say that", () => {
    const all: GlobalProbesDisconnected = facts([stopped({ id: PROBE_2 })], []);

    expect(GlobalProbesDisconnectedUtil.getStopped(all)).toEqual([]);
    expect(GlobalProbesDisconnectedUtil.isFailing(all)).toBeNull();
    expect(GlobalProbesDisconnectedUtil.isAnyReporting(all)).toBe(false);
  });

  test("nothing to say when they were not read; all report: working", () => {
    expect(GlobalProbesDisconnectedUtil.getStopped(null)).toEqual([]);
    expect(GlobalProbesDisconnectedUtil.isFailing(null)).toBeNull();
    expect(GlobalProbesDisconnectedUtil.isFailing(undefined)).toBeNull();
    expect(GlobalProbesDisconnectedUtil.isFailing(facts([]))).toBe(false);
  });

  test("one whose last report does not read is left out", () => {
    expect(
      GlobalProbesDisconnectedUtil.getStopped(
        facts([stopped({ id: PROBE_2, lastAlive: "not a time" })]),
      ),
    ).toEqual([]);
  });

  test("a row left behind: no monitor, and silent for more than 30 days", () => {
    const justOver: string = new Date(
      NOW.getTime() - GLOBAL_PROBE_LEFT_BEHIND_AFTER_MS - 1000,
    ).toISOString();
    const justUnder: string = new Date(
      NOW.getTime() - GLOBAL_PROBE_LEFT_BEHIND_AFTER_MS + 60 * 1000,
    ).toISOString();

    expect(GLOBAL_PROBE_LEFT_BEHIND_AFTER_MS).toBe(30 * 24 * 60 * 60 * 1000);
    expect(
      GlobalProbesDisconnectedUtil.isLeftBehind(
        stopped({
          id: PROBE_2,
          lastAlive: justOver,
          monitors: 0,
          unchecked: 0,
        }),
        NOW,
      ),
    ).toBe(true);
    // Under 30 days, or with a monitor, it is a probe that stopped.
    expect(
      GlobalProbesDisconnectedUtil.isLeftBehind(
        stopped({
          id: PROBE_2,
          lastAlive: justUnder,
          monitors: 0,
          unchecked: 0,
        }),
        NOW,
      ),
    ).toBe(false);
    expect(
      GlobalProbesDisconnectedUtil.isLeftBehind(
        stopped({
          id: PROBE_2,
          lastAlive: justOver,
          monitors: 1,
          unchecked: 0,
        }),
        NOW,
      ),
    ).toBe(false);
  });

  test("its monitors another probe checks too are checked from fewer probes than set", () => {
    expect(
      GlobalProbesDisconnectedUtil.getCheckedFromFewer(
        stopped({ id: PROBE_2, monitors: 15, unchecked: 12 }),
      ),
    ).toBe(3);
    expect(
      GlobalProbesDisconnectedUtil.getCheckedFromFewer(
        stopped({ id: PROBE_2, monitors: 4, unchecked: 9 }),
      ),
    ).toBe(0);
  });

  test("a probe with no name is called by its ID", () => {
    expect(
      GlobalProbesDisconnectedUtil.getName({ id: PROBE_2, name: "  " }),
    ).toBe(PROBE_2);
  });
});

describe("what the Outage Notifications tell, against what they told", () => {
  const notice: (data: {
    disconnected: Array<DisconnectedGlobalProbe>;
    reporting?: Array<{ id: string; name: string }>;
    toldFailing: boolean;
    told?: Array<string> | undefined;
  }) => GlobalProbesStoppedNotice = (data: {
    disconnected: Array<DisconnectedGlobalProbe>;
    reporting?: Array<{ id: string; name: string }>;
    toldFailing: boolean;
    told?: Array<string> | undefined;
  }): GlobalProbesStoppedNotice => {
    return GlobalProbesDisconnectedUtil.getNotice({
      facts: facts(data.disconnected, data.reporting),
      toldFailing: data.toldFailing,
      told: data.told,
    });
  };

  test("all reporting, then one stops: it is named", () => {
    expect(
      notice({ disconnected: [stopped({ id: PROBE_2 })], toldFailing: false }),
    ).toEqual({ tell: [PROBE_2], keep: [] });
  });

  test("while it stays stopped, nothing more", () => {
    expect(
      notice({
        disconnected: [stopped({ id: PROBE_2 })],
        toldFailing: true,
        told: [PROBE_2],
      }),
    ).toEqual({ tell: null, keep: [PROBE_2] });
  });

  test("another that stops while one is down is named too", () => {
    expect(
      notice({
        disconnected: [
          stopped({ id: PROBE_2, lastAlive: minutesAgo(30) }),
          stopped({ id: PROBE_3, name: "Probe-3", lastAlive: minutesAgo(6) }),
        ],
        toldFailing: true,
        told: [PROBE_2],
      }),
    ).toEqual({ tell: [PROBE_3], keep: [PROBE_2] });
  });

  test("one named that is back while another is down is kept no more, so it is named again if it stops again", () => {
    expect(
      notice({
        disconnected: [stopped({ id: PROBE_3, name: "Probe-3" })],
        reporting: [
          { id: PROBE_1, name: "Probe-1" },
          { id: PROBE_2, name: "Probe-2" },
        ],
        toldFailing: true,
        told: [PROBE_2, PROBE_3],
      }),
    ).toEqual({ tell: null, keep: [PROBE_3] });
  });

  test("all reporting again: those named that are back", () => {
    expect(
      notice({
        disconnected: [],
        reporting: [
          { id: PROBE_1, name: "Probe-1" },
          { id: PROBE_2, name: "Probe-2" },
        ],
        toldFailing: true,
        told: [PROBE_2],
      }),
    ).toEqual({ tell: [PROBE_2], keep: [PROBE_2] });
  });

  test("those named that are gone - deleted, or a row left behind - are over without a word", () => {
    expect(
      notice({
        disconnected: [],
        toldFailing: true,
        told: [PROBE_4],
      }),
    ).toEqual({ tell: null, keep: [PROBE_4] });
  });

  test("told failing without the probes it named: said again, unnamed", () => {
    expect(
      notice({ disconnected: [], toldFailing: true, told: undefined }),
    ).toEqual({ tell: [], keep: [] });
    expect(
      notice({
        disconnected: [stopped({ id: PROBE_2 })],
        toldFailing: true,
        told: undefined,
      }),
    ).toEqual({ tell: [PROBE_2], keep: [] });
  });

  test("all reporting, as told: nothing", () => {
    expect(notice({ disconnected: [], toldFailing: false })).toEqual({
      tell: null,
      keep: [],
    });
  });
});

describe("the words of an Outage Notification", () => {
  test("one stopped: its name, for how long, and what it leaves of its monitors", () => {
    expect(
      GlobalProbesDisconnectedUtil.getOutageText({
        isFailing: true,
        server: "oneuptime.acme.io",
        facts: facts([stopped({ id: PROBE_2 })]),
        about: [PROBE_2],
        now: NOW,
      }),
    ).toEqual({
      title: "Global probe Probe-2 of oneuptime.acme.io stopped reporting",
      body: "Global probe Probe-2 of oneuptime.acme.io has not reported for 6 minutes. 12 monitors are checked by no other probe, and 3 are checked from fewer probes than set. See OneUptime Health in the Admin Dashboard.",
    });
  });

  test("its monitors, said for each case", () => {
    expect(
      GlobalProbesDisconnectedUtil.getMonitorsText(
        stopped({ id: PROBE_2, monitors: 1, unchecked: 1 }),
      ),
    ).toBe("1 monitor is checked by no other probe.");
    expect(
      GlobalProbesDisconnectedUtil.getMonitorsText(
        stopped({ id: PROBE_2, monitors: 1, unchecked: 0 }),
      ),
    ).toBe("1 monitor is checked from fewer probes than set.");
    expect(
      GlobalProbesDisconnectedUtil.getMonitorsText(
        stopped({ id: PROBE_2, monitors: 3, unchecked: 2 }),
      ),
    ).toBe(
      "2 monitors are checked by no other probe, and 1 is checked from fewer probes than set.",
    );
    expect(
      GlobalProbesDisconnectedUtil.getMonitorsText(
        stopped({ id: PROBE_2, monitors: 0, unchecked: 0 }),
      ),
    ).toBe("No monitor uses it.");
  });

  test("several stopped: two named, the rest counted", () => {
    const four: Array<DisconnectedGlobalProbe> = [
      stopped({ id: PROBE_2, name: "Probe-2", lastAlive: minutesAgo(40) }),
      stopped({ id: PROBE_3, name: "Probe-3", lastAlive: minutesAgo(30) }),
      stopped({
        id: PROBE_4,
        name: "Probe-4",
        lastAlive: minutesAgo(20),
        unchecked: 0,
      }),
      stopped({
        id: "55555555-5555-4555-8555-555555555555",
        name: "Probe-5",
        lastAlive: minutesAgo(10),
      }),
    ];

    expect(
      GlobalProbesDisconnectedUtil.getOutageText({
        isFailing: true,
        server: "oneuptime.acme.io",
        facts: facts(four),
        about: four.map((probe: DisconnectedGlobalProbe): string => {
          return probe.id;
        }),
        now: NOW,
      }),
    ).toEqual({
      title: "4 global probes of oneuptime.acme.io stopped reporting",
      body: "4 global probes of oneuptime.acme.io stopped reporting: Probe-2, Probe-3 and 2 more. Some of their monitors are checked by no other probe. See OneUptime Health in the Admin Dashboard.",
    });

    expect(
      GlobalProbesDisconnectedUtil.getOutageText({
        isFailing: true,
        server: "oneuptime.acme.io",
        facts: facts([
          stopped({ id: PROBE_2, unchecked: 0 }),
          stopped({ id: PROBE_3, name: "Probe-3", unchecked: 0 }),
        ]),
        about: [PROBE_2, PROBE_3],
        now: NOW,
      }).body,
    ).toBe(
      "2 global probes of oneuptime.acme.io stopped reporting: Probe-2 and Probe-3. Their monitors are checked from fewer probes than set. See OneUptime Health in the Admin Dashboard.",
    );
  });

  test("back: the ones named that report again", () => {
    expect(
      GlobalProbesDisconnectedUtil.getOutageText({
        isFailing: false,
        server: "oneuptime.acme.io",
        facts: facts(
          [],
          [
            { id: PROBE_1, name: "Probe-1" },
            { id: PROBE_2, name: "Probe-2" },
          ],
        ),
        about: [PROBE_2],
        now: NOW,
      }),
    ).toEqual({
      title: "Global probe Probe-2 of oneuptime.acme.io reports again",
      body: "Global probe Probe-2 of oneuptime.acme.io reports again.",
    });

    expect(
      GlobalProbesDisconnectedUtil.getOutageText({
        isFailing: false,
        server: "oneuptime.acme.io",
        facts: null,
        about: [],
        now: NOW,
      }),
    ).toEqual({
      title: "Global probes of oneuptime.acme.io all report again",
      body: "Global probes of oneuptime.acme.io all report again.",
    });
  });

  test("named, but no longer read: said without its name", () => {
    expect(
      GlobalProbesDisconnectedUtil.getOutageText({
        isFailing: true,
        server: "oneuptime.acme.io",
        facts: facts([]),
        about: [PROBE_2],
        now: NOW,
      }).title,
    ).toBe("A global probe of oneuptime.acme.io stopped reporting");
  });
});
