import { describe, expect, test } from "@jest/globals";
import CronRunReport from "../../../FeatureSet/Workers/Utils/CronRunReport";
import TimeoutException from "Common/Types/Exception/TimeoutException";

/*
 * What a scheduled job's run ends with when it reported failures and went
 * on (#12930): RunCron throws it once the run returns (Cron.test.ts).
 */
describe("CronRunReport", () => {
  test("a run that reported nothing has no failure", () => {
    const report: CronRunReport = new CronRunReport();

    report.partial({ failed: 0, done: 12, what: "projects" });

    expect(report.hasFailed()).toBe(false);
    expect(report.getFailure()).toBeNull();
  });

  test("one failure is the very error: its type, message and stack kept", () => {
    const report: CronRunReport = new CronRunReport();
    const timeout: TimeoutException = new TimeoutException("ran out of time");

    report.failed(timeout);

    expect(report.hasFailed()).toBe(true);
    expect(report.getFailure()).toBe(timeout);
  });

  test("a failure that is not an Error becomes one with its text", () => {
    const report: CronRunReport = new CronRunReport();

    report.failed("socket hang up");

    expect(report.getFailure()?.message).toBe("socket hang up");
  });

  test("several failures are counted, and the first is named", () => {
    const report: CronRunReport = new CronRunReport();

    report.failed(new Error("connection refused\n    at Socket.connect"));
    report.failed(new Error("statement timeout"));

    expect(report.getFailure()?.message).toBe(
      "2 parts of the run failed, the first: connection refused",
    );
  });

  test("items that failed say how many of how many, with the first error when the run kept it", () => {
    const report: CronRunReport = new CronRunReport();

    report.partial({
      failed: 3,
      done: 117,
      what: "projects",
      error: new Error("deadlock detected"),
    });

    expect(report.getFailure()?.message).toBe(
      "3 of 120 projects failed, the first: deadlock detected",
    );
  });

  test("failures of both kinds are all told", () => {
    const report: CronRunReport = new CronRunReport();

    report.failed(new Error("markDisconnected failed"));
    report.partial({ failed: 1, done: 0, what: "tables" });

    expect(report.getFailure()?.message).toBe(
      "markDisconnected failed; 1 of 1 tables failed",
    );
  });

  test("counts that are not counts report nothing", () => {
    const report: CronRunReport = new CronRunReport();

    report.partial({ failed: Number.NaN, done: 3, what: "rows" });
    report.partial({ failed: -2, done: 3, what: "rows" });

    expect(report.getFailure()).toBeNull();

    report.partial({ failed: 2, done: Number.NaN, what: "rows" });

    // The 3 and 3 rows done before count; the NaN is none.
    expect(report.getFailure()?.message).toBe("2 of 8 rows failed");
  });

  test("the same items told a page at a time are added up, with the first error kept (#13052)", () => {
    const report: CronRunReport = new CronRunReport();

    report.partial({ failed: 0, done: 100, what: "monitors" });
    report.partial({
      failed: 2,
      done: 98,
      what: "monitors",
      error: new Error("connection terminated"),
    });
    report.partial({ failed: 0, done: 40, what: "status check stamps" });
    report.partial({
      failed: 1,
      done: 19,
      what: "monitors",
      error: new Error("deadlock detected"),
    });

    expect(report.hasFailed()).toBe(true);
    expect(report.getFailure()?.message).toBe(
      "3 of 220 monitors failed, the first: connection terminated",
    );
  });

  test("pages told with no failure are no failure", () => {
    const report: CronRunReport = new CronRunReport();

    report.partial({ failed: 0, done: 100, what: "monitors" });
    report.partial({ failed: 0, done: 20, what: "monitors" });

    expect(report.hasFailed()).toBe(false);
    expect(report.getFailure()).toBeNull();
  });

  test("a page that kept no error leaves the first a later page kept", () => {
    const report: CronRunReport = new CronRunReport();

    report.partial({ failed: 1, done: 9, what: "episodes" });
    report.partial({
      failed: 1,
      done: 9,
      what: "episodes",
      error: new Error("statement timeout"),
    });

    expect(report.getFailure()?.message).toBe(
      "2 of 20 episodes failed, the first: statement timeout",
    );
  });

  test("a long message is cut short, and an empty one still says something", () => {
    const report: CronRunReport = new CronRunReport();

    report.failed(new Error("x".repeat(2000)));
    report.failed(new Error(""));

    const message: string = report.getFailure()!.message;

    expect(message.length).toBeLessThan(600);
    expect(message.endsWith("...")).toBe(true);

    const empty: CronRunReport = new CronRunReport();

    empty.partial({
      failed: 1,
      done: 1,
      what: "steps",
      error: new Error(""),
    });

    expect(empty.getFailure()?.message).toBe(
      "1 of 2 steps failed, the first: Error",
    );
  });
});
