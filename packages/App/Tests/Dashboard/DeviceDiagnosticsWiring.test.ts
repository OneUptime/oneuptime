import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Issue #3745: Ping / Traceroute from the topology drawer and the device
 * Overview. Issue #12546: the Overview's Connectivity card moved up, under
 * the device's health, with the buttons in its header and the latest check
 * beside the round-trip chart.
 *
 * What is pinned here is wiring — which surface gates on which permission,
 * that the drawer's diagnostics are hidden rather than disabled, that the
 * pure view-model stays importable without a browser — none of which a type
 * checker sees and none of which the App suite can render (App/jest.config
 * sets testEnvironment "node"). Same technique as AddNeighborToMonitoringWiring
 * and NetworkTopologyPanelLayering: read the sources, strip the comments,
 * match the code.
 *
 * The logic these files wire together is asserted directly in
 * DeviceDiagnosticsViewModel.test.ts, and what a person sees in the drawer
 * in Common/Tests/App/Dashboard/DeviceDiagnostics.test.tsx.
 */

const APP_ROOT: string = path.join(__dirname, "..", "..");
const COMMON_ROOT: string = path.join(APP_ROOT, "..", "Common");

const DASHBOARD_SRC: string = path.join(
  APP_ROOT,
  "FeatureSet",
  "Dashboard",
  "src",
);

const REPO_ROOT: string = path.join(APP_ROOT, "..", "..");
const RUST_PG_BASELINE_DIR: string = path.join(
  REPO_ROOT,
  "rust",
  "crates",
  "ou-db-pg",
  "baseline",
);
const RUST_RECORD_TABLES: string = path.join(
  REPO_ROOT,
  "rust",
  "crates",
  "ou-db-pg",
  "src",
  "server_products",
  "record_tables.rs",
);

const IMPORT_SPECIFIER_PATTERN: RegExp = /from\s+"([^"]+)"/g;
const BROWSER_BOUND_MODULE_PATTERN: RegExp =
  /Utils\/RouteMap|Utils\/PageMap|UI\/Utils\/Navigation|UI\/Utils\/ModelAPI/;

function stripComments(raw: string): string {
  return raw.replace(/\/\*[\s\S]*?\*\//g, " ").replace(/\/\/.*$/gm, " ");
}

function readRaw(root: string, ...relativeParts: Array<string>): string {
  return stripComments(
    fs.readFileSync(path.join(root, ...relativeParts), "utf8"),
  );
}

function readCode(root: string, ...relativeParts: Array<string>): string {
  return readRaw(root, ...relativeParts).replace(/\s+/g, " ");
}

const LIVE_VIEW: string = readCode(
  DASHBOARD_SRC,
  "Components",
  "Topology",
  "NetworkTopologyLiveView.tsx",
);

const PANEL: string = readCode(
  DASHBOARD_SRC,
  "Components",
  "Topology",
  "NetworkDeviceDetailPanel.tsx",
);

const OVERVIEW: string = readCode(
  DASHBOARD_SRC,
  "Pages",
  "NetworkDevice",
  "View",
  "Index.tsx",
);

const CARD: string = readCode(
  DASHBOARD_SRC,
  "Components",
  "NetworkDevice",
  "DeviceDiagnosticsCard.tsx",
);

const DIAGNOSTICS: string = readCode(
  DASHBOARD_SRC,
  "Components",
  "NetworkDevice",
  "DeviceDiagnostics.tsx",
);

const LATENCY_TREND: string = readCode(
  DASHBOARD_SRC,
  "Components",
  "NetworkDevice",
  "DeviceLatencyTrend.tsx",
);

const VIEW_MODEL_RAW: string = readRaw(
  DASHBOARD_SRC,
  "Components",
  "NetworkDevice",
  "DeviceDiagnosticsViewModel.ts",
);

const NETWORK_PATH_VIEW: string = readCode(
  DASHBOARD_SRC,
  "Components",
  "Monitor",
  "SummaryView",
  "NetworkPathView.tsx",
);

describe("the live view's diagnostics wiring", () => {
  /*
   * Hidden, not disabled. PermissionGate returns isAllowed:false with no
   * reason while the permission snapshot is in flight — every first paint
   * after a login or a project switch — so a disabled button would accuse
   * a permitted user of lacking a permission they hold. Same rule, same
   * shape, as the canCreateDevice gate beside it.
   */
  test("gates the drawer's buttons on the create permission for a diagnostic", () => {
    expect(LIVE_VIEW).toContain(
      'import NetworkDeviceDiagnostic from "Common/Models/DatabaseModels/NetworkDeviceDiagnostic";',
    );
    expect(LIVE_VIEW).toMatch(
      /const canRunDiagnostics: boolean = PermissionGate\.check\( new NetworkDeviceDiagnostic\(\), ModelAction\.Create, \)\.isAllowed;/,
    );
  });

  test("hands the decision to the panel rather than deciding inside it", () => {
    expect(LIVE_VIEW).toContain("canRunDiagnostics={canRunDiagnostics}");
  });
});

describe("the detail panel's Connectivity section", () => {
  test("renders the two new children", () => {
    expect(PANEL).toContain(
      'import DeviceDiagnostics from "../NetworkDevice/DeviceDiagnostics";',
    );
    expect(PANEL).toContain(
      'import DeviceLatencyTrend from "../NetworkDevice/DeviceLatencyTrend";',
    );
    expect(PANEL).toContain('data-testid="network-topology-connectivity"');
  });

  test("takes the permission as an optional prop, so the panel still renders without it", () => {
    expect(PANEL).toContain("canRunDiagnostics?: boolean | undefined;");
  });

  /*
   * The trend is read-only and shows for everyone; only the buttons that
   * create a row are behind the permission.
   */
  test("gates the buttons, and only the buttons, on that prop", () => {
    expect(PANEL).toMatch(
      /props\.canRunDiagnostics \?[\s\S]*?<DeviceDiagnostics/,
    );
    expect(PANEL).not.toMatch(
      /props\.canRunDiagnostics[^]*?<DeviceLatencyTrend/,
    );
  });

  /*
   * The drawer is re-rendered, not remounted, for the next node the operator
   * clicks. Without a per-node key the trend and the diagnostics keep the
   * previous device's state — a fetch in flight, a run being polled — and
   * paint it under the new device's name.
   */
  test("keys the section per node so its children remount per device", () => {
    expect(PANEL).toMatch(
      /<div key=\{node\.id\} data-testid="network-topology-connectivity"\s*>/,
    );
  });

  test("decides which nodes qualify with the shared pure rule", () => {
    expect(PANEL).toContain("canRunDiagnosticsOnNode(node)");
  });

  test("sits above the Links list, where 'is it reachable' is read first", () => {
    const connectivityAt: number = PANEL.indexOf(
      'data-testid="network-topology-connectivity"',
    );
    const linksAt: number = PANEL.indexOf('translateString("Links")');

    expect(connectivityAt).toBeGreaterThan(-1);
    expect(linksAt).toBeGreaterThan(connectivityAt);
  });
});

describe("the pure view-model", () => {
  /*
   * RouteMap → ProjectUtil → Common/UI/Config reads `window` at module load
   * (LockedTelemetryScopeLink.test.ts explains the chain), and ModelAPI
   * pulls the same in. The App suite imports this module statically, so a
   * single such import would take DeviceDiagnosticsViewModel.test.ts down
   * with a ReferenceError long before any assertion ran.
   */
  /*
   * The one import outside Common/Types is the ping rows' (i) texts. That
   * module is plain data — the MetricDescriptionsCatalog test holds every
   * module in that folder to it — and the test below proves it imports
   * nothing at all, so it cannot drag `window` in either.
   */
  const METRIC_DESCRIPTIONS_SPECIFIER: string =
    "../MetricDescriptions/NetworkDeviceMetricDescriptions";

  /*
   * The translation helpers: plain functions over i18next, which reads no
   * `window` at load, so the view-model's words can be in the reader's
   * language without dragging the browser in.
   */
  const TRANSLATE_TEMPLATE_SPECIFIER: string =
    "Common/UI/Utils/TranslateTemplate";

  /*
   * The words for an error nobody explained (#7307): a gateway's 502, a
   * server failure with its reference, said in the reader's language inside
   * the view-model's own sentence. React-free and window-free: who reads the
   * page is told to it at runtime (ErrorReader), never imported, and the
   * test below holds its imports to that.
   */
  const ERROR_IN_SENTENCE_SPECIFIER: string = "Common/UI/Utils/ErrorInSentence";

  /*
   * The Dashboard's one duration helper (#7418), for a round trip in the
   * reader's words: it re-exports Common/Utils/Milliseconds, which reads
   * only Common/Types, and the test below holds both to that.
   */
  const MILLISECONDS_SPECIFIER: string = "../../Utils/Milliseconds";

  test("imports nothing that reads window at load", () => {
    const specifiers: Array<string> = [];
    let match: RegExpExecArray | null = null;

    IMPORT_SPECIFIER_PATTERN.lastIndex = 0;
    while ((match = IMPORT_SPECIFIER_PATTERN.exec(VIEW_MODEL_RAW)) !== null) {
      specifiers.push(match[1]!);
    }

    expect(specifiers.length).toBeGreaterThan(0);

    for (const specifier of specifiers) {
      expect([
        specifier,
        specifier.startsWith("Common/Types/") ||
          specifier === METRIC_DESCRIPTIONS_SPECIFIER ||
          specifier === TRANSLATE_TEMPLATE_SPECIFIER ||
          specifier === ERROR_IN_SENTENCE_SPECIFIER ||
          specifier === MILLISECONDS_SPECIFIER,
      ]).toEqual([specifier, true]);
      expect(BROWSER_BOUND_MODULE_PATTERN.test(specifier)).toBe(false);
    }
  });

  test("the error words it reads import only types, the sentence joiner and the refusals that carry values, which import only the translation helpers", () => {
    const importsOf: (raw: string) => Array<string> = (
      raw: string,
    ): Array<string> => {
      // `from "x"`, a bare `import "x"`, `import("x")` and `require("x")`.
      return Array.from(
        raw.matchAll(
          /(?:\bfrom\s+|\bimport\s*\(?\s*|\brequire\(\s*)"([^"]+)"/g,
        ),
      )
        .map((found: RegExpMatchArray): string => {
          return found[1]!;
        })
        .sort();
    };

    /*
     * A refusal that carries values (#7704: a monitor template's type
     * mismatch) is said in the reader's words here too: its module and the
     * type it is built on import only the translation helpers.
     */
    expect(
      importsOf(readRaw(COMMON_ROOT, "UI", "Utils", "ErrorInSentence.ts")),
    ).toEqual([
      "../../Types/Billing/PlanRequiredRefusal",
      "../../Types/Billing/ProjectBillingRefusals",
      "../../Types/Cloud/CloudCostReportSendErrors",
      "../../Types/CloudConnection/AwsRoleExternalIdRefusal",
      "../../Types/DataObservability/DataCheckRefusals",
      "../../Types/DataSecurity/DataSecurityIssuePullRequestLink",
      "../../Types/Database/UniqueName",
      "../../Types/Database/UniqueValueTaken",
      "../../Types/Exception/RefusalWithValues",
      "../../Types/Exception/UnexplainedError",
      "../../Types/Metrics/RecordingRuleOutputMetricName",
      "../../Types/OnCallDutyPolicy/EscalationRuleResponderOnce",
      "../../Types/SecurityCase/SecurityCasePullRequestLink",
      "../../Types/StatusPage/UndeliveredReport",
      "../../Types/Translator",
      "../../Utils/Monitor/MonitorTemplateLinkRefusal",
      "../../Utils/NetworkDiscovery/DiscoveryScanRun",
      "./SentenceSeparator",
    ]);
    /*
     * A responder an escalation rule pages already (#10538), a plan a
     * feature needs and a value another record holds (#10967), and a pull
     * request a security case cannot link (#10858): each refusal lives in a
     * module of its own that imports only the translation helpers.
     */
    for (const refusals of [
      ["Billing", "PlanRequiredRefusal.ts"],
      // Why a project's plan, trial or balance was not changed (#11059).
      ["Billing", "ProjectBillingRefusals.ts"],
      // Why a report of cloud costs or of a status page did not go out.
      ["Cloud", "CloudCostReportSendErrors.ts"],
      ["StatusPage", "UndeliveredReport.ts"],
      ["Database", "UniqueValueTaken.ts"],
      ["OnCallDutyPolicy", "EscalationRuleResponderOnce.ts"],
      ["SecurityCase", "SecurityCasePullRequestLink.ts"],
    ]) {
      expect({
        refusals: refusals.join("/"),
        imports: importsOf(readRaw(COMMON_ROOT, "Types", ...refusals)),
      }).toEqual({
        refusals: refusals.join("/"),
        imports: ["../Exception/RefusalWithValues", "../Translator"],
      });
    }
    // An AWS role that lets OneUptime in without the project's external ID (#10405, #10425).
    expect(
      importsOf(
        readRaw(
          COMMON_ROOT,
          "Types",
          "CloudConnection",
          "AwsRoleExternalIdRefusal.ts",
        ),
      ),
    ).toEqual(["../Exception/RefusalWithValues", "../Translator"]);
    /*
     * An output metric name that another recording rule has (#18721): the refusal lives beside
     * the rule that makes such a name from a rule's name.
     */
    expect(
      importsOf(
        readRaw(
          COMMON_ROOT,
          "Types",
          "Metrics",
          "RecordingRuleOutputMetricName.ts",
        ),
      ),
    ).toEqual([
      "../../Utils/KeyFromName",
      "../Exception/RefusalWithValues",
      "../Translator",
    ]);
    // A data check's refusals (#7530), said in the reader's words the same way.
    expect(
      importsOf(
        readRaw(
          COMMON_ROOT,
          "Types",
          "DataObservability",
          "DataCheckRefusals.ts",
        ),
      ),
    ).toEqual(["../Exception/RefusalWithValues", "../Translator"]);
    /*
     * And a name another team, label, on-call policy or schedule of the
     * project has (#9674, #9742): the refusals live beside the rule that
     * compares names, which imports only the translation helpers as well.
     */
    expect(
      importsOf(readRaw(COMMON_ROOT, "Types", "Database", "UniqueName.ts")),
    ).toEqual(["../Exception/RefusalWithValues", "../Translator"]);
    expect(
      importsOf(
        readRaw(COMMON_ROOT, "Types", "Exception", "RefusalWithValues.ts"),
      ),
    ).toEqual(["../Translator"]);
    expect(
      importsOf(
        readRaw(
          COMMON_ROOT,
          "Utils",
          "Monitor",
          "MonitorTemplateLinkRefusal.ts",
        ),
      ),
    ).toEqual([
      "../../Types/Exception/RefusalWithValues",
      "../../Types/Translator",
    ]);
    /*
     * A discovery scan's Run Again refusals (#10698), with the scan's
     * statuses they name, which import only the translation helpers.
     */
    expect(
      importsOf(
        readRaw(
          COMMON_ROOT,
          "Utils",
          "NetworkDiscovery",
          "DiscoveryScanRun.ts",
        ),
      ),
    ).toEqual([
      "../../Types/Exception/RefusalWithValues",
      "../../Types/Translator",
      "./DiscoveryScanStatus",
    ]);
    expect(
      importsOf(
        readRaw(
          COMMON_ROOT,
          "Utils",
          "NetworkDiscovery",
          "DiscoveryScanStatus.ts",
        ),
      ),
    ).toEqual(["../../Types/Translator"]);
    /*
     * A pull request a Data Security issue cannot link (#10831): the
     * refusals it shares with a security case's links, and the issue's
     * statuses it names, which import nothing.
     */
    expect(
      importsOf(
        readRaw(
          COMMON_ROOT,
          "Types",
          "DataSecurity",
          "DataSecurityIssuePullRequestLink.ts",
        ),
      ),
    ).toEqual([
      "../Exception/RefusalWithValues",
      "../SecurityCase/SecurityCasePullRequestLink",
      "../Translator",
      "./DataSecurityIssueStatus",
    ]);
    expect(
      importsOf(
        readRaw(
          COMMON_ROOT,
          "Types",
          "DataSecurity",
          "DataSecurityIssueStatus.ts",
        ),
      ),
    ).toEqual([]);
    /*
     * The sentence joiner is a module of its own, which imports nothing
     * (SentenceSeparator): joined through DeleteConsequences, the error
     * words brought its table of sentences about deleting records into
     * every page's first load (first-load-budgets.js).
     */
    expect(
      importsOf(readRaw(COMMON_ROOT, "UI", "Utils", "SentenceSeparator.ts")),
    ).toEqual(["../../Utils/SentenceSeparator"]);
    expect(
      importsOf(readRaw(COMMON_ROOT, "Utils", "SentenceSeparator.ts")),
    ).toEqual([]);
  });

  test("the duration helper it reads imports only Common's helper, which imports only Common/Types", () => {
    const importsOf: (raw: string) => Array<string> = (
      raw: string,
    ): Array<string> => {
      return Array.from(raw.matchAll(/\bfrom\s+"([^"]+)"/g))
        .map((found: RegExpMatchArray): string => {
          return found[1]!;
        })
        .sort();
    };

    expect(
      importsOf(readRaw(DASHBOARD_SRC, "Utils", "Milliseconds.ts")),
    ).toEqual(["Common/Utils/Milliseconds", "Common/Utils/Milliseconds"]);
    // NoBreakSpaces keeps a figure and its unit on one line (formatDurationInUnit).
    expect(importsOf(readRaw(COMMON_ROOT, "Utils", "Milliseconds.ts"))).toEqual(
      [
        "../Types/DateLanguage",
        "../Types/NoBreakSpaces",
        "../Types/Translator",
      ],
    );
  });

  test("the metric descriptions it reads import only the translation-key marker", () => {
    const descriptions: string = readRaw(
      DASHBOARD_SRC,
      "Components",
      "MetricDescriptions",
      "NetworkDeviceMetricDescriptions.ts",
    );

    const imports: Array<string> = descriptions.match(/^import .*$/gm) || [];

    expect(imports).toEqual([
      `import { translationKey } from "${TRANSLATE_TEMPLATE_SPECIFIER}";`,
    ]);
    expect(descriptions).not.toMatch(/\brequire\(/);
  });
});

describe("the device Overview page", () => {
  /*
   * Whether the device can be reached right now, and how well, is part of
   * "is it OK?" - the question the page answers first (issue #12546). The
   * card sits right under the health hero and the open incidents and
   * alerts, above the device's details, its interfaces and what it is
   * connected to. Under those three it was past the fold, for the check
   * people open a device page to run.
   */
  test("mounts the Connectivity card right under the activity cards, above the device's details", () => {
    expect(OVERVIEW).toContain(
      'import DeviceDiagnosticsCard from "../../../Components/NetworkDevice/DeviceDiagnosticsCard";',
    );

    const heroAt: number = OVERVIEW.indexOf("<DeviceStatusHero");
    const activityAt: number = OVERVIEW.indexOf("<ResourceActivityCards");
    const activityEndsAt: number = OVERVIEW.indexOf("/>", activityAt);
    const diagnosticsAt: number = OVERVIEW.indexOf("<DeviceDiagnosticsCard");
    const detailsAt: number = OVERVIEW.indexOf('name="Network Device Details"');
    const interfacesAt: number = OVERVIEW.indexOf("<DeviceInterfacesPreview");
    const attachmentAt: number = OVERVIEW.indexOf("<DeviceAttachmentCard");

    expect(heroAt).toBeGreaterThan(-1);
    expect(activityAt).toBeGreaterThan(heroAt);
    expect(diagnosticsAt).toBeGreaterThan(activityAt);
    // Nothing between the activity cards and it but a comment's braces.
    expect(
      OVERVIEW.slice(activityEndsAt + 2, diagnosticsAt)
        .replace(/\{\s*\}/g, "")
        .trim(),
    ).toBe("");
    expect(detailsAt).toBeGreaterThan(diagnosticsAt);
    expect(interfacesAt).toBeGreaterThan(detailsAt);
    expect(attachmentAt).toBeGreaterThan(interfacesAt);
    // Once: it moved, it was not copied.
    expect(OVERVIEW.indexOf("<DeviceDiagnosticsCard", diagnosticsAt + 1)).toBe(
      -1,
    );
  });

  /*
   * The card is mounted for everyone who can see the device: its latency
   * trend and latest check are read-only. Only the Ping / Traceroute
   * buttons inside it are behind the create permission — hidden, not
   * disabled, for the same reason as the drawer's — and the card is handed
   * that decision rather than making it, so both surfaces gate the same
   * way.
   */
  test("mounts the card unconditionally and hands it the permission", () => {
    expect(OVERVIEW).toMatch(
      /const canRunDiagnostics: boolean = PermissionGate\.check\( new NetworkDeviceDiagnostic\(\), ModelAction\.Create, \)\.isAllowed;/,
    );
    expect(OVERVIEW).toContain(
      "<DeviceDiagnosticsCard modelId={modelId} canRunDiagnostics={canRunDiagnostics} />",
    );
    expect(OVERVIEW).not.toMatch(
      /canRunDiagnostics \?\s*\(?\s*<DeviceDiagnosticsCard/,
    );
  });

  /*
   * Called what the topology drawer calls the same section, and what the
   * docs call the card. Ping and Traceroute are the card's header actions
   * (Card's buttons), offered with the permission and a probe to run from;
   * the chart and the latest check are drawn for every reader.
   */
  test("the card is the one the docs name, and gates only its header buttons", () => {
    expect(CARD).toContain('title="Connectivity"');
    expect(CARD).toContain("canRunDiagnostics: boolean;");
    expect(CARD).toContain(
      "const canPressButtons: boolean = props.canRunDiagnostics && !diagnostics.isDeviceLoading && !diagnostics.deviceError && Boolean(diagnostics.device?.probeId);",
    );
    expect(CARD).toMatch(
      /const buttons: Array<ReactElement> \| undefined = canPressButtons \? \[ <Button key="ping"/,
    );
    expect(CARD).toContain("buttons={buttons}");
    // The chart, in the body's grid, behind no condition.
    expect(CARD).toContain(
      '<div className="min-w-0"> <DeviceLatencyTrend networkDeviceId={props.modelId} /> </div>',
    );
    expect(CARD).not.toMatch(/\?\s*\(?\s*<DeviceLatencyTrend/);
  });

  /*
   * useDeviceDiagnostics reads the device and the latest check, so the
   * drawer and the card say "no probe assigned" from the same read, and
   * the card makes no request of its own - a second device read here would
   * be the same request twice per page.
   */
  test("the card reads only through the diagnostics hook, which reads the latest check for it", () => {
    expect(CARD).toContain(
      "useDeviceDiagnostics({ networkDeviceId: props.modelId, modelAPI: props.modelAPI, readsLatestCheck: true, })",
    );
    expect(CARD).not.toMatch(/\.(getItem|getList|create|count|getCount)\b/);
  });

  /*
   * The drawer opens for every device clicked across the map: a teammate's
   * traceroute from forty minutes ago would push each one's links down. It
   * runs and polls through the same hook, and reads no latest check.
   */
  test("the topology drawer's diagnostics read no latest check", () => {
    expect(DIAGNOSTICS).toContain(
      "useDeviceDiagnostics({ networkDeviceId: props.networkDeviceId, modelAPI: props.modelAPI, })",
    );
    expect(DIAGNOSTICS).not.toContain("readsLatestCheck");
  });
});

describe("the traceroute hop table", () => {
  /*
   * One table for the Network monitor's failure evidence and the device
   * traceroute, so the "* * *" spelling and the red-row rule cannot drift.
   */
  test("is shared with NetworkPathView rather than copied", () => {
    expect(NETWORK_PATH_VIEW).toContain(
      'import TracerouteHopsTable from "../../NetworkDevice/TracerouteHopsTable";',
    );
    expect(NETWORK_PATH_VIEW).toContain("<TracerouteHopsTable hops=");
  });
});

describe("the ping round-trip-time metric name", () => {
  /*
   * The dashboard reads the series the server writes. Both sides spelling
   * the name from one Common/Types constant is what keeps the sparkline
   * pointed at the right series; a server-module import in the dashboard
   * would drag the telemetry SDK into the browser bundle. That the server
   * util still exports the same VALUE is asserted by value, against the
   * real module, in Common/Tests/App/Dashboard/DeviceLatencyTrend.test.tsx
   * — a source-text pin on the server file is the #3622 trap.
   */
  test("is read by the trend from Common/Types, never from Common/Server", () => {
    expect(LATENCY_TREND).toContain(
      'import { NETWORK_DEVICE_PING_ROUND_TRIP_TIME_METRIC_NAME } from "Common/Types/NetworkDevice/NetworkDevicePingMetricNames";',
    );
    expect(LATENCY_TREND).not.toContain("Common/Server/");
  });
});

describe("the NetworkDeviceDiagnostic table in Rust PostgreSQL baseline", () => {
  /*
   * The Rust backend bootstraps PostgreSQL from ou-db-pg/baseline/schema.sql
   * and records the TypeORM migration names in typeorm_migrations.tsv; the
   * table is also listed in server_products/record_tables.rs so CRUD serves it.
   */
  test("is defined in the baseline schema, migrations ledger and record tables", () => {
    const schema: string = fs.readFileSync(
      path.join(RUST_PG_BASELINE_DIR, "schema.sql"),
      "utf8",
    );
    const migrations: string = fs.readFileSync(
      path.join(RUST_PG_BASELINE_DIR, "typeorm_migrations.tsv"),
      "utf8",
    );
    const recordTables: string = fs.readFileSync(RUST_RECORD_TABLES, "utf8");

    expect(schema).toContain('CREATE TABLE public."NetworkDeviceDiagnostic"');
    expect(migrations).toContain("AddNetworkDeviceDiagnostic1792800000000");
    expect(recordTables).toContain('"NetworkDeviceDiagnostic"');
  });
});
