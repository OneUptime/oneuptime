import {
  getNotThisProbesJob,
  getUnreadableProbeReport,
  PROBE_CREDENTIALS_PLACE,
  ProbeConnectionRefusals,
  ProbeStartupMessages,
} from "../../../Types/Probe/ProbeConnectionRefusals";
import {
  isEmptyErrorPhrase,
  meetsErrorMessageRule,
} from "../../../Types/Exception/ErrorMessageRule";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { readRustModuleSource } from "../../Helpers/RustSource";

/*
 * A PROBE THAT CANNOT CONNECT IS TOLD WHAT TO FIX (#7273).
 *
 * "ProbeId or ProbeKey is missing", "Invalid Probe ID or Probe Key",
 * "Probe not found", "PROBE_KEY is not set" and "Register probe failed"
 * said that something was wrong and nothing about where the probe's ID and
 * key are, or which setting holds them. Every refusal a probe meets, and
 * every line it logs before it stops, now says what happened and what to
 * do next.
 */

const PACKAGES: string = path.resolve(__dirname, "../../../..");

const readSource: (relative: string) => string = (relative: string): string => {
  return fs.readFileSync(path.join(PACKAGES, relative), "utf8");
};

const EVERY_MESSAGE: Array<[string, string]> = [
  ...Object.entries(ProbeConnectionRefusals),
  ...Object.entries(ProbeStartupMessages),
];

describe("what a probe that cannot connect reads", () => {
  test.each(EVERY_MESSAGE)(
    "%s is a sentence that says what happened and what to do next",
    (_name: string, message: string) => {
      expect(meetsErrorMessageRule(message)).toBe(true);
      expect(isEmptyErrorPhrase(message)).toBe(false);
      // What happened, then what to do: more than one sentence.
      expect(message.split(". ").length).toBeGreaterThanOrEqual(2);
      // Never the old words, which named fields and nothing to do.
      expect(message).not.toMatch(/\b(Invalid|ProbeId|ProbeKey)\b/);
      expect(message).not.toContain("not found");
    },
  );

  test.each([
    ["missingIdOrKey", ProbeConnectionRefusals.missingIdOrKey],
    ["wrongIdOrKey", ProbeConnectionRefusals.wrongIdOrKey],
    ["noProbeKey", ProbeStartupMessages.noProbeKey],
    ["noProbeId", ProbeStartupMessages.noProbeId],
  ])(
    "%s says where the ID and key are, and the settings they go in",
    (_name: string, message: string) => {
      expect(message).toContain(PROBE_CREDENTIALS_PLACE);
      expect(message).toContain("Probe ID");
      expect(message).toContain("Probe Key");
      expect(message).toContain("PROBE_ID");
      expect(message).toContain("PROBE_KEY");
    },
  );

  test("the probe's page names its ID and key as the messages do", () => {
    const page: string = readSource(
      "App/FeatureSet/Dashboard/src/Pages/Monitor/Settings/MonitorProbeView.tsx",
    );

    expect(page).toContain('title: "Probe ID"');
    expect(page).toContain('title: "Probe Key"');
    expect(PROBE_CREDENTIALS_PLACE).toBe("Monitors > Settings > Probes");
  });

  test("a wrong ID and a wrong key are one answer, so it never says which", () => {
    expect(ProbeConnectionRefusals.wrongIdOrKey).toContain("this ID and key");
  });

  test("a report with a part missing says to update the probe", () => {
    for (const message of [
      ProbeConnectionRefusals.missingStatusReport,
      ProbeConnectionRefusals.missingMonitorResponse,
      ProbeConnectionRefusals.missingSnmpTrap,
      ProbeConnectionRefusals.missingTestId,
    ]) {
      expect(message).toContain(
        "Update the probe to the release this OneUptime server runs",
      );
    }
  });

  test("each startup line opens with the setting that is missing, as the docs quote it", () => {
    expect(
      ProbeStartupMessages.noProbeKey.startsWith("PROBE_KEY is not set,"),
    ).toBe(true);
    expect(
      ProbeStartupMessages.noServerAddress.startsWith(
        "Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set,",
      ),
    ).toBe(true);
    expect(
      ProbeStartupMessages.noProbeId.startsWith("PROBE_ID is not set,"),
    ).toBe(true);
  });
});

describe("a report the server cannot read, and a job that is not the probe's (#11057)", () => {
  const unreadable: string = getUnreadableProbeReport({
    report: "a diagnostic's result",
    problem: "pingResult is not an object",
  });

  test("says what the probe sent and what is wrong with it, as the probe's code names it, then to update the probe", () => {
    expect(unreadable).toBe(
      "This probe sent a diagnostic's result this OneUptime server cannot read (pingResult is not an object). Update the probe to the release this OneUptime server runs, then restart it.",
    );
    expect(meetsErrorMessageRule(unreadable)).toBe(true);
  });

  test("a result for a job the probe was not asked to run says so, the same whoever's it is", () => {
    const sentence: string = getNotThisProbesJob("discovery scan");

    expect(sentence).toBe(
      "This discovery scan is not one this probe was asked to run. It may have been cancelled or deleted, so its result was not kept.",
    );
    expect(meetsErrorMessageRule(sentence)).toBe(true);
    // Nothing in it names another probe, a project or an id.
    expect(sentence).not.toMatch(/another|project|[0-9a-f]{8}-/);
  });

  test("whatever is named in them, each is a sentence that says what to do next", () => {
    for (const report of [
      "syslog messages",
      "network flow records",
      "a packet capture's result",
    ]) {
      for (const problem of [
        "flowRecords is missing or empty",
        'status is neither "Completed" nor "Failed"',
      ]) {
        const sentence: string = getUnreadableProbeReport({ report, problem });

        expect(meetsErrorMessageRule(sentence)).toBe(true);
        expect(sentence).toContain("Update the probe");
      }
    }
  });
});

describe("where they are said", () => {
  const REPO_ROOT: string = path.resolve(PACKAGES, "..");
  const readRepo: (relative: string) => string = (relative: string): string => {
    const fullPath: string = path.join(REPO_ROOT, relative);

    if (relative.startsWith("rust/")) {
      return readRustModuleSource(fullPath);
    }

    return fs.readFileSync(fullPath, "utf8");
  };

  test("the Rust probe ingest key check refuses with the exact shared messages", () => {
    const probeIngest: string = readRepo(
      "rust/crates/ou-ingest/src/probe_ingest",
    );

    expect(probeIngest).toContain(
      `pub const MISSING_PROBE_ID_OR_KEY_MESSAGE: &str = "${ProbeConnectionRefusals.missingIdOrKey}";`,
    );
    expect(probeIngest).toContain(
      `pub const WRONG_PROBE_ID_OR_KEY_MESSAGE: &str = "${ProbeConnectionRefusals.wrongIdOrKey}";`,
    );
    expect(probeIngest).not.toContain('"Invalid Probe ID or Probe Key"');
    expect(probeIngest).not.toContain('"ProbeId or ProbeKey is missing"');
    expect(probeIngest).not.toContain('"Probe not found"');
  });

  test("the Rust probe configuration requires probe credentials before starting", () => {
    const probeConfig: string = readRepo("rust/crates/ou-probe/src/config.rs");

    expect(probeConfig).toContain("PROBE_ID");
    expect(probeConfig).toContain("PROBE_KEY");
  });
});
