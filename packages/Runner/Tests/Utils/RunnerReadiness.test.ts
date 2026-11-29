import { beforeEach, describe, expect, test } from "@jest/globals";
import RunnerReadiness, {
  MAX_CONSECUTIVE_HEARTBEAT_FAILURES,
} from "../../Utils/RunnerReadiness";
import fs from "fs";
import path from "path";

beforeEach(() => {
  RunnerReadiness.resetForTest();
});

describe("RunnerReadiness (/status/ready)", () => {
  test("fails readiness before registration succeeds", () => {
    expect(RunnerReadiness.isRegistered()).toBe(false);
    expect(() => {
      RunnerReadiness.checkReady();
    }).toThrow("not registered");
  });

  test("becomes ready once registered and stays ready on transient heartbeat failures below threshold", () => {
    RunnerReadiness.markRegistered("22222222-3333-4444-5555-666666666666");
    expect(RunnerReadiness.isRegistered()).toBe(true);
    expect(() => {
      RunnerReadiness.checkReady();
    }).not.toThrow();

    for (let i: number = 1; i < MAX_CONSECUTIVE_HEARTBEAT_FAILURES; i += 1) {
      RunnerReadiness.markHeartbeatFailure("network hiccup");
      expect(() => {
        RunnerReadiness.checkReady();
      }).not.toThrow();
    }
  });

  test("fails readiness after consecutive heartbeat failures and recovers on the next successful heartbeat", () => {
    RunnerReadiness.markRegistered("22222222-3333-4444-5555-666666666666");

    for (let i: number = 0; i < MAX_CONSECUTIVE_HEARTBEAT_FAILURES; i += 1) {
      RunnerReadiness.markHeartbeatFailure("HTTP 401");
    }

    expect(() => {
      RunnerReadiness.checkReady();
    }).toThrow("HTTP 401");

    RunnerReadiness.markHeartbeatSuccess();
    expect(RunnerReadiness.getConsecutiveHeartbeatFailures()).toBe(0);
    expect(RunnerReadiness.getLastHeartbeatSuccessAt()).toBeInstanceOf(Date);
    expect(() => {
      RunnerReadiness.checkReady();
    }).not.toThrow();
  });

  test("fails readiness immediately when disconnecting", () => {
    RunnerReadiness.markRegistered("22222222-3333-4444-5555-666666666666");
    RunnerReadiness.markDisconnecting();

    expect(RunnerReadiness.isDisconnecting()).toBe(true);
    expect(() => {
      RunnerReadiness.checkReady();
    }).toThrow("disconnecting");
  });

  test("Runner/Index.ts sets usesEncryptionSecret: false and wires RunnerReadiness.checkReady()", () => {
    const indexSource: string = fs.readFileSync(
      path.join(__dirname, "..", "..", "Index.ts"),
      "utf8",
    );

    expect(indexSource).toContain("usesEncryptionSecret: false");
    expect(indexSource).toContain("RunnerReadiness.checkReady()");
  });
});
