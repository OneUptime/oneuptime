import crypto from "crypto";
import CheckScreenshotBudget from "../../src/SyntheticRuntime/CheckScreenshotBudget";
import { describe, expect, test } from "@jest/globals";

/*
 * THE SCREENSHOT BYTES ONE SYNTHETIC CHECK KEEPS (#12310).
 *
 * A check's runs (one per browser, each at up to three screen sizes) share
 * one budget: a run is given its combinations' equal share of what is left,
 * what it does not use goes to the runs after it, and an attempt that is run
 * again gives back what it kept. Whatever the runs keep and however often
 * they are retried, the check never holds more than the budget.
 */

const MIB: number = 1024 * 1024;

function sum(values: Array<number>): number {
  return values.reduce((total: number, value: number): number => {
    return total + value;
  }, 0);
}

describe("CheckScreenshotBudget", () => {
  test("gives a run its combinations' equal share of the whole budget at first", () => {
    const budget: CheckScreenshotBudget = new CheckScreenshotBudget({
      bytes: 8 * MIB,
      combinations: 6,
    });

    // Two browsers at three screen sizes: each browser's run gets half.
    expect(budget.getAllowance(3)).toBe(4 * MIB);
    expect(budget.getAllowance(1)).toBe(Math.floor((8 * MIB) / 6));
    expect(budget.getAllowance(6)).toBe(8 * MIB);
  });

  test("leaves what a run did not use to the runs after it", () => {
    const budget: CheckScreenshotBudget = new CheckScreenshotBudget({
      bytes: 8 * MIB,
      combinations: 6,
    });

    budget.take({ bytes: MIB, combinations: 3 });

    // The second browser's run may keep everything the first did not.
    expect(budget.getAllowance(3)).toBe(7 * MIB);
    expect(budget.getBytesLeft()).toBe(7 * MIB);
    expect(budget.getCombinationsLeft()).toBe(3);
  });

  test("takes back nothing a run kept: a run that used all of its share leaves the rest theirs", () => {
    const budget: CheckScreenshotBudget = new CheckScreenshotBudget({
      bytes: 8 * MIB,
      combinations: 6,
    });

    budget.take({ bytes: budget.getAllowance(3), combinations: 3 });

    expect(budget.getAllowance(3)).toBe(4 * MIB);
  });

  test("gives back what an attempt kept when its combination runs again, and counts the combination as still to run", () => {
    const budget: CheckScreenshotBudget = new CheckScreenshotBudget({
      bytes: 6 * MIB,
      combinations: 3,
    });

    budget.take({ bytes: 6 * MIB, combinations: 3 });
    expect(budget.getAllowance(1)).toBe(0);

    // Mobile's script failed and is retried: its 2 MiB are no longer kept.
    budget.giveBack(2 * MIB);

    expect(budget.getCombinationsLeft()).toBe(1);
    expect(budget.getAllowance(1)).toBe(2 * MIB);
  });

  test("gives nothing when the budget is 0, or when no combination is left", () => {
    const none: CheckScreenshotBudget = new CheckScreenshotBudget({
      bytes: 0,
      combinations: 6,
    });
    expect(none.getAllowance(3)).toBe(0);

    const done: CheckScreenshotBudget = new CheckScreenshotBudget({
      bytes: 8 * MIB,
      combinations: 0,
    });
    expect(done.getAllowance(1)).toBe(0);
    expect(done.getAllowance(0)).toBe(0);
  });

  test("never gives a run more than is left, even asked for more combinations than are left", () => {
    const budget: CheckScreenshotBudget = new CheckScreenshotBudget({
      bytes: 5 * MIB,
      combinations: 2,
    });

    expect(budget.getAllowance(3)).toBe(5 * MIB);
  });

  test("gives whole bytes", () => {
    const budget: CheckScreenshotBudget = new CheckScreenshotBudget({
      bytes: 10,
      combinations: 3,
    });

    expect(budget.getAllowance(1)).toBe(3);
    expect(budget.getAllowance(2)).toBe(6);
  });

  /*
   * Runs of one to three combinations, each keeping any part of what it was
   * given, some retried: what the check holds is never more than its budget,
   * and what it reports in the end is what its final attempts kept.
   */
  test("never lets a check hold more than its budget, whatever its runs keep and retry", () => {
    // Deterministic SHA-256 stream: the same runs every time without an LCG.
    let counter: number = 0;
    const random: () => number = (): number => {
      const digest: Buffer = crypto
        .createHash("sha256")
        .update(`check-screenshot-budget:12310:${counter++}`)
        .digest();
      return digest.readUInt32BE(0) / 4294967296;
    };

    for (let check: number = 0; check < 500; check++) {
      const bytes: number = Math.floor(random() * 24 * MIB);
      const browsers: number = 1 + Math.floor(random() * 2);
      const screenSizes: number = 1 + Math.floor(random() * 3);
      const budget: CheckScreenshotBudget = new CheckScreenshotBudget({
        bytes,
        combinations: browsers * screenSizes,
      });
      // What each final attempt kept.
      const reported: Array<number> = [];

      for (let browser: number = 0; browser < browsers; browser++) {
        let pending: number = screenSizes;
        let retriesLeft: number = Math.floor(random() * 3);

        while (pending > 0) {
          const allowance: number = budget.getAllowance(pending);
          // The run splits what it was given among its screen sizes.
          const kept: Array<number> = [];
          let left: number = allowance;
          for (let size: number = 0; size < pending; size++) {
            const share: number = Math.floor(left / (pending - size));
            const used: number = Math.floor(random() * (share + 1));
            kept.push(used);
            left -= used;
          }

          const keptByRun: number = sum(kept);

          // Held right now: what the check reports so far, and this run.
          expect(sum(reported) + keptByRun).toBeLessThanOrEqual(bytes);

          budget.take({ bytes: keptByRun, combinations: pending });

          let retrying: number = 0;
          for (const used of kept) {
            if (retriesLeft > 0 && random() < 0.4) {
              budget.giveBack(used);
              retrying++;
            } else {
              reported.push(used);
            }
          }
          retriesLeft--;
          pending = retrying;
        }
      }

      const totalReported: number = sum(reported);
      expect(reported).toHaveLength(browsers * screenSizes);
      expect(totalReported).toBeLessThanOrEqual(bytes);
      expect(budget.getBytesLeft()).toBe(bytes - totalReported);
      expect(budget.getCombinationsLeft()).toBe(0);
    }
  });
});
