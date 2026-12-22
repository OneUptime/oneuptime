/*
 * The four pages docs overhaul task 38 added to the Telemetry group -
 * Ingestion Keys, Topology, Drop Filters & Scrub Rules and Data Retention -
 * by the paths their suites name them with, where each sits in the nav, and
 * the words a translation keeps as written or words freely.
 *
 * TelemetryAdminDocsFacts holds the English pages to the Dashboard, the
 * models, the server and the ingest code; TelemetryAdminDocsTranslations
 * holds every translation to its English page. They read the lists from
 * here, never from each other: importing a .test.ts file runs its tests.
 */

export interface TelemetryAdminDocsPageEntry {
  page: string;
  // The page's nav link, as the docs' English locale keys it.
  navTitle: string;
  // The nav group it is listed in, and the links right before and after it.
  navGroup: string;
  after: string;
  before: string;
}

export const INGESTION_KEYS: string = "telemetry/ingestion-keys";
export const TOPOLOGY: string = "telemetry/topology";
export const DROP_FILTERS_AND_SCRUB_RULES: string =
  "telemetry/drop-filters-and-scrub-rules";
export const DATA_RETENTION: string = "telemetry/data-retention";

/*
 * Where a reader meets each page in the Telemetry group:
 *
 *   - Ingestion Keys right after OpenTelemetry, whose quickstart creates a
 *     key, and before Services, where the key's data is filed;
 *   - Topology after the explorers (Exceptions), as one more way of
 *     looking at the same telemetry, before the reference pages they share
 *     (Search Syntax);
 *   - Drop Filters & Scrub Rules after Log Pipelines, the other rules that
 *     act as telemetry arrives, then Data Retention: what happens to the
 *     telemetry that is kept.
 */
export const TELEMETRY_ADMIN_PAGES: ReadonlyArray<TelemetryAdminDocsPageEntry> =
  [
    {
      page: INGESTION_KEYS,
      navTitle: "Ingestion Keys",
      navGroup: "Telemetry",
      after: "OpenTelemetry",
      before: "Services",
    },
    {
      page: TOPOLOGY,
      navTitle: "Topology",
      navGroup: "Telemetry",
      after: "Exceptions",
      before: "Search Syntax",
    },
    {
      page: DROP_FILTERS_AND_SCRUB_RULES,
      navTitle: "Drop Filters & Scrub Rules",
      navGroup: "Telemetry",
      after: "Log Pipelines",
      before: "Data Retention",
    },
    {
      page: DATA_RETENTION,
      navTitle: "Data Retention",
      navGroup: "Telemetry",
      after: "Drop Filters & Scrub Rules",
      before: "Telemetry Usage",
    },
  ];

/*
 * Bold words every language writes as the English does, by page: labels
 * the Dashboard draws in English in every language, because no locale has
 * a wording for them (TelemetryAdminDocsFacts holds that they are still not
 * keys of the Dashboard's English locale, and that the Dashboard draws
 * them).
 *
 * None is left. The service map's Entry point and No calls observed
 * statuses are keys since #8260, and the Enterprise Edition's
 * retention-by-type form (Edit Overrides, Logs default (days) and the
 * others) since #8461: each language names them as its Dashboard draws
 * them, as it does every other label.
 */
export const KEPT_AS_WRITTEN: Readonly<Record<string, ReadonlyArray<string>>> =
  {};

/*
 * Bold labels of the Admin Dashboard, which has a locale of its own: a page
 * in each language names them as that language's Admin Dashboard draws them
 * (DocsAdminDashboard.adminDashboardLabel).
 */
export const ADMIN_DASHBOARD_LABELS: Readonly<
  Record<string, ReadonlyArray<string>>
> = {
  [DATA_RETENTION]: [
    "Monitor Log Retention (Days)",
    "Monitor Metric Retention (Days)",
    "Telemetry Usage Retention (Days)",
    // The limit on resolved incidents and alerts for every project (#6941).
    "Keep for at most",
    /*
     * How long the server keeps its run logs (#12202). Its Notification Logs
     * field is named as the Dashboard's Notification Logs page, worded alike
     * in every language (AdminLogRetentionCard), so it is a Dashboard label.
     */
    "Run Logs",
    /*
     * How long the server's incidents, alerts and monitor status changes
     * keep the check behind them whole (#12203).
     */
    "Full Checks",
    // How long the server keeps OneUptime AI's tasks, investigations and chats (#12205).
    "Tasks, Investigations and Chats",
    /*
     * How long the server keeps its monitors' status changes and feed
     * (#12211). Its Status Changes field is named as the Dashboard names a
     * monitor's status changes, worded alike in every language, so it is a
     * Dashboard label.
     */
    "Monitor Status History",
  ],
};

/*
 * Bold words that are a list item's lead, not a label of the Dashboard: a
 * translation words them freely.
 */
export const PROSE: Readonly<Record<string, ReadonlyArray<string>>> = {
  [INGESTION_KEYS]: [
    "The key decides the project.",
    "Changes reach every server within seconds.",
    "A Server key is a password.",
    "A role that manages ingestion keys.",
    "On OneUptime Cloud, a payment method.",
    // The link to Ingestion Budgets (issue #5917).
    "A key can have budgets of its own.",
    // What a Mobile key limits (issue #6457).
    "It writes only as one app.",
    "It sends only that app's telemetry.",
    "It is rate limited.",
    "You can stop it.",
  ],
  [TOPOLOGY]: [
    "Only what was active is drawn.",
    "Calls are counted over a recent window.",
    "The network view is live.",
    "Telemetry arriving.",
    "A role that reads telemetry.",
    "Browse it your way.",
    "Find a resource.",
    "Move between views.",
    // Open a resource's own map.
    "Read it as a tree.",
    "Find what needs attention.",
    "Look closer.",
    "Go both ways.",
  ],
  [DROP_FILTERS_AND_SCRUB_RULES]: [
    "They act on new records only.",
    "A dropped record is gone.",
    "Each list runs in order.",
    "Logs or spans arriving.",
    "A role that changes telemetry settings.",
    // Whose records a rule scrubs, and what it breaks (issue #10433).
    "A rule can be for one service.",
    // The attributes a rule names, what each rule changed, its proof (issue #10366).
    "A rule can name the attributes it reads.",
    "The list says what each rule changed.",
    "A rule Data Security proved says so.",
    "The form says what a rule would change for others.",
    // What a Redact or Mask IP Address rule takes from Security Events (issue #10396).
    "An IP Address rule that redacts or masks says what it costs Security Events.",
    // What an IP Address rule hides and keeps (issue #10393).
    "An IP Address rule hides the addresses that are personal data.",
    // What an Email Address rule hides: in any script, percent-encoded (issues #10935, #10960).
    "An Email Address rule hides what Data Security calls an email address.",
    // What a Credit Card Number rule hides: in any script's digits (issue #10960).
    "A Credit Card Number rule hides what Data Security calls a card number.",
    // What a Phone Number or SSN rule hides: typed in fullwidth, beside the word that names it (issues #11114, #11115).
    "A Phone Number or SSN rule hides what Data Security calls one.",
    // What a Postal Code or Coordinates rule hides: beside its word, under its key, in a list (issue #11502).
    "A Postal Code or Coordinates rule hides what Data Security calls one.",
    // What a Custom Regex rule reads: escapes and every script's digits (issues #11031, #11033).
    "A Custom Regex rule reads a value as Data Security reads it.",
    // A Hash token's key, and the tokens made before it (issue #10394).
    "A Hash token is your project's own.",
    // What Security Events' address vault keeps, and for how long (issue #10395).
    "Security Events can still name a hashed IP address.",
    // What Security Events' user vault keeps, and for how long (issue #10632).
    "Security Events can still name a hashed user.",
    // What a rule reads inside a list or a nested value (issue #6397).
    "Lists and nested values are read too.",
    // A JSON text a string holds, which a keys rule reads too (issue #8993).
    "JSON held in a string is read too.",
    "A value too large to read item by item is read as text.",
    "Exceptions come from the scrubbed record.",
    // What a syslog line's raw copies keep of its parts (issue #9039).
    "A syslog line's raw copies hide what the rules hid in its parts.",
    // Why a record's session id is not hidden (issue #8924).
    "A record's session id is kept.",
    "Session replays are scrubbed too.",
    "Rules run in the order of the list.",
    "A custom pattern takes time in line with the record.",
    // What a drop or sample filter would take, before it is saved (issue #10436).
    "How much it matches.",
    "What Security Events would lose.",
    "What else reads the same records.",
  ],
  [DATA_RETENTION]: [
    "Settings 1 to 5 are retention overrides.",
    "A change applies to new telemetry.",
    "Exceptions follow what they were found in.",
    // What Security Events reads back to under this retention (issue #10432).
    "Security events are kept the same way.",
    // Server-wide maximum and default telemetry retention (issue #11838).
    "Server-wide maximum retention.",
    "A role that changes the project.",
    "For overrides, the Enterprise Edition or the Scale plan.",
    "On a self-hosted installation",
    "On OneUptime Cloud",
    "When you self-host",
  ],
};

/*
 * The kind of diagram each page draws. The decision flows read top to
 * bottom, to fit the docs column; Topology's three short chains (where each
 * view's data comes from, and the view) read left to right, one under the
 * other.
 */
export const DIAGRAM_KINDS: Readonly<Record<string, string>> = {
  [INGESTION_KEYS]: "flowchart TB",
  [TOPOLOGY]: "flowchart LR",
  [DROP_FILTERS_AND_SCRUB_RULES]: "flowchart TB",
  [DATA_RETENTION]: "flowchart TB",
};

/*
 * Names a translation writes as the English does, in prose and tables too:
 * products, tools, protocols and formats. A line made of them alone is not
 * a line left untranslated.
 */
export const PRODUCT_NAMES: ReadonlyArray<string> = [
  "OneUptime Cloud",
  "OneUptime",
  "OpenTelemetry",
  "Admin Dashboard",
  "Enterprise Edition",
  "ClickHouse",
  "Fluent Bit",
  "Fluentd",
  "Kubernetes",
  "Docker Swarm",
  "Docker",
  "Podman",
  "Proxmox",
  "Ceph",
  "React Native",
  "Cisco",
  "OTLP/HTTP",
  "OTLP/gRPC",
  "gRPC",
  "MQTT",
  "LLDP",
  "CDP",
  "eBPF",
  "SHA-256",
  "IPv4",
  "RUM",
  "SSN",
  "JSON",
];

/*
 * The roles the Topology page's "A role that reads telemetry." names, in
 * the order the page lists them, before the permission a custom role needs.
 * TelemetryAdminDocsFacts holds them to the inventory's read permissions,
 * which the Topology API checks.
 */
export const TOPOLOGY_READ_ROLES: ReadonlyArray<string> = [
  "Project Owner",
  "Project Admin",
  "Project Member",
  "Viewer",
  "Telemetry Admin",
  "Telemetry Member",
  "Telemetry Viewer",
];
