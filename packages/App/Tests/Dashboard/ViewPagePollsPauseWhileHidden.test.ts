import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * #12426: A PAGE UNDER Pages/**\/View/ READS AGAIN ON A TIMER ONLY WHILE ITS
 * TAB IS SHOWN.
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
 * This reads every module in a View folder of the Dashboard's pages with
 * the TypeScript parser and fails on a setInterval whose callback calls
 * anything but a state setter or the clock: a timer around a read. Use
 * useAutoRefresh or useVisibilityAwareInterval instead. A clock that reads
 * nothing (the SLA countdown's second hand) passes. The few left below say
 * why, or which issue moves them; the list only shrinks.
 */

const PAGES_DIR: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
  "Pages",
);

const TYPESCRIPT_MODULE: RegExp = /\.tsx?$/;
const DECLARATION_FILE: RegExp = /\.d\.ts$/;
const SET_INTERVAL_OF: RegExp = /\.setInterval$/;
const STATE_SETTER: RegExp = /^set[A-Z]\w*$/;
const CLOCK_READ: RegExp = /^OneUptimeDate\.\w+$/;

const POLLS_LEFT: Record<string, string> = {
  "Runbook/View/ExecutionView.tsx":
    "stops while the tab is hidden and reads once on coming back, by hand, and only while an execution runs",
};

// A path under Pages, with forward slashes.
function toPagePath(file: string): string {
  return path.relative(PAGES_DIR, file).split(path.sep).join("/");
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

// Every module with a folder named View on its path under Pages.
const VIEW_MODULES: Array<string> = modulesIn(PAGES_DIR).filter(
  (file: string): boolean => {
    return toPagePath(file).split("/").slice(0, -1).includes("View");
  },
);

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
  return pollsIn(parse(file, fs.readFileSync(file, "utf8")));
}

function pollsInText(text: string): Array<TimerUse> {
  return pollsIn(parse("Probe.tsx", text));
}

describe("the scan itself", () => {
  test("finds the pages: every View folder's modules", () => {
    expect(VIEW_MODULES.length).toBeGreaterThan(300);
    expect(VIEW_MODULES.map(toPagePath)).toEqual(
      expect.arrayContaining([
        "Kubernetes/View/Index.tsx",
        "Host/View/Overview.tsx",
        "OpenStack/View/Checks.tsx",
        "Kubernetes/View/AI/Agent.tsx",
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

describe("a page under a View folder", () => {
  test("runs no timer around a read but those listed, each with its reason", () => {
    const unlisted: Array<string> = [];

    for (const file of VIEW_MODULES) {
      const page: string = toPagePath(file);

      if (POLLS_LEFT[page]) {
        continue;
      }

      for (const poll of pollsInFile(file)) {
        unlisted.push(`${page}:${poll.line} calls ${poll.calls.join(", ")}`);
      }
    }

    /*
     * A new one: refresh through useAutoRefresh (Components/TelemetryResource)
     * when the person picks how often, or useVisibilityAwareInterval
     * (Common/UI/Hooks) when the page does - returning the round's promise,
     * so a tick never starts one on top of another.
     */
    expect(unlisted).toEqual([]);
  });

  test.each(Object.keys(POLLS_LEFT))(
    "%s is still on the list only while it still polls: once moved, take it off",
    (page: string) => {
      const file: string = path.join(PAGES_DIR, ...page.split("/"));

      expect(fs.existsSync(file)).toBe(true);
      expect(pollsInFile(file).length).toBeGreaterThan(0);
    },
  );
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

describe.each(MOVED_IN_12441)(
  "%s reads again only while its tab is shown",
  (file: string) => {
    const full: string = path.join(REPOSITORY_DIR, ...file.split("/"));

    test("through useVisibilityAwareInterval, once, with no timer of its own", () => {
      const source: string = fs.readFileSync(full, "utf8");

      expect(countOf(source, "useVisibilityAwareInterval(")).toBe(1);
      expect(source).not.toContain("setInterval(");
      expect(pollsInFile(full)).toEqual([]);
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
