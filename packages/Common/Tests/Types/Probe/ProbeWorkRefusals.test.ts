import ProbeWorkRefusalsUtil, {
  PROBE_WORK_REFUSED_PAGE_AFTER_MS,
  ProbeWorkRefusal,
  ProbeWorkRefusals,
  ProbeWorkStatus,
  REFUSAL_EPISODE_QUIET_MS,
} from "../../../Types/Probe/ProbeWorkRefusals";
import { describe, expect, test } from "@jest/globals";

/*
 * THE RULES THE PROBE'S PAGE, THE MASTER ADMINS AND ONEUPTIME HEALTH READ
 * OF APP REPLICAS THAT REFUSE THE PROBES THEIR WORK (#11322, #11323).
 *
 * Whether any replica is in an episode, and whether one refuses now; since
 * when; how many probes, at least; and what a probe's page is told: since
 * when OneUptime has not been handing out the work, while a replica refuses
 * and for ten minutes after, never by which replica.
 */

const MINUTE: number = 60 * 1000;
const NOW: Date = new Date("2026-11-27T16:00:00.000Z");

const minutesAgo: (minutes: number) => string = (minutes: number): string => {
  return new Date(NOW.getTime() - minutes * MINUTE).toISOString();
};

function refusal(data: {
  replica: string;
  sinceMinutesAgo: number;
  lastRefusingMinutesAgo?: number;
  isRefusingNow?: boolean;
  probes?: number;
}): ProbeWorkRefusal {
  return {
    replica: data.replica,
    since: minutesAgo(data.sinceMinutesAgo),
    lastRefusingAt: minutesAgo(data.lastRefusingMinutesAgo ?? 0),
    isRefusingNow: data.isRefusingNow ?? true,
    asked: 1000,
    refused: 990,
    probes: data.probes ?? 10,
  };
}

function refusals(...replicas: Array<ProbeWorkRefusal>): ProbeWorkRefusals {
  return { replicas: replicas, replicasReporting: 3 };
}

describe("ProbeWorkRefusalsUtil", () => {
  test("the rules: an episode ends after half an hour of quiet, and a probe's page says so for ten minutes after the last refusal", () => {
    expect(REFUSAL_EPISODE_QUIET_MS).toBe(30 * MINUTE);
    expect(PROBE_WORK_REFUSED_PAGE_AFTER_MS).toBe(10 * MINUTE);
  });

  test("whether a replica is in an episode, and whether one refuses now", () => {
    const tail: ProbeWorkRefusals = refusals(
      refusal({
        replica: "app-a:1",
        sinceMinutesAgo: 60,
        lastRefusingMinutesAgo: 20,
        isRefusingNow: false,
      }),
    );
    const now: ProbeWorkRefusals = refusals(
      refusal({ replica: "app-a:1", sinceMinutesAgo: 60 }),
    );

    expect(ProbeWorkRefusalsUtil.isRefusing(null)).toBe(false);
    expect(ProbeWorkRefusalsUtil.isRefusing(refusals())).toBe(false);
    expect(ProbeWorkRefusalsUtil.isRefusing(tail)).toBe(true);
    expect(ProbeWorkRefusalsUtil.isRefusingNow(tail)).toBe(false);
    expect(ProbeWorkRefusalsUtil.isRefusingNow(now)).toBe(true);
    expect(ProbeWorkRefusalsUtil.isRefusingNow(null)).toBe(false);
  });

  test("since when: the earliest of them; when the last stopped; how many probes, the most any one refused", () => {
    const replicas: Array<ProbeWorkRefusal> = [
      refusal({
        replica: "app-b:1",
        sinceMinutesAgo: 30,
        lastRefusingMinutesAgo: 1,
        probes: 40,
      }),
      refusal({
        replica: "app-a:1",
        sinceMinutesAgo: 720,
        lastRefusingMinutesAgo: 3,
        probes: 57,
      }),
      refusal({
        replica: "app-c:1",
        sinceMinutesAgo: 5,
        lastRefusingMinutesAgo: 2,
        probes: 3,
      }),
    ];

    expect(ProbeWorkRefusalsUtil.getSince(replicas)).toEqual(
      new Date(minutesAgo(720)),
    );
    expect(ProbeWorkRefusalsUtil.getLastRefusingAt(replicas)).toEqual(
      new Date(minutesAgo(1)),
    );
    expect(ProbeWorkRefusalsUtil.getProbeCount(replicas)).toBe(57);
    expect(ProbeWorkRefusalsUtil.getSince([])).toBeNull();
    expect(ProbeWorkRefusalsUtil.getLastRefusingAt([])).toBeNull();
    expect(ProbeWorkRefusalsUtil.getProbeCount([])).toBe(0);
  });

  test("the replicas that refuse now", () => {
    expect(
      ProbeWorkRefusalsUtil.getRefusingNow(
        refusals(
          refusal({ replica: "app-a:1", sinceMinutesAgo: 60 }),
          refusal({
            replica: "app-b:1",
            sinceMinutesAgo: 60,
            lastRefusingMinutesAgo: 25,
            isRefusingNow: false,
          }),
        ),
      ).map((replica: ProbeWorkRefusal): string => {
        return replica.replica;
      }),
    ).toEqual(["app-a:1"]);
    expect(ProbeWorkRefusalsUtil.getRefusingNow(null)).toEqual([]);
  });
});

describe("what a probe's page is told", () => {
  test("nothing known when the replicas could not be read", () => {
    expect(ProbeWorkRefusalsUtil.getWorkStatus(null, NOW)).toEqual({
      isKnown: false,
      refusedSince: null,
    });
  });

  test("replicas that hand out the work: nothing refused", () => {
    expect(ProbeWorkRefusalsUtil.getWorkStatus(refusals(), NOW)).toEqual({
      isKnown: true,
      refusedSince: null,
    });
  });

  test("a replica that refuses now: since when, the earliest of those that refuse", () => {
    expect(
      ProbeWorkRefusalsUtil.getWorkStatus(
        refusals(
          refusal({ replica: "app-b:1", sinceMinutesAgo: 30 }),
          refusal({ replica: "app-a:1", sinceMinutesAgo: 711 }),
        ),
        NOW,
      ),
    ).toEqual({ isKnown: true, refusedSince: minutesAgo(711) });
  });

  test("a replica that stopped refusing is still said to for ten minutes, while its probes catch up, and not after", () => {
    const stopped: (minutes: number) => ProbeWorkRefusals = (
      minutes: number,
    ): ProbeWorkRefusals => {
      return refusals(
        refusal({
          replica: "app-a:1",
          sinceMinutesAgo: 120,
          lastRefusingMinutesAgo: minutes,
          isRefusingNow: false,
        }),
      );
    };

    expect(
      ProbeWorkRefusalsUtil.getWorkStatus(stopped(9.9), NOW).refusedSince,
    ).toBe(minutesAgo(120));
    expect(ProbeWorkRefusalsUtil.getWorkStatus(stopped(10), NOW)).toEqual({
      isKnown: true,
      refusedSince: null,
    });
    expect(
      ProbeWorkRefusalsUtil.getWorkStatus(stopped(25), NOW).refusedSince,
    ).toBeNull();
  });

  test("the answer is read back strictly: anything but a known answer with a real time is unknown or nothing", () => {
    const read: (value: unknown) => ProbeWorkStatus = (
      value: unknown,
    ): ProbeWorkStatus => {
      return ProbeWorkRefusalsUtil.parseWorkStatus(value);
    };

    expect(
      read({ isKnown: true, refusedSince: "2026-11-27T04:09:46.000Z" }),
    ).toEqual({ isKnown: true, refusedSince: "2026-11-27T04:09:46.000Z" });
    expect(read({ isKnown: true, refusedSince: null })).toEqual({
      isKnown: true,
      refusedSince: null,
    });
    expect(read({ isKnown: true, refusedSince: "soon" })).toEqual({
      isKnown: true,
      refusedSince: null,
    });
    expect(
      read({ isKnown: false, refusedSince: "2026-11-27T04:09:46.000Z" }),
    ).toEqual({ isKnown: false, refusedSince: null });

    for (const value of [null, undefined, "yes", 7, [], { refusedSince: 1 }]) {
      expect(read(value)).toEqual({ isKnown: false, refusedSince: null });
    }
  });
});
