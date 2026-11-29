import { beforeEach, describe, expect, test } from "@jest/globals";
import ProbeReadiness, {
  MAX_CONSECUTIVE_ALIVE_FAILURES,
} from "../../Utils/ProbeReadiness";
import fs from "fs";
import path from "path";

beforeEach(() => {
  ProbeReadiness.resetForTest();
});

describe("ProbeReadiness (/status/ready)", () => {
  test("fails readiness before registration succeeds", () => {
    expect(ProbeReadiness.isRegistered()).toBe(false);
    expect(() => {
      ProbeReadiness.checkReady();
    }).toThrow("not registered");
  });

  test("becomes ready once registered and stays ready on transient heartbeat failures below threshold", () => {
    ProbeReadiness.markRegistered("11111111-2222-3333-4444-555555555555");
    expect(ProbeReadiness.isRegistered()).toBe(true);
    expect(() => {
      ProbeReadiness.checkReady();
    }).not.toThrow();

    for (let i: number = 1; i < MAX_CONSECUTIVE_ALIVE_FAILURES; i += 1) {
      ProbeReadiness.markAliveFailure("temporary timeout");
      expect(() => {
        ProbeReadiness.checkReady();
      }).not.toThrow();
    }
  });

  test("fails readiness after consecutive alive failures and recovers on the next successful heartbeat", () => {
    ProbeReadiness.markRegistered("11111111-2222-3333-4444-555555555555");

    for (let i: number = 0; i < MAX_CONSECUTIVE_ALIVE_FAILURES; i += 1) {
      ProbeReadiness.markAliveFailure("ECONNREFUSED");
    }

    expect(() => {
      ProbeReadiness.checkReady();
    }).toThrow("ECONNREFUSED");

    ProbeReadiness.markAliveSuccess();
    expect(ProbeReadiness.getConsecutiveAliveFailures()).toBe(0);
    expect(ProbeReadiness.getLastAliveSuccessAt()).toBeInstanceOf(Date);
    expect(() => {
      ProbeReadiness.checkReady();
    }).not.toThrow();
  });

  test("Probe/Index.ts sets usesEncryptionSecret: false and wires ProbeReadiness.checkReady()", () => {
    const indexSource: string = fs.readFileSync(
      path.join(__dirname, "..", "..", "Index.ts"),
      "utf8",
    );

    expect(indexSource).toContain("usesEncryptionSecret: false");
    expect(indexSource).toContain("ProbeReadiness.checkReady()");
  });
});
