import DocsNav, { NavGroup, NavLink } from "../../../FeatureSet/Docs/Utils/Nav";
import {
  DocsFence,
  DocsHeading,
  anchorsOf,
  readPage,
  scanMarkdown,
} from "./DocsContentSupport";
import { tabPanel, tables } from "./DocsPageShape";
import {
  OwnInstrument,
  OwnInstrumentKind,
  prometheusSeriesNames,
  readOwnMetricInstruments,
} from "Common/Tests/Helpers/OwnMetricInstruments";
import { parseYaml } from "Common/Tests/Helpers/Yaml";
import { OTLP_EXPORTER_NO_HEADERS } from "Common/Server/Utils/Telemetry/OtlpExporterHeaders";
import {
  METRIC_CARDINALITY_LIMIT,
  PROMETHEUS_METRICS_PATH,
  PROMETHEUS_PORT_HELM_VALUE,
  PROMETHEUS_PORT_SETTING,
} from "Common/Server/Utils/Telemetry/PrometheusMetricsEndpoint";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * SELF HOSTED > MONITOR ONEUPTIME (#12832), HELD TO WHAT IT DESCRIBES.
 *
 * The page tells an operator how to turn on the telemetry OneUptime sends
 * about itself, in Docker Compose and in the Helm chart, where to send it,
 * which alerts to start from, and what every metric is. Everything it names
 * is read here from where the product takes it:
 *
 *   - the catalog: every metric instrument OneUptime makes, read from its
 *     code (Common/Tests/Helpers/OwnMetricInstruments), with its type and
 *     unit as the code sets them. A metric added, renamed or dropped fails
 *     here until the page says it, and every attribute a row names is one
 *     OneUptime's code writes;
 *   - turning it on: every DISABLE_TELEMETRY_FOR_* switch config.example.env
 *     has and the Docker Compose services each one reaches
 *     (docker-compose.base.yml and docker-compose.scale.yml), and every
 *     setting the page names, in config.example.env, docker-compose.base.yml
 *     and the chart's values.yaml;
 *   - the alerts: each rule of the chart's PrometheusRule
 *     (files/prometheus-rules.yaml) has a section of its own, whose query is
 *     the rule's as the chart renders it for a release named oneuptime in that
 *     namespace, and which the rule's runbook link lands on;
 *   - the dashboard's queries: those of the panels of
 *     files/grafana-dashboard.json that the page quotes;
 *   - the places that lead here: the chart's configuration.md and production
 *     checklist, the Docker Compose guide's checklist, and OneUptime Health.
 */

const PAGE_NAME: string = "self-hosted/monitor-oneuptime";
const PAGE_URL: string = `/docs/${PAGE_NAME}`;
const PUBLIC_PAGE_URL: string = `https://oneuptime.com${PAGE_URL}`;
const NAV_TITLE: string = "Monitor OneUptime";
const NAV_GROUP: string = "Self Hosted";
const PREVIOUS_IN_NAV: string =
  "/docs/self-hosted/notification-delivery-metrics";

const REPO_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..", "..");
const CHART_DIR: string = path.join(
  REPO_ROOT,
  "HelmChart",
  "Public",
  "oneuptime",
);

const PAGE: string = readPage("en", PAGE_NAME);
const PAGE_LINES: Array<string> = PAGE.split("\n");
const HEADINGS: Array<DocsHeading> = scanMarkdown(PAGE).headings;

const CODE_SPAN: RegExp = /`([^`\n]+)`/g;
const WHITESPACE_RUN: RegExp = /\s+/g;
// A setting in config.example.env: NAME=value at the start of a line.
const ENV_LINE: RegExp = /^([A-Z][A-Z0-9_]*)=(.*)$/gm;
const SWITCH_LINE: RegExp = /^(DISABLE_TELEMETRY_FOR_[A-Z_]+)=(.*)$/gm;
// ${NAME} or ${NAME:-default}, as Docker Compose reads config.env.
const COMPOSE_VARIABLE: RegExp = /^\$\{([A-Z][A-Z0-9_]*)(?::-[^}]*)?\}$/;
// The settings of OneUptime's own telemetry the page names in Docker Compose.
const COMPOSE_SETTING: RegExp =
  /^(?:OPENTELEMETRY_[A-Z0-9_]+|DISABLE_TELEMETRY_FOR_[A-Z_]+|GLOBAL_PROBE_\d+_PROMETHEUS_PORT|LOG_LEVEL|SELF_HEARTBEAT_URL)$/;
// And in the Helm chart: a value path, with or without a value after it.
const HELM_VALUE: RegExp =
  /^((?:openTelemetryExporter|metrics|selfMonitoring)\.[A-Za-z.]+|logLevel)(?::\s.*)?$/;
const RULE_SELECTOR_PLACEHOLDER: string = "ONEUPTIME_METRICS_SELECTOR";
const RELEASE: string = "oneuptime";
const NAMESPACE: string = "oneuptime";

const NUMBER_WORDS: Array<string> = [
  "Zero",
  "One",
  "Two",
  "Three",
  "Four",
  "Five",
  "Six",
  "Seven",
  "Eight",
  "Nine",
  "Ten",
  "Eleven",
  "Twelve",
];

// How the catalog's Type column names each kind of instrument.
const TYPE_LABEL: Record<OwnInstrumentKind, string> = {
  [OwnInstrumentKind.Counter]: "Counter",
  [OwnInstrumentKind.ObservableCounter]: "Counter",
  [OwnInstrumentKind.UpDownCounter]: "Up-down counter",
  [OwnInstrumentKind.ObservableUpDownCounter]: "Up-down counter",
  [OwnInstrumentKind.Histogram]: "Histogram",
  [OwnInstrumentKind.Gauge]: "Gauge",
  [OwnInstrumentKind.ObservableGauge]: "Gauge",
};

const CATALOG_HEADER: Array<string> = [
  "Metric",
  "Type",
  "Unit",
  "Attributes",
  "What it measures",
];

// The cell of a row with nothing in it: no unit, no attributes.
const NONE: string = "—";

// Where OneUptime's code writes the attributes its metrics carry.
const ATTRIBUTE_SOURCE_DIRECTORIES: Array<string> = [
  "packages/Common/Server",
  "packages/App/FeatureSet",
  "packages/Probe",
  "packages/Runner",
  "ee/Server",
];
const TYPESCRIPT_FILE: RegExp = /\.tsx?$/;
const TEST_FILE: RegExp = /\.test\.tsx?$/;

/*
 * ee/ is checked out only where the Enterprise Edition is: App Test runs
 * without it, and the Enterprise Edition Test runs these tests with it. Some
 * attributes the catalog names - billing.event.type, billing.product,
 * marketplace.provider - only ee/Server writes, so whether every attribute
 * named is written is read where ee/ is there.
 */
const ENTERPRISE_PRESENT: boolean = fs.existsSync(path.join(REPO_ROOT, "ee"));

function readRepoFile(relative: string): string {
  return fs.readFileSync(path.join(REPO_ROOT, relative), "utf8");
}

function normalize(text: string): string {
  return text.replace(WHITESPACE_RUN, " ").trim();
}

/*
 * What a test reads, read once, the first time a test asks: a page or a
 * chart file that no longer says what the test expects fails that test, not
 * the loading of the file.
 */
function readOnce<T>(read: () => T): () => T {
  let value: { read: T } | null = null;

  return (): T => {
    if (!value) {
      value = { read: read() };
    }

    return value.read;
  };
}

// The inline code of a piece of Markdown, in order.
function codeIn(text: string): Array<string> {
  return Array.from(text.matchAll(CODE_SPAN)).map(
    (match: RegExpMatchArray): string => {
      return match[1] as string;
    },
  );
}

/*
 * A section of a page: its heading line, and every line up to the next
 * heading of its level or higher.
 */
function sectionOf(markdown: string, level: number, text: string): string {
  const lines: Array<string> = markdown.split("\n");
  const headings: Array<DocsHeading> = scanMarkdown(markdown).headings;
  const index: number = headings.findIndex((heading: DocsHeading): boolean => {
    return heading.level === level && heading.text === text;
  });

  expect({ heading: text, found: index > -1 }).toEqual({
    heading: text,
    found: true,
  });

  const next: DocsHeading | undefined = headings
    .slice(index + 1)
    .find((heading: DocsHeading): boolean => {
      return heading.level <= level;
    });

  return lines
    .slice(
      (headings[index] as DocsHeading).line - 1,
      next ? next.line - 1 : undefined,
    )
    .join("\n");
}

function pageSection(level: number, text: string): string {
  return sectionOf(PAGE, level, text);
}

// The headings of one level inside a piece of Markdown.
function headingsIn(markdown: string, level: number): Array<string> {
  return scanMarkdown(markdown)
    .headings.filter((heading: DocsHeading): boolean => {
      return heading.level === level;
    })
    .map((heading: DocsHeading): string => {
      return heading.text;
    });
}

// The fences of a piece of Markdown with this info string.
function fencesIn(markdown: string, info: string): Array<DocsFence> {
  return scanMarkdown(markdown).fences.filter((fence: DocsFence): boolean => {
    return fence.info === info;
  });
}

// The one table of a piece of Markdown with this header, without its header.
function tableWithHeader(
  markdown: string,
  header: Array<string>,
): Array<Array<string>> {
  const found: Array<Array<Array<string>>> = tables(markdown).filter(
    (table: Array<Array<string>>): boolean => {
      return JSON.stringify(table[0]) === JSON.stringify(header);
    },
  );

  expect({ header, tables: found.length }).toEqual({ header, tables: 1 });

  return (found[0] as Array<Array<string>>).slice(1);
}

// A cell that holds one piece of inline code and nothing else.
function onlyCode(cell: string): string {
  const code: Array<string> = codeIn(cell);

  expect({
    cell,
    isOneCodeSpan: code.length === 1 && cell === `\`${code[0]}\``,
  }).toEqual({ cell, isOneCodeSpan: true });

  return code[0] as string;
}

// The settings config.example.env has, with the value it gives each.
function readExampleSettings(): Map<string, string> {
  return new Map(
    Array.from(readRepoFile("config.example.env").matchAll(ENV_LINE)).map(
      (match: RegExpMatchArray): [string, string] => {
        return [match[1] as string, match[2] as string];
      },
    ),
  );
}

const EXAMPLE_SETTINGS: Map<string, string> = readExampleSettings();
const COMPOSE_BASE: string = readRepoFile("docker-compose.base.yml");
const VALUES: unknown = parseYaml(
  fs.readFileSync(path.join(CHART_DIR, "values.yaml"), "utf8"),
);

function isObject(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

// Whether values.yaml has this path, even with no value under it.
function hasValue(valuePath: string): boolean {
  let node: unknown = VALUES;

  for (const key of valuePath.split(".")) {
    if (!isObject(node) || !Object.prototype.hasOwnProperty.call(node, key)) {
      return false;
    }

    node = node[key];
  }

  return true;
}

function valueAt(valuePath: string): unknown {
  return valuePath.split(".").reduce((node: unknown, key: string): unknown => {
    return isObject(node) ? node[key] : undefined;
  }, VALUES);
}

// Every path a parsed YAML block sets, down to its leaves.
function leafPaths(value: unknown, prefix: string = ""): Array<string> {
  if (!isObject(value) || Object.keys(value).length === 0) {
    return [prefix];
  }

  return Object.entries(value).flatMap(
    ([key, child]: [string, unknown]): Array<string> => {
      return leafPaths(child, prefix ? `${prefix}.${key}` : key);
    },
  );
}

/*
 * Whether values.yaml takes what a block sets at this path: the path is one
 * of its values, or a key of a map it leaves to you, such as a labels map
 * that is {} by default.
 */
function isTakenByChart(valuePath: string): boolean {
  if (hasValue(valuePath)) {
    return true;
  }

  const parent: string = valuePath.split(".").slice(0, -1).join(".");
  const map: unknown = valueAt(parent);

  return isObject(map) && Object.keys(map).length === 0;
}

// Every value of a key with this name, anywhere in a YAML document.
function valuesNamed(value: unknown, name: string): Array<unknown> {
  if (Array.isArray(value)) {
    return value.flatMap((item: unknown): Array<unknown> => {
      return valuesNamed(item, name);
    });
  }

  if (!isObject(value)) {
    return [];
  }

  return Object.entries(value).flatMap(
    ([key, child]: [string, unknown]): Array<unknown> => {
      return [...(key === name ? [child] : []), ...valuesNamed(child, name)];
    },
  );
}

// NAME=value lines of a shell block, by name.
function assignments(code: string): Map<string, string> {
  return new Map(
    Array.from(code.matchAll(ENV_LINE)).map(
      (match: RegExpMatchArray): [string, string] => {
        return [match[1] as string, match[2] as string];
      },
    ),
  );
}

interface CatalogRow {
  group: string;
  metric: string;
  type: string;
  unit: string;
  attributes: Array<string>;
}

// Every row of the catalog: one table under each group of The metrics.
function readCatalog(): Array<CatalogRow> {
  const metrics: string = pageSection(2, "The metrics");

  return headingsIn(metrics, 3).flatMap((group: string): Array<CatalogRow> => {
    const rows: Array<Array<string>> = tableWithHeader(
      sectionOf(metrics, 3, group),
      CATALOG_HEADER,
    );

    return rows.map((row: Array<string>): CatalogRow => {
      expect({ row, cells: row.length }).toEqual({ row, cells: 5 });

      const attributesCell: string = row[3] as string;
      const attributes: Array<string> =
        attributesCell === NONE ? [] : codeIn(attributesCell);

      if (attributesCell !== NONE) {
        // Inline code, separated by commas, and nothing else.
        expect(attributesCell).toBe(
          attributes
            .map((attribute: string): string => {
              return `\`${attribute}\``;
            })
            .join(", "),
        );
      }

      // Every row says what its metric measures.
      expect({ row, says: row[4] !== "" && row[4] !== NONE }).toEqual({
        row,
        says: true,
      });

      return {
        group,
        metric: onlyCode(row[0] as string),
        type: row[1] as string,
        unit: row[2] as string,
        attributes,
      };
    });
  });
}

const catalog: () => Array<CatalogRow> = readOnce(readCatalog);

// Each instrument once, by name: one made in two places is one metric.
function readInstrumentsByName(): Map<string, OwnInstrument> {
  const byName: Map<string, OwnInstrument> = new Map();

  for (const instrument of readOwnMetricInstruments()) {
    const seen: OwnInstrument | undefined = byName.get(instrument.name);

    if (seen) {
      // Made twice, it is still one metric: of one type, in one unit.
      expect({
        name: instrument.name,
        kind: instrument.kind,
        unit: instrument.unit,
      }).toEqual({ name: seen.name, kind: seen.kind, unit: seen.unit });
      continue;
    }

    byName.set(instrument.name, instrument);
  }

  return byName;
}

const instrumentsByName: () => Map<string, OwnInstrument> = readOnce(
  readInstrumentsByName,
);

function rowOf(metric: string): CatalogRow {
  const row: CatalogRow | undefined = catalog().find(
    (candidate: CatalogRow): boolean => {
      return candidate.metric === metric;
    },
  );

  expect({ metric, documented: Boolean(row) }).toEqual({
    metric,
    documented: true,
  });

  return row as CatalogRow;
}

/*
 * The names OneUptime's code writes as attribute keys: every name in quotes,
 * and every object key, in the files that record metrics or telemetry.
 */
function readNamesInSource(): Set<string> {
  const names: Set<string> = new Set();
  const quoted: RegExp = /["']([A-Za-z_][\w.]*)["']/g;
  const key: RegExp = /[{,\s]([A-Za-z_]\w*)\s*:/g;

  const visit: (directory: string) => void = (directory: string): void => {
    for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
      if (["node_modules", "build", "Tests"].includes(entry.name)) {
        continue;
      }

      const entryPath: string = path.join(directory, entry.name);

      if (entry.isDirectory()) {
        visit(entryPath);
        continue;
      }

      if (!TYPESCRIPT_FILE.test(entry.name) || TEST_FILE.test(entry.name)) {
        continue;
      }

      const source: string = fs.readFileSync(entryPath, "utf8");

      if (!source.includes("Metrics") && !source.includes("Telemetry")) {
        continue;
      }

      for (const match of source.matchAll(quoted)) {
        names.add(match[1] as string);
      }

      for (const match of source.matchAll(key)) {
        names.add(match[1] as string);
      }
    }
  };

  for (const directory of ATTRIBUTE_SOURCE_DIRECTORIES) {
    visit(path.join(REPO_ROOT, directory));
  }

  return names;
}

interface AlertRule {
  alert: string;
  expr: string;
  for: string;
  labels: { severity: string };
  annotations: { runbook_url: string };
}

// The selector the chart's rules start with, for a release in a namespace.
function renderRuleSelector(): string {
  const helpers: string = fs.readFileSync(
    path.join(
      CHART_DIR,
      "charts",
      "oneuptime-partials",
      "templates",
      "_metrics.tpl",
    ),
    "utf8",
  );
  const definition: RegExpMatchArray | null = helpers.match(
    /\{\{- define "oneuptime\.metrics\.ruleSelector" -\}\}\n(.+)\n\{\{- end \}\}/,
  );

  expect(definition).not.toBeNull();

  return ((definition as RegExpMatchArray)[1] as string)
    .split("{{ .Release.Namespace }}")
    .join(NAMESPACE)
    .split("{{ .Release.Name }}")
    .join(RELEASE);
}

function readRules(): Array<AlertRule> {
  const rendered: string = fs
    .readFileSync(
      path.join(CHART_DIR, "files", "prometheus-rules.yaml"),
      "utf8",
    )
    .split(RULE_SELECTOR_PLACEHOLDER)
    .join(renderRuleSelector());
  const file: { groups: Array<{ rules: Array<AlertRule> }> } = parseYaml(
    rendered,
  ) as { groups: Array<{ rules: Array<AlertRule> }> };

  return file.groups.flatMap(
    (group: { rules: Array<AlertRule> }): Array<AlertRule> => {
      return group.rules;
    },
  );
}

const rules: () => Array<AlertRule> = readOnce(readRules);

interface DashboardPanel {
  title: string;
  type: string;
  targets?: Array<{ expr: string }>;
  panels?: Array<DashboardPanel>;
}

function readDashboardPanels(): Array<DashboardPanel> {
  const dashboard: { panels: Array<DashboardPanel> } = JSON.parse(
    fs.readFileSync(
      path.join(CHART_DIR, "files", "grafana-dashboard.json"),
      "utf8",
    ),
  ) as { panels: Array<DashboardPanel> };

  const flatten: (panels: Array<DashboardPanel>) => Array<DashboardPanel> = (
    panels: Array<DashboardPanel>,
  ): Array<DashboardPanel> => {
    return panels.flatMap((panel: DashboardPanel): Array<DashboardPanel> => {
      return [panel, ...flatten(panel.panels || [])];
    });
  };

  return flatten(dashboard.panels);
}

/*
 * A dashboard query as anyone's Prometheus reads it: without the dashboard's
 * own namespace and job variables, over five minutes.
 */
function portableQuery(expr: string): string {
  return normalize(
    expr
      .split('{namespace=~"$namespace", job=~"$job"}')
      .join("")
      .split('namespace=~"$namespace", job=~"$job", ')
      .join("")
      .split("$__rate_interval")
      .join("5m"),
  );
}

describe("the page's place", () => {
  it("is in the Self Hosted nav group right after Notification Delivery Metrics, titled with its nav link", () => {
    const group: NavGroup | undefined = DocsNav.find(
      (candidate: NavGroup): boolean => {
        return candidate.title === NAV_GROUP;
      },
    );
    const urls: Array<string> = (group?.links || []).map(
      (link: NavLink): string => {
        return link.url;
      },
    );
    const link: NavLink | undefined = group?.links.find(
      (candidate: NavLink): boolean => {
        return candidate.url === PAGE_URL;
      },
    );

    expect(link?.title).toBe(NAV_TITLE);
    expect(urls.indexOf(PAGE_URL)).toBe(urls.indexOf(PREVIOUS_IN_NAV) + 1);
    expect(PAGE_LINES[0]).toBe(`# ${NAV_TITLE}`);
  });

  it("is linked from the chart's telemetry settings and production checklist, the Docker Compose checklist, and OneUptime Health", () => {
    const configuration: string = sectionOf(
      readRepoFile("HelmChart/Public/oneuptime/docs/configuration.md"),
      2,
      "OneUptime's own telemetry",
    );
    const checklist: string = sectionOf(
      readRepoFile("HelmChart/Public/oneuptime/docs/production-checklist.md"),
      3,
      "Watch OneUptime from outside",
    );
    const composeChecklist: string = sectionOf(
      readPage("en", "installation/docker-compose"),
      2,
      "Production checklist",
    );
    const healthLine: string = readRepoFile(
      "packages/App/FeatureSet/AdminDashboard/src/Pages/Health/MonitorOneUptimeLine.tsx",
    );
    const healthLanding: string = readRepoFile(
      "packages/App/FeatureSet/AdminDashboard/src/Pages/Health/Index.tsx",
    );

    expect(configuration).toContain(`(${PUBLIC_PAGE_URL})`);
    // The notification metrics keep a page of their own, linked as well.
    expect(configuration).toContain(
      "(https://oneuptime.com/docs/self-hosted/notification-delivery-metrics)",
    );
    expect(checklist).toContain(`(${PUBLIC_PAGE_URL})`);
    expect(composeChecklist).toContain(`(${PAGE_URL})`);
    expect(healthLine).toContain(`"${PAGE_URL}"`);
    // A quiet line at the foot of the landing page (#13558).
    expect(healthLanding).toContain("<MonitorOneUptimeLine />");
  });

  it("links the Notification Delivery Metrics page from the notification metrics", () => {
    const notifications: string = pageSection(3, "Notifications and on-call");

    expect(notifications).toContain(
      "(/docs/self-hosted/notification-delivery-metrics)",
    );

    for (const row of catalog()) {
      if (row.metric.startsWith("notification.")) {
        expect({ metric: row.metric, group: row.group }).toEqual({
          metric: row.metric,
          group: "Notifications and on-call",
        });
      }
    }
  });
});

describe("the metrics catalog", () => {
  it("reads OneUptime's instruments from its code, the ones the page was asked for among them", () => {
    expect(instrumentsByName().size).toBeGreaterThan(150);

    const files: Set<string> = new Set(
      readOwnMetricInstruments().map((instrument: OwnInstrument): string => {
        return instrument.file;
      }),
    );

    expect(files).toContain(
      "packages/Common/Server/Utils/Telemetry/AppMetrics.ts",
    );
    expect(files).toContain(
      "packages/Common/Server/Utils/Telemetry/RuntimeMetrics.ts",
    );

    for (const metric of [
      "worker.job.count",
      "oneuptime.cron.run.count",
      "queue.size",
      "db.client.connection.count",
      "process.runtime.nodejs.eventloop.lag",
      "telemetry.ingest.request.count",
    ]) {
      expect({ metric, made: instrumentsByName().has(metric) }).toEqual({
        metric,
        made: true,
      });
      rowOf(metric);
    }
  });

  it("lists every instrument OneUptime makes, with its type and unit", () => {
    for (const instrument of instrumentsByName().values()) {
      const row: CatalogRow = rowOf(instrument.name);

      expect({
        metric: instrument.name,
        type: row.type,
        unit: row.unit,
      }).toEqual({
        metric: instrument.name,
        type: TYPE_LABEL[instrument.kind],
        unit: instrument.unit === null ? NONE : `\`${instrument.unit}\``,
      });
    }
  });

  it("lists nothing OneUptime does not make, and each metric once", () => {
    const listed: Array<string> = catalog().map((row: CatalogRow): string => {
      return row.metric;
    });

    expect(
      listed.filter((metric: string): boolean => {
        return !instrumentsByName().has(metric);
      }),
    ).toEqual([]);
    expect(listed.length).toBe(new Set(listed).size);
    expect(listed.length).toBe(instrumentsByName().size);
  });

  (ENTERPRISE_PRESENT ? it : it.skip)(
    "names only attributes OneUptime's code writes",
    () => {
      const written: Set<string> = readNamesInSource();
      const named: Array<string> = Array.from(
        new Set(
          catalog().flatMap((row: CatalogRow): Array<string> => {
            return row.attributes;
          }),
        ),
      );

      expect(named.length).toBeGreaterThan(50);
      expect(
        named.filter((attribute: string): boolean => {
          return !written.has(attribute);
        }),
      ).toEqual([]);

      for (const row of catalog()) {
        expect({
          metric: row.metric,
          attributesOnce:
            row.attributes.length === new Set(row.attributes).size,
        }).toEqual({ metric: row.metric, attributesOnce: true });
      }
    },
  );

  it("names, of the attributes that name a record, only the ones it says it does", () => {
    const byProject: Array<string> = catalog()
      .filter((row: CatalogRow): boolean => {
        return row.attributes.includes("oneuptime.project.id");
      })
      .map((row: CatalogRow): string => {
        return row.metric;
      });
    const byCustomChannel: Array<string> = catalog()
      .filter((row: CatalogRow): boolean => {
        return row.attributes.includes("notification.custom_channel.name");
      })
      .map((row: CatalogRow): string => {
        return row.metric;
      });
    const intro: string = normalize(pageSection(2, "The metrics"));

    expect(byProject).toEqual(["oneuptime.telemetry.ingest.dropped.count"]);
    expect(intro).toContain(
      "The exceptions are `oneuptime.telemetry.ingest.dropped.count`, which names the project and the drop filter, and the notification metrics, which name a custom channel.",
    );
    expect(byCustomChannel.length).toBeGreaterThan(0);

    for (const metric of byCustomChannel) {
      expect(metric.startsWith("notification.")).toBe(true);
    }
  });

  it("names the series Prometheus scrapes as OneUptime's endpoint writes them", () => {
    const prometheus: string = normalize(
      pageSection(3, "Prometheus and Grafana"),
    );
    const scraped: (metric: string) => Array<string> = (
      metric: string,
    ): Array<string> => {
      return prometheusSeriesNames(
        instrumentsByName().get(metric) as OwnInstrument,
      );
    };

    expect(scraped("worker.job.count")).toEqual(["worker_job_count_total"]);
    expect(prometheus).toContain(
      "`worker.job.count` is `worker_job_count_total`",
    );
    expect(scraped("http.server.request.duration")).toContain(
      "http_server_request_duration_bucket",
    );
    expect(prometheus).toContain(
      "`http.server.request.duration` is `http_server_request_duration_bucket`",
    );
    expect(prometheus).toContain(`at \`${PROMETHEUS_METRICS_PATH}\``);
    expect(prometheus).toContain(
      `at most ${METRIC_CARDINALITY_LIMIT.toLocaleString("en-US")} series`,
    );
  });
});

describe("turning it on", () => {
  const switches: Map<string, string> = new Map(
    Array.from(readRepoFile("config.example.env").matchAll(SWITCH_LINE)).map(
      (match: RegExpMatchArray): [string, string] => {
        return [match[1] as string, match[2] as string];
      },
    ),
  );

  /*
   * The Docker Compose services each switch reaches: those of
   * docker-compose.base.yml whose DISABLE_TELEMETRY it sets, and those of
   * docker-compose.scale.yml that extend one of them.
   */
  const servicesBySwitch: () => Map<string, Array<string>> = (): Map<
    string,
    Array<string>
  > => {
    const covered: Map<string, Array<string>> = new Map();
    const base: { services: Record<string, unknown> } = parseYaml(
      COMPOSE_BASE,
    ) as { services: Record<string, unknown> };
    const scale: { services: Record<string, unknown> } = parseYaml(
      readRepoFile("docker-compose.scale.yml"),
    ) as { services: Record<string, unknown> };
    const switchOf: (service: unknown) => string | null = (
      service: unknown,
    ): string | null => {
      const environment: unknown = isObject(service)
        ? service["environment"]
        : undefined;
      const value: unknown = isObject(environment)
        ? environment["DISABLE_TELEMETRY"]
        : undefined;
      const match: RegExpMatchArray | null =
        typeof value === "string" ? value.match(COMPOSE_VARIABLE) : null;

      return match ? (match[1] as string) : null;
    };
    const add: (setting: string, service: string) => void = (
      setting: string,
      service: string,
    ): void => {
      covered.set(setting, [...(covered.get(setting) || []), service]);
    };

    for (const [name, service] of Object.entries(base.services)) {
      const setting: string | null = switchOf(service);

      if (setting) {
        add(setting, name);
      }
    }

    for (const [name, service] of Object.entries(scale.services)) {
      const extended: unknown = isObject(service)
        ? service["extends"]
        : undefined;
      const from: unknown = isObject(extended)
        ? extended["service"]
        : undefined;
      const inherited: string | null =
        typeof from === "string" && isObject(base.services[from])
          ? switchOf(base.services[from])
          : null;

      if (inherited && switchOf(service) === null) {
        add(inherited, name);
      }
    }

    return covered;
  };

  it("lists every switch config.example.env has, each off by default, with the services it reaches", () => {
    const rows: Array<Array<string>> = tableWithHeader(
      pageSection(2, "Turn it on"),
      ["Switch", "The Docker Compose services it covers"],
    );
    const covered: Map<string, Array<string>> = servicesBySwitch();

    expect(switches.size).toBeGreaterThanOrEqual(5);
    expect(
      rows
        .map((row: Array<string>): string => {
          return onlyCode(row[0] as string);
        })
        .sort(),
    ).toEqual(Array.from(switches.keys()).sort());

    for (const [setting, value] of switches) {
      expect({ setting, value }).toEqual({ setting, value: "true" });
    }

    for (const row of rows) {
      const setting: string = onlyCode(row[0] as string);
      const services: Array<string> = codeIn(row[1] as string).filter(
        (code: string): boolean => {
          return !code.endsWith(".yml");
        },
      );

      expect({ setting, services: services.sort() }).toEqual({
        setting,
        services: [...(covered.get(setting) || [])].sort(),
      });
    }
  });

  it("turns every switch off in the Docker Compose tab, beside the endpoint and its headers", () => {
    const compose: Array<DocsFence> = scanMarkdown(
      tabPanel(pageSection(2, "Turn it on"), "Docker Compose"),
    ).fences;

    expect(compose).toHaveLength(1);

    const set: Map<string, string> = assignments(
      (compose[0] as DocsFence).code,
    );

    for (const setting of switches.keys()) {
      expect({ setting, value: set.get(setting) }).toEqual({
        setting,
        value: "false",
      });
    }

    expect(set.get("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT")).toBe(
      "https://oneuptime.example.com/otlp",
    );
    expect(set.get("OPENTELEMETRY_EXPORTER_OTLP_HEADERS")).toBe(
      "x-oneuptime-token=YOUR_INGESTION_KEY",
    );

    for (const setting of set.keys()) {
      expect({ setting, inExample: EXAMPLE_SETTINGS.has(setting) }).toEqual({
        setting,
        inExample: true,
      });
    }
  });

  it("sets in the Kubernetes tab only values the chart has, and says every workload sends unless told not to", () => {
    const kubernetes: string = tabPanel(
      pageSection(2, "Turn it on"),
      "Kubernetes",
    );
    const fences: Array<DocsFence> = scanMarkdown(kubernetes).fences;

    expect(fences).toHaveLength(1);
    expect(leafPaths(parseYaml((fences[0] as DocsFence).code)).sort()).toEqual([
      "openTelemetryExporter.endpoint",
      "openTelemetryExporter.headers",
    ]);

    for (const valuePath of leafPaths(
      parseYaml((fences[0] as DocsFence).code),
    )) {
      expect({ valuePath, inChart: hasValue(valuePath) }).toEqual({
        valuePath,
        inChart: true,
      });
    }

    const switchesOff: Array<unknown> = valuesNamed(
      VALUES,
      "disableTelemetryCollection",
    );

    expect(kubernetes).toContain("`disableTelemetryCollection`");
    expect(switchesOff.length).toBeGreaterThan(5);
    expect(new Set(switchesOff)).toEqual(new Set([false]));
  });

  it("gives each setting by its Docker Compose name and its Helm value, both of which exist", () => {
    const rows: Array<Array<string>> = tableWithHeader(
      pageSection(3, "The settings"),
      ["Docker Compose (`config.env`)", "Helm chart", "What it does"],
    );
    const pairs: Array<[string, string]> = rows.map(
      (row: Array<string>): [string, string] => {
        const compose: string =
          row[0] === NONE ? NONE : onlyCode(row[0] as string);

        return [compose, onlyCode(row[1] as string)];
      },
    );

    for (const [compose, helm] of pairs) {
      expect({ helm, inChart: hasValue(helm) }).toEqual({
        helm,
        inChart: true,
      });

      if (compose !== NONE) {
        expect({
          compose,
          inExample: EXAMPLE_SETTINGS.has(compose),
          passedOn: COMPOSE_BASE.includes(`\${${compose}`),
        }).toEqual({ compose, inExample: true, passedOn: true });
      }
    }

    expect(pairs).toContainEqual([
      PROMETHEUS_PORT_SETTING,
      PROMETHEUS_PORT_HELM_VALUE,
    ]);
    expect(pairs).toContainEqual([
      "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
      "openTelemetryExporter.endpoint",
    ]);

    const headers: Array<string> | undefined = rows.find(
      (row: Array<string>): boolean => {
        return row[1] === "`openTelemetryExporter.headers`";
      },
    );

    expect(codeIn((headers as Array<string>)[2] as string)).toEqual([
      OTLP_EXPORTER_NO_HEADERS,
    ]);
  });

  it("sends to a collector that asks for no header with none", () => {
    const turnOn: string = normalize(pageSection(2, "Turn it on"));

    expect(turnOn).toContain(
      `For a collector that asks for no header, such as an OpenTelemetry Collector, the Datadog Agent or Prometheus, set the headers to \`${OTLP_EXPORTER_NO_HEADERS}\`.`,
    );

    for (const target of [
      "An OpenTelemetry Collector",
      "Datadog",
      "Prometheus and Grafana",
    ]) {
      expect({
        target,
        saysNone: normalize(pageSection(3, target)).includes(
          `headers to \`${OTLP_EXPORTER_NO_HEADERS}\``,
        ),
      }).toEqual({ target, saysNone: true });
    }
  });

  it("names only Docker Compose settings config.example.env has, and Helm values the chart has", () => {
    const code: Array<string> = codeIn(PAGE);
    const settings: Array<string> = code.filter((span: string): boolean => {
      return COMPOSE_SETTING.test(span);
    });
    const helmValues: Array<string> = code
      .map((span: string): string | null => {
        const match: RegExpMatchArray | null = span.match(HELM_VALUE);

        return match ? (match[1] as string) : null;
      })
      .filter((valuePath: string | null): valuePath is string => {
        return valuePath !== null;
      });

    expect(settings).toEqual(
      expect.arrayContaining([
        "LOG_LEVEL",
        "SELF_HEARTBEAT_URL",
        "GLOBAL_PROBE_1_PROMETHEUS_PORT",
      ]),
    );
    expect(helmValues).toEqual(
      expect.arrayContaining([
        "logLevel",
        "selfMonitoring.heartbeatUrl",
        "metrics.serviceMonitor.labels",
      ]),
    );

    for (const setting of settings) {
      expect({ setting, inExample: EXAMPLE_SETTINGS.has(setting) }).toEqual({
        setting,
        inExample: true,
      });
    }

    for (const valuePath of helmValues) {
      expect({ valuePath, inChart: hasValue(valuePath) }).toEqual({
        valuePath,
        inChart: true,
      });
    }

    for (const fence of fencesIn(PAGE, "bash")) {
      for (const setting of assignments(fence.code).keys()) {
        expect({ setting, inExample: EXAMPLE_SETTINGS.has(setting) }).toEqual({
          setting,
          inExample: true,
        });
      }
    }
  });

  it("puts the kube-prometheus-stack values where the chart takes them, and scrapes the chart's port on Docker Compose", () => {
    const kubernetes: Array<DocsFence> = fencesIn(
      pageSection(4, "On Kubernetes"),
      "yaml",
    );

    expect(kubernetes).toHaveLength(1);

    for (const valuePath of leafPaths(
      parseYaml((kubernetes[0] as DocsFence).code),
    )) {
      expect({ valuePath, taken: isTakenByChart(valuePath) }).toEqual({
        valuePath,
        taken: true,
      });
    }

    const port: unknown = valueAt(PROMETHEUS_PORT_HELM_VALUE);
    const compose: string = pageSection(4, "On Docker Compose");

    expect(
      assignments((fencesIn(compose, "bash")[0] as DocsFence).code).get(
        PROMETHEUS_PORT_SETTING,
      ),
    ).toBe(String(port));
    expect(compose).toContain(`"app:${port}"`);
    expect(compose).toContain(`port: ${port}`);
  });
});

describe("the alerts to start from", () => {
  const alerts: () => string = readOnce((): string => {
    return pageSection(2, "Alerts to start from");
  });

  it("are the chart's alert rules, at least five, each counted and named in a section of its own", () => {
    const count: string = NUMBER_WORDS[rules().length] as string;

    expect(rules().length).toBeGreaterThanOrEqual(5);
    expect(headingsIn(alerts(), 3)).toEqual(
      rules().map((rule: AlertRule): string => {
        return rule.alert;
      }),
    );
    expect(normalize(alerts())).toContain(
      `${count} alerts most installations want`,
    );
    expect(PAGE).toContain(
      `- [Alerts to start from](#alerts-to-start-from): ${count} alerts, each with its query.`,
    );
  });

  it("quote the selector the chart's rules use, for a release named oneuptime in that namespace", () => {
    expect(renderRuleSelector()).toBe(
      'namespace="oneuptime", job=~"oneuptime-.+-metrics"',
    );
    expect(normalize(alerts())).toContain(`\`${renderRuleSelector()}\``);
  });

  it("give each rule's query as the chart renders it, and how long it must hold", () => {
    for (const rule of rules()) {
      const section: string = sectionOf(alerts(), 3, rule.alert);
      const queries: Array<DocsFence> = fencesIn(
        section,
        'text title="PromQL"',
      );
      const minutes: RegExpMatchArray | null = rule.for.match(/^(\d+)m$/);

      expect({ alert: rule.alert, queries: queries.length }).toEqual({
        alert: rule.alert,
        queries: 1,
      });
      expect({
        alert: rule.alert,
        query: normalize((queries[0] as DocsFence).code),
      }).toEqual({ alert: rule.alert, query: normalize(rule.expr) });
      expect(minutes).not.toBeNull();
      expect({
        alert: rule.alert,
        holds: normalize(section).includes(
          `${(minutes as RegExpMatchArray)[1]} minutes`,
        ),
      }).toEqual({ alert: rule.alert, holds: true });

      if (rule.labels.severity === "critical") {
        expect(section).toContain("critical");
      }
    }
  });

  it("are where each rule's runbook link lands", () => {
    const anchors: Set<string> = anchorsOf("en", PAGE_NAME);

    for (const rule of rules()) {
      const heading: DocsHeading | undefined = HEADINGS.find(
        (candidate: DocsHeading): boolean => {
          return candidate.level === 3 && candidate.text === rule.alert;
        },
      );

      expect(heading).toBeDefined();
      expect(anchors.has((heading as DocsHeading).slug)).toBe(true);
      expect(rule.annotations.runbook_url).toBe(
        `${PUBLIC_PAGE_URL}#${(heading as DocsHeading).slug}`,
      );
    }
  });
});

describe("the Grafana dashboard's queries", () => {
  const dashboard: () => string = readOnce((): string => {
    return pageSection(4, "The Grafana dashboard");
  });
  const panels: () => Array<DashboardPanel> = readOnce(readDashboardPanels);

  it("are its panels' queries, as any Prometheus reads them", () => {
    const fences: Array<DocsFence> = fencesIn(
      dashboard(),
      'text title="PromQL"',
    );

    expect(fences).toHaveLength(1);

    const blocks: Array<Array<string>> = (fences[0] as DocsFence).code
      .split("\n\n")
      .map((block: string): Array<string> => {
        return block.split("\n");
      });

    expect(blocks.length).toBeGreaterThanOrEqual(5);

    for (const [titleLine, ...query] of blocks) {
      const title: string = (titleLine as string).replace(/^# /, "");
      const panel: DashboardPanel | undefined = panels().find(
        (candidate: DashboardPanel): boolean => {
          return candidate.title === title;
        },
      );

      expect({ title, isPanel: Boolean(panel?.targets?.length) }).toEqual({
        title,
        isPanel: true,
      });
      expect({
        title,
        query: normalize(query.join("\n")),
      }).toEqual({
        title,
        query: portableQuery(
          ((panel as DashboardPanel).targets as Array<{ expr: string }>)[0]!
            .expr,
        ),
      });
    }
  });

  it("name each of its rows", () => {
    const rows: Array<string> = panels()
      .filter((panel: DashboardPanel): boolean => {
        return panel.type === "row";
      })
      .map((panel: DashboardPanel): string => {
        return panel.title.toLowerCase();
      });
    const sentence: string = normalize(dashboard());

    expect(rows.length).toBeGreaterThan(3);

    for (const row of rows) {
      expect({ row, named: sentence.includes(row) }).toEqual({
        row,
        named: true,
      });
    }
  });
});
