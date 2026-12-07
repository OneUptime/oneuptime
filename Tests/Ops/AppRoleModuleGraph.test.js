"use strict";

/**
 * What a process of each App role loads (#12136).
 *
 * Every tier of OneUptime's server runs the App image, and its APP_ROLE says
 * which feature sets it starts (packages/App/Utils/AppRole.ts). App/Index.ts
 * imported all twelve with the rest of the file, so every process loaded
 * them before it read its role: an ingest pod, scaled out when telemetry
 * spikes, loaded the API, the docs, MCP's tools and every worker job too,
 * and kept them in its heap. Now Index.ts imports each feature set where
 * init() starts it (`await import("./FeatureSet/<Name>/Index")`), and a
 * process loads only what its role starts.
 *
 * This walks the App's imports with esbuild, as the image's prune walk does
 * (Scripts/Docker/PruneUnreachablePackages.js), and stops at each import():
 * first what App/Index.ts reaches with no feature set started, then, for each
 * role, with the modules Index.ts imports for that role too. It checks that
 *
 *   - Index.ts imports no feature set before init() starts it, and imports
 *     each one in the branch that starts it;
 *   - an ingest or telemetry writer process loads none of the docs, the API
 *     reference, MCP, the frontends, sign-in or the workers' jobs;
 *   - a worker loads its jobs, workflows and runbooks and the telemetry
 *     queues' consumers, and none of the HTTP API, MCP, the frontends,
 *     sign-in, the docs' routes or the telemetry routes;
 *   - a critical worker (#12914) loads the workers' jobs, the telemetry
 *     queues' consumers and the hooks of Notification and Runbook its jobs
 *     need, and none of the workflows, the Runbook feature set, the HTTP
 *     API, MCP, the frontends, sign-in, the docs' routes or the telemetry
 *     routes;
 *   - a status page process loads the frontends, sign-in and the API, and
 *     none of the docs, MCP, the workers' jobs or the telemetry routes;
 *   - no role loads the schema migrations' list: every process waits on
 *     their names, and only the migrate job, or a process that applies them
 *     as it starts, loads them, where SchemaMigrationRunner applies them
 *     (#12145);
 *   - and the prune walk, which follows import(), still reaches every
 *     feature set, so the image keeps the packages each one needs, and the
 *     schema migrations, which a process that applies them loads.
 *
 * Only the program's own files are walked (App and Common): packages are
 * left out, as they are the same whichever role loads them.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const esbuild = require("esbuild");
const ts = require("typescript");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const APP_DIR = path.join(REPO_ROOT, "packages", "App");
const COMMON_DIR = path.join(REPO_ROOT, "packages", "Common");
const INDEX = path.join(APP_DIR, "Index.ts");

// Each feature set's name in AppRole, and its folder under App/FeatureSet.
const FEATURE_SET_FOLDERS = {
  identity: "Identity",
  notification: "Notification",
  "base-api": "BaseAPI",
  mcp: "MCP",
  frontend: "Frontend",
  docs: "Docs",
  install: "Install",
  "api-reference": "APIReference",
  workers: "Workers",
  telemetry: "Telemetry",
  workflow: "Workflow",
  runbook: "Runbook",
};

/*
 * What Index.ts imports besides the feature sets, and when: Notification's
 * process hooks, Runbook's and the docs reader where the jobs run without
 * those feature sets (AppRole.needsNotificationHooks,
 * AppRole.needsRunbookHooks, AppRole.needsDocsReader), and the telemetry
 * queues' consumers wherever queue workers run.
 */
const NOTIFICATION_HOOKS = "./FeatureSet/Notification/ProcessHooks";
const RUNBOOK_HOOKS = "./FeatureSet/Runbook/ProcessHooks";
const DOCS_READER = "./FeatureSet/Docs/Utils/AIDocsReader";
const DOCS_FEEDBACK_STORE = "./FeatureSet/Docs/Utils/DocsFeedbackStore";
const TELEMETRY_CONSUMERS =
  "./FeatureSet/Telemetry/Jobs/TelemetryIngest/ProcessTelemetry";

/*
 * Each role as its tier runs it: whether its processes run queue workers
 * (DISABLE_QUEUE_WORKERS is "true" on the Helm chart's ingest, telemetry
 * writer and app-beside-a-worker pods, and "false" on the worker's).
 */
const ROLE_TIERS = {
  all: { queueWorkers: true },
  ingest: { queueWorkers: false },
  "telemetry-writer": { queueWorkers: false },
  "status-page": { queueWorkers: false },
  worker: { queueWorkers: true },
  "critical-worker": { queueWorkers: true },
};

const NOT_CODE =
  /\.(node|css|scss|sass|less|svg|png|jpe?g|gif|webp|ico|woff2?|ttf|eot|otf|md|txt|html|hbs|ejs|proto|wasm)$/i;

/*
 * The program's own files App/Index.ts reaches, and what each imports, by
 * kind: import() is followed, as the image's prune walk follows it, so the
 * graph holds every file any role loads. Built once, then walked for each
 * role.
 */
async function buildImportGraph() {
  const outdir = fs.mkdtempSync(path.join(os.tmpdir(), "app-role-graph-"));
  try {
    const result = await esbuild.build({
      entryPoints: [INDEX],
      absWorkingDir: APP_DIR,
      bundle: true,
      write: false,
      platform: "node",
      format: "cjs",
      metafile: true,
      logLevel: "silent",
      outdir,
      plugins: [
        {
          name: "own-files",
          setup(build) {
            build.onResolve({ filter: /.*/ }, async (args) => {
              if (args.kind === "entry-point") {
                return undefined;
              }
              if (NOT_CODE.test(args.path)) {
                return { path: args.path, external: true };
              }
              // Common, as App/node_modules/Common links it.
              if (args.path === "Common" || args.path.startsWith("Common/")) {
                return build.resolve(
                  path.join(COMMON_DIR, args.path.slice("Common".length)),
                  { kind: args.kind, resolveDir: args.resolveDir },
                );
              }
              if (args.path.startsWith(".") || path.isAbsolute(args.path)) {
                return undefined;
              }
              // A package: the same whichever role loads it.
              return { path: args.path, external: true };
            });
          },
        },
      ],
    });

    const graph = new Map();
    for (const [input, info] of Object.entries(result.metafile.inputs)) {
      graph.set(
        repoRelative(input),
        info.imports
          .filter((item) => {
            return !item.external;
          })
          .map((item) => {
            return { file: repoRelative(item.path), kind: item.kind };
          }),
      );
    }
    return graph;
  } finally {
    fs.rmSync(outdir, { recursive: true, force: true });
  }
}

// A path esbuild reports, from the repository's root.
function repoRelative(input) {
  return path
    .relative(REPO_ROOT, path.resolve(APP_DIR, input))
    .split(path.sep)
    .join("/");
}

let importGraph = null;

function graphOfApp() {
  if (!importGraph) {
    importGraph = buildImportGraph();
  }
  return importGraph;
}

/*
 * The files a process loads from these entries. followImports: whether an
 * import() is followed, as the prune walk follows it, or stops the walk, as
 * a process that never runs that branch never loads it.
 */
function reachedFrom(graph, entries, followImports) {
  const reached = new Set();
  const pending = entries.map((entry) => {
    return repoRelative(entry);
  });
  while (pending.length > 0) {
    const file = pending.pop();
    if (reached.has(file)) {
      continue;
    }
    reached.add(file);
    for (const edge of graph.get(file) || []) {
      if (edge.kind === "dynamic-import" && !followImports) {
        continue;
      }
      pending.push(edge.file);
    }
  }
  return reached;
}

function appFile(specifier) {
  return path.join(APP_DIR, `${specifier}.ts`);
}

function repoPath(specifier) {
  return `packages/App/${specifier.replace(/^\.\//, "")}.ts`;
}

/*
 * The roles packages/App/Utils/AppRole.ts gives feature sets of their own
 * (APP_ROLE_FEATURE_SETS, read from its syntax tree), and "all".
 */
function roleFeatureSets() {
  const source = ts.createSourceFile(
    "AppRole.ts",
    fs.readFileSync(path.join(APP_DIR, "Utils", "AppRole.ts"), "utf8"),
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  const [table] = nodesOf(source, (node) => {
    return (
      ts.isVariableDeclaration(node) &&
      node.name.getText(source) === "APP_ROLE_FEATURE_SETS"
    );
  });
  const roles = { all: Object.keys(FEATURE_SET_FOLDERS) };
  for (const property of table.initializer.properties) {
    roles[property.name.text] = property.initializer.elements.map((element) => {
      return element.text;
    });
  }
  return roles;
}

// What a process of this role imports when init() runs.
function importsOf(role) {
  const featureSets = roleFeatureSets()[role];
  const specifiers = featureSets.map((name) => {
    return `./FeatureSet/${FEATURE_SET_FOLDERS[name]}/Index`;
  });
  if (featureSets.includes("docs")) {
    specifiers.push(DOCS_FEEDBACK_STORE);
  }
  if (
    featureSets.includes("workers") &&
    !featureSets.includes("notification")
  ) {
    specifiers.push(NOTIFICATION_HOOKS);
  }
  if (featureSets.includes("workers") && !featureSets.includes("runbook")) {
    specifiers.push(RUNBOOK_HOOKS);
  }
  if (featureSets.includes("workers") && !featureSets.includes("docs")) {
    specifiers.push(DOCS_READER);
  }
  if (ROLE_TIERS[role].queueWorkers) {
    specifiers.push(TELEMETRY_CONSUMERS);
  }
  return specifiers;
}

function parseIndex() {
  return ts.createSourceFile(
    "Index.ts",
    fs.readFileSync(INDEX, "utf8"),
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
}

function nodesOf(root, matches) {
  const found = [];
  const visit = (node) => {
    if (matches(node)) {
      found.push(node);
    }
    ts.forEachChild(node, visit);
  };
  visit(root);
  return found;
}

// The import() specifiers inside a node.
function importsInside(node) {
  return nodesOf(node, (candidate) => {
    return (
      ts.isCallExpression(candidate) &&
      candidate.expression.kind === ts.SyntaxKind.ImportKeyword
    );
  }).map((call) => {
    return call.arguments[0].text;
  });
}

// The `if` whose condition reads exactly so.
function ifOn(source, condition) {
  const found = nodesOf(source, (node) => {
    return (
      ts.isIfStatement(node) && node.expression.getText(source) === condition
    );
  });
  expect({ condition, count: found.length }).toEqual({ condition, count: 1 });
  return found[0];
}

// The files a process of this role loads, once init() has run.
async function reached(role) {
  return reachedFrom(
    await graphOfApp(),
    [INDEX, ...importsOf(role).map(appFile)],
    false,
  );
}

function under(files, prefixes) {
  return Array.from(files)
    .filter((file) => {
      return prefixes.some((prefix) => {
        return file.startsWith(prefix);
      });
    })
    .sort();
}

const FEATURE_SET = "packages/App/FeatureSet/";
const POSTGRES = "packages/Common/Server/Infrastructure/Postgres/";
const SCHEMA_MIGRATIONS = `${POSTGRES}SchemaMigrations/`;

describe("App/Index.ts imports each feature set where it starts it", () => {
  const source = parseIndex();

  test("and none with the rest of the file", () => {
    const staticImports = source.statements
      .filter((statement) => {
        return ts.isImportDeclaration(statement);
      })
      .map((statement) => {
        return statement.moduleSpecifier.text;
      });

    expect(
      staticImports.filter((specifier) => {
        return specifier.startsWith("./FeatureSet/");
      }),
    ).toEqual([]);
  });

  test.each(Object.entries(FEATURE_SET_FOLDERS))(
    "%s, in the branch that starts it",
    (name, folder) => {
      const branch = ifOn(source, `isFeatureSetEnabled("${name}")`);
      expect(importsInside(branch.thenStatement)).toContain(
        `./FeatureSet/${folder}/Index`,
      );
      // Imported nowhere else.
      expect(
        importsInside(source).filter((specifier) => {
          return specifier === `./FeatureSet/${folder}/Index`;
        }),
      ).toHaveLength(1);
    },
  );

  test("Notification's hooks, Runbook's and the docs reader, where the jobs run without those feature sets", () => {
    const notification = ifOn(source, 'isFeatureSetEnabled("notification")');
    const runbook = ifOn(source, 'isFeatureSetEnabled("runbook")');
    const docs = ifOn(source, 'isFeatureSetEnabled("docs")');

    expect(importsInside(notification.elseStatement)).toEqual([
      NOTIFICATION_HOOKS,
    ]);
    expect(notification.elseStatement.expression.getText(source)).toBe(
      "AppRole.needsNotificationHooks(APP_ROLE_SETTINGS)",
    );
    expect(importsInside(runbook.elseStatement)).toEqual([RUNBOOK_HOOKS]);
    expect(runbook.elseStatement.expression.getText(source)).toBe(
      "AppRole.needsRunbookHooks(APP_ROLE_SETTINGS)",
    );
    expect(importsInside(docs.elseStatement)).toEqual([DOCS_READER]);
    expect(docs.elseStatement.expression.getText(source)).toBe(
      "AppRole.needsDocsReader(APP_ROLE_SETTINGS)",
    );
  });

  test("the telemetry queues' consumers, wherever queue workers run", () => {
    const queueWorkers = ifOn(source, "DisableQueueWorkers");

    expect(importsInside(queueWorkers.thenStatement)).toEqual([]);
    expect(importsInside(queueWorkers.elseStatement)).toEqual([
      TELEMETRY_CONSUMERS,
    ]);
  });

  test("and nothing else", () => {
    const expected = [
      ...Object.values(FEATURE_SET_FOLDERS).map((folder) => {
        return `./FeatureSet/${folder}/Index`;
      }),
      NOTIFICATION_HOOKS,
      RUNBOOK_HOOKS,
      DOCS_READER,
      DOCS_FEEDBACK_STORE,
      TELEMETRY_CONSUMERS,
    ].sort();

    expect(importsInside(source).sort()).toEqual(expected);
  });
});

// The build reads every one of the program's files: seconds, not milliseconds.
const BUILD_TIMEOUT = 300000;

afterAll(async () => {
  await esbuild.stop();
});

describe("what each role loads", () => {
  beforeAll(async () => {
    await graphOfApp();
  }, BUILD_TIMEOUT);

  test("the App's entry alone loads no feature set, and none of the workers' jobs", async () => {
    const files = reachedFrom(await graphOfApp(), [INDEX], false);

    expect(
      Object.values(FEATURE_SET_FOLDERS).filter((folder) => {
        return files.has(`${FEATURE_SET}${folder}/Index.ts`);
      }),
    ).toEqual([]);
    expect(under(files, [`${FEATURE_SET}Workers/Jobs/`])).toEqual([]);
  });

  test.each(["ingest", "telemetry-writer"])(
    "%s: Telemetry, and none of the docs, the API reference, MCP, the frontends, sign-in or the workers' jobs",
    async (role) => {
      const files = await reached(role);

      expect(files.has(`${FEATURE_SET}Telemetry/Index.ts`)).toBe(true);
      expect(
        under(
          files,
          [
            "Docs",
            "APIReference",
            "MCP",
            "Frontend",
            "Identity",
            "Install",
            "BaseAPI",
            "Notification",
            "Workflow",
            "Runbook",
            "Workers/Jobs",
            "Telemetry/Jobs",
          ].map((folder) => {
            return `${FEATURE_SET}${folder}/`;
          }),
        ),
      ).toEqual([]);
    },
  );

  test("worker: its jobs, workflows, runbooks and the telemetry consumers, and none of the API, MCP, the frontends, sign-in or the telemetry routes", async () => {
    const files = await reached("worker");

    for (const specifier of [
      "./FeatureSet/Workers/Index",
      "./FeatureSet/Workflow/Index",
      "./FeatureSet/Runbook/Index",
      TELEMETRY_CONSUMERS,
      NOTIFICATION_HOOKS,
      DOCS_READER,
    ]) {
      expect({ specifier, loaded: files.has(repoPath(specifier)) }).toEqual({
        specifier,
        loaded: true,
      });
    }
    expect(
      under(
        files,
        [
          "APIReference/",
          "MCP/",
          "Frontend/",
          "Identity/",
          "Install/",
          "BaseAPI/",
          "Telemetry/API/",
          "Notification/API/",
          "Docs/Index.ts",
        ].map((folder) => {
          return `${FEATURE_SET}${folder}`;
        }),
      ),
    ).toEqual([]);
  });

  /*
   * The critical worker (#12914) works the queues of incidents, paging and
   * the probes' results: the Workers feature set, with Notification's and
   * Runbook's hooks its jobs need - an incident's rules start runbooks, its
   * notifications are written down - and the telemetry queues' consumers
   * (MonitorIngest, TelemetryMonitorEvaluation), and nothing else: neither
   * the workflows nor the Runbook feature set, whose queues the worker
   * keeps.
   */
  test("critical-worker: the workers' jobs, the telemetry consumers and the hooks its jobs need, and none of the workflows, the Runbook feature set, the API, MCP, the frontends, sign-in or the telemetry routes", async () => {
    const files = await reached("critical-worker");

    for (const specifier of [
      "./FeatureSet/Workers/Index",
      TELEMETRY_CONSUMERS,
      NOTIFICATION_HOOKS,
      RUNBOOK_HOOKS,
      DOCS_READER,
    ]) {
      expect({ specifier, loaded: files.has(repoPath(specifier)) }).toEqual({
        specifier,
        loaded: true,
      });
    }
    for (const specifier of [
      "./FeatureSet/Workflow/Index",
      "./FeatureSet/Runbook/Index",
      "./FeatureSet/Notification/Index",
      "./FeatureSet/Telemetry/Index",
    ]) {
      expect({ specifier, loaded: files.has(repoPath(specifier)) }).toEqual({
        specifier,
        loaded: false,
      });
    }
    expect(
      under(
        files,
        [
          "APIReference/",
          "MCP/",
          "Frontend/",
          "Identity/",
          "Install/",
          "BaseAPI/",
          "Telemetry/API/",
          "Notification/API/",
          "Docs/Index.ts",
        ].map((folder) => {
          return `${FEATURE_SET}${folder}`;
        }),
      ),
    ).toEqual([]);
  });

  test("status-page: the frontends, sign-in and the API, and none of the docs, MCP, the workers' jobs or the telemetry routes", async () => {
    const files = await reached("status-page");

    for (const folder of ["Frontend", "Identity", "BaseAPI"]) {
      expect(files.has(`${FEATURE_SET}${folder}/Index.ts`)).toBe(true);
    }
    expect(
      under(
        files,
        [
          "Docs/",
          "APIReference/",
          "MCP/",
          "Install/",
          "Notification/",
          "Workflow/",
          "Runbook/",
          "Workers/Jobs/",
          "Telemetry/API/",
          "Telemetry/Jobs/",
        ].map((folder) => {
          return `${FEATURE_SET}${folder}`;
        }),
      ),
    ).toEqual([]);
  });

  test("all: every feature set, as before", async () => {
    const files = await reached("all");

    for (const folder of Object.values(FEATURE_SET_FOLDERS)) {
      expect({
        folder,
        loaded: files.has(`${FEATURE_SET}${folder}/Index.ts`),
      }).toEqual({ folder, loaded: true });
    }
  });

  /*
   * Over 1,300 modules that a process which never applies them loaded for
   * nothing. It waits on their names (SchemaMigrationWait); the runner
   * loads them with import(), where they are applied. A feature may share a
   * helper with the migration that backfilled its data (the shown images',
   * the SLOs' labels and the incident custom fields' variable keys do): that
   * one migration's module loads, the list does not.
   */
  test.each(Object.keys(ROLE_TIERS))(
    "%s: not the schema migrations' list, and the wait for them",
    async (role) => {
      const files = await reached(role);

      expect(files.has(`${SCHEMA_MIGRATIONS}Index.ts`)).toBe(false);
      expect(under(files, [SCHEMA_MIGRATIONS]).length).toBeLessThan(10);
      expect(files.has(`${POSTGRES}SchemaMigrationWait.ts`)).toBe(true);
      expect(files.has(`${POSTGRES}SchemaMigrationRunner.ts`)).toBe(true);
    },
  );

  test("an ingest process loads a good deal less than one that starts everything", async () => {
    const ingest = await reached("ingest");
    const all = await reached("all");

    // About 7,600 of 9,600 of the program's own modules when this was written.
    expect(ingest.size).toBeLessThan(all.size * 0.9);
  });
});

describe("the image keeps every feature set", () => {
  beforeAll(async () => {
    await graphOfApp();
  }, BUILD_TIMEOUT);

  test("the prune walk, which follows import(), reaches each one and what Index.ts imports beside them", async () => {
    const files = reachedFrom(await graphOfApp(), [INDEX], true);

    for (const specifier of [
      ...Object.values(FEATURE_SET_FOLDERS).map((folder) => {
        return `./FeatureSet/${folder}/Index`;
      }),
      NOTIFICATION_HOOKS,
      RUNBOOK_HOOKS,
      DOCS_READER,
      DOCS_FEEDBACK_STORE,
      TELEMETRY_CONSUMERS,
    ]) {
      expect({ specifier, kept: files.has(repoPath(specifier)) }).toEqual({
        specifier,
        kept: true,
      });
    }
  });

  test("and the schema migrations, which the App applies as it starts where nothing else does (Docker Compose)", async () => {
    const files = reachedFrom(await graphOfApp(), [INDEX], true);
    const migrations = fs
      .readdirSync(path.join(REPO_ROOT, SCHEMA_MIGRATIONS))
      .filter((name) => {
        return /^\d{13}-.*\.ts$/.test(name);
      });

    expect(files.has(`${SCHEMA_MIGRATIONS}Index.ts`)).toBe(true);
    expect(under(files, [SCHEMA_MIGRATIONS])).toHaveLength(
      migrations.length + 1,
    );
  });
});
