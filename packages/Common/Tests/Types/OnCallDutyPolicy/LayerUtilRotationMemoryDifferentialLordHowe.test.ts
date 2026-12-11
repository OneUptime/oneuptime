/** @timezone Australia/Lord_Howe */

import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import RotationMemory from "../../../Types/OnCallDutyPolicy/RotationMemory";
import { fuzzRun } from "./RotationMemoryFuzz";

/*
 * LayerUtilRotationMemoryDifferential's random schedules, other seeds, in a
 * process on Lord Howe Island's clock: south of the equator, and changed by
 * half an hour, so a layer with no zone of its own has days of 23.5 and
 * 24.5 hours.
 */

const SEED: number = 2413;
const BATCHES: number = 4;
const RUNS_PER_BATCH: number = 10;

describe("the engine's memory changes nothing it resolves (a process on Lord Howe Island)", () => {
  beforeAll(() => {
    RotationMemory.setEnabled(true);
    RotationMemory.clear();
  });

  afterAll(() => {
    RotationMemory.clear();
  });

  test("this file runs on Lord Howe Island's clock", () => {
    expect(Intl.DateTimeFormat().resolvedOptions().timeZone).toBe(
      "Australia/Lord_Howe",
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
