/** @timezone America/New_York */

import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import RotationMemory from "../../../Types/OnCallDutyPolicy/RotationMemory";
import { fuzzRun } from "./RotationMemoryFuzz";

/*
 * The engine with its memory and without it, over random schedules (#13532;
 * see RotationMemoryFuzz): every rotation, restriction and zone, layers
 * young and old, windows moving five minutes at a time, by hours, days and
 * weeks, and back - in a process whose own clock changes (New York), as a
 * layer with no zone of its own reckons on it. Each batch of runs keeps the
 * memory the runs before it built, so what one layer's expansions remember
 * is there when another's look.
 *
 * LayerUtilRotationMemoryDifferentialLordHowe runs other seeds on a clock
 * that changes by half an hour.
 */

const SEED: number = 13532;
const BATCHES: number = 6;
const RUNS_PER_BATCH: number = 10;

describe("the engine's memory changes nothing it resolves (a process in New York)", () => {
  beforeAll(() => {
    RotationMemory.setEnabled(true);
    RotationMemory.clear();
  });

  afterAll(() => {
    RotationMemory.clear();
  });

  test("this file runs on New York's clock", () => {
    expect(Intl.DateTimeFormat().resolvedOptions().timeZone).toBe(
      "America/New_York",
    );
  });

  for (let batch: number = 0; batch < BATCHES; batch++) {
    const first: number = batch * RUNS_PER_BATCH;
    const last: number = first + RUNS_PER_BATCH - 1;

    test(`random schedules ${first} to ${last}: every window the same with the memory as without it`, () => {
      let windows: number = 0;

      for (let run: number = first; run <= last; run++) {
        const result: ReturnType<typeof fuzzRun> = fuzzRun(SEED, run);

        expect(result.mismatch).toBeNull();

        windows += result.windows;
      }

      expect(windows).toBeGreaterThanOrEqual(RUNS_PER_BATCH * 10);
    }, 240000);
  }
});
