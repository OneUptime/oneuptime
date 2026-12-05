import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * #12426: A PAGE UNDER Pages/**\/View/ READS AGAIN ON A TIMER ONLY WHILE ITS
 * TAB IS SHOWN - AND, SINCE #12692, EVERY OTHER MODULE OF THE DASHBOARD.
 *
 * The infrastructure overviews - a Kubernetes cluster, a host and its
 * process, service and unit pages, a Docker or Podman host, a Proxmox
 * cluster, a vCenter, an IoT fleet - and a cloud's OpenStack Overview,
 * Services and Checks pages each ran a setInterval of their own around
 * their loaders. They read on and on in tabs left hidden for days (some 17
 * reads a tick on Kubernetes, about 25,000 a day from one forgotten tab),
 * in step across tabs opened together, and Kubernetes and IoT started a
 * new round on every tick whether or not the last one had landed. An AI
 * insight's running triage was read every 5 seconds the same way.
 *
 * They now go through useAutoRefresh (the person's interval, kept per
 * page) or useVisibilityAwareInterval (a fixed one): paused while the tab
 * is hidden, one catch-up read on coming back, a little jitter, and no tick
 * on top of a round still running. What they do is rendered for real in
 * Common/Tests/App/Dashboard (UseAutoRefresh, KubernetesOverviewAutoRefresh,
 * OpenStackPagesReadWhileShown, AIInsightViewTriage and the *SlowLoads
 * suites).
 *
 * #12692 took the rule to every module of the Dashboard, its components and
 * hooks among them: some forty more polls - an AI hold or triage, a fix
 * being written, a connection or a first record awaited, a collection, a
 * scan or a capture under way, a live session replay, the monitor and SLO
 * overviews - each read every few seconds on a setInterval of its own for
 * as long as something was pending, hidden tab or not. They read through
 * useVisibilityAwareInterval now.
 *
 * This reads every module of the Dashboard's source with the TypeScript
 * parser and fails on a setInterval whose callback calls anything but a
 * state setter or the clock: a timer around a read. Use useAutoRefresh or
 * useVisibilityAwareInterval instead. A clock that reads nothing (the SLA
 * countdown's second hand) passes. The few timers left below each say why
 * (TIMERS_LEFT); the list only shrinks.
 */

const DASHBOARD_DIR: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

const PAGES_DIR: string = path.join(DASHBOARD_DIR, "Pages");

const TYPESCRIPT_MODULE: RegExp = /\.tsx?$/;
const DECLARATION_FILE: RegExp = /\.d\.ts$/;
const SET_INTERVAL_OF: RegExp = /\.setInterval$/;
const STATE_SETTER: RegExp = /^set[A-Z]\w*$/;
const CLOCK_READ: RegExp = /^OneUptimeDate\.\w+$/;

/*
 * The timers the scan reads as polls that stay on a setInterval of their
 * own: each by its module (from the Dashboard's src) and a call its
 * callback makes, which tells it apart from any other timer of the module,
 * and why it stays. Some read nothing at all - a clock the scan cannot see
 * into, its tick handed over by name - and the rest read only while a
 * dialog is open, which nobody leaves open in a hidden tab for long, or
 * already stop while the tab is hidden, by hand, for a reason the hook does
 * not cover.
 */
interface TimerLeft {
  file: string;
  calls: string;
  why: string;
}

const MODAL_ONLY: string =
  "It reads only while its dialog is open, every few seconds until what the dialog waits for arrives: closing the dialog stops it.";

const TIMERS_LEFT: Array<TimerLeft> = [
  {
    file: "Components/Cloud/Connect/CloudStreamParts.tsx",
    calls: "readCloudStreamStatus",
    why: MODAL_ONLY,
  },
  {
    file: "Components/Network/AddProbeModal.tsx",
    calls: "checkConnection",
    why: MODAL_ONLY,
  },
  {
    file: "Components/SecurityEvents/CloudflareBlocking/CloudflareBlockingModal.tsx",
    calls: "load",
    why: MODAL_ONLY,
  },
  {
    file: "Components/SecurityEvents/CrowdSec/CrowdSecSendAlertsModal.tsx",
    calls: "ModelAPI.getItem",
    why: MODAL_ONLY,
  },
  {
    file: "Components/SecurityEvents/NeuVector/NeuVectorSendAlertsModal.tsx",
    calls: "ModelAPI.getItem",
    why: MODAL_ONLY,
  },
  {
    file: "Components/MonitorSecret/TotpCodePreview.tsx",
    calls: "now",
    why: "A clock: the code's countdown, every second, from the moment it shows. It reads nothing.",
  },
  {
    file: "Components/NotificationMethods/VerificationCodeModal.tsx",
    calls: "clearInterval",
    why: "A clock: the resend countdown of an open dialog, which stops itself at zero. It reads nothing.",
  },
  {
    file: "Components/OnCallPolicy/OnCallScheduleLayer/LayersPreview.tsx",
    calls: "tick",
    why: "A clock: it moves the preview's now line, and reads nothing.",
  },
  {
    file: "Components/OnCallPolicy/ScheduleTimeline/ScheduleTimeline.tsx",
    calls: "tick",
    why: "A clock: it moves the timeline's now line, and reads nothing.",
  },
  {
    file: "Components/SessionReplay/SessionReplayPlayer.tsx",
    calls: "accrue",
    why: "A clock: it counts the seconds of a replay watched, and reads nothing.",
  },
  {
    file: "Components/SessionReplay/SessionReplayPlayer.tsx",
    calls: "send",
    why: "It sends the seconds watched, and reads nothing; it sends what is left as the tab is hidden, and nothing while no second more was watched.",
  },
  {
    file: "Components/SessionReplay/SessionReplayTable.tsx",
    calls: "refreshSilently",
    why: "It stops while the tab is hidden and reads once on coming back, by hand: coming back also starts its 20 silent reads again, which needs a listener of its own.",
  },
];

// A path under the Dashboard's src, with forward slashes.
function toSourcePath(file: string): string {
  return path.relative(DASHBOARD_DIR, file).split(path.sep).join("/");
}

function modulesIn(directory: string): Array<string> {
  const found: Array<string> = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const full: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      found.push(...modulesIn(full));
    } else if (
      TYPESCRIPT_MODULE.test(entry.name) &&
      !DECLARATION_FILE.test(entry.name)
    ) {
      found.push(full);
    }
  }

  return found;
}

// Every module of the Dashboard's source: its pages, components, hooks and utilities.
const DASHBOARD_MODULES: Array<string> = modulesIn(DASHBOARD_DIR);

interface TimerUse {
  line: number;
  // What its callback calls, as written: "setNow", "loadRef.current", ...
  calls: Array<string>;
}

function parse(fileName: string, text: string): ts.SourceFile {
  return ts.createSourceFile(
    fileName,
    text,
    ts.ScriptTarget.Latest,
    true,
    fileName.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );
}

function isSetInterval(call: ts.CallExpression): boolean {
  const callee: string = call.expression.getText();

  return callee === "setInterval" || SET_INTERVAL_OF.test(callee);
}

function timersIn(source: ts.SourceFile): Array<TimerUse> {
  const timers: Array<TimerUse> = [];

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (ts.isCallExpression(node) && isSetInterval(node)) {
      const callback: ts.Expression | undefined = node.arguments[0];
      const calls: Array<string> = [];

      if (
        callback &&
        (ts.isArrowFunction(callback) || ts.isFunctionExpression(callback))
      ) {
        const collect: (inner: ts.Node) => void = (inner: ts.Node): void => {
          if (ts.isCallExpression(inner) || ts.isNewExpression(inner)) {
            calls.push(inner.expression.getText());
          }
          ts.forEachChild(inner, collect);
        };
        ts.forEachChild(callback, collect);
      } else if (callback) {
        // A function handed in by name: what it does is not here to read.
        calls.push(callback.getText());
      }

      timers.push({
        line:
          source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1,
        calls,
      });
    }

    ts.forEachChild(node, visit);
  };

  visit(source);

  return timers;
}

// What a clock's tick may call: it sets the time it shows, and reads nothing.
function readsNothing(callee: string): boolean {
  return (
    STATE_SETTER.test(callee) ||
    CLOCK_READ.test(callee) ||
    callee === "Date.now" ||
    callee === "Date"
  );
}

function pollsIn(source: ts.SourceFile): Array<TimerUse> {
  return timersIn(source).filter((timer: TimerUse): boolean => {
    return !timer.calls.every(readsNothing);
  });
}

function pollsInFile(file: string): Array<TimerUse> {
  const text: string = fs.readFileSync(file, "utf8");

  // Most modules have no timer at all: only those that do are parsed.
  if (!text.includes("setInterval")) {
    return [];
  }

  return pollsIn(parse(file, text));
}

// A listed timer's own: in its module, its callback making the call it names.
function isLeft(file: string, poll: TimerUse): boolean {
  return TIMERS_LEFT.some((left: TimerLeft): boolean => {
    return left.file === file && poll.calls.includes(left.calls);
  });
}

function pollsInText(text: string): Array<TimerUse> {
  return pollsIn(parse("Probe.tsx", text));
}

describe("the scan itself", () => {
  test("finds every module of the Dashboard: its pages, components and hooks", () => {
    expect(DASHBOARD_MODULES.length).toBeGreaterThan(5000);
    expect(DASHBOARD_MODULES.map(toSourcePath)).toEqual(
      expect.arrayContaining([
        "Pages/Kubernetes/View/Index.tsx",
        "Pages/Host/View/Overview.tsx",
        "Pages/OpenStack/View/Checks.tsx",
        "Pages/Kubernetes/View/AI/Agent.tsx",
        "Components/Cloud/CloudAttentionCard.tsx",
        "Components/AI/AiHoldNotice.tsx",
        "Components/Monitor/Overview/useMonitorOverviewData.ts",
        "Pages/Runbook/View/ExecutionView.tsx",
      ]),
    );
  });

  test("a timer around a read is a poll, however it is written", () => {
    expect(
      pollsInText(
        "setInterval(() => { fetchData().catch(() => {}); }, 30000);",
      ),
    ).toHaveLength(1);
    expect(
      pollsInText(
        "const t: ReturnType<typeof setInterval> = window.setInterval(function () { void loadRef.current(); }, ms);",
      ),
    ).toHaveLength(1);
    expect(
      pollsInText("setInterval(() => { read.reload(); }, 60_000);"),
    ).toHaveLength(1);
    expect(pollsInText("setInterval(refreshAll, 30_000);")).toHaveLength(1);
  });

  test("a clock that only sets the time it shows is none", () => {
    expect(
      pollsInText(
        "setInterval(() => { setCurrentTime(OneUptimeDate.getCurrentDate()); }, 1000);",
      ),
    ).toHaveLength(0);
    expect(
      pollsInText("setInterval(() => { setNow(new Date()); }, 1000);"),
    ).toHaveLength(0);
  });

  test("the incident SLA's countdowns are such clocks: two timers, no poll", () => {
    const file: string = path.join(PAGES_DIR, "Incidents", "View", "Sla.tsx");
    const source: ts.SourceFile = parse(file, fs.readFileSync(file, "utf8"));

    expect(timersIn(source)).toHaveLength(2);
    expect(pollsIn(source)).toHaveLength(0);
  });
});

describe("a module of the Dashboard", () => {
  test("runs no timer around a read but those listed, each with its reason", () => {
    const unlisted: Array<string> = [];

    for (const file of DASHBOARD_MODULES) {
      const module: string = toSourcePath(file);

      for (const poll of pollsInFile(file)) {
        if (isLeft(module, poll)) {
          continue;
        }

        unlisted.push(`${module}:${poll.line} calls ${poll.calls.join(", ")}`);
      }
    }

    /*
     * A new one: refresh through useAutoRefresh (Components/TelemetryResource)
     * when the person picks how often, or useVisibilityAwareInterval
     * (Common/UI/Hooks) when the code does - `pending ? INTERVAL_MS : null`,
     * returning the round's promise, so a tick never starts one on top of
     * another.
     */
    expect(unlisted).toEqual([]);
  });

  test.each(
    TIMERS_LEFT.map((left: TimerLeft): [string, string, string] => {
      return [left.file, left.calls, left.why];
    }),
  )(
    "%s's timer calling %s is still on the list only while it is still there: once moved, take it off",
    (file: string, calls: string, why: string) => {
      const full: string = path.join(DASHBOARD_DIR, ...file.split("/"));

      expect(fs.existsSync(full)).toBe(true);
      expect(
        pollsInFile(full).filter((poll: TimerUse): boolean => {
          return poll.calls.includes(calls);
        }).length,
      ).toBeGreaterThan(0);
      // Said as a sentence a reviewer reads.
      expect(why).toMatch(/^[A-Z].+\.$/);
    },
  );

  test("each listed timer is told apart from the module's others: one entry, one timer", () => {
    for (const left of TIMERS_LEFT) {
      const full: string = path.join(DASHBOARD_DIR, ...left.file.split("/"));

      expect({
        left: `${left.file} ${left.calls}`,
        timers: pollsInFile(full).filter((poll: TimerUse): boolean => {
          return poll.calls.includes(left.calls);
        }).length,
      }).toEqual({ left: `${left.file} ${left.calls}`, timers: 1 });
    }
  });
});

/*
 * The pages #12426 moved, and how each refreshes now. A person's interval
 * is still kept under the name it always was: a new name would drop every
 * pick made before.
 */
const AUTO_REFRESHED: Array<[string, string]> = [
  ["Kubernetes/View/Index.tsx", "kubernetes-overview-auto-refresh-interval"],
  ["Host/View/Overview.tsx", "host-overview-auto-refresh-interval"],
  ["Host/View/ProcessView.tsx", "host-process-view-auto-refresh-interval"],
  ["Host/View/ServiceView.tsx", "host-service-view-auto-refresh-interval"],
  [
    "Host/View/SystemdUnitView.tsx",
    "host-systemd-unit-view-auto-refresh-interval",
  ],
  ["Docker/View/Overview.tsx", "docker-overview-auto-refresh-interval"],
  ["Podman/View/Overview.tsx", "podman-overview-auto-refresh-interval"],
  ["Proxmox/View/Index.tsx", "proxmox-overview-auto-refresh-interval"],
  ["VMware/View/Index.tsx", "vmware-overview-auto-refresh-interval"],
  ["IoT/View/Index.tsx", "iot-overview-auto-refresh-interval"],
];

const POLLED_EVERY_MINUTE: Array<[string, string]> = [
  ["OpenStack/View/Index.tsx", "REFRESH_EVERY_MS: number = 60 * 1000;"],
  ["OpenStack/View/Services.tsx", "REFRESH_EVERY_MS: number = 60 * 1000;"],
  ["OpenStack/View/Checks.tsx", "RELOAD_EVERY_IN_MS: number = 60_000;"],
];

function readPage(page: string): string {
  return fs
    .readFileSync(path.join(PAGES_DIR, ...page.split("/")), "utf8")
    .replace(/\s+/g, " ");
}

function countOf(source: string, needle: string): number {
  return source.split(needle).length - 1;
}

describe.each(AUTO_REFRESHED)(
  "%s refreshes through useAutoRefresh",
  (page: string, storageKey: string) => {
    const source: string = readPage(page);

    test("once, under the name the person's interval was always kept by", () => {
      expect(source).toContain(
        `const REFRESH_STORAGE_KEY: string = "${storageKey}";`,
      );
      expect(countOf(source, "useAutoRefresh({")).toBe(1);
      expect(source).toContain("storageKey: REFRESH_STORAGE_KEY,");
    });

    test("keeps no interval or timer of its own: the hook keeps both", () => {
      expect(source).not.toContain("setInterval(");
      expect(source).not.toContain("localStorage");
      expect(source).not.toContain("getAutoRefreshIntervalInMs");
      expect(source).toContain(
        "onAutoRefreshIntervalChange={setAutoRefreshInterval}",
      );
    });
  },
);

describe.each(POLLED_EVERY_MINUTE)(
  "%s reads again every minute through useVisibilityAwareInterval",
  (page: string, interval: string) => {
    const source: string = readPage(page);

    test("once, every minute, with no timer of its own", () => {
      expect(source).toContain(interval);
      expect(countOf(source, "useVisibilityAwareInterval(")).toBe(1);
      expect(source).not.toContain("setInterval(");
    });
  },
);

/*
 * #12441: the two polls above that #12426 left to it, and the components
 * outside a View folder that polled the same way, each on its own
 * setInterval on and on while its tab was hidden - the network maps (a
 * site's whole graph built on the server every minute), the Hosts,
 * Databases and Cloud lists' Needs attention cards, an SLO's charts (six
 * reads a minute), a Kubernetes cluster's and a resource's AI agent status,
 * and the Admin Dashboard's backups. Each now reads again through
 * useVisibilityAwareInterval, once, with no timer of its own. What they do
 * - nothing while the tab is hidden, one read on coming back, none on top
 * of a read still running - is rendered for real in Common/Tests/App/
 * Dashboard's NetworkTopologyLiveView, NetworkTopologyExplorerSearch,
 * NetworkMapFallbacks, HostFleetAttentionCard, DatabaseFleetAttentionCard,
 * CloudAttentionCard, SloHistoryCharts, StatusPageOverviewHero,
 * KubernetesClusterAiPage and ResourceAiAgentPage suites, and in
 * ee/Tests/UI/Backups/BackupsPage.
 */
const REPOSITORY_DIR: string = path.join(__dirname, "..", "..", "..", "..");

const MOVED_IN_12441: Array<string> = [
  "packages/App/FeatureSet/Dashboard/src/Components/Topology/NetworkTopologyLiveView.tsx",
  "packages/App/FeatureSet/Dashboard/src/Components/Topology/NetworkTopologyExplorer.tsx",
  "packages/App/FeatureSet/Dashboard/src/Pages/NetworkSite/NetworkMap.tsx",
  "packages/App/FeatureSet/Dashboard/src/Components/Host/HostFleetAttentionCard.tsx",
  "packages/App/FeatureSet/Dashboard/src/Components/DatabaseServer/DatabaseFleetAttentionCard.tsx",
  "packages/App/FeatureSet/Dashboard/src/Components/Cloud/CloudAttentionCard.tsx",
  "packages/App/FeatureSet/Dashboard/src/Components/Slo/SloHistoryCharts.tsx",
  "packages/App/FeatureSet/Dashboard/src/Pages/StatusPages/View/StatusPageOverviewHero.tsx",
  "packages/App/FeatureSet/Dashboard/src/Pages/Kubernetes/View/AI/Agent.tsx",
  "packages/App/FeatureSet/Dashboard/src/Components/ResourceAiAgent/ResourceAiAgentPage.tsx",
  "ee/AdminDashboard/Backups/BackupsView.tsx",
];

/*
 * The Admin Dashboard's backups are an Enterprise screen. The App Test job
 * deletes ee/ before it runs (core is the Community Edition by
 * construction), so there the screen is not there to read; the Enterprise
 * Edition Test workflow (test.ee.yaml) runs this suite with ee/ present,
 * where it is read as the others are.
 */
const ENTERPRISE_PRESENT: boolean = fs.existsSync(
  path.join(REPOSITORY_DIR, "ee", "AdminDashboard"),
);

describe.each(MOVED_IN_12441)(
  "%s reads again only while its tab is shown",
  (file: string) => {
    const full: string = path.join(REPOSITORY_DIR, ...file.split("/"));

    test("through useVisibilityAwareInterval, once, with no timer of its own", () => {
      if (file.startsWith("ee/") && !ENTERPRISE_PRESENT) {
        expect(fs.existsSync(full)).toBe(false);
        return;
      }

      const source: string = fs.readFileSync(full, "utf8");

      expect(countOf(source, "useVisibilityAwareInterval(")).toBe(1);
      expect(source).not.toContain("setInterval(");
      expect(pollsInFile(full)).toEqual([]);
    });
  },
);

/*
 * #12692: every other poll of the Dashboard that read on a setInterval of
 * its own while something was pending - an AI hold, triage, fix or round,
 * a connection, a first record or first data awaited, a collection, a
 * scan, a capture or a device add under way, a template change, a live
 * session replay - and the monitor and SLO overviews, the fleet console
 * and a runbook's run, which skipped their ticks while hidden by hand.
 * Each reads through useVisibilityAwareInterval now, as many times as it
 * polled, and keeps no timer around a read. What each does - nothing while
 * the tab is hidden, one read on coming back, none on top of a read still
 * running where the tick waits for its read - is rendered for real in its
 * own suite in Common/Tests/App/Dashboard (and Common/Tests/UI/Rum for the
 * replay's rail and pin).
 */
const MOVED_IN_12692: Array<[string, number]> = [
  ["Components/AI/AiHoldNotice.tsx", 1],
  ["Components/AIInsights/UseInsightFixTasks.ts", 1],
  ["Components/AutoRemediation/RemediationStep.tsx", 2],
  ["Components/AutoRemediation/useRemediationRounds.ts", 1],
  ["Components/Code/CodeTaskList.tsx", 1],
  ["Components/Exceptions/ExceptionAIAssistance.tsx", 1],
  ["Components/SecurityCase/AiResponse/SecurityCaseAiHoldNotice.tsx", 1],
  ["Components/SecurityCase/AiResponse/SecurityCaseAiResponseSection.tsx", 1],
  ["Components/SecurityCase/SecurityCaseAiCard.tsx", 2],
  ["Components/SecurityPlaybook/useSecurityPlaybookRuns.ts", 1],
  ["Components/Cloud/Connect/CloudConnectionsTable.tsx", 1],
  ["Components/HostCollector/HostConnectionWatch.tsx", 1],
  ["Components/Infrastructure/UseFirstRecordWatch.ts", 1],
  ["Components/Network/useNetworkProbes.ts", 1],
  ["Components/ResourceOnboarding/ResourceConnectionWatch.tsx", 2],
  ["Components/SecurityEvents/SecurityEventsSetupGuide.tsx", 1],
  ["Components/Telemetry/Documentation.tsx", 1],
  ["Components/NetworkEvents/NetworkEventsView.tsx", 1],
  ["Pages/SecurityEvents/Settings/ErasureRequests.tsx", 1],
  ["Components/OpenStack/OpenStackCollectionStatusCard.tsx", 1],
  ["Components/VMware/VMwareCollectionStatusCard.tsx", 1],
  ["Components/XcpNg/XcpNgConnectionStatusCard.tsx", 1],
  ["Pages/StorageArray/ConnectionView.tsx", 1],
  ["Components/NetworkTraffic/Meraki/MerakiConnectionsCard.tsx", 2],
  ["Components/NetworkTraffic/Meraki/MerakiDeviceAppliance.tsx", 1],
  ["Components/NetworkDevice/useDiscoveryScanLiveUpdates.ts", 1],
  ["Components/NetworkDevice/useNetworkDeviceRefresh.ts", 1],
  ["Components/PacketCapture/PacketCapturesTable.tsx", 1],
  ["Components/Monitor/TemplateChange/MonitorTemplateChangesNotice.tsx", 1],
  ["Pages/Monitor/Settings/MonitorTemplatesView.tsx", 1],
  ["Components/SessionReplay/Rail/ReplayRail.tsx", 1],
  ["Components/SessionReplay/ReplayPinControl.tsx", 1],
  ["Components/SessionReplay/SessionReplayPlayer.tsx", 1],
  ["Components/Fleet/FleetConsoleView.tsx", 1],
  ["Components/Monitor/Overview/useMonitorOverviewData.ts", 1],
  ["Components/Slo/useSloOverviewData.ts", 1],
  ["Pages/Runbook/View/ExecutionView.tsx", 1],
];

describe.each(MOVED_IN_12692)(
  "%s reads again only while its tab is shown (#12692)",
  (module: string, hookCalls: number) => {
    const full: string = path.join(DASHBOARD_DIR, ...module.split("/"));

    test("through useVisibilityAwareInterval, once a poll, with no timer around a read", () => {
      const source: string = fs.readFileSync(full, "utf8");

      expect(countOf(source, "useVisibilityAwareInterval(")).toBe(hookCalls);
      expect(
        pollsInFile(full).filter((poll: TimerUse): boolean => {
          return !isLeft(module, poll);
        }),
      ).toEqual([]);
    });
  },
);

describe("an AI insight's running triage", () => {
  const source: string = readPage("AIInsights/View/Index.tsx");

  test("is read again every 5 seconds through useVisibilityAwareInterval, only while it runs", () => {
    expect(source).toContain("const POLL_INTERVAL_MS: number = 5000;");
    expect(source).toContain("isTriageActive ? POLL_INTERVAL_MS : null,");
    expect(source).not.toContain("setInterval(");
  });
});
