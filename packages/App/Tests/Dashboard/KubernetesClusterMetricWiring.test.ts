import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS,
  KUBERNETES_COST_METRIC_DESCRIPTIONS,
  KUBERNETES_RIGHT_SIZING_METRIC_DESCRIPTIONS,
} from "../../FeatureSet/Dashboard/src/Components/MetricDescriptions/KubernetesClusterMetricDescriptions";
import {
  KubernetesStatusChip,
  getKubernetesStatusChips,
} from "../../FeatureSet/Dashboard/src/Pages/Kubernetes/Utils/KubernetesPodStatus";
import { isKubernetesCostSentinelNamespace } from "Common/Types/Kubernetes/KubernetesCostIngest";

/*
 * Every metric on the Kubernetes cluster pages carries an (i) that says what
 * the number means. The pages compose charts, tables and model cards that no
 * node harness renders (the jsdom render tests live in the Common suite), so
 * the wiring is pinned here by reading the sources: each title is paired with
 * its own description reference, the counts match (no tile, chart card,
 * summary card or column slipped through), and the numbers the texts quote
 * (the 5-minute tile window, the idle % thresholds, the efficiency colours,
 * the 15-minute disconnect) are read back out of the code that computes
 * them. Comments are stripped and whitespace squashed so Prettier reflows and
 * rationale comments cannot make a test pass or fail.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

const COMMON_ROOT: string = path.join(__dirname, "..", "..", "..", "Common");

const BLOCK_COMMENT: RegExp = /\/\*[\s\S]*?\*\//g;
const LINE_COMMENT: RegExp = /(^|[^:])\/\/[^\n]*/g;
const WHITESPACE: RegExp = /\s+/g;
const TITLE_ATTRIBUTE: RegExp = /title="([^"]+)"/;
const TITLE_PROPERTY: RegExp = /title: "([^"]+)"/;
const TILE_WINDOW: RegExp = /const TILE_WINDOW_MINUTES: number = (\d+);/;
const TOP_PODS_COUNT: RegExp = /const TOP_PODS_COUNT: number = (\d+);/;
const IDLE_THRESHOLDS: RegExp =
  /thresholds=\{\{ warn: (\d+), danger: (\d+) \}\}/;
const EFFICIENCY_GREEN: RegExp = /percent >= (\d+) \? "bg-green-50/;
const EFFICIENCY_YELLOW: RegExp = /: percent >= (\d+) \? "bg-yellow-50/;
// How fresh a pod's snapshot reading must be to count (the Pods list's rule).
const METRIC_STALE_MINUTES: RegExp =
  /public static readonly METRIC_STALE_MS: number = (\d+) \* 60 \* 1000;/;

/*
 * Prettier decides where a JSX expression breaks (`text={X}` or
 * `text={ X }`), so code snippets are compared with the space around
 * brackets, parens, commas and semicolons removed on both sides.
 */
const BRACKET_SPACE: RegExp = /\s*([{}()[\],;])\s*/g;

function tight(text: string): string {
  return text.replace(BRACKET_SPACE, "$1");
}

function expectCode(source: string, snippet: string): void {
  expect(tight(source)).toContain(tight(snippet));
}

function readSource(absolutePath: string): string {
  return fs.readFileSync(absolutePath, "utf8");
}

function squash(text: string): string {
  return text.replace(WHITESPACE, " ");
}

function stripComments(text: string): string {
  return text.replace(BLOCK_COMMENT, " ").replace(LINE_COMMENT, "$1");
}

function readCode(relativePath: string): string {
  return squash(
    stripComments(
      readSource(path.join(DASHBOARD_SRC, ...relativePath.split("/"))),
    ),
  );
}

function readCommonCode(relativePath: string): string {
  return squash(
    stripComments(
      readSource(path.join(COMMON_ROOT, ...relativePath.split("/"))),
    ),
  );
}

function between(source: string, from: string, to: string): string {
  const start: number = source.indexOf(from);

  if (start < 0) {
    throw new Error(`Expected the source to contain "${from}".`);
  }

  const end: number = source.indexOf(to, start + from.length);

  if (end < 0) {
    throw new Error(`Expected "${to}" after "${from}".`);
  }

  return source.slice(start, end);
}

function countOf(source: string, needle: string): number {
  return source.split(needle).length - 1;
}

/*
 * The description reference inside one element or object literal, e.g.
 * `description={KUBERNETES_COST_METRIC_DESCRIPTIONS.totalSpend}` or
 * `headerTooltip: KUBERNETES_COST_METRIC_DESCRIPTIONS.efficiency`.
 */
function referenceIn(
  chunk: string,
  prop: string,
  record: string,
): string | null {
  const pattern: RegExp = new RegExp(`${prop}(?:=\\{|:)\\s*${record}\\.(\\w+)`);
  const match: RegExpMatchArray | null = chunk.match(pattern);

  return match ? match[1]! : null;
}

/*
 * Split a block at every occurrence of `opener` and pair each piece's title
 * with the description key it passes.
 */
function pairsIn(data: {
  block: string;
  opener: string;
  closer: string;
  titlePattern: RegExp;
  prop: string;
  record: string;
}): Array<[string, string | null]> {
  return data.block
    .split(data.opener)
    .slice(1)
    .map((piece: string): [string, string | null] => {
      const end: number = piece.indexOf(data.closer);
      const chunk: string = end >= 0 ? piece.slice(0, end) : piece;
      const title: RegExpMatchArray | null = chunk.match(data.titlePattern);

      return [
        title ? title[1]! : "(no title)",
        referenceIn(chunk, data.prop, data.record),
      ];
    });
}

const CLUSTER_RECORD: string = "KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS";
const COST_RECORD: string = "KUBERNETES_COST_METRIC_DESCRIPTIONS";
const RIGHT_SIZING_RECORD: string =
  "KUBERNETES_RIGHT_SIZING_METRIC_DESCRIPTIONS";

const OVERVIEW: string = readCode("Pages/Kubernetes/View/Index.tsx");
// Where the overview's Top pods are read (fetchTopPods).
const RESOURCE_UTILS: string = readCode(
  "Pages/Kubernetes/Utils/KubernetesResourceUtils.ts",
);
const POD_STATUS: string = readCode(
  "Pages/Kubernetes/Utils/KubernetesPodStatus.ts",
);
const RIGHT_SIZING: string = readCode(
  "Pages/Kubernetes/View/KubernetesRightSizingCard.tsx",
);
const CLUSTER_COSTS: string = readCode("Pages/Kubernetes/View/Costs.tsx");
const FLEET_COSTS: string = readCode("Pages/Kubernetes/Costs.tsx");
const INSIGHTS: string = readCode("Pages/Kubernetes/View/Insights.tsx");
const CONTROL_PLANE: string = readCode(
  "Pages/Kubernetes/View/ControlPlane.tsx",
);
const SERVICE_MESH: string = readCode("Pages/Kubernetes/View/ServiceMesh.tsx");

describe("cluster overview: golden tiles", () => {
  const tiles: string = between(
    OVERVIEW,
    "const renderGoldenMetrics:",
    "const renderChartCard:",
  );

  test("imports the descriptions and the (i)", () => {
    expectCode(
      OVERVIEW,
      `import { ${CLUSTER_RECORD} } from "../../../Components/MetricDescriptions/KubernetesClusterMetricDescriptions";`,
    );
    expectCode(
      OVERVIEW,
      'import InfoTooltip from "Common/UI/Components/Tooltip/InfoTooltip";',
    );
  });

  test("every tile passes its own description", () => {
    expect(
      pairsIn({
        block: tiles,
        opener: "<GoldenMetricTile",
        closer: "/>",
        titlePattern: TITLE_ATTRIBUTE,
        prop: "description",
        record: CLUSTER_RECORD,
      }),
    ).toEqual([
      ["Availability", "availability"],
      ["CPU", "cpu"],
      ["Memory", "memory"],
      ["Filesystem", "filesystem"],
      ["Network", "network"],
    ]);
  });

  test("tile and description counts match", () => {
    expect(countOf(tiles, "<GoldenMetricTile")).toBe(5);
    expect(countOf(tiles, `description={${CLUSTER_RECORD}.`)).toBe(5);
  });
});

describe("cluster overview: golden charts", () => {
  const charts: string = between(
    OVERVIEW,
    "const renderGoldenCharts:",
    "const renderResourceLinks:",
  );

  test("every chart card passes its own description", () => {
    expect(
      pairsIn({
        block: charts,
        opener: "renderChartCard({",
        closer: "})}",
        titlePattern: TITLE_PROPERTY,
        prop: "description",
        record: CLUSTER_RECORD,
      }),
    ).toEqual([
      ["Availability", "availabilityChart"],
      ["CPU", "cpuChart"],
      ["Memory", "memoryChart"],
      ["Filesystem", "filesystemChart"],
      ["Network", "networkChart"],
    ]);
    expect(countOf(charts, "renderChartCard({")).toBe(5);
  });

  test("the renderer requires a description, so a new chart cannot skip it", () => {
    const renderer: string = between(
      OVERVIEW,
      "const renderChartCard:",
      "const renderGoldenCharts:",
    );

    expectCode(renderer, "title: string; description: string;");
    expect(renderer).not.toContain("description?: string");
    expectCode(renderer, "description={params.description}");
    expectCode(renderer, "<ClusterChartCard");
  });

  test("the chart card builds its header once and shows it in both branches", () => {
    const card: string = between(
      OVERVIEW,
      "export const ClusterChartCard:",
      "export function titleWithTooltip(",
    );
    const header: string = between(
      card,
      "const header: ReactElement =",
      "if (!props.chartWindow)",
    );

    // The (i) after the title's last word (WordsWithInfoTooltip, #8044).
    expectCode(
      header,
      '<WordsWithInfoTooltip className="min-w-0 text-xs font-medium text-gray-500 uppercase tracking-wider" text={translator.translateText(props.title) || props.title} label={props.title} description={props.description} />',
    );
    expect(header).not.toContain("<InfoTooltip");
    // Loading skeleton and loaded chart.
    expect(countOf(card, "{header}")).toBe(2);
    /*
     * The title is drawn once, in the reader's language (the (i) only names
     * itself after the English title, which it translates itself).
     */
    expect(
      countOf(
        tight(card),
        tight("text={translator.translateText(props.title) || props.title}"),
      ),
    ).toBe(1);
    expect(countOf(tight(card), ">{props.title}<")).toBe(0);
  });
});

describe("cluster overview: hero chips", () => {
  const hero: string = between(
    OVERVIEW,
    "const renderHero:",
    "return ( <TimeRangeZoomScope",
  );

  /*
   * Each pod once, as kubectl's STATUS says it (KubernetesPodStatus): Running
   * explains itself in its (i); every count of something wrong opens which
   * pods or nodes and why, and its dialog says what the count means
   * (#9537).
   */
  test("each pod status chip carries its own description", () => {
    const chips: Array<KubernetesStatusChip> = getKubernetesStatusChips({
      pods: {
        running: 8,
        pending: 2,
        failed: 1,
        succeeded: 1,
        unknown: 1,
        cannotRun: [{ reason: "CrashLoopBackOff", count: 2 }],
      },
      nodesNotReady: 1,
    });

    const descriptionKey: (text: string | undefined) => string | undefined = (
      text: string | undefined,
    ): string | undefined => {
      return Object.keys(KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS).find(
        (key: string): boolean => {
          return (
            KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS[
              key as keyof typeof KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS
            ] === text
          );
        },
      );
    };

    expect(
      chips.map((chip: KubernetesStatusChip): [string, string | undefined] => {
        return [
          chip.name,
          descriptionKey(chip.problem?.description || chip.description),
        ];
      }),
    ).toEqual([
      ["Running", "podsRunning"],
      ["CrashLoopBackOff", "podsCannotRun"],
      ["Pending", "podsPending"],
      ["Failed", "podsFailed"],
      ["Unknown", "podsUnknown"],
      ["Nodes Not Ready", "nodesNotReady"],
    ]);

    // Only Running is explained in an (i); the rest open their dialog.
    expect(
      chips
        .filter((chip: KubernetesStatusChip): boolean => {
          return !chip.problem;
        })
        .map((chip: KubernetesStatusChip): string => {
          return chip.name;
        }),
    ).toEqual(["Running"]);
  });

  test("a chip that only explains renders its (i) inside the chip, named after the chip; the rest are buttons that open which and why", () => {
    expectCode(hero, "<InfoTooltip label={chip.name} text={chip.description}");
    expectCode(hero, "<ResourceAttentionPill key={chip.key}");
    expectCode(hero, "description: problem.description,");
    expectCode(hero, "loadKubernetesProblemItems({");
  });

  test("the inventory count row ends with one (i) for the whole row", () => {
    expectCode(
      hero,
      `<InfoTooltip label="Cluster inventory counts" text={${CLUSTER_RECORD}.inventoryCounts} />`,
    );
  });
});

describe("cluster overview: node pressure, summary cards and sections", () => {
  test("a node under pressure is a row of Needs attention, by node, not a banner of its own", () => {
    /*
     * The banner of pressure badges said how many nodes were under memory,
     * disk or PID pressure and not which: each one is now a row of Needs
     * attention, the node's name and why, a step from its page.
     */
    expect(OVERVIEW).not.toContain("pressureBadges");
    expectCode(
      OVERVIEW,
      '<NeedsAttentionCard testId="kubernetes-needs-attention"',
    );

    const rules: string = readCommonCode(
      "Types/Kubernetes/KubernetesHealth.ts",
    );
    for (const reason of ["Memory pressure", "Disk pressure", "PID pressure"]) {
      expectCode(rules, `translationKey("${reason}")`);
    }
  });

  test("every summary card has a tooltip of its own", () => {
    const cards: string = between(
      OVERVIEW,
      '<div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-6 gap-4 mb-5">',
      "<ResourceActivityCards",
    );

    expect(
      pairsIn({
        block: cards,
        opener: "<InfoCard",
        closer: "value={",
        titlePattern: TITLE_ATTRIBUTE,
        prop: "tooltip",
        record: CLUSTER_RECORD,
      }),
    ).toEqual([
      // Which of the two rules applies, pinned just below.
      ["Cluster Health", null],
      ["Nodes", "nodes"],
      ["Pods", "pods"],
      ["Namespaces", "namespaces"],
      ["Agent Status", "agentStatus"],
    ]);
    expect(countOf(OVERVIEW, "<InfoCard")).toBe(5);

    // On OpenShift the health rule has more to say, so its text says that too.
    expectCode(
      cards,
      `tooltip={openShiftHealth ? ${CLUSTER_RECORD}.clusterHealthOpenShift : ${CLUSTER_RECORD}.clusterHealth}`,
    );

    /*
     * The sixth card, beside Agent Status, is the Kubernetes AI agent's own
     * component; its (i) comes from the same record. It shows the status
     * the Overview reads once for it and the AI agent card at the bottom.
     */
    expectCode(
      OVERVIEW,
      `<KubernetesAiAgentOverviewCard clusterId={modelId} tooltip={${CLUSTER_RECORD}.aiAgent} read={aiAccessStatus} />`,
    );
  });

  test("pod health and the two top-consumer lists put an (i) beside their title", () => {
    expectCode(
      OVERVIEW,
      `title={titleWithTooltip( "Pod Health", ${CLUSTER_RECORD}.podHealth, )}`,
    );
    expectCode(
      OVERVIEW,
      `{titleWithTooltip( "CPU Usage", ${CLUSTER_RECORD}.topCpuPods, )}`,
    );
    expectCode(
      OVERVIEW,
      `{titleWithTooltip( "Memory Usage", ${CLUSTER_RECORD}.topMemoryPods, )}`,
    );
  });

  test("titleWithTooltip names the (i) after the title it sits beside", () => {
    const helper: string = between(
      OVERVIEW,
      "export function titleWithTooltip(",
      "const KubernetesClusterOverview: FunctionComponent<",
    );

    // Its (i) after the title's last word (WordsWithInfoTooltip, #8044).
    expectCode(
      helper,
      "<WordsWithInfoTooltip text={translateText(title) || title} label={title} description={description} />",
    );
  });

  test("the overview shows every cluster description except the Insights one", () => {
    // The hero's counts take theirs from the chips' own module.
    const shownBy: string = `${OVERVIEW} ${POD_STATUS}`;
    for (const key of Object.keys(KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS)) {
      const referenced: boolean = shownBy.includes(`${CLUSTER_RECORD}.${key}`);

      expect({ key, referenced }).toEqual({
        key,
        referenced: key !== "networkThroughput",
      });
    }
  });
});

describe("accuracy anchors: the numbers the overview texts quote", () => {
  test("the tile window is the one the texts name", () => {
    const match: RegExpMatchArray | null = OVERVIEW.match(TILE_WINDOW);

    expect(match).not.toBeNull();

    const minutes: string = match![1]!;

    for (const key of ["cpu", "memory", "filesystem", "network"] as const) {
      expect(KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS[key]).toContain(
        `last ${minutes} minutes`,
      );
    }
  });

  test("the tiles fall back to the whole range when the window is empty", () => {
    const mean: string = between(
      OVERVIEW,
      "const meanInRecentWindow:",
      "const clusterAllocatableCores:",
    );

    expectCode(mean, "if (count === 0) { for (const p of series)");

    for (const key of ["cpu", "memory", "filesystem", "network"] as const) {
      expect(KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS[key]).toContain(
        "often the whole range",
      );
    }
  });

  /*
   * The window keeps a point by its bucket START, so once buckets are wider
   * than the window (ranges over 12 hours) the last bucket usually starts
   * before it and the tile falls back to the whole range - which is why the
   * texts say "often the whole range on ranges over 12 hours".
   */
  test("the recent window keeps a point by its bucket start", () => {
    const mean: string = between(
      OVERVIEW,
      "const meanInRecentWindow:",
      "const clusterAllocatableCores:",
    );

    expectCode(mean, "if (p.x.getTime() < tileWindowStartMs) { continue; }");

    for (const key of ["cpu", "memory", "filesystem", "network"] as const) {
      expect(KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS[key]).toContain(
        "on ranges over 12 hours",
      );
    }
  });

  /*
   * kubeletstats emits k8s.node.filesystem.* once per node (the kubelet's
   * root filesystem, no mount attribute), so the per-(node, mount) join is a
   * per-node fraction and the average is across nodes, not disks.
   */
  test("filesystem reads the per-node kubeletstats metrics, and the texts say per node", () => {
    const golden: string = between(
      OVERVIEW,
      "const loadGoldenMetrics:",
      "const loadGoldenMetricsRef:",
    );

    expectCode(golden, '"k8s.node.filesystem.usage"');
    expectCode(golden, '"k8s.node.filesystem.available"');
    expect(KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS.filesystem).toContain(
      "each node's disk, averaged across nodes",
    );
    expect(KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS.filesystemChart).toContain(
      "averaged across the nodes",
    );
  });

  test("all five tiles, and only they, use the recent-window mean", () => {
    expect(countOf(OVERVIEW, "meanInRecentWindow(")).toBe(5);
    expectCode(OVERVIEW, "setAvailabilityPct(availability.uptimePercent);");
  });

  test("CPU is divided by the cluster's allocatable cores", () => {
    expectCode(OVERVIEW, "y: (p.y / clusterAllocatableCores) * 100");
  });

  test("filesystem averages used / (used + available) per mount", () => {
    expectCode(OVERVIEW, "const total: number = used + available;");
    expectCode(OVERVIEW, "const frac: number = (used / total) * 100;");
    expectCode(OVERVIEW, "y: e.sum / e.count");
  });

  /*
   * Top pods come off the pods' snapshot rows, as the Pods list reads them
   * (#12428): ordered and cut on the server, and only a reading newer than
   * the Pods list's staleness rule counts. Before, the page read an hour of
   * per-minute metrics and took each pod's newest minute.
   */
  test("the top-consumer lists are top 5, from each pod's latest reading in the last 15 minutes", () => {
    const count: RegExpMatchArray | null = OVERVIEW.match(TOP_PODS_COUNT);

    expect(count).not.toBeNull();
    expect(count![1]).toBe("5");

    const loadTopPods: string = between(
      OVERVIEW,
      "const loadTopPods:",
      "const loadAttention:",
    );

    expectCode(loadTopPods, "count: TOP_PODS_COUNT,");
    // The cards' subtitles name the same count.
    expect(OVERVIEW).toContain(`"Top ${count![1]} pods by CPU"`);
    expect(OVERVIEW).toContain(`"Top ${count![1]} pods by memory"`);

    const fetchTopPods: string = between(
      RESOURCE_UTILS,
      "public static async fetchTopPods(",
      "private static toNumberOrNull(",
    );

    // Ordered and cut on the server, highest first.
    expectCode(fetchTopPods, "limit: options.count,");
    expectCode(fetchTopPods, "[column]: SortOrder.Descending,");
    // Only a reading newer than the staleness rule counts.
    expectCode(
      fetchTopPods,
      "-KubernetesResourceUtils.METRIC_STALE_MS / 1000,",
    );
    expectCode(
      fetchTopPods,
      "metricsUpdatedAt: new GreaterThanOrEqual<Date>(freshSince),",
    );

    const stale: RegExpMatchArray | null =
      RESOURCE_UTILS.match(METRIC_STALE_MINUTES);

    expect(stale).not.toBeNull();
    expect(stale![1]).toBe("15");

    for (const text of [
      KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS.topCpuPods,
      KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS.topMemoryPods,
    ]) {
      expect(text).toContain(`The ${count![1]} pods`);
      expect(text).toContain(
        `latest reading from the last ${stale![1]} minutes`,
      );
      expect(text).not.toContain("hour");
    }
  });

  /*
   * The ingest stores a pod's CPU only as a share of its node's allocatable
   * CPU: with none known it writes nothing (cpuCoresToPercent returns null,
   * and the row keeps what it had). The list reads only rows with a share,
   * so such a pod is left out, where the page once showed it in cores.
   */
  test("the top CPU list leaves out a pod whose share is unknown, and never shows cores", () => {
    const fetchTopPods: string = between(
      RESOURCE_UTILS,
      "public static async fetchTopPods(",
      "private static toNumberOrNull(",
    );

    expectCode(fetchTopPods, "[column]: new NotNull(),");
    expectCode(fetchTopPods, 'readTop("latestCpuPercent"),');

    // The page divides nothing itself.
    expect(
      between(OVERVIEW, "const loadTopPods:", "const loadAttention:"),
    ).not.toContain("denominator");

    expect(KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS.topCpuPods).toContain(
      "leaving out pods whose share is unknown",
    );
    expect(KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS.topCpuPods).not.toContain(
      "cores",
    );
  });

  test("the health rule in the texts is the rule in the code", () => {
    /*
     * The pill and the Cluster Health card read what Needs attention lists
     * (KubernetesHealth), so the two never disagree: Unhealthy on anything
     * critical, Degraded on anything else it lists, Healthy on nothing.
     */
    expectCode(OVERVIEW, "getKubernetesClusterHealth(attentionFindings)");

    const rule: string = between(
      readCommonCode("Types/Kubernetes/KubernetesHealth.ts"),
      "export function getKubernetesClusterHealth(",
      'return findings.length > 0 ? "Degraded" : "Healthy";',
    );
    expectCode(rule, "finding.severity === KubernetesHealthSeverity.Critical;");
    expectCode(rule, 'return "Unhealthy";');

    expect(KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS.clusterHealth).toContain(
      "Unhealthy if something is broken",
    );
    expect(KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS.clusterHealth).toContain(
      "Degraded if something needs a look",
    );
  });

  test("the Kubernetes stale-resource cleanup cron runs every 5 minutes and matches the agent status copy", () => {
    const repoRoot: string = path.join(
      DASHBOARD_SRC,
      "..",
      "..",
      "..",
      "..",
      "..",
    );
    const catalog: string = fs.readFileSync(
      path.join(
        repoRoot,
        "rust",
        "crates",
        "ou-workers",
        "src",
        "catalog_data.rs",
      ),
      "utf8",
    );
    const sweeps: string = fs.readFileSync(
      path.join(
        repoRoot,
        "rust",
        "crates",
        "ou-workers",
        "src",
        "executors",
        "domain_sweeps.rs",
      ),
      "utf8",
    );
    const jobBlock: string = between(
      catalog,
      'name: "Kubernetes:CleanupStaleResources"',
      "is_enterprise:",
    );

    expect(jobBlock).toContain('schedule: "*/5 * * * *"');
    expect(sweeps).toMatch(
      /"Kubernetes:CleanupStaleResources" => \{\s*cleanup_stale_kubernetes_resources\(&self\.deps,/,
    );
    const cleanup: string = between(
      sweeps,
      "async fn cleanup_stale_kubernetes_resources(",
      "\n}\n",
    );

    /*
     * 15 minutes without data, at a run every 5: "about 15 to 20 minutes".
     * Then the connected clusters' resources their reports left out go.
     */
    expect(cleanup).toMatch(
      /mark_stale_collectors_disconnected\(\s*deps,\s*"KubernetesCluster",\s*"lastSeenAt",/,
    );
    const probeReadings: string = fs.readFileSync(
      path.join(
        repoRoot,
        "rust",
        "crates",
        "ou-telemetry",
        "src",
        "probe_readings.rs",
      ),
      "utf8",
    );
    expect(sweeps).toContain("get_silence_cutoff(SILENT_AFTER_MINUTES, now)");
    expect(probeReadings).toContain(
      "pub const SILENT_AFTER_MINUTES: i64 = 15;",
    );
    expect(cleanup).toContain('DELETE FROM "KubernetesResource"');
    expect(KUBERNETES_CLUSTER_METRIC_DESCRIPTIONS.agentStatus).toContain(
      "about 15 to 20 minutes",
    );
  });
});

describe("Right-Sizing card", () => {
  test("every tile passes its own description", () => {
    expect(
      pairsIn({
        block: RIGHT_SIZING,
        opener: "<GoldenMetricTile",
        closer: "/>",
        titlePattern: TITLE_ATTRIBUTE,
        prop: "description",
        record: RIGHT_SIZING_RECORD,
      }),
    ).toEqual([
      ["Potential Saving", "potentialSaving"],
      ["Over-provisioned", "overprovisioned"],
      ["Under-provisioned", "underprovisioned"],
      ["Analyzed", "analyzed"],
    ]);
  });

  test("the metric columns explain themselves; the identity columns do not", () => {
    const columns: string = between(
      RIGHT_SIZING,
      "const columns: Array<Column<RightSizingRecommendation>>",
      "}, []);",
    );

    expect(
      pairsIn({
        block: columns,
        opener: "{ title:",
        closer: "getElement",
        titlePattern: new RegExp('^ "([^"]+)"'),
        prop: "headerTooltip",
        record: RIGHT_SIZING_RECORD,
      }),
    ).toEqual([
      ["Container", null],
      ["Namespace", null],
      ["CPU Request", "cpuRequest"],
      ["Memory Request", "memoryRequest"],
      ["Est. Saving", "estimatedSaving"],
    ]);
  });

  test("the card's own caption no longer says a bare 'P95'", () => {
    expect(RIGHT_SIZING).not.toContain("a P95 of CPU usage");
    expectCode(
      RIGHT_SIZING,
      "the 95th percentile of hourly CPU usage (95% of hourly readings were lower)",
    );
  });

  test("shows every right-sizing description", () => {
    for (const key of Object.keys(
      KUBERNETES_RIGHT_SIZING_METRIC_DESCRIPTIONS,
    )) {
      expect({
        key,
        shown: RIGHT_SIZING.includes(`${RIGHT_SIZING_RECORD}.${key}`),
      }).toEqual({
        key,
        shown: true,
      });
    }
  });
});

describe("cluster Costs page", () => {
  test("every tile passes its own description", () => {
    expect(
      pairsIn({
        block: CLUSTER_COSTS,
        opener: "<GoldenMetricTile",
        closer: "/>",
        titlePattern: TITLE_ATTRIBUTE,
        prop: "description",
        record: COST_RECORD,
      }),
    ).toEqual([
      ["Total Spend", "totalSpend"],
      ["Workload Spend", "workloadSpend"],
      ["Idle Spend", "idleSpend"],
      ["Idle %", "idlePercent"],
    ]);
  });

  test("the untitled spend chart is explained beside its section title", () => {
    expectCode(
      CLUSTER_COSTS,
      `title={getSectionTitle( IconProp.Billing, "Spend", ${COST_RECORD}.spendTrend, )}`,
    );
    // In the reader's words, its (i) after the last of them (#8044).
    expectCode(
      CLUSTER_COSTS,
      '<WordsWithInfoTooltip className="min-w-0" text={translateText(title) || title} label={title} description={description} />',
    );
  });

  test("namespace table: every cost column explains itself", () => {
    const columns: string = between(
      CLUSTER_COSTS,
      "const namespaceColumns:",
      "}, [totalSpend]);",
    );

    expect(
      pairsIn({
        block: columns,
        opener: "{ title:",
        closer: "getElement",
        titlePattern: new RegExp('^ "([^"]+)"'),
        prop: "headerTooltip",
        record: COST_RECORD,
      }),
    ).toEqual([
      ["Namespace", null],
      ["CPU", "namespaceCpuCost"],
      ["Memory", "namespaceMemoryCost"],
      ["Storage", "namespaceStorageCost"],
      ["Other", "namespaceOtherCost"],
      ["Total", "namespaceTotalCost"],
      ["Efficiency", "efficiency"],
    ]);
  });

  test("workload table: the total and efficiency columns explain themselves", () => {
    const columns: string = between(
      CLUSTER_COSTS,
      "const workloadColumns:",
      "}, [workloadSpend]);",
    );

    expect(
      pairsIn({
        block: columns,
        opener: "{ title:",
        closer: "getElement",
        titlePattern: new RegExp('^ "([^"]+)"'),
        prop: "headerTooltip",
        record: COST_RECORD,
      }),
    ).toEqual([
      ["Workload", null],
      ["Kind", null],
      ["Namespace", null],
      ["Total", "workloadTotalCost"],
      ["Efficiency", "efficiency"],
    ]);
  });

  test("idle spend here is every sentinel namespace: idle AND unallocated", () => {
    const idle: string = between(
      CLUSTER_COSTS,
      "const idleSpend: number",
      "const workloadSpend: number",
    );

    expectCode(idle, "isSentinelNamespace(row.namespace)");

    const utils: string = readCode(
      "Pages/Kubernetes/Utils/KubernetesCostUtils.ts",
    );

    /*
     * The page splits idle off by the ingest contract's sentinels, the ones
     * the server's metrics and efficiency split it off by - both of them.
     */
    expectCode(utils, "return isKubernetesCostSentinelNamespace(namespace);");
    expect(isKubernetesCostSentinelNamespace("__idle__")).toBe(true);
    expect(isKubernetesCostSentinelNamespace("__unallocated__")).toBe(true);
    expect(isKubernetesCostSentinelNamespace("shop")).toBe(false);
    expect(KUBERNETES_COST_METRIC_DESCRIPTIONS.workloadSpend).toContain(
      "minus idle and unallocated",
    );
  });

  test("the Total column's share is of all spend on the namespace table, of workload spend on the workload table", () => {
    expectCode(CLUSTER_COSTS, "getTotalCostElement(row.totalCost, totalSpend)");
    expectCode(
      CLUSTER_COSTS,
      "getTotalCostElement(row.totalCost, workloadSpend)",
    );
  });
});

describe("project Costs page", () => {
  test("every tile passes its own description", () => {
    expect(
      pairsIn({
        block: FLEET_COSTS,
        opener: "<GoldenMetricTile",
        closer: "/>",
        titlePattern: TITLE_ATTRIBUTE,
        prop: "description",
        record: COST_RECORD,
      }),
    ).toEqual([
      ["Total Spend", "fleetTotalSpend"],
      ["Workload Spend", "fleetWorkloadSpend"],
      ["Idle Spend", "fleetIdleSpend"],
      ["Idle %", "fleetIdlePercent"],
    ]);
  });

  test("the untitled spend chart is explained beside its section title", () => {
    expectCode(
      FLEET_COSTS,
      `title={getSectionTitle( IconProp.Billing, "Kubernetes Spend", ${COST_RECORD}.fleetSpendTrend, )}`,
    );
    expectCode(
      FLEET_COSTS,
      'import { KUBERNETES_COST_METRIC_DESCRIPTIONS } from "../../Components/MetricDescriptions/KubernetesClusterMetricDescriptions";',
    );
  });

  test("cluster table: every cost column explains itself", () => {
    const columns: string = between(
      FLEET_COSTS,
      "const tableColumns:",
      "}, [clusterIdByName, totalSpend]);",
    );

    expect(
      pairsIn({
        block: columns,
        opener: "{ title:",
        closer: "getElement",
        titlePattern: new RegExp('^ "([^"]+)"'),
        prop: "headerTooltip",
        record: COST_RECORD,
      }),
    ).toEqual([
      ["Cluster", null],
      ["Workload", "clusterWorkloadCost"],
      ["Idle", "clusterIdleCost"],
      ["Total", "clusterTotalCost"],
      ["Efficiency", "clusterEfficiency"],
    ]);
  });

  test("idle here is only the __idle__ namespace - unallocated stays in workload", () => {
    const utils: string = readCode(
      "Pages/Kubernetes/Utils/KubernetesCostUtils.ts",
    );
    const breakdown: string = between(
      utils,
      "export const fetchClusterBreakdown:",
      "return rows.sort(",
    );

    expectCode(breakdown, "extraQuery: { namespace: IDLE_NAMESPACE }");
    expect(breakdown).not.toContain("UNALLOCATED_NAMESPACE");
    expectCode(FLEET_COSTS, "formatCost(totalSpend - idleSpend)");
    expect(KUBERNETES_COST_METRIC_DESCRIPTIONS.fleetWorkloadSpend).toContain(
      "unallocated is counted here",
    );
  });
});

describe("cost thresholds the texts quote", () => {
  const IDLE_TILES: Array<
    [string, string, "idlePercent" | "fleetIdlePercent"]
  > = [
    ["cluster", CLUSTER_COSTS, "idlePercent"],
    ["project", FLEET_COSTS, "fleetIdlePercent"],
  ];

  test.each(IDLE_TILES)(
    "the %s Idle %% bar thresholds are the ones its text names",
    (
      _page: string,
      source: string,
      key: "idlePercent" | "fleetIdlePercent",
    ) => {
      const match: RegExpMatchArray | null = source.match(IDLE_THRESHOLDS);

      expect(match).not.toBeNull();
      expect(KUBERNETES_COST_METRIC_DESCRIPTIONS[key]).toContain(
        `amber at ${match![1]}% and red at ${match![2]}%`,
      );
    },
  );

  test("the efficiency pill colours are the ones the texts name", () => {
    const cells: string = readCode(
      "Pages/Kubernetes/Utils/KubernetesCostTableCells.tsx",
    );
    const green: RegExpMatchArray | null = cells.match(EFFICIENCY_GREEN);
    const yellow: RegExpMatchArray | null = cells.match(EFFICIENCY_YELLOW);

    expect(green).not.toBeNull();
    expect(yellow).not.toBeNull();

    for (const key of ["efficiency", "clusterEfficiency"] as const) {
      expect(KUBERNETES_COST_METRIC_DESCRIPTIONS[key]).toContain(
        `Green from ${green![1]}%, red below ${yellow![1]}%`,
      );
    }
  });

  test("the costs pages together show every cost description", () => {
    const both: string = `${CLUSTER_COSTS} ${FLEET_COSTS}`;

    for (const key of Object.keys(KUBERNETES_COST_METRIC_DESCRIPTIONS)) {
      expect({ key, shown: both.includes(`${COST_RECORD}.${key}`) }).toEqual({
        key,
        shown: true,
      });
    }
  });
});

describe("Insights, Control Plane and Service Mesh", () => {
  test("the untitled network chart is explained beside its section title", () => {
    expectCode(
      INSIGHTS,
      `title={getSectionTitle( IconProp.Signal, "Network", ${CLUSTER_RECORD}.networkThroughput, )}`,
    );
  });

  test("the metric-query sections pass no (i): their charts carry captions", () => {
    expectCode(
      INSIGHTS,
      'title={getSectionTitle(IconProp.CPUChip, "Compute & Storage")}',
    );
    expectCode(INSIGHTS, 'title={getSectionTitle(IconProp.Circle, "Pods")}');
  });

  test.each([
    ["Insights", INSIGHTS],
    ["Control Plane", CONTROL_PLANE],
    ["Service Mesh", SERVICE_MESH],
  ])(
    "every %s metric-query chart has a visible caption",
    (_page: string, source: string) => {
      const specs: Array<string> = source.split("buildQuery( {").slice(1);

      expect(specs.length).toBeGreaterThan(0);

      for (const spec of specs) {
        const caption: RegExpMatchArray | null = spec.match(
          new RegExp('description: "([^"]{10,})"'),
        );

        expect({
          spec: spec.slice(0, 80),
          captioned: caption !== null,
        }).toEqual({
          spec: spec.slice(0, 80),
          captioned: true,
        });
      }
    },
  );
});
