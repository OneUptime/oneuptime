import { describe, expect, test } from "@jest/globals";
import GlobalProbesDisconnectedUtil, {
  DisconnectedGlobalProbe,
  GlobalProbesDisconnected,
} from "../../../Types/Probe/GlobalProbesDisconnected";

/*
 * A global probe that stopped reporting while another still reports, as
 * OneUptime Health tells the master admins (#12953): which are said to have
 * stopped, and what each leaves of its monitors.
 */

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

const minutesAgo: (minutes: number) => string = (minutes: number): string => {
  return new Date(NOW.getTime() - minutes * 60 * 1000).toISOString();
};

const PROBE_1: string = "11111111-1111-4111-8111-111111111111";
const PROBE_2: string = "22222222-2222-4222-8222-222222222222";
const PROBE_3: string = "33333333-3333-4333-8333-333333333333";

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
  });

  test("none while none reports, which the setup checklist says, while all report, or when they were not read", () => {
    for (const read of [
      facts([stopped({ id: PROBE_2 })], []),
      facts([]),
      null,
      undefined,
    ]) {
      expect(GlobalProbesDisconnectedUtil.getStopped(read)).toEqual([]);
    }
  });

  test("one whose last report does not read is left out", () => {
    expect(
      GlobalProbesDisconnectedUtil.getStopped(
        facts([stopped({ id: PROBE_2, lastAlive: "not a time" })]),
      ),
    ).toEqual([]);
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
