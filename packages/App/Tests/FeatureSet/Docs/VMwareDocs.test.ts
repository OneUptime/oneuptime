import DocsNav, { NavGroup, NavLink } from "../../../FeatureSet/Docs/Utils/Nav";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import { diagramSkeleton } from "./DocsTranslationChecks";
import {
  VMwareAlertTemplate,
  getAllVMwareAlertTemplates,
} from "Common/Types/Monitor/VMwareAlertTemplates";
import {
  VMwareMetricDefinition,
  getAllVMwareMetricCategories,
  getAllVMwareMetrics,
} from "Common/Types/Monitor/VMwareMetricCatalog";
import { VMwareVCenterNameLabelKeys } from "Common/Server/Utils/Monitor/SeriesResourceLabels";
import {
  VMWARE_AGENT_NATIVE_ENV_FILE,
  VMWARE_AGENT_NATIVE_SELF_METRICS_URL,
  VMWARE_AGENT_NATIVE_UNIT_FILE,
  VMWARE_NATIVE_ENV_FILE_COMMAND,
  VMWARE_NATIVE_LOGS_COMMAND,
  VMWARE_NATIVE_START_COMMAND,
  VMWARE_NATIVE_STATUS_COMMAND,
  VMWARE_NATIVE_UNINSTALL_COMMAND,
  getVMwareAgentDownloadCommand,
  getVMwareNativeEnvFile,
  getVMwareNativeInstallCommand,
  getVMwareNativeUpgradeCommand,
} from "../../../FeatureSet/Dashboard/src/Pages/VMware/Utils/DocumentationMarkdown";
import { VMWARE_AGENT_COLLECTOR_VERSION } from "../../../FeatureSet/Dashboard/src/Components/AgentVersion/AgentKind";
import { parseSystemdEnvironmentFile } from "Common/Tests/App/Dashboard/SystemdEnvironmentFile";
import { detailsBody, tabPanel } from "./DocsPageShape";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The VMware docs against the product they describe.
 *
 * Markdown is not compiled, so nothing else notices when the metric catalog
 * gains a series the monitor page never lists, an alert template is renamed
 * without the docs following (the E2E spec asserts the template names by
 * exact text, so the two must agree), the agent's docker-compose.yml gains an
 * environment variable the install guide does not explain, or a nav link
 * points at a page that was renamed. Each test reads the source of truth —
 * the catalog, the template registry, the compose file, the nav — and checks
 * the shipped pages still tell the same story.
 *
 * The install without Docker is held to the in-app setup guide: every
 * command the page gives for it is the guide's own (so the guide's tests,
 * and the end-to-end run of Tests/Ops/vmware-agent-native-install.sh over
 * this very page, cover what readers copy), pinned to the collector release
 * the agent's files pin.
 */

const REPO_ROOT: string = path.resolve(__dirname, "../../../../..");
const CONTENT_DIR: string = path.join(
  REPO_ROOT,
  "packages/App/FeatureSet/Docs/Content",
);
const AGENT_DIR: string = path.join(REPO_ROOT, "agents/VMwareAgent");

// The docs show OneUptime Cloud's address; a self-hosted reader puts theirs.
const DOCS_ONEUPTIME_URL: string = "https://oneuptime.com";
// Screenshots the pages embed live here, not under Content/<language>.
const STATIC_DIR: string = path.join(
  REPO_ROOT,
  "packages/App/FeatureSet/Docs/Static",
);
const STATIC_PREFIX: string = "/docs/static/";

const TELEMETRY_PAGE: string = "telemetry/vmware";
const MONITOR_PAGE: string = "monitor/vmware-monitor";

const OWNED_PAGES: ReadonlyArray<string> = [TELEMETRY_PAGE, MONITOR_PAGE];

/*
 * Every language besides English: both pages ship in each of them (the
 * agent page since docs task 22).
 */
const MONITOR_PAGE_LANGUAGES: ReadonlyArray<string> =
  SUPPORTED_DOCS_LANGUAGE_CODES.filter((language: string): boolean => {
    return language !== "en";
  });

const TRANSLATED_LANGUAGES: ReadonlyArray<string> = MONITOR_PAGE_LANGUAGES;

/*
 * The languages whose custom-code monitor and Terraform monitor-steps pages
 * name the vCenter attribute and escape hatch: the ones those pages are
 * translated into, every language since docs task 30a.
 */
const ESCAPE_HATCH_LANGUAGES: ReadonlyArray<string> = MONITOR_PAGE_LANGUAGES;

/*
 * The install without Docker: the "systemd" tab of "Install and start the
 * agent", the first systemd tab on the page.
 */
function installWithoutDocker(markdown: string): string {
  return tabPanel(markdown, "systemd");
}

interface LanguagePage {
  language: string;
  page: string;
}

/* Every translated page: the agent page in `fa`, the monitor page in every language. */
const TRANSLATED_PAGES: ReadonlyArray<LanguagePage> = [
  ...TRANSLATED_LANGUAGES.map((language: string): LanguagePage => {
    return { language, page: TELEMETRY_PAGE };
  }),
  ...MONITOR_PAGE_LANGUAGES.map((language: string): LanguagePage => {
    return { language, page: MONITOR_PAGE };
  }),
];

const FENCE_LINE: RegExp = /^\s*```/;
/* The opening fence of a mermaid diagram. */
const MERMAID_FENCE: RegExp = /^\s*```mermaid\b/;
/* A table row whose first cell is a backticked vcenter.* metric name. */
// A receiver series, or one of the swap rates OneUptime writes (#11468).
const METRIC_ROW: RegExp =
  /^\|\s*`((?:vcenter|oneuptime\.vmware)\.[a-z_.]+)`\s*\|/;
/* Bare environment variable names in the compose file's environment block. */
const COMPOSE_ENV_LINE: RegExp = /^\s*-\s*([A-Z][A-Z0-9_]+)=/;
// A service of docker-compose.yml: a key two spaces in, under services:.
const COMPOSE_SERVICE_LINE: RegExp = /^ {2}([a-z0-9][a-z0-9-]*):\s*$/;

function pageFile(language: string, relative: string): string {
  return path.join(CONTENT_DIR, language, `${relative}.md`);
}

function readPage(relative: string, language: string = "en"): string {
  return fs.readFileSync(pageFile(language, relative), "utf8");
}

/* The body of one "## Heading" section, up to the next heading of the same or a higher level. */
function section(markdown: string, heading: string): string {
  const lines: Array<string> = markdown.split("\n");
  const start: number = lines.findIndex((line: string): boolean => {
    return line.trim() === heading;
  });

  expect({ heading, found: start >= 0 }).toEqual({ heading, found: true });

  const level: number = (heading.match(/^#+/) as RegExpMatchArray)[0].length;
  const body: Array<string> = [];

  for (const line of lines.slice(start + 1)) {
    const match: RegExpMatchArray | null = line.match(/^(#{1,6})\s/);

    if (match && (match[1] as string).length <= level) {
      break;
    }

    body.push(line);
  }

  return body.join("\n");
}

/* Metric names in the first cell of every table row of the given markdown. */
function metricTableRows(markdown: string): Map<string, string> {
  const rows: Map<string, string> = new Map<string, string>();

  for (const line of markdown.split("\n")) {
    const match: RegExpMatchArray | null = line.match(METRIC_ROW);

    if (match) {
      rows.set(match[1] as string, line);
    }
  }

  return rows;
}

/* A fenced bash block holding exactly the given commands. */
function bashBlock(commands: string): string {
  return "```bash\n" + commands + "\n```";
}

/* Every backticked identifier in a page, in order, duplicates kept. */
function backtickedIdentifiers(markdown: string): Array<string> {
  return Array.from(markdown.matchAll(/`([^`\n]+)`/g)).map(
    (match: RegExpMatchArray): string => {
      return match[1] as string;
    },
  );
}

/*
 * Fenced code blocks of a page, each as its full text between the fences.
 * With diagrams by skeleton, a mermaid block is its skeleton instead: a
 * translation draws its diagram in its own language, so only the diagram's
 * node ids, shapes, arrows and line order must be the English ones.
 */
function codeBlocks(
  markdown: string,
  options: { diagramsBySkeleton: boolean } = { diagramsBySkeleton: false },
): Array<string> {
  const blocks: Array<string> = [];
  let current: Array<string> | null = null;
  let diagram: boolean = false;

  for (const line of markdown.split("\n")) {
    if (FENCE_LINE.test(line)) {
      if (current) {
        const code: string = current.join("\n");
        blocks.push(
          diagram && options.diagramsBySkeleton ? diagramSkeleton(code) : code,
        );
        current = null;
      } else {
        current = [];
        diagram = MERMAID_FENCE.test(line);
      }
      continue;
    }

    if (current) {
      current.push(line);
    }
  }

  return blocks;
}

/*
 * Environment variables the agent's docker-compose.yml passes to the
 * collector from the .env: its oneuptime-vmware-agent service only (the
 * VMware AI agent beside it reads the same .env, and is documented in its
 * own section). A value without ${...} is fixed in the compose file, like
 * GOMEMLIMIT (the memory limiter's limit, #12456), and is not the
 * operator's to set.
 */
function composeEnvironmentVariables(): Array<string> {
  const compose: string = fs.readFileSync(
    path.join(AGENT_DIR, "docker-compose.yml"),
    "utf8",
  );

  const names: Array<string> = [];
  let inCollector: boolean = false;

  for (const line of compose.split("\n")) {
    const service: RegExpMatchArray | null = line.match(COMPOSE_SERVICE_LINE);

    if (service) {
      inCollector = service[1] === "oneuptime-vmware-agent";
      continue;
    }

    const match: RegExpMatchArray | null = inCollector
      ? line.match(COMPOSE_ENV_LINE)
      : null;

    if (match && line.slice((match[0] as string).length).includes("${")) {
      names.push(match[1] as string);
    }
  }

  expect(names.length).toBeGreaterThan(0);

  return names;
}

/*
 * The containers' names the compose file reads from .env: every service
 * runs as `container_name: ${NAME:-default}`, so a second vCenter's agent
 * on the same machine runs under names of its own (#11434).
 */
function composeContainerNameVariables(): Array<string> {
  const compose: string = fs.readFileSync(
    path.join(AGENT_DIR, "docker-compose.yml"),
    "utf8",
  );
  const names: Array<string> = Array.from(
    compose.matchAll(/^ {4}container_name: \$\{([A-Z][A-Z0-9_]+):-[^}]+\}$/gm),
  ).map((match: RegExpMatchArray): string => {
    return match[1] as string;
  });

  expect(names).toEqual([
    "VMWARE_AGENT_CONTAINER_NAME",
    "VMWARE_AI_AGENT_CONTAINER_NAME",
  ]);

  return names;
}

function navGroup(title: string): NavGroup {
  const group: NavGroup | undefined = DocsNav.find(
    (item: NavGroup): boolean => {
      return item.title === title;
    },
  );

  expect(group).toBeDefined();

  return group as NavGroup;
}

describe("VMware docs", (): void => {
  describe("pages", (): void => {
    it("ship both English pages", (): void => {
      for (const page of OWNED_PAGES) {
        expect({
          page,
          exists: fs.existsSync(pageFile("en", page)),
        }).toEqual({ page, exists: true });
      }
    });

    it("open with the titles the nav uses", (): void => {
      expect(readPage(TELEMETRY_PAGE).split("\n")[0]).toBe("# VMware Agent");
      expect(readPage(MONITOR_PAGE).split("\n")[0]).toBe("# VMware Monitor");
    });

    it("keep every code fence closed", (): void => {
      for (const page of OWNED_PAGES) {
        const fences: number = readPage(page)
          .split("\n")
          .filter((line: string): boolean => {
            return FENCE_LINE.test(line);
          }).length;

        expect({ page, fences: fences % 2 }).toEqual({ page, fences: 0 });
      }
    });

    /*
     * Anchors are dropped before the lookup: the file is what has to exist,
     * and the heading check belongs to Scripts/Docs/CheckAnchors.ts.
     *
     * `/docs/static/...` is an asset served out of Docs/Static, not a page
     * under Content/<language>, so those links resolve against that
     * directory instead — the screenshots the pages embed are covered by
     * their own assertion below.
     */
    it("only link to /docs/ pages that exist", (): void => {
      for (const page of OWNED_PAGES) {
        const targets: Array<string> = Array.from(
          readPage(page).matchAll(/\]\((\/docs\/[^)#]+)(?:#[^)]*)?\)/g),
        )
          .map((match: RegExpMatchArray): string => {
            return match[1] as string;
          })
          .filter((target: string): boolean => {
            return !target.startsWith(STATIC_PREFIX);
          });

        expect(targets.length).toBeGreaterThan(0);

        for (const target of targets) {
          expect({
            page,
            target,
            exists: fs.existsSync(pageFile("en", target.replace("/docs/", ""))),
          }).toEqual({ page, target, exists: true });
        }
      }
    });

    /*
     * Every screenshot a page embeds must be a real file, in both languages:
     * the Persian pages reuse the English assets, so a rename that misses
     * one of them shows the reader a broken image rather than failing here.
     */
    it("embed screenshots that exist on disk, in every language", (): void => {
      for (const language of ["en", "fa"]) {
        for (const page of OWNED_PAGES) {
          const images: Array<string> = Array.from(
            readPage(page, language).matchAll(
              /!\[[^\]]*\]\((\/docs\/static\/[^)]+)\)/g,
            ),
          ).map((match: RegExpMatchArray): string => {
            return match[1] as string;
          });

          for (const image of images) {
            expect({
              language,
              page,
              image,
              exists: fs.existsSync(
                path.join(STATIC_DIR, image.replace(STATIC_PREFIX, "")),
              ),
            }).toEqual({ language, page, image, exists: true });
          }
        }
      }
    });

    it("cross-link each other", (): void => {
      expect(readPage(TELEMETRY_PAGE)).toContain(`](/docs/${MONITOR_PAGE})`);
      expect(readPage(MONITOR_PAGE)).toContain(`](/docs/${TELEMETRY_PAGE})`);
    });

    it("carry no Proxmox-only concepts", (): void => {
      for (const page of OWNED_PAGES) {
        const markdown: string = readPage(page);

        for (const stray of [
          "pve_",
          "PVE_",
          "PROXMOX_CLUSTER_NAME",
          "proxmox.cluster.name",
          "pve-exporter",
          "QEMU guest agent",
          "quorum",
          "backup coverage",
          "replication",
        ]) {
          expect({ page, stray, present: markdown.includes(stray) }).toEqual({
            page,
            stray,
            present: false,
          });
        }
      }
    });
  });

  describe("navigation", (): void => {
    it("lists the VMware monitor page in the Infrastructure Monitors group, right after the other infrastructure monitors", (): void => {
      const urls: Array<string> = navGroup("Infrastructure Monitors").links.map(
        (link: NavLink): string => {
          return link.url;
        },
      );

      const index: number = urls.indexOf(`/docs/${MONITOR_PAGE}`);

      expect(index).toBeGreaterThan(0);
      expect(urls[index - 1]).toBe("/docs/monitor/iot-device-monitor");
      expect(urls.indexOf("/docs/monitor/proxmox-monitor")).toBeLessThan(index);
    });

    it("lists the VMware agent page in the Infrastructure Agents group, next to the other agents", (): void => {
      const urls: Array<string> = navGroup("Infrastructure Agents").links.map(
        (link: NavLink): string => {
          return link.url;
        },
      );

      const index: number = urls.indexOf(`/docs/${TELEMETRY_PAGE}`);

      expect(index).toBeGreaterThan(0);
      expect(urls[index - 1]).toBe("/docs/telemetry/docker-swarm");
      expect(urls.indexOf("/docs/telemetry/proxmox")).toBeLessThan(index);
    });

    it("uses the product's titles", (): void => {
      const titles: Array<string> = [
        ...navGroup("Infrastructure Monitors").links,
        ...navGroup("Infrastructure Agents").links,
      ].map((link: NavLink): string => {
        return link.title;
      });

      expect(titles).toEqual(
        expect.arrayContaining(["VMware Monitor", "VMware Agent"]),
      );
    });

    it("resolves every Infrastructure Monitors- and Infrastructure Agents-group URL to an English page on disk", (): void => {
      for (const link of [
        ...navGroup("Infrastructure Monitors").links,
        ...navGroup("Infrastructure Agents").links,
      ]) {
        expect({
          url: link.url,
          exists: fs.existsSync(pageFile("en", link.url.replace("/docs/", ""))),
        }).toEqual({ url: link.url, exists: true });
      }
    });
  });

  describe("monitor page", (): void => {
    it("lists every metric in the catalog in its category's table, with the catalog's unit", (): void => {
      const markdown: string = readPage(MONITOR_PAGE);
      const catalog: string = section(markdown, "## Collected Metrics");
      const rows: Map<string, string> = metricTableRows(catalog);
      const metrics: Array<VMwareMetricDefinition> = getAllVMwareMetrics();

      expect(metrics.length).toBeGreaterThan(0);

      for (const metric of metrics) {
        const row: string | undefined = rows.get(metric.metricName);

        expect({ metric: metric.metricName, listed: Boolean(row) }).toEqual({
          metric: metric.metricName,
          listed: true,
        });
        expect(row).toContain(`\`${metric.unit}\``);
      }
    });

    it("lists nothing the catalog does not ship", (): void => {
      const catalog: string = section(
        readPage(MONITOR_PAGE),
        "## Collected Metrics",
      );
      const shipped: Set<string> = new Set<string>(
        getAllVMwareMetrics().map((metric: VMwareMetricDefinition): string => {
          return metric.metricName;
        }),
      );

      for (const name of metricTableRows(catalog).keys()) {
        expect({ name, shipped: shipped.has(name) }).toEqual({
          name,
          shipped: true,
        });
      }
    });

    it("has one metric table per catalog category, in catalog order", (): void => {
      const catalog: string = section(
        readPage(MONITOR_PAGE),
        "## Collected Metrics",
      );
      const headings: Array<string> = catalog
        .split("\n")
        .filter((line: string): boolean => {
          return line.startsWith("### ");
        })
        .map((line: string): string => {
          return line.replace(/^### /, "");
        });

      /* "Host (ESXi)" carries a qualifier; the rest are the category names. */
      const normalized: Array<string> = headings.map(
        (heading: string): string => {
          return heading.replace(/\s*\(.*\)$/, "");
        },
      );

      expect(normalized).toEqual(getAllVMwareMetricCategories());
    });

    it("groups each metric under its catalog category", (): void => {
      const catalog: string = section(
        readPage(MONITOR_PAGE),
        "## Collected Metrics",
      );

      for (const category of getAllVMwareMetricCategories()) {
        const heading: string | undefined = catalog
          .split("\n")
          .find((line: string): boolean => {
            return line.startsWith(`### ${category}`);
          });

        expect({ category, heading }).toBeDefined();

        const rows: Map<string, string> = metricTableRows(
          section(catalog, heading as string),
        );

        for (const metric of getAllVMwareMetrics()) {
          expect({
            metric: metric.metricName,
            category,
            listedHere: rows.has(metric.metricName),
          }).toEqual({
            metric: metric.metricName,
            category,
            listedHere: metric.category === category,
          });
        }
      }
    });

    it("lists every alert template by its exact name, with its severity, and states the count", (): void => {
      const markdown: string = readPage(MONITOR_PAGE);
      const templates: Array<VMwareAlertTemplate> =
        getAllVMwareAlertTemplates();
      const table: string = section(markdown, "## Pre-built Alert Templates");

      expect(table).toContain(`OneUptime ships ${templates.length} templates`);

      for (const template of templates) {
        const row: string | undefined = table
          .split("\n")
          .find((line: string): boolean => {
            return line.startsWith(`| ${template.name} `);
          });

        expect({ template: template.name, row }).toBeDefined();
        expect({ template: template.name, listed: Boolean(row) }).toEqual({
          template: template.name,
          listed: true,
        });
        expect(row).toContain(`| ${template.severity} `);
        expect(row).toContain(`| ${template.category} `);
      }
    });

    it("lists no template the registry does not ship", (): void => {
      const table: string = section(
        readPage(MONITOR_PAGE),
        "## Pre-built Alert Templates",
      );
      const shipped: Set<string> = new Set<string>(
        getAllVMwareAlertTemplates().map(
          (template: VMwareAlertTemplate): string => {
            return template.name;
          },
        ),
      );

      const rows: Array<string> = table
        .split("\n")
        .filter((line: string): boolean => {
          return (
            line.startsWith("| ") &&
            !line.startsWith("| Template ") &&
            !line.startsWith("| -")
          );
        })
        .map((line: string): string => {
          return (line.split("|")[1] as string).trim();
        });

      expect(rows.length).toBe(shipped.size);

      for (const name of rows) {
        expect({ name, shipped: shipped.has(name) }).toEqual({
          name,
          shipped: true,
        });
      }
    });

    it("names the metric each template watches", (): void => {
      const table: string = section(
        readPage(MONITOR_PAGE),
        "## Pre-built Alert Templates",
      );

      for (const template of getAllVMwareAlertTemplates()) {
        const row: string = table.split("\n").find((line: string): boolean => {
          return line.startsWith(`| ${template.name} `);
        }) as string;

        /*
         * The template's own description names the metric it is built on
         * (e.g. "(vcenter.host.cpu.utilization, one incident per host)").
         */
        const metric: string = (
          template.description.match(
            /(?:vcenter|oneuptime\.vmware)\.[a-z_.]+/,
          ) as RegExpMatchArray
        )[0];

        expect({ template: template.name, metric, row }).toBeDefined();
        expect(row).toContain(`\`${metric}\``);
      }
    });

    it("documents the identity attributes, the vCenter scope and the Terraform escape hatch", (): void => {
      const markdown: string = readPage(MONITOR_PAGE);

      for (const key of VMwareVCenterNameLabelKeys) {
        expect(markdown).toContain(`\`${key}\``);
      }

      for (const attribute of [
        "resource.vcenter.datacenter.name",
        "resource.vcenter.cluster.name",
        "resource.vcenter.host.name",
        "resource.vcenter.vm.name",
        "resource.vcenter.datastore.name",
        "resource.vcenter.resource_pool.inventory_path",
      ]) {
        expect(markdown).toContain(`\`${attribute}\``);
      }

      expect(markdown).toContain("`vmware_monitor`");
      expect(markdown).toContain("`vmwareMonitor`");
      expect(markdown).toContain("`vcenterIdentifier`");
      expect(markdown).toContain("](/docs/terraform/monitor-steps)");
    });
  });

  describe("telemetry page", (): void => {
    it("documents every environment variable the agent's docker-compose.yml passes, and every container's name, and nothing else", (): void => {
      const table: string = section(
        readPage(TELEMETRY_PAGE),
        "## Environment variables",
      );
      const documented: Array<string> = table
        .split("\n")
        .map((line: string): string | null => {
          const match: RegExpMatchArray | null = line.match(
            /^\|\s*`([A-Z][A-Z0-9_]+)`\s*\|/,
          );
          return match ? (match[1] as string) : null;
        })
        .filter((name: string | null): name is string => {
          return name !== null;
        });

      expect(documented.sort()).toEqual(
        [
          ...composeEnvironmentVariables(),
          ...composeContainerNameVariables(),
        ].sort(),
      );
    });

    it("uses the same .env example the compose quick start and the E2E spec expect", (): void => {
      // The Docker Compose tab of "Install and start the agent".
      const quickStart: string = tabPanel(
        readPage(TELEMETRY_PAGE),
        "Docker Compose",
      );

      for (const name of composeEnvironmentVariables()) {
        expect(quickStart).toContain(`${name}=`);
      }

      expect(quickStart).toContain("VMWARE_VCENTER_NAME=my-vcenter");
      expect(quickStart).toContain("docker compose up -d");
    });

    it("downloads the compose files from the reader's OneUptime, as the upgrade dialog does", (): void => {
      const quickStart: string = tabPanel(
        readPage(TELEMETRY_PAGE),
        "Docker Compose",
      );

      expect(quickStart).toContain(
        "```bash\nmkdir oneuptime-vmware-agent && cd oneuptime-vmware-agent\n" +
          getVMwareAgentDownloadCommand(DOCS_ONEUPTIME_URL) +
          "\n```",
      );
      expect(quickStart).not.toContain("github");
    });

    it("names the discovery attribute, the agent paths and the read-only role", (): void => {
      const markdown: string = readPage(TELEMETRY_PAGE);

      expect(markdown).toContain("`vmware.vcenter.name`");
      expect(markdown).toContain("`/opt/oneuptime-vmware-agent`");
      expect(markdown).toContain("oneuptime-vmware-agent");
      expect(markdown).toContain(
        "curl -fsSL https://oneuptime.com/install/vmware-agent -o install.sh",
      );
      expect(markdown).toContain(
        "curl -fsSL https://oneuptime.com/install/vmware-agent/troubleshoot.sh -o troubleshoot.sh",
      );
      expect(markdown).toContain("**Read-Only**");
      expect(markdown).toContain("Propagate to children");
      expect(markdown).toContain("/otlp/v1/validate");
      expect(markdown).toContain("Telemetry & APM → Ingestion Keys");
    });

    it("lists the identity resource attributes and the collected metric families", (): void => {
      const collected: string = section(
        readPage(TELEMETRY_PAGE),
        "## What the agent collects",
      );

      for (const attribute of [
        "vcenter.datacenter.name",
        "vcenter.cluster.name",
        "vcenter.host.name",
        "vcenter.vm.name",
        "vcenter.vm.id",
        "vcenter.datastore.name",
        "vcenter.resource_pool.inventory_path",
        "vcenter.vm_template.name",
      ]) {
        expect(collected).toContain(`\`${attribute}\``);
      }

      /*
       * Every catalog metric family (the `vcenter.<object>.<signal>` head)
       * must be named on the install guide's what-gets-collected table.
       */
      const heads: Set<string> = new Set<string>(
        getAllVMwareMetrics().map((metric: VMwareMetricDefinition): string => {
          return metric.metricName.split(".").slice(0, 3).join(".");
        }),
      );

      for (const head of heads) {
        expect({ head, named: collected.includes(head) }).toEqual({
          head,
          named: true,
        });
      }
    });

    it("explains the VM power-state inference and the syslog option", (): void => {
      const markdown: string = readPage(TELEMETRY_PAGE);

      expect(markdown).toContain("### VM power state");
      expect(markdown).toContain("send_batch_max_size");
      expect(markdown).toContain("## Optional — Ship ESXi syslog");
      expect(markdown).toContain("Syslog.global.logHost");
      expect(markdown).toContain("5514");
    });

    it("gives the real Docker Compose .env quoting rule and only promises what install.sh does", (): void => {
      const markdown: string = readPage(TELEMETRY_PAGE);
      const readme: string = fs.readFileSync(
        path.join(AGENT_DIR, "README.md"),
        "utf8",
      );
      const installScript: string = fs.readFileSync(
        path.join(AGENT_DIR, "install.sh"),
        "utf8",
      );
      const doctorScript: string = fs.readFileSync(
        path.join(AGENT_DIR, "troubleshoot.sh"),
        "utf8",
      );

      for (const text of [markdown, readme]) {
        /*
         * Compose v2 strips quotes, interpolates $VAR in unquoted and
         * double-quoted values and treats " #" as a comment: single quotes
         * are the only literal form. Telling users to drop them steers
         * them away from the one fix for a password containing $ or #.
         */
        expect(text).not.toContain("without quotes");
        expect(text).not.toContain("quotes included");
        expect(text).toContain("`VCENTER_PASSWORD='p@ss$word'`");
        expect(text).toContain("single-quoted");

        /* The Upgrading section may only promise what install.sh does. */
        expect(text).not.toContain("keeps your `.env`");
        expect(text).toContain("reuses every value in your existing `.env`");
      }

      expect(doctorScript).not.toContain("(no quotes)");

      /* install.sh quotes every user-supplied value for Compose ... */
      expect(installScript).toContain("compose_env_quote() {");
      for (const name of [
        "ONEUPTIME_URL",
        "ONEUPTIME_INGESTION_KEY",
        "VMWARE_VCENTER_NAME",
        "VCENTER_ENDPOINT",
        "VCENTER_USERNAME",
        "VCENTER_PASSWORD",
      ]) {
        expect(installScript).toContain(
          `${name}=$(compose_env_quote "$${name}")`,
        );
      }
      expect(installScript).not.toMatch(
        /^VCENTER_PASSWORD=\$VCENTER_PASSWORD$/m,
      );

      /* ... and reuses an existing .env on a re-run instead of re-prompting. */
      expect(installScript).toContain('if [ -f "$ENV_FILE" ]; then');
      expect(installScript).toContain("dotenv_get() {");
      expect(installScript).toContain(
        'printf -v "$name" \'%s\' "$(dotenv_get "$name" "$ENV_FILE")"',
      );
    });

    it("documents the install without Docker with the setup guide's own commands, in order", (): void => {
      const part: string = installWithoutDocker(readPage(TELEMETRY_PAGE));
      const blocks: Array<string> = [
        bashBlock(getVMwareNativeInstallCommand(DOCS_ONEUPTIME_URL)),
        bashBlock(VMWARE_NATIVE_ENV_FILE_COMMAND),
        bashBlock(
          getVMwareNativeEnvFile({
            oneuptimeUrl: "YOUR_ONEUPTIME_URL",
            apiKey: "YOUR_TELEMETRY_INGESTION_TOKEN",
            vcenterName: "my-vcenter",
          }),
        ),
        bashBlock(VMWARE_NATIVE_START_COMMAND),
      ];
      let previous: number = -1;
      for (const block of blocks) {
        const at: number = part.indexOf(block);
        expect({ block, found: at > previous }).toEqual({
          block,
          found: true,
        });
        previous = at;
      }
      expect(codeBlocks(part)).toHaveLength(blocks.length);
    });

    it("installs without Docker the collector release the agent's files pin", (): void => {
      const compose: string = fs.readFileSync(
        path.join(AGENT_DIR, "docker-compose.yml"),
        "utf8",
      );
      const pin: string = (
        compose.match(
          /image: otel\/opentelemetry-collector-contrib:(\d+\.\d+\.\d+)/,
        ) as RegExpMatchArray
      )[1] as string;
      expect(pin).toBe(VMWARE_AGENT_COLLECTOR_VERSION);

      // The install, and the upgrade again: both download the pin.
      const markdown: string = readPage(TELEMETRY_PAGE);
      const pins: Array<string> = Array.from(
        markdown.matchAll(/^VERSION=(\S+)\s/gm),
      ).map((match: RegExpMatchArray): string => {
        return match[1] as string;
      });
      expect(pins).toEqual([pin, pin]);
    });

    it("the .env of the install without Docker sets exactly what the collector reads, as systemd reads it", (): void => {
      const part: string = installWithoutDocker(readPage(TELEMETRY_PAGE));
      const env: string = codeBlocks(part).find((block: string): boolean => {
        return block.startsWith("ONEUPTIME_URL=");
      }) as string;
      // As systemd 255 and systemd 239 (RHEL 8) read it.
      for (const legacy of [false, true]) {
        const variables: Map<string, string> = parseSystemdEnvironmentFile(
          env,
          { legacy },
        );

        expect(Array.from(variables.keys()).sort()).toEqual(
          composeEnvironmentVariables().sort(),
        );
        expect(variables.get("VCENTER_USERNAME")).toBe(
          "oneuptime@vsphere.local",
        );
        expect(variables.get("VCENTER_PASSWORD")).toBe("a-strong-password");
      }
      expect(env).toContain('VCENTER_PASSWORD="a-strong-password"');
      expect(part).toContain('`DOMAIN\\user` is `"DOMAIN\\\\user"`');
      expect(part).toContain(
        "older ones (RHEL 8's, for one) drop a backslash even inside single quotes",
      );
    });

    it("links the systemd unit the agent ships, and upgrades and uninstalls without Docker as the guide does", (): void => {
      const markdown: string = readPage(TELEMETRY_PAGE);

      expect(markdown).toContain(
        `(https://oneuptime.com/install/vmware-agent/${VMWARE_AGENT_NATIVE_UNIT_FILE})`,
      );
      expect(
        fs.existsSync(path.join(AGENT_DIR, VMWARE_AGENT_NATIVE_UNIT_FILE)),
      ).toBe(true);
      expect(section(markdown, "## Upgrading the agent")).toContain(
        bashBlock(getVMwareNativeUpgradeCommand(DOCS_ONEUPTIME_URL)),
      );
      expect(section(markdown, "## Uninstalling the agent")).toContain(
        bashBlock(VMWARE_NATIVE_UNINSTALL_COMMAND),
      );
      expect(section(markdown, "### Verify the installation")).toContain(
        bashBlock(
          `${VMWARE_NATIVE_STATUS_COMMAND}\n${VMWARE_NATIVE_LOGS_COMMAND}`,
        ),
      );
    });

    it("troubleshoots the install without Docker with what it has: the journal, curl and the collector's own counters", (): void => {
      const part: string = detailsBody(
        readPage(TELEMETRY_PAGE),
        "Installed without Docker",
      );

      // troubleshoot.sh probes from the agent container, so it cannot help here.
      expect(part).toContain("The diagnostic script needs Docker.");
      expect(part).not.toContain("bash troubleshoot.sh");
      expect(part).toContain(
        `curl -s ${VMWARE_AGENT_NATIVE_SELF_METRICS_URL} | grep -E`,
      );
      expect(part).toContain("`Failed with result 'resources'`");
      expect(part).toContain(`\`${VMWARE_AGENT_NATIVE_ENV_FILE}\``);
      expect(part).toContain("`update-ca-certificates`");
      expect(part).toContain("`update-ca-trust`");
    });

    it("says the install without Docker has no AI agent, and never promises one", (): void => {
      const markdown: string = readPage(TELEMETRY_PAGE);
      const part: string = installWithoutDocker(markdown);

      expect(part).toContain(
        "the [AI agent](#ai-agent) ships only as a container image",
      );
      expect(part).not.toContain("AI investigations are on");
      expect(section(markdown, "## AI agent")).toContain(
        "`docker compose up -d oneuptime-vmware-ai-agent` (not the collector, which already runs)",
      );
    });

    it("keeps the agent README's install without Docker the docs' own", (): void => {
      const readme: string = fs.readFileSync(
        path.join(AGENT_DIR, "README.md"),
        "utf8",
      );

      for (const block of [
        bashBlock(getVMwareNativeInstallCommand(DOCS_ONEUPTIME_URL)),
        bashBlock(VMWARE_NATIVE_ENV_FILE_COMMAND),
        bashBlock(
          getVMwareNativeEnvFile({
            oneuptimeUrl: "https://oneuptime.com",
            apiKey: "your-telemetry-ingestion-key",
            vcenterName: "prod-vcenter",
          }),
        ),
        bashBlock(VMWARE_NATIVE_START_COMMAND),
        bashBlock(getVMwareNativeUpgradeCommand(DOCS_ONEUPTIME_URL)),
        bashBlock(VMWARE_NATIVE_UNINSTALL_COMMAND),
      ]) {
        expect({ block, inReadme: readme.includes(block) }).toEqual({
          block,
          inReadme: true,
        });
      }
      expect(readme).toContain("## Quick Start — Without Docker");
      expect(readme).toContain("### Installed without Docker");
    });

    it("matches the agent config it documents", (): void => {
      const config: string = fs.readFileSync(
        path.join(AGENT_DIR, "otel-collector-config.yaml"),
        "utf8",
      );
      const markdown: string = readPage(TELEMETRY_PAGE);

      /* The metrics the guide says are off by default must really be optional in the config. */
      for (const optional of [
        "vcenter.vm.cpu.time",
        "vcenter.vm.memory.granted",
        "vcenter.host.memory.active",
        "vcenter.host.memory.ballooned",
        "vcenter.host.memory.granted",
        "vcenter.vm.network.broadcast.packet.rate",
        "vcenter.vm.network.multicast.packet.rate",
      ]) {
        expect(config).toContain(optional);
        expect(markdown).toContain(optional);
      }

      expect(config).toContain("vcenter.host.memory.capacity:");
      expect(markdown).toContain("`vcenter.host.memory.capacity`");
      expect(config).toContain("vmware.vcenter.name");
      expect(config).toContain("5514");
    });
  });

  describe("translations", (): void => {
    it("ship both pages in every language", (): void => {
      for (const { language, page } of TRANSLATED_PAGES) {
        expect({
          language,
          page,
          exists: fs.existsSync(pageFile(language, page)),
        }).toEqual({ language, page, exists: true });
      }
    });

    it("keep every backticked identifier, in order", (): void => {
      for (const { language, page } of TRANSLATED_PAGES) {
        expect({
          language,
          page,
          identifiers: backtickedIdentifiers(readPage(page, language)),
        }).toEqual({
          language,
          page,
          identifiers: backtickedIdentifiers(readPage(page)),
        });
      }
    });

    it("keep every code block byte-identical, and every diagram's skeleton", (): void => {
      for (const { language, page } of TRANSLATED_PAGES) {
        expect({
          language,
          page,
          blocks: codeBlocks(readPage(page, language), {
            diagramsBySkeleton: true,
          }),
        }).toEqual({
          language,
          page,
          blocks: codeBlocks(readPage(page), { diagramsBySkeleton: true }),
        });
      }
    });

    it("keep the same heading structure, table row counts and line count", (): void => {
      for (const { language, page } of TRANSLATED_PAGES) {
        const english: Array<string> = readPage(page).split("\n");
        const translated: Array<string> = readPage(page, language).split("\n");

        expect({ language, page, lines: translated.length }).toEqual({
          language,
          page,
          lines: english.length,
        });

        const shape: (lines: Array<string>) => Array<string> = (
          lines: Array<string>,
        ): Array<string> => {
          return lines.map((line: string): string => {
            const heading: RegExpMatchArray | null = line.match(/^(#{1,6})\s/);
            if (heading) {
              return heading[1] as string;
            }
            if (line.startsWith("|")) {
              return "|";
            }
            if (FENCE_LINE.test(line)) {
              return "```";
            }
            return "";
          });
        };

        expect(shape(translated)).toEqual(shape(english));
      }
    });

    it("keep every alert template name untranslated so the picker and the docs agree", (): void => {
      for (const language of MONITOR_PAGE_LANGUAGES) {
        const markdown: string = readPage(MONITOR_PAGE, language);

        for (const template of getAllVMwareAlertTemplates()) {
          expect({
            language,
            template: template.name,
            present: markdown.includes(`| ${template.name} `),
          }).toEqual({ language, template: template.name, present: true });
        }
      }
    });

    it("mention the reserved vCenter attribute and the Terraform escape hatch where English does", (): void => {
      for (const language of ["en", ...ESCAPE_HATCH_LANGUAGES]) {
        expect(readPage("monitor/custom-code-monitor", language)).toContain(
          "`vmware.vcenter.name`",
        );
        expect(readPage("terraform/monitor-steps", language)).toContain(
          "`vmware_monitor`",
        );
      }
    });
  });

  describe("terraform provider", (): void => {
    it("registers the vmware_monitor escape hatch on the MonitorStep key the Common layer defines", (): void => {
      const source: string = fs.readFileSync(
        path.join(
          REPO_ROOT,
          "Scripts/TerraformProvider/StaticFiles/monitorsteps.go",
        ),
        "utf8",
      );

      expect(source).toContain('{"vmware_monitor", "vmwareMonitor"},');
      expect(source).toMatch(/"vmware_monitor":\s+"Raw JSON escape hatch/);
    });
  });
});
