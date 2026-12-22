import ProbeDevicePollCapacityUtil, {
  DEVICE_POLL_CAPACITY_HEADROOM,
  MAX_POLLS_AT_ONCE_PER_COPY,
  MAX_SHORTFALL,
  POLLS_AT_ONCE_STEP,
  PROBE_DEVICE_POLL_CONCURRENCY_SETTING,
  ProbeDevicePollCapacity,
  ProbeDevicePollCapacityInput,
  ProbeDevicePollCapacityVerdict,
  ProbeDevicePollCopy,
  UNKNOWN_DEVICE_POLL_CAPACITY,
} from "../../../Types/Probe/ProbeDevicePollCapacity";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

/*
 * HOW MANY NETWORK DEVICES A BEHIND PROBE NEEDS TO POLL AT ONCE (OneUptime
 * issue #11880).
 *
 * Five copies of one probe polled 25 devices at once each, and their
 * 5-minute devices waited about 26 minutes past their poll time. The probe's
 * page said to raise PROBE_NETWORK_DEVICE_POLL_CONCURRENCY, never to what,
 * and its owner asked how to tell. A probe polls in proportion to how many
 * it may poll at once, so from how many polls its devices ask for a minute,
 * how many it polled a minute while behind, and how many each copy may poll
 * at once, it is told what to set on how many copies - and nothing when that
 * cannot be told.
 */

// A copy that polls all it may.
function saturated(pollsAtOnce: number): ProbeDevicePollCopy {
  return { pollsAtOnce, isSaturated: true };
}

function copies(
  count: number,
  pollsAtOnce: number,
): Array<ProbeDevicePollCopy> {
  return Array.from({ length: count }, () => {
    return saturated(pollsAtOnce);
  });
}

describe("the customer's probe: five copies of 25, its 5-minute devices 26 minutes late", () => {
  /*
   * 6,000 devices every 5 minutes ask for 1,200 polls a minute. Each device
   * waits 26 minutes, so each is polled every 31: the copies get through
   * 6,000 / 31 = 193.5 a minute.
   */
  const capacity: ProbeDevicePollCapacity = ProbeDevicePollCapacityUtil.assess({
    deviceCount: 6000,
    pollsDuePerMinute: 1200,
    pollsPerMinute: 6000 / 31,
    copies: copies(5, 25),
  });

  test("needs more: about six times as many at once, and a quarter more, on each of its five copies", () => {
    expect(capacity.verdict).toBe(ProbeDevicePollCapacityVerdict.NeedsMore);
    expect(capacity.deviceCount).toBe(6000);
    expect(capacity.pollsDuePerMinute).toBe(1200);
    expect(capacity.pollsPerMinute).toBeCloseTo(193.55, 1);
    // 125 x 1200 / 193.5 x 1.25 = 969 at once in all: 194 a copy, rounded up to 195.
    expect(capacity.suggestedCopies).toBe(5);
    expect(capacity.suggestedPollsAtOnceEach).toBe(195);
  });

  test("raising the setting to 50, double what it was, would have left it behind", () => {
    const pollsAtOnceInAll: number =
      5 * (capacity.suggestedPollsAtOnceEach || 0);
    expect(pollsAtOnceInAll).toBeGreaterThan(5 * 50 * 3);
  });

  test("its notice says how many it polls, how many it needs to, and what to set on how many copies", () => {
    expect(ProbeDevicePollCapacityUtil.describe(capacity)).toBe(
      "It polls about 190 devices a minute; to poll each as often as set, it needs to poll about 1,200. To keep up, run 5 copies of the probe with PROBE_NETWORK_DEVICE_POLL_CONCURRENCY set to 195 on each.",
    );
  });
});

describe("what to set", () => {
  test("one copy that needs no more than a copy may poll: set it on the probe", () => {
    const capacity: ProbeDevicePollCapacity =
      ProbeDevicePollCapacityUtil.assess({
        deviceCount: 900,
        pollsDuePerMinute: 180,
        pollsPerMinute: 60,
        copies: copies(1, 25),
      });

    // 25 x 3 x 1.25 = 93.75: 95.
    expect(capacity.suggestedCopies).toBe(1);
    expect(capacity.suggestedPollsAtOnceEach).toBe(95);
    expect(ProbeDevicePollCapacityUtil.describe(capacity)).toBe(
      "It polls about 60 devices a minute; to poll each as often as set, it needs to poll about 180. To keep up, set PROBE_NETWORK_DEVICE_POLL_CONCURRENCY to 95 on the probe and restart it.",
    );
  });

  test(`more than ${MAX_POLLS_AT_ONCE_PER_COPY} on one copy is more copies instead`, () => {
    // One copy of 25 polling a tenth of what its devices ask for: 313 at once in all.
    const capacity: ProbeDevicePollCapacity =
      ProbeDevicePollCapacityUtil.assess({
        deviceCount: 5000,
        pollsDuePerMinute: 1000,
        pollsPerMinute: 100,
        copies: copies(1, 25),
      });

    expect(capacity.suggestedCopies).toBe(2);
    expect(capacity.suggestedPollsAtOnceEach).toBe(160);
    expect(ProbeDevicePollCapacityUtil.describe(capacity)).toContain(
      "To keep up, run 2 copies of the probe with PROBE_NETWORK_DEVICE_POLL_CONCURRENCY set to 160 on each.",
    );
  });

  test("copies that may poll different numbers at once are each told the same", () => {
    const capacity: ProbeDevicePollCapacity =
      ProbeDevicePollCapacityUtil.assess({
        deviceCount: 3000,
        pollsDuePerMinute: 600,
        pollsPerMinute: 300,
        copies: [saturated(25), saturated(75)],
      });

    // 100 x 2 x 1.25 = 250 in all: 125 a copy.
    expect(capacity.suggestedCopies).toBe(2);
    expect(capacity.suggestedPollsAtOnceEach).toBe(125);
  });

  test("whatever the shortfall, each copy is told a multiple of 5 no larger than a copy may poll, and the copies poll at least what the devices ask for", () => {
    for (const copyCount of [1, 2, 3, 5, 8]) {
      for (const pollsAtOnce of [1, 5, 25, 60, 200, 250]) {
        for (const shortfall of [1.01, 1.5, 2, 3.7, 6.2, 10, 40, 99]) {
          const pollsPerMinute: number = 50;
          const capacity: ProbeDevicePollCapacity =
            ProbeDevicePollCapacityUtil.assess({
              deviceCount: 1000,
              pollsDuePerMinute: pollsPerMinute * shortfall,
              pollsPerMinute: pollsPerMinute,
              copies: copies(copyCount, pollsAtOnce),
            });

          const each: number = capacity.suggestedPollsAtOnceEach || 0;
          const suggestedCopies: number = capacity.suggestedCopies || 0;

          expect(capacity.verdict).toBe(
            ProbeDevicePollCapacityVerdict.NeedsMore,
          );
          expect(each % POLLS_AT_ONCE_STEP).toBe(0);
          expect(each).toBeGreaterThan(0);
          expect(each).toBeLessThanOrEqual(MAX_POLLS_AT_ONCE_PER_COPY);
          expect(suggestedCopies).toBeGreaterThanOrEqual(copyCount);
          // At what each poll at once polls a minute now, the copies keep up, with the headroom.
          const pollsPerMinuteEachAtOnce: number =
            pollsPerMinute / (copyCount * pollsAtOnce);
          expect(
            suggestedCopies * each * pollsPerMinuteEachAtOnce,
          ).toBeGreaterThanOrEqual(
            pollsPerMinute * shortfall * DEVICE_POLL_CAPACITY_HEADROOM - 1e-6,
          );
        }
      }
    }
  });
});

describe("a probe that polls faster than its devices come due is catching up", () => {
  test("it is told so, and nothing to set", () => {
    const capacity: ProbeDevicePollCapacity =
      ProbeDevicePollCapacityUtil.assess({
        deviceCount: 6000,
        pollsDuePerMinute: 1200,
        pollsPerMinute: 1517,
        copies: copies(5, 25),
      });

    expect(capacity.verdict).toBe(ProbeDevicePollCapacityVerdict.CatchingUp);
    expect(capacity.suggestedCopies).toBeNull();
    expect(capacity.suggestedPollsAtOnceEach).toBeNull();
    expect(ProbeDevicePollCapacityUtil.describe(capacity)).toBe(
      "It polls about 1,500 devices a minute, more than the 1,200 it needs to poll each as often as set, so it is catching up.",
    );
  });

  test("and so is one whose copies said nothing", () => {
    expect(
      ProbeDevicePollCapacityUtil.assess({
        deviceCount: 10,
        pollsDuePerMinute: 2,
        pollsPerMinute: 2,
        copies: [],
      }).verdict,
    ).toBe(ProbeDevicePollCapacityVerdict.CatchingUp);
  });
});

describe("a probe whose copies did not say how many they may poll at once (before 18.3.0)", () => {
  test("is told how far it falls short, and not what to set", () => {
    const capacity: ProbeDevicePollCapacity =
      ProbeDevicePollCapacityUtil.assess({
        deviceCount: 6000,
        pollsDuePerMinute: 1200,
        pollsPerMinute: 250,
        copies: [],
      });

    expect(capacity.verdict).toBe(ProbeDevicePollCapacityVerdict.NeedsMore);
    expect(capacity.suggestedCopies).toBeNull();
    expect(capacity.suggestedPollsAtOnceEach).toBeNull();
    expect(ProbeDevicePollCapacityUtil.describe(capacity)).toBe(
      "It polls about 250 devices a minute; to poll each as often as set, it needs to poll about 1,200.",
    );
  });

  test("a copy that said it may poll none, or nothing a number, is no copy", () => {
    const capacity: ProbeDevicePollCapacity =
      ProbeDevicePollCapacityUtil.assess({
        deviceCount: 6000,
        pollsDuePerMinute: 1200,
        pollsPerMinute: 250,
        copies: [
          saturated(0),
          saturated(Number.NaN),
          saturated(Number.POSITIVE_INFINITY),
        ],
      });

    expect(capacity.verdict).toBe(ProbeDevicePollCapacityVerdict.NeedsMore);
    expect(capacity.suggestedPollsAtOnceEach).toBeNull();
  });
});

describe("when nothing can be told", () => {
  const known: {
    deviceCount: number;
    pollsDuePerMinute: number;
    pollsPerMinute: number;
    copies: Array<ProbeDevicePollCopy>;
  } = {
    deviceCount: 6000,
    pollsDuePerMinute: 1200,
    pollsPerMinute: 200,
    copies: copies(5, 25),
  };

  test.each([
    ["fewer than three whole minutes counted", { pollsPerMinute: null }],
    ["it polled under one device a minute", { pollsPerMinute: 0.5 }],
    ["it polled none", { pollsPerMinute: 0 }],
    ["its devices ask for under one poll a minute", { pollsDuePerMinute: 0.4 }],
    ["none of its devices are polled", { pollsDuePerMinute: 0 }],
    ["a rate that is not a number", { pollsPerMinute: Number.NaN }],
    [
      `its devices ask for over ${MAX_SHORTFALL} times what it polls: something holds it back, not its size`,
      { pollsDuePerMinute: 1200, pollsPerMinute: 11 },
    ],
    [
      "none of its copies polls all it may: more at once would not help",
      {
        copies: [
          { pollsAtOnce: 25, isSaturated: false },
          { pollsAtOnce: 25, isSaturated: false },
        ],
      },
    ],
  ])(
    "Unknown when %s",
    (_why: string, change: Partial<ProbeDevicePollCapacityInput>) => {
      const capacity: ProbeDevicePollCapacity =
        ProbeDevicePollCapacityUtil.assess({
          ...known,
          ...change,
        });

      expect(capacity).toEqual(UNKNOWN_DEVICE_POLL_CAPACITY);
      expect(ProbeDevicePollCapacityUtil.describe(capacity)).toBe("");
    },
  );

  test("one copy of several polling all it may is enough to size it", () => {
    expect(
      ProbeDevicePollCapacityUtil.assess({
        ...known,
        copies: [
          { pollsAtOnce: 25, isSaturated: false },
          { pollsAtOnce: 25, isSaturated: true },
        ],
      }).verdict,
    ).toBe(ProbeDevicePollCapacityVerdict.NeedsMore);
  });
});

describe("a figure said with about", () => {
  test.each([
    [1317, 1300],
    [8234, 8200],
    [155, 160],
    [193.55, 190],
    [99.6, 100],
    [42.4, 42],
    [1.2, 1],
    [0.4, 1],
    [123456, 120000],
  ])("%p is about %p", (value: number, roughly: number) => {
    expect(ProbeDevicePollCapacityUtil.roughly(value)).toBe(roughly);
  });

  test("nothing, or not a number, is 0", () => {
    expect(ProbeDevicePollCapacityUtil.roughly(0)).toBe(0);
    expect(ProbeDevicePollCapacityUtil.roughly(-3)).toBe(0);
    expect(ProbeDevicePollCapacityUtil.roughly(Number.NaN)).toBe(0);
  });

  test("one device a minute is one device", () => {
    expect(
      ProbeDevicePollCapacityUtil.describe({
        verdict: ProbeDevicePollCapacityVerdict.NeedsMore,
        deviceCount: 10,
        pollsDuePerMinute: 2,
        pollsPerMinute: 1,
        suggestedCopies: null,
        suggestedPollsAtOnceEach: null,
      }),
    ).toBe(
      "It polls about 1 device a minute; to poll each as often as set, it needs to poll about 2.",
    );
  });
});

describe("what the server sends the page", () => {
  test("is read back as it was sent", () => {
    const capacity: ProbeDevicePollCapacity =
      ProbeDevicePollCapacityUtil.assess({
        deviceCount: 6000,
        pollsDuePerMinute: 1200,
        pollsPerMinute: 6000 / 31,
        copies: copies(5, 25),
      });

    const json: JSONObject = JSON.parse(
      JSON.stringify(ProbeDevicePollCapacityUtil.toJSON(capacity)),
    );

    expect(ProbeDevicePollCapacityUtil.fromJSON(json)).toEqual(capacity);
  });

  test.each([
    ["nothing", null],
    ["a list", []],
    ["a string", "NeedsMore"],
    ["no verdict", { pollsDuePerMinute: 1200, pollsPerMinute: 200 }],
    [
      "a verdict it does not know",
      { verdict: "Hurry", pollsDuePerMinute: 1200, pollsPerMinute: 200 },
    ],
    [
      "Unknown",
      { verdict: "Unknown", pollsDuePerMinute: 1, pollsPerMinute: 1 },
    ],
    [
      "rates that are not numbers",
      { verdict: "NeedsMore", pollsDuePerMinute: "1200", pollsPerMinute: 200 },
    ],
  ])(
    "anything it would not have sent - %s - is Unknown",
    (_what: string, json: unknown) => {
      expect(ProbeDevicePollCapacityUtil.fromJSON(json)).toEqual(
        UNKNOWN_DEVICE_POLL_CAPACITY,
      );
    },
  );

  test("a suggestion that is not a whole number of copies and polls, or comes with catching up, is dropped", () => {
    const base: JSONObject = {
      verdict: ProbeDevicePollCapacityVerdict.NeedsMore,
      deviceCount: 10,
      pollsDuePerMinute: 1200,
      pollsPerMinute: 200,
    };

    for (const suggestion of [
      { suggestedCopies: 1.5, suggestedPollsAtOnceEach: 100 },
      { suggestedCopies: 2, suggestedPollsAtOnceEach: -5 },
      { suggestedCopies: "2", suggestedPollsAtOnceEach: 100 },
      { suggestedCopies: 2 },
    ]) {
      const read: ProbeDevicePollCapacity =
        ProbeDevicePollCapacityUtil.fromJSON({ ...base, ...suggestion });

      expect(read.verdict).toBe(ProbeDevicePollCapacityVerdict.NeedsMore);
      expect(read.suggestedCopies).toBeNull();
      expect(read.suggestedPollsAtOnceEach).toBeNull();
    }

    expect(
      ProbeDevicePollCapacityUtil.fromJSON({
        ...base,
        verdict: ProbeDevicePollCapacityVerdict.CatchingUp,
        suggestedCopies: 2,
        suggestedPollsAtOnceEach: 100,
      }).suggestedCopies,
    ).toBeNull();
  });

  test("the setting it names is the probe's own", () => {
    expect(PROBE_DEVICE_POLL_CONCURRENCY_SETTING).toBe(
      "PROBE_NETWORK_DEVICE_POLL_CONCURRENCY",
    );
  });
});
