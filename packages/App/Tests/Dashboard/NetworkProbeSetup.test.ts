import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { ProbeConnectionStatus } from "Common/Models/DatabaseModels/Probe";
import { readRustModuleSource } from "Common/Tests/Helpers/RustSource";
import {
  ALERTS_STEP_DESCRIPTION,
  ALERTS_STEP_DONE,
  ALERTS_STEP_TITLE,
  DEVICES_STEP_TITLE,
  NetworkProbeFacts,
  NetworkProbeSetup,
  NetworkProbeSetupKind,
  PROBE_CHECK_IN_WINDOW_IN_MS,
  PROBE_CONNECTED_STATUS,
  PROBE_PLAN_UPGRADE_BUTTON,
  PROBE_STEP_CONNECTED_MANY,
  PROBE_STEP_CONNECTED_ONE,
  PROBE_STEP_DESCRIPTION,
  PROBE_STEP_PLAN_LINK,
  PROBE_STEP_PLAN_NEEDED,
  PROBE_STEP_SERVER_PROBE_NOTE,
  PROBE_STEP_TITLE,
  PROBE_STEP_WAITING,
  PROBE_WAITING_POLL_INTERVAL_IN_MS,
  getNetworkProbeSetup,
  isProbeConnected,
  shouldPollProbeSetup,
  shouldSayProbePlanNeeded,
} from "../../FeatureSet/Dashboard/src/Components/Network/NetworkProbeSetup";
import { DASHBOARD_LANGUAGES } from "Common/Tests/Helpers/TranslatedLanguages";

/*
 * The first step of the Network first-run path: is there a probe on the
 * project's own network yet? (Components/Network/NetworkProbeSetup.ts)
 *
 * A probe is what pings and walks every device, and it has to reach the
 * device: OneUptime's own probes are on the internet, where 10.0.0.2 is not.
 * The step says "add one", "run the one you added", or "connected", and the
 * page keeps asking while a probe has been added but has not checked in.
 */

const NOW: Date = new Date("2026-10-15T12:00:00.000Z");

function minutesAgo(minutes: number): Date {
  return new Date(NOW.getTime() - minutes * 60 * 1000);
}

function probe(overrides: Partial<NetworkProbeFacts> = {}): NetworkProbeFacts {
  return {
    id: "6f1c0a1e-0000-4000-8000-000000000001",
    name: "London office probe",
    connectionStatus: null,
    lastAlive: null,
    ...overrides,
  };
}

describe("isProbeConnected", () => {
  test("a probe the worker has stamped connected is connected", () => {
    expect(
      isProbeConnected(
        probe({ connectionStatus: PROBE_CONNECTED_STATUS }),
        NOW,
      ),
    ).toBe(true);
  });

  test("the stamp it reads is the model's own Connected status", () => {
    expect(PROBE_CONNECTED_STATUS).toBe(ProbeConnectionStatus.Connected);
  });

  test("a probe stamped disconnected but heard from a minute ago is connected", () => {
    expect(
      isProbeConnected(
        probe({
          connectionStatus: ProbeConnectionStatus.Disconnected,
          lastAlive: minutesAgo(1),
        }),
        NOW,
      ),
    ).toBe(true);
  });

  test("a probe never heard from is not connected", () => {
    expect(isProbeConnected(probe(), NOW)).toBe(false);
  });

  test("a probe last heard from four minutes ago is not connected", () => {
    expect(isProbeConnected(probe({ lastAlive: minutesAgo(4) }), NOW)).toBe(
      false,
    );
  });

  test("the window ends at three minutes: just inside counts, the edge does not", () => {
    expect(
      isProbeConnected(
        probe({
          lastAlive: new Date(NOW.getTime() - PROBE_CHECK_IN_WINDOW_IN_MS + 1),
        }),
        NOW,
      ),
    ).toBe(true);
    expect(
      isProbeConnected(
        probe({
          lastAlive: new Date(NOW.getTime() - PROBE_CHECK_IN_WINDOW_IN_MS),
        }),
        NOW,
      ),
    ).toBe(false);
  });

  test("a heartbeat from the future (a skewed clock) counts as recent", () => {
    expect(isProbeConnected(probe({ lastAlive: minutesAgo(-10) }), NOW)).toBe(
      true,
    );
  });

  test("a heartbeat read back as a string is read as a date", () => {
    expect(
      isProbeConnected(probe({ lastAlive: minutesAgo(1).toISOString() }), NOW),
    ).toBe(true);
    expect(
      isProbeConnected(probe({ lastAlive: minutesAgo(30).toISOString() }), NOW),
    ).toBe(false);
  });

  test("a heartbeat that is not a date is no heartbeat", () => {
    expect(isProbeConnected(probe({ lastAlive: "not a date" }), NOW)).toBe(
      false,
    );
  });
});

describe("the check-in window and the Rust probe connection-status worker", () => {
  test("the dashboard check-in window is three minutes and Rust registers Probe:UpdateConnectionStatus", () => {
    const repoRoot: string = path.join(__dirname, "..", "..", "..", "..");
    const worker: string = readRustModuleSource(
      path.join(
        repoRoot,
        "rust",
        "crates",
        "ou-workers",
        "src",
        "executors",
        "monitors.rs",
      ),
    );

    expect(worker).toContain('"Probe:UpdateConnectionStatus"');
    // The worker's three minutes are the dashboard's.
    expect(worker).toContain("const PROBE_OFFLINE_AFTER_MINUTES: i64 = 3;");
    expect(PROBE_CHECK_IN_WINDOW_IN_MS).toBe(3 * 60 * 1000);
    /*
     * And the statuses it writes are the model's, the ones the dashboard
     * reads. The worker once wrote 'Disconnected', which nothing matched
     * (9aa1202003b).
     */
    expect(worker).toContain('SET "connectionStatus" = $2,');
    expect(worker).toContain(
      `new_status: "${ProbeConnectionStatus.Disconnected}",`,
    );
    expect(worker).toContain(
      `new_status: "${ProbeConnectionStatus.Connected}",`,
    );
    expect(PROBE_CONNECTED_STATUS).toBe(ProbeConnectionStatus.Connected);
  });
});

describe("getNetworkProbeSetup", () => {
  test("no probe: the step is still to do", () => {
    const setup: NetworkProbeSetup = getNetworkProbeSetup([], NOW);

    expect(setup.kind).toBe(NetworkProbeSetupKind.NoProbe);
    expect(setup.connected).toEqual([]);
    expect(setup.waiting).toEqual([]);
  });

  test("a probe added and never run: the step is waiting on it", () => {
    const added: NetworkProbeFacts = probe();
    const setup: NetworkProbeSetup = getNetworkProbeSetup([added], NOW);

    expect(setup.kind).toBe(NetworkProbeSetupKind.Waiting);
    expect(setup.waiting).toEqual([added]);
    expect(setup.connected).toEqual([]);
  });

  test("one probe checking in is enough, whatever else was added and never run", () => {
    const running: NetworkProbeFacts = probe({
      id: "6f1c0a1e-0000-4000-8000-000000000002",
      name: "Data centre probe",
      connectionStatus: PROBE_CONNECTED_STATUS,
    });
    const idle: NetworkProbeFacts = probe();
    const setup: NetworkProbeSetup = getNetworkProbeSetup([idle, running], NOW);

    expect(setup.kind).toBe(NetworkProbeSetupKind.Connected);
    expect(setup.connected).toEqual([running]);
    expect(setup.waiting).toEqual([idle]);
  });

  test("keeps the order the probes came in", () => {
    const first: NetworkProbeFacts = probe({
      id: "6f1c0a1e-0000-4000-8000-000000000003",
      name: "B probe",
      lastAlive: minutesAgo(1),
    });
    const second: NetworkProbeFacts = probe({
      id: "6f1c0a1e-0000-4000-8000-000000000004",
      name: "A probe",
      connectionStatus: PROBE_CONNECTED_STATUS,
    });

    expect(getNetworkProbeSetup([first, second], NOW).connected).toEqual([
      first,
      second,
    ]);
  });

  test("a row without an id is not a probe the step can offer to run", () => {
    const setup: NetworkProbeSetup = getNetworkProbeSetup(
      [probe({ id: "" })],
      NOW,
    );

    expect(setup.kind).toBe(NetworkProbeSetupKind.NoProbe);
    expect(setup.waiting).toEqual([]);
  });
});

describe("shouldPollProbeSetup", () => {
  test("asks again only while a probe is added and not running", () => {
    expect(shouldPollProbeSetup(getNetworkProbeSetup([probe()], NOW))).toBe(
      true,
    );
    expect(shouldPollProbeSetup(getNetworkProbeSetup([], NOW))).toBe(false);
    expect(
      shouldPollProbeSetup(
        getNetworkProbeSetup(
          [probe({ connectionStatus: PROBE_CONNECTED_STATUS })],
          NOW,
        ),
      ),
    ).toBe(false);
  });

  test("asks every ten seconds: green within seconds, free while it waits", () => {
    expect(PROBE_WAITING_POLL_INTERVAL_IN_MS).toBe(10 * 1000);
  });
});

/*
 * On OneUptime Cloud below the plan a probe needs, the step names the plan
 * instead of offering a probe the server would refuse - but only while there
 * is no probe to wait for or to show (Components/Network/ProbePlanGate says
 * which plan, and when).
 */
describe("shouldSayProbePlanNeeded", () => {
  const NO_PROBE: NetworkProbeSetup = getNetworkProbeSetup([], NOW);
  const WAITING: NetworkProbeSetup = getNetworkProbeSetup([probe()], NOW);
  const CONNECTED: NetworkProbeSetup = getNetworkProbeSetup(
    [probe({ connectionStatus: PROBE_CONNECTED_STATUS })],
    NOW,
  );

  test("with no plan standing in the way, it is never said", () => {
    for (const setup of [NO_PROBE, WAITING, CONNECTED, null]) {
      expect(shouldSayProbePlanNeeded({ planNeeded: null, setup: setup })).toBe(
        false,
      );
    }
  });

  test("said while the project has no probe of its own", () => {
    expect(
      shouldSayProbePlanNeeded({ planNeeded: "Growth", setup: NO_PROBE }),
    ).toBe(true);
  });

  test("not for a probe added before - on a trial, or a plan since left: it can still be run", () => {
    expect(
      shouldSayProbePlanNeeded({ planNeeded: "Growth", setup: WAITING }),
    ).toBe(false);
  });

  test("not once a probe checks in: that is all the step asks for", () => {
    expect(
      shouldSayProbePlanNeeded({ planNeeded: "Growth", setup: CONNECTED }),
    ).toBe(false);
  });

  test("said when the probes cannot be read: the plan is the project's, not the probes'", () => {
    expect(
      shouldSayProbePlanNeeded({ planNeeded: "Growth", setup: null }),
    ).toBe(true);
  });

  test("a connected probe wins over one added and never run, here as in the step", () => {
    const both: NetworkProbeSetup = getNetworkProbeSetup(
      [
        probe({ id: "6f1c0a1e-0000-4000-8000-000000000002" }),
        probe({ connectionStatus: PROBE_CONNECTED_STATUS }),
      ],
      NOW,
    );

    expect(
      shouldSayProbePlanNeeded({ planNeeded: "Growth", setup: both }),
    ).toBe(false);
  });
});

describe("the step's words", () => {
  const EN: Record<string, unknown> = JSON.parse(
    fs.readFileSync(
      path.join(
        __dirname,
        "..",
        "..",
        "FeatureSet",
        "Dashboard",
        "src",
        "Locales",
        "en.json",
      ),
      "utf8",
    ),
  ) as Record<string, unknown>;

  const SENTENCES: Array<string> = [
    PROBE_STEP_TITLE,
    PROBE_STEP_DESCRIPTION,
    PROBE_STEP_WAITING,
    PROBE_STEP_CONNECTED_ONE,
    PROBE_STEP_SERVER_PROBE_NOTE,
    PROBE_STEP_PLAN_NEEDED,
    PROBE_STEP_PLAN_LINK,
    PROBE_PLAN_UPGRADE_BUTTON,
    DEVICES_STEP_TITLE,
    ALERTS_STEP_TITLE,
    ALERTS_STEP_DESCRIPTION,
    ALERTS_STEP_DONE,
  ];

  test.each(SENTENCES)("%s is a Dashboard translation key", (text: string) => {
    expect(EN[text]).toBe(text);
  });

  /*
   * The plan's name is the model's (Growth), never a translation: every
   * language keeps the placeholder, and translates the rest.
   */
  test.each([...DASHBOARD_LANGUAGES])(
    "the plan sentence names the plan in %s too",
    (language: string) => {
      const locale: Record<string, unknown> = JSON.parse(
        fs.readFileSync(
          path.join(
            __dirname,
            "..",
            "..",
            "FeatureSet",
            "Dashboard",
            "src",
            "Locales",
            `${language}.json`,
          ),
          "utf8",
        ),
      ) as Record<string, unknown>;
      const sentence: string = String(locale[PROBE_STEP_PLAN_NEEDED] || "");

      expect(sentence.match(/\{\{planName\}\}/g)).toEqual(["{{planName}}"]);
      expect(sentence).not.toBe(PROBE_STEP_PLAN_NEEDED);
      expect(String(locale[PROBE_PLAN_UPGRADE_BUTTON] || "")).not.toBe("");
      expect(locale[PROBE_PLAN_UPGRADE_BUTTON]).not.toBe(
        PROBE_PLAN_UPGRADE_BUTTON,
      );
    },
  );

  test("the plan sentence names the plan, and says what works meanwhile", () => {
    expect(PROBE_STEP_PLAN_NEEDED).toContain("needs the {{planName}} plan");
    expect(PROBE_STEP_PLAN_NEEDED).toContain(
      "OneUptime's probes on the internet can check devices with a public address",
    );
  });

  // The words every plan gate in the Dashboard links to Billing with.
  test("the link to Billing is worded as the other plan gates word it", () => {
    expect(PROBE_STEP_PLAN_LINK).toBe("Upgrade your plan in Billing settings");
  });

  test("the connected count is a plural, keyed by its other form", () => {
    expect(EN[PROBE_STEP_CONNECTED_MANY.other]).toBe(
      PROBE_STEP_CONNECTED_MANY.other,
    );
    expect(EN[`${PROBE_STEP_CONNECTED_MANY.other}_one`]).toBe(
      PROBE_STEP_CONNECTED_MANY.one,
    );
    expect(PROBE_STEP_CONNECTED_MANY.one).toContain("{{count}}");
    expect(PROBE_STEP_CONNECTED_MANY.other).toContain("{{count}}");
  });

  test("says why a probe on the internet will not do", () => {
    expect(PROBE_STEP_DESCRIPTION).toContain("inside your network");
    expect(PROBE_STEP_DESCRIPTION).toContain(
      "a probe on the internet cannot reach private addresses",
    );
  });

  test("the waiting and connected lines name the probe", () => {
    expect(PROBE_STEP_WAITING).toContain("{{name}}");
    expect(PROBE_STEP_CONNECTED_ONE).toContain("{{name}}");
  });
});
