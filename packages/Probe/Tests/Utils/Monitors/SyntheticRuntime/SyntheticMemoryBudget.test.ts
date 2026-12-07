import { describe, expect, test } from "@jest/globals";
import NumberUtil from "Common/Utils/Number";
import SyntheticMemoryBudgetFitter, {
  DEFAULT_SYNTHETIC_MONITOR_MAX_CONCURRENCY,
  DEFAULT_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES,
  MIN_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES,
  ORDINARY_CHECK_BYTES,
  PROBE_OWN_MEMORY_BYTES,
  SyntheticMemoryBudget,
} from "../../../../Utils/Monitors/SyntheticRuntime/SyntheticMemoryBudget";

/*
 * How many synthetic checks a probe runs at once, and how much each may
 * hold, fitted to the probe's memory limit where they are not set (#12132).
 * SyntheticMemoryBudgetRuntime.test.ts runs real checks in a cgroup with a
 * limit; these are the rule and what the probe says about it.
 */

const MIB: number = 1024 * 1024;
const GIB: number = 1024 * MIB;

function fit(
  memoryLimitBytes: number | null,
  settings: {
    concurrency?: string | undefined;
    perCheckBytes?: string | undefined;
  } = {},
): SyntheticMemoryBudget {
  return SyntheticMemoryBudgetFitter.fit({
    memoryLimitBytes,
    concurrency: settings.concurrency,
    perCheckBytes: settings.perCheckBytes,
  });
}

describe("a probe without a memory limit", () => {
  test("runs 4 checks at a time of up to 1.5 GiB, and has nothing to say about it", () => {
    expect(fit(null)).toEqual({
      concurrency: 4,
      perCheckBytes: 1536 * MIB,
      memoryLimitBytes: null,
      note: null,
      noteIsWarning: false,
    });
  });

  test("keeps what is set", () => {
    expect(
      fit(null, { concurrency: "8", perCheckBytes: String(512 * MIB) }),
    ).toEqual({
      concurrency: 8,
      perCheckBytes: 512 * MIB,
      memoryLimitBytes: null,
      note: null,
      noteIsWarning: false,
    });
  });
});

describe("a probe with a memory limit and neither setting set", () => {
  test.each([
    // [limit, at once, per check]
    [768 * MIB, 1, 384 * MIB],
    [GIB, 1, 640 * MIB],
    [1536 * MIB, 1, 1152 * MIB],
    [2 * GIB, 1, 1536 * MIB],
    [4 * GIB, 2, 1536 * MIB],
    [8 * GIB, 4, 1536 * MIB],
    [10 * GIB, 4, 1536 * MIB],
    [64 * GIB, 4, 1536 * MIB],
  ])(
    "in %d bytes runs %d at a time of up to %d bytes",
    (limit: number, atOnce: number, perCheck: number) => {
      const budget: SyntheticMemoryBudget = fit(limit);

      expect(budget.concurrency).toBe(atOnce);
      expect(budget.perCheckBytes).toBe(perCheck);
      expect(budget.memoryLimitBytes).toBe(limit);
    },
  );

  test("never runs more than fit the limit after the probe's own, from 512 MiB to 64 GiB", () => {
    for (let limit: number = 512 * MIB; limit <= 64 * GIB; limit += 16 * MIB) {
      const budget: SyntheticMemoryBudget = fit(limit);

      expect(budget.concurrency).toBeGreaterThanOrEqual(1);
      expect(budget.concurrency).toBeLessThanOrEqual(
        DEFAULT_SYNTHETIC_MONITOR_MAX_CONCURRENCY,
      );
      expect(budget.perCheckBytes).toBeLessThanOrEqual(
        DEFAULT_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES,
      );
      expect(budget.perCheckBytes % MIB).toBe(0);
      expect(budget.concurrency * budget.perCheckBytes).toBeLessThanOrEqual(
        limit - PROBE_OWN_MEMORY_BYTES,
      );
    }
  });

  test("says what it fitted, and that more memory runs more at once", () => {
    expect(fit(2 * GIB)).toMatchObject({
      note: "Synthetic monitors: 1 check at a time, each held to 1.5 GiB, to fit this probe's memory limit of 2 GiB with 384 MiB for the probe itself. Give the probe more memory to run more at once.",
      noteIsWarning: false,
    });
    expect(fit(4 * GIB).note).toBe(
      "Synthetic monitors: 2 checks at a time, each held to 1.5 GiB, to fit this probe's memory limit of 4 GiB with 384 MiB for the probe itself. Give the probe more memory to run more at once.",
    );
    expect(fit(8 * GIB).note).toBe(
      "Synthetic monitors: 4 checks at a time, each held to 1.5 GiB, to fit this probe's memory limit of 8 GiB with 384 MiB for the probe itself.",
    );
  });

  test("warns where a check gets less than 1 GiB, which most checks need, and says how much memory one needs", () => {
    expect(fit(768 * MIB)).toMatchObject({
      note: "Synthetic monitors: a check is held to 384 MiB to fit 1 check at a time in this probe's memory limit of 768 MiB, and a browser usually takes 600 to 900 MiB, so most checks will stop at that limit and fail. Give the probe at least 2 GiB of memory.",
      noteIsWarning: true,
    });
    expect(fit(GIB).noteIsWarning).toBe(true);
    expect(
      fit(ORDINARY_CHECK_BYTES + PROBE_OWN_MEMORY_BYTES).noteIsWarning,
    ).toBe(false);
  });

  test("gives a check the setting's minimum, 64 MiB, on a limit with less to give", () => {
    const budget: SyntheticMemoryBudget = fit(256 * MIB);

    expect(budget.concurrency).toBe(1);
    expect(budget.perCheckBytes).toBe(
      MIN_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES,
    );
    expect(budget.note).toBe(
      "Synthetic monitors: a check is held to 64 MiB to fit 1 check at a time in this probe's memory limit of 256 MiB, and a browser usually takes 600 to 900 MiB, so most checks will stop at that limit and fail. Give the probe at least 2 GiB of memory.",
    );
  });
});

describe("a probe with a memory limit and settings set", () => {
  test("keeps both, and says nothing, when they fit", () => {
    expect(
      fit(8 * GIB, { concurrency: "4", perCheckBytes: String(1536 * MIB) }),
    ).toEqual({
      concurrency: 4,
      perCheckBytes: 1536 * MIB,
      memoryLimitBytes: 8 * GIB,
      note: null,
      noteIsWarning: false,
    });
  });

  test("keeps both, and warns, when they do not: what config.env from before #12132 sets, on a 2 GiB probe", () => {
    expect(
      fit(2 * GIB, { concurrency: "4", perCheckBytes: "1610612736" }),
    ).toEqual({
      concurrency: 4,
      perCheckBytes: 1536 * MIB,
      memoryLimitBytes: 2 * GIB,
      note: "Synthetic monitors: 4 checks at a time of up to 1.5 GiB each come to 6 GiB, more than the 1.6 GiB this probe's memory limit of 2 GiB leaves them after the 384 MiB the probe keeps for itself. When they take that much, the kernel stops one of the probe's processes, or all of them, instead of the probe stopping a check. Empty PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY and PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES to have the probe fit them to its memory limit, or give the probe more memory.",
      noteIsWarning: true,
    });
  });

  test("fits the memory a check may take to how many run at once, when only that is set", () => {
    const budget: SyntheticMemoryBudget = fit(4 * GIB, { concurrency: "3" });

    expect(budget.concurrency).toBe(3);
    // (4096 - 384) / 3 MiB, to the whole MiB.
    expect(budget.perCheckBytes).toBe(1237 * MIB);
    expect(budget.note).toBeNull();
  });

  test("warns when how many run at once leaves each check less than 1 GiB, and says to lower it", () => {
    expect(fit(2 * GIB, { concurrency: "4" })).toMatchObject({
      concurrency: 4,
      perCheckBytes: 416 * MIB,
      note: "Synthetic monitors: a check is held to 416 MiB to fit 4 checks at a time in this probe's memory limit of 2 GiB, and a browser usually takes 600 to 900 MiB, so most checks will stop at that limit and fail. Give the probe at least 7 GiB of memory, or lower PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY.",
      noteIsWarning: true,
    });
  });

  test("fits how many run at once to the memory a check may take, when only that is set, without second-guessing it", () => {
    expect(fit(2 * GIB, { perCheckBytes: String(512 * MIB) })).toEqual({
      concurrency: 3,
      perCheckBytes: 512 * MIB,
      memoryLimitBytes: 2 * GIB,
      note: null,
      noteIsWarning: false,
    });
  });

  test("warns when one check may take more than the limit leaves, naming only the setting that was set", () => {
    expect(fit(768 * MIB, { perCheckBytes: "1610612736" })).toMatchObject({
      concurrency: 1,
      perCheckBytes: 1536 * MIB,
      note: "Synthetic monitors: a check may take up to 1.5 GiB, more than the 384 MiB this probe's memory limit of 768 MiB leaves it after the 384 MiB the probe keeps for itself. When it takes that much, the kernel stops one of the probe's processes, or all of them, instead of the probe stopping a check. Empty PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES to have the probe fit it to its memory limit, or give the probe more memory.",
      noteIsWarning: true,
    });
  });
});

describe("reading the settings", () => {
  test.each([
    [undefined, null],
    ["", null],
    [" ", null],
    ["abc", null],
    ["0", null],
    ["-2", null],
    ["2", 2],
    ["3.9", 3],
    ["12abc", 12],
  ])(
    "reads %p as %p, as NumberUtil.parseNumberWithDefault would",
    (value: string | undefined, expected: number | null) => {
      expect(SyntheticMemoryBudgetFitter.readSetting(value, 1)).toBe(expected);

      // Unset exactly where the probe's other settings fall back to a default.
      const sentinel: number = -12132;
      const parsed: number = NumberUtil.parseNumberWithDefault({
        value,
        defaultValue: sentinel,
        min: 1,
      });
      expect(parsed === sentinel ? null : parsed).toBe(expected);
    },
  );

  test("an unset, empty or invalid setting is fitted, as if it were not there", () => {
    for (const value of [undefined, "", "abc", "0"]) {
      expect(
        fit(2 * GIB, { concurrency: value, perCheckBytes: value }),
      ).toEqual(fit(2 * GIB));
    }
  });

  test("a memory ceiling below the setting's 64 MiB minimum is fitted too", () => {
    expect(fit(2 * GIB, { perCheckBytes: String(10 * MIB) })).toEqual(
      fit(2 * GIB),
    );
  });
});

describe("how it writes memory", () => {
  test.each([
    [384 * MIB, "384 MiB"],
    [1024 * MIB, "1 GiB"],
    [1152 * MIB, "1.1 GiB"],
    [1536 * MIB, "1.5 GiB"],
    [1664 * MIB, "1.6 GiB"],
    [6 * GIB, "6 GiB"],
  ])("%d bytes as %s", (bytes: number, written: string) => {
    expect(SyntheticMemoryBudgetFitter.format(bytes)).toBe(written);
  });

  test("a probe needs 2 GiB to run one check of 1.5 GiB, 7 GiB for four", () => {
    expect(SyntheticMemoryBudgetFitter.memoryForChecks(1)).toBe(2 * GIB);
    expect(SyntheticMemoryBudgetFitter.memoryForChecks(4)).toBe(7 * GIB);
  });
});

/*
 * What the probe says to do when its synthetic lane is full (#12515). Under
 * a memory limit, a higher PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY gives
 * each check less memory, so most fail at it: the advice there is memory or
 * replicas, never the setting.
 */
describe("what it says to do when the synthetic lane is full", () => {
  test.each([
    [1536 * MIB, "1.5 GiB"],
    [2 * GIB, "2 GiB"],
    [768 * MIB, "768 MiB"],
  ])(
    "with a memory limit of %d bytes: more memory than its %s, or more replicas",
    (limit: number, written: string) => {
      const advice: string = SyntheticMemoryBudgetFitter.laneFullAdvice(limit);

      expect(advice).toBe(
        `Give the probe more memory than its limit of ${written}, or scale probe replicas: under a memory limit, more checks at once would each have less memory.`,
      );
      expect(advice).not.toContain("PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY");
      expect(advice).not.toContain("PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE");
    },
  );

  test("without one, as it always said: more replicas, or more at once and more waiting", () => {
    expect(SyntheticMemoryBudgetFitter.laneFullAdvice(null)).toBe(
      "Scale probe replicas or raise PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY / PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE.",
    );
  });

  test("follows the fitted budget: a probe the fit found a limit for gets the memory advice", () => {
    expect(
      SyntheticMemoryBudgetFitter.laneFullAdvice(
        fit(1536 * MIB).memoryLimitBytes,
      ),
    ).toContain("more memory than its limit of 1.5 GiB");
    expect(
      SyntheticMemoryBudgetFitter.laneFullAdvice(fit(null).memoryLimitBytes),
    ).toContain("raise PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY");
  });
});
