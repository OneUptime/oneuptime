import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { escapeRegExp } from "Common/Utils/RegExpEscape";

/*
 * The OneUptime Health screens that ship in the enterprise Admin Dashboard
 * plugin, checked against the core they plug into.
 *
 * The screens call the health API by hand-typed paths, and core's page shells
 * render them by plugin key; neither half fails loudly when it drifts (a 404
 * shows as a generic error, a missing key as an upsell on the Enterprise
 * Edition). Every path they call is served by the enterprise module's
 * admin-health router (ee/Server/AdminHealth), and core keeps a 402 fallback
 * for it. The core side of this wiring is pinned in
 * packages/App/Tests/AdminDashboard/TelemetryHealthPageWiring.test.ts.
 *
 * Source text is read rather than imported for the wiring pins (the screens
 * render React and pull in Common/UI); comments are stripped first so prose
 * cannot satisfy an assertion about code.
 */

const EE_DIR: string = path.resolve(__dirname, "..", "..", "..");
const HEALTH_DIR: string = path.join(EE_DIR, "AdminDashboard", "Health");
const REPOSITORY_ROOT: string = path.resolve(EE_DIR, "..");
const CORE_PLUGIN_CONTRACT: string = path.join(
  REPOSITORY_ROOT,
  "packages/App/FeatureSet/AdminDashboard/src/Enterprise/EnterprisePlugins.ts",
);
const EE_RUST_GOVERNANCE_API: string = path.join(
  EE_DIR,
  "Rust/ou-ee/src/governance.rs",
);
const EE_RUST_PG_GOVERNANCE_API: string = path.join(
  EE_DIR,
  "Rust/ou-ee/src/pg_governance.rs",
);

const stripComments: (source: string) => string = (source: string): string => {
  return source
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .replace(/(^|[^:])\/\/[^\n]*/g, "$1");
};

const readHealthSource: (file: string) => string = (file: string): string => {
  return stripComments(fs.readFileSync(path.join(HEALTH_DIR, file), "utf8"));
};

const healthFiles: () => Array<string> = (): Array<string> => {
  return fs.readdirSync(HEALTH_DIR).filter((file: string): boolean => {
    return file.endsWith(".ts") || file.endsWith(".tsx");
  });
};

// The static tail of every "/admin/health/..." URL a screen builds.
const API_PATH_PATTERN: RegExp = /["`]\/admin\/health(\/[^"`$]*)/g;

// A core Health page imported through the admin-dashboard specifier.
const CORE_HEALTH_PAGE_IMPORT: RegExp =
  /@oneuptime\/admin-dashboard\/Pages\/Health\//;

// Any relative import that climbs out of the screen's own directory.
const RELATIVE_IMPORT: RegExp = /from "\.\.\//;

const PLUGIN_ENTRIES: Array<{ key: string; module: string }> = [
  { key: "HealthOverview", module: "./Overview" },
  { key: "HealthQueues", module: "./Queues" },
  { key: "HealthPostgres", module: "./Postgres" },
  { key: "HealthRedis", module: "./Redis" },
  { key: "HealthTelemetry", module: "./Telemetry" },
  { key: "HealthQueryConsole", module: "./QueryConsole" },
  { key: "HealthClickhouseCluster", module: "./ClickhouseCluster" },
];

describe("the Health plugin object", () => {
  const pluginsSource: string = readHealthSource("Plugins.ts");

  test.each(PLUGIN_ENTRIES)(
    "$key is a lazy import of $module",
    (entry: { key: string; module: string }) => {
      expect(pluginsSource).toMatch(
        new RegExp(
          `${entry.key}: React\\.lazy\\(\\(\\) => \\{\\s*return import\\("${escapeRegExp(entry.module)}"\\);`,
        ),
      );
      expect(
        fs.existsSync(path.join(HEALTH_DIR, `${entry.module.slice(2)}.tsx`)),
      ).toBe(true);
    },
  );

  /*
   * The instance log is the audit trail of ClickHouse capacity notifications
   * and pruning, which are Community features: core renders it on every
   * edition, so the plugin must not replace it.
   */
  test("does not provide the instance log", () => {
    expect(pluginsSource).not.toMatch(/HealthInstanceLogs:/);
  });

  // No core shell reads a plugin for it, so the contract has no key for it.
  test("core's plugin contract has no instance-log key to fill in", () => {
    const contractSource: string = stripComments(
      fs.readFileSync(CORE_PLUGIN_CONTRACT, "utf8"),
    );

    expect(contractSource).not.toContain("HealthInstanceLogs");
    expect(contractSource).toContain("HealthOverview?:");
  });

  /*
   * The diagnostic logs are core's on every edition (#12830): the support
   * bundle every edition downloads carries the same lines, so neither the
   * plugin nor the contract has them.
   */
  test("does not provide the diagnostic logs, and the contract has no key for them", () => {
    const contractSource: string = stripComments(
      fs.readFileSync(CORE_PLUGIN_CONTRACT, "utf8"),
    );

    expect(pluginsSource).not.toMatch(/HealthLogs:/);
    expect(contractSource).not.toContain("HealthLogs");
    expect(fs.existsSync(path.join(HEALTH_DIR, "DiagnosticLogs.tsx"))).toBe(
      false,
    );
  });

  test("is assembled into the Admin Dashboard plugin", () => {
    const indexSource: string = stripComments(
      fs.readFileSync(path.join(EE_DIR, "AdminDashboard", "Index.tsx"), "utf8"),
    );

    expect(indexSource).toContain(
      'import HealthPlugins from "./Health/Plugins"',
    );
    expect(indexSource).toContain("...HealthPlugins");
  });
});

describe("the Health screens render content only", () => {
  /*
   * Core's shells keep the Health layout (breadcrumbs, side menu) around the
   * plugin. A screen that wrapped itself in HealthPage again would render the
   * menu twice; one that imported a core shell would re-enter the plugin door
   * while the Enterprise bundle is still loading.
   */
  test.each(PLUGIN_ENTRIES)(
    "$module does not wrap itself in the Health layout",
    (entry: { key: string; module: string }) => {
      const source: string = readHealthSource(`${entry.module.slice(2)}.tsx`);

      expect(source).not.toContain("<HealthPage");
      expect(source).not.toContain("Pages/Health/HealthPage");
    },
  );

  test("no screen imports a core Health shell or the plugin door", () => {
    for (const file of healthFiles()) {
      const source: string = readHealthSource(file);

      expect({
        file,
        importsCoreHealthPage: CORE_HEALTH_PAGE_IMPORT.test(source),
        importsPluginDoor: source.includes("Enterprise/Plugins"),
      }).toEqual({
        file,
        importsCoreHealthPage: false,
        importsPluginDoor: false,
      });
    }
  });

  test("no screen reaches core through a relative path", () => {
    for (const file of healthFiles()) {
      const source: string = readHealthSource(file);

      expect({ file, relativeCore: RELATIVE_IMPORT.test(source) }).toEqual({
        file,
        relativeCore: false,
      });
    }
  });
});

describe("every health API path a screen calls is served", () => {
  const governanceApi: string = stripComments(
    fs.readFileSync(EE_RUST_GOVERNANCE_API, "utf8"),
  );
  const pgGovernanceApi: string = stripComments(
    fs.readFileSync(EE_RUST_PG_GOVERNANCE_API, "utf8"),
  );

  const calledPaths: Array<{ file: string; apiPath: string }> = [];

  for (const file of healthFiles()) {
    for (const match of readHealthSource(file).matchAll(API_PATH_PATTERN)) {
      calledPaths.push({ file, apiPath: match[1] as string });
    }
  }

  test("the screens call the API at all (the pattern still matches)", () => {
    expect(calledPaths.length).toBeGreaterThanOrEqual(10);
  });

  test.each(calledPaths)(
    "$file calls $apiPath",
    (called: { file: string; apiPath: string }) => {
      if (called.apiPath === "/query/") {
        // `/admin/health/query/${engine}`: served by the enterprise Rust governance router.
        expect(governanceApi).toContain('"/query/{engine}"');
        expect(pgGovernanceApi).toContain('"/query/{engine}"');
        return;
      }

      if (called.apiPath === "/postgres-activity") {
        // Companion endpoint for the PostgreSQL cluster page (served alongside /postgres-cluster).
        expect(governanceApi).toContain('"/postgres-cluster"');
        expect(pgGovernanceApi).toContain('"/postgres-cluster"');
        return;
      }

      // `/admin/health/queues/${queueName}/failed-jobs`.
      const routePath: string =
        called.apiPath === "/queues/"
          ? "/queues/{queue_name}/failed-jobs"
          : called.apiPath;

      // Served by both the in-memory and PostgreSQL Rust enterprise governance routers.
      expect(governanceApi).toContain(`"${routePath}"`);
      expect(pgGovernanceApi).toContain(`"${routePath}"`);
    },
  );
});

describe("Telemetry", () => {
  const telemetrySource: string = readHealthSource("Telemetry.tsx");

  test("renders both views as tabs", () => {
    expect(telemetrySource).toContain("<TelemetryIngestionBySignal />");
    expect(telemetrySource).toContain("<TelemetryIngestionByProject />");
    expect(telemetrySource).toContain("<Tabs");
    expect(telemetrySource).toMatch(/name:\s*"By signal"/);
    expect(telemetrySource).toMatch(/name:\s*"By project"/);
  });

  test("the by-signal card calls the by-signal route", () => {
    expect(readHealthSource("TelemetryIngestionBySignal.tsx")).toContain(
      '"/admin/health/clickhouse-telemetry-ingestion"',
    );
  });

  test("the by-project card calls the by-project route", () => {
    expect(readHealthSource("TelemetryIngestionByProject.tsx")).toContain(
      '"/admin/health/clickhouse-telemetry-ingestion-by-project"',
    );
  });
});

describe("the live overview", () => {
  const overviewSource: string = readHealthSource("Overview.tsx");

  /*
   * The side menu is the way to every Health page: a grid of shortcuts here
   * repeated it (#12795). The tiles link only their own datastore's page.
   */
  test("links no page the side menu lists, enterprise or every-edition", () => {
    for (const page of [
      "HEALTH_TELEMETRY",
      "HEALTH_QUERY",
      "HEALTH_LOGS",
      "HEALTH_MIGRATIONS",
      "HEALTH_SUPPORT_BUNDLE",
      "HEALTH_PROBES",
      "HEALTH_INSTANCE_LOGS",
    ]) {
      expect({
        page,
        linked: overviewSource.includes(`route(PageMap.${page})`),
      }).toEqual({ page, linked: false });
    }
  });

  test("reads the licensed overview endpoint", () => {
    expect(overviewSource).toContain('"/admin/health/overview"');
  });
});
