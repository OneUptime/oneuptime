import ObjectID from "../../../../Types/ObjectID";
import InvestigationRecordingSample from "../../../../Server/Utils/AI/SRE/InvestigationRecordingSample";
import { SeededRandom, seededRandom } from "../../../Helpers/SeededRandom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * WHICH INVESTIGATIONS KEEP A RECORDING (#12381).
 *
 * A completed incident or alert investigation keeps what it saw for a
 * replay only when the operator's sample takes it
 * (AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT, 0 by default). Here: the
 * sample's decision - none at 0, every run at 100, about the percent set in
 * between, by the run's id so every attempt of a run decides alike - over
 * run ids drawn from the shared seeded generator. EnvironmentConfigInvestig-
 * ationRecordingSample reads the setting; AIInvestigationEngineRecording
 * holds the engine to the decision.
 */

// A run id, as ObjectID.generate() makes them: a version 4 UUID.
function runIds(count: number, seed: number): Array<ObjectID> {
  const random: SeededRandom = seededRandom(seed);
  const hex: () => string = (): string => {
    return random(16).toString(16);
  };
  const ids: Array<ObjectID> = [];

  for (let index: number = 0; index < count; index++) {
    const digits: Array<string> = Array.from({ length: 32 }, hex);
    digits[12] = "4";
    digits[16] = "89ab"[random(4)]!;
    const text: string = digits.join("");

    ids.push(
      new ObjectID(
        `${text.slice(0, 8)}-${text.slice(8, 12)}-${text.slice(12, 16)}-${text.slice(16, 20)}-${text.slice(20)}`,
      ),
    );
  }

  return ids;
}

function recordedOf(ids: Array<ObjectID>, samplePercent: number): number {
  return ids.filter((id: ObjectID): boolean => {
    return InvestigationRecordingSample.isRunRecorded(id, samplePercent);
  }).length;
}

const RUNS: Array<ObjectID> = runIds(20000, 12381);

afterEach(() => {
  jest.restoreAllMocks();
});

describe("InvestigationRecordingSample.isRunRecorded", () => {
  test("at 0, as it ships, no run keeps a recording", () => {
    expect(recordedOf(RUNS, 0)).toBe(0);
  });

  test("at 100, every run does", () => {
    expect(recordedOf(RUNS, 100)).toBe(RUNS.length);
  });

  test.each([1, 5, 25, 50])(
    "at %i, about that percent of 20,000 runs do",
    (samplePercent: number) => {
      const expected: number = (RUNS.length * samplePercent) / 100;
      // Five standard deviations of a binomial draw: never by chance.
      const allowed: number =
        5 *
        Math.sqrt(
          RUNS.length * (samplePercent / 100) * (1 - samplePercent / 100),
        );

      expect(
        Math.abs(recordedOf(RUNS, samplePercent) - expected),
      ).toBeLessThanOrEqual(allowed);
    },
  );

  test("a run is in the sample or not by its id: every attempt decides alike, however its id is written", () => {
    for (const id of RUNS.slice(0, 500)) {
      const decision: boolean = InvestigationRecordingSample.isRunRecorded(
        id,
        10,
      );

      expect(
        InvestigationRecordingSample.isRunRecorded(
          new ObjectID(id.toString().toUpperCase()),
          10,
        ),
      ).toBe(decision);
      expect(
        InvestigationRecordingSample.isRunRecorded(
          new ObjectID(id.toString()),
          10,
        ),
      ).toBe(decision);
    }
  });

  test("raising the percent only adds runs: a run kept at 5 is kept at 10", () => {
    for (const id of RUNS) {
      if (InvestigationRecordingSample.isRunRecorded(id, 5)) {
        expect(InvestigationRecordingSample.isRunRecorded(id, 10)).toBe(true);
      }
    }
  });

  test.each([-1, Number.NaN, Number.NEGATIVE_INFINITY])(
    "a percent of %p keeps none",
    (samplePercent: number) => {
      expect(recordedOf(RUNS.slice(0, 1000), samplePercent)).toBe(0);
    },
  );

  test("reads the operator's percent when it is given none", () => {
    jest
      .spyOn(InvestigationRecordingSample, "getSamplePercent")
      .mockReturnValue(100);
    expect(InvestigationRecordingSample.isRunRecorded(RUNS[0]!)).toBe(true);

    jest
      .spyOn(InvestigationRecordingSample, "getSamplePercent")
      .mockReturnValue(0);
    expect(InvestigationRecordingSample.isRunRecorded(RUNS[0]!)).toBe(false);
  });
});
