/*
 * The Cloud docs pages (docs overhaul task 23), and how each of their bold
 * words and menu paths is named in every docs language. CloudDocsFacts holds
 * the English pages to the product; CloudDocsTranslations holds every
 * translation to its English page through these lists.
 *
 * A bold word on these pages is one of three things:
 *
 *   - a label of OneUptime's Dashboard ("Instances", "Create Cloud
 *     Resource"): each language names it as its Dashboard draws it;
 *   - a label of a cloud provider's console or a name of the provider's
 *     own ("Create new revision", "Key Vault Secrets User"): it stays as
 *     the console shows it in English, in every language, as the in-app
 *     guide shows it, because the docs cannot check how each console words
 *     it in each language. Some of these are Dashboard words by
 *     coincidence ("Create", "Settings", "Deploy"), so each page lists
 *     them;
 *   - one of the pages' own bold leads, which a translation words freely.
 *
 * A menu path is OneUptime's ("Cloud → All Environments") or a console's
 * ("AWS Console → ... → Task definitions"). A console path stays as it is in
 * every language. OneUptime's is drawn segment by segment: a product of the
 * Products menu by the menu's own title, the rest as Dashboard labels. Every
 * language but Persian bolds it as one span with " → " between the
 * segments; Persian, written right to left, bolds each segment on its own
 * with " > " between them, because ">" is mirrored with the text and "→" is
 * not.
 */

export const CLOUD_ENVIRONMENTS: string = "telemetry/cloud-environments";
export const CLOUD_AWS_ECS: string = "telemetry/cloud-aws-ecs";
export const CLOUD_GCP_CLOUD_RUN: string = "telemetry/cloud-gcp-cloud-run";
export const CLOUD_AZURE_CONTAINER_APPS: string =
  "telemetry/cloud-azure-container-apps";
export const CLOUD_OTHER_PLATFORMS: string = "telemetry/cloud-other-platforms";
export const CLOUD_TROUBLESHOOTING: string = "telemetry/cloud-troubleshooting";
export const CLOUD_ACCOUNTS: string = "telemetry/cloud-accounts";
export const CLOUD_COSTS: string = "telemetry/cloud-costs";
export const CLOUD_COST_ALLOCATION: string = "telemetry/cloud-cost-allocation";
export const CLOUD_RESOURCES: string = "telemetry/cloud-resources";
export const CLOUD_STREAMING: string = "telemetry/cloud-streaming";
export const CLOUD_STREAMING_AZURE: string = "telemetry/cloud-streaming-azure";
export const CLOUD_STREAMING_GOOGLE_CLOUD: string =
  "telemetry/cloud-streaming-google-cloud";
export const CLOUD_AWS_WAF_BLOCKLIST: string =
  "telemetry/cloud-aws-waf-blocklist";
export const CLOUD_AZURE_WAF_BLOCKLIST: string =
  "telemetry/cloud-azure-waf-blocklist";
export const CLOUD_ARMOR_BLOCKLIST: string = "telemetry/cloud-armor-blocklist";

export interface CloudDocsPage {
  page: string;
  // The page's nav link, as the docs' English locale keys it.
  navTitle: string;
}

export const CLOUD_DOCS_PAGES: ReadonlyArray<CloudDocsPage> = [
  { page: CLOUD_ENVIRONMENTS, navTitle: "Cloud Environments" },
  { page: CLOUD_AWS_ECS, navTitle: "AWS ECS / Fargate" },
  { page: CLOUD_GCP_CLOUD_RUN, navTitle: "Google Cloud Run" },
  { page: CLOUD_AZURE_CONTAINER_APPS, navTitle: "Azure Container Apps" },
  { page: CLOUD_OTHER_PLATFORMS, navTitle: "Other Cloud Platforms" },
  { page: CLOUD_TROUBLESHOOTING, navTitle: "Cloud Troubleshooting" },
  { page: CLOUD_ACCOUNTS, navTitle: "Connect a Cloud Account" },
  { page: CLOUD_STREAMING, navTitle: "Stream CloudWatch Metrics and Logs" },
  {
    page: CLOUD_STREAMING_AZURE,
    navTitle: "Stream Azure Monitor Metrics and Logs",
  },
  { page: CLOUD_STREAMING_GOOGLE_CLOUD, navTitle: "Stream Google Cloud Logs" },
  { page: CLOUD_AWS_WAF_BLOCKLIST, navTitle: "Block Addresses in AWS WAF" },
  {
    page: CLOUD_AZURE_WAF_BLOCKLIST,
    navTitle: "Block Addresses in Azure WAF",
  },
  { page: CLOUD_ARMOR_BLOCKLIST, navTitle: "Block Addresses in Cloud Armor" },
  { page: CLOUD_COSTS, navTitle: "Cloud Costs and Savings" },
  { page: CLOUD_COST_ALLOCATION, navTitle: "Cloud Cost Allocation" },
  { page: CLOUD_RESOURCES, navTitle: "Cloud Resources (IaaS & PaaS)" },
];

export const CLOUD_PAGE_NAMES: ReadonlyArray<string> = CLOUD_DOCS_PAGES.map(
  (entry: CloudDocsPage): string => {
    return entry.page;
  },
);

export const PERSIAN_PATH_SEPARATOR: string = " > ";

/*
 * The products of the Products menu a OneUptime path on these pages starts
 * at, with the navbar key the menu draws each one's title from.
 */
export const PRODUCTS_MENU_KEYS: Readonly<Record<string, string>> = {
  "App Platforms": "appPlatformsTitle",
  Cloud: "cloudTitle",
  "Project Settings": "projectSettingsTitle",
  "Security Events": "securityEventsTitle",
};

// The paths through a cloud provider's console, kept as they are.
export const CONSOLE_PATHS: Readonly<Record<string, Array<string>>> = {
  [CLOUD_AWS_ECS]: [
    "AWS Console → Amazon Elastic Container Service → Task definitions",
    "Docker configuration → Command",
    "Clusters → your cluster → Services → select the service → Update → Task definition revision: latest → Deploy",
  ],
  [CLOUD_GCP_CLOUD_RUN]: [
    "Google Cloud console → Cloud Run → click the service → Edit & deploy new revision",
  ],
  [CLOUD_AZURE_CONTAINER_APPS]: [
    "Azure portal → Container Apps → your app → Settings → Secrets → + Add",
    "Application → Containers → Edit and deploy",
  ],
  [CLOUD_OTHER_PLATFORMS]: [
    "AWS Console → Elastic Beanstalk → Environments → your environment → Configuration",
    "AWS Console → App Runner → Services → your service → Configuration → Configure service",
    "Security → Instance role",
    "App Engine → Versions",
    "App Engine → Services",
    "Settings → Identity",
    "Azure portal → App Services → your app → Settings → Environment variables",
    "Configuration → Application settings",
    "Azure portal → Container Instances → + Create",
  ],
  [CLOUD_RESOURCES]: [
    "Amazon Data Firehose → Create Firehose stream",
    "CloudWatch → Metrics → Streams → Create metric stream",
  ],
};

/*
 * The consoles' labels, the providers' role and product names, and the
 * code-only leads: kept as written in every language, even where the
 * Dashboard has the same word.
 */
export const KEPT_AS_WRITTEN: Readonly<Record<string, Array<string>>> = {
  [CLOUD_AWS_ECS]: [
    "Create new revision",
    "Container - 1",
    "Environment variables",
    "+ Add container",
    "Essential container: No",
    "Value type: ValueFrom",
    "Value type: Value",
    "Startup dependency ordering",
    "Start",
    "Task execution role",
    "Create",
  ],
  [CLOUD_GCP_CLOUD_RUN]: [
    "`gcloud`",
    "Containers",
    "Variables & Secrets",
    "Reference a secret",
    "Security",
    "Service account",
    "+ Add container",
    "Container command and arguments",
    "Settings",
    "Startup probe",
    "Container start-up order",
    "Deploy",
  ],
  [CLOUD_AZURE_CONTAINER_APPS]: [
    "Container Apps secret",
    "Add",
    "Key Vault Secrets User",
    "Container",
    "Edit",
    "Environment variables",
    "Manual entry",
    "Reference a secret",
    "Save",
    "+ Add",
    "Arguments override",
    "Create",
    "Revisions and replicas",
  ],
  [CLOUD_OTHER_PLATFORMS]: [
    "Updates, monitoring, and logging",
    "Edit",
    "Environment properties",
    "Apply",
    "Configuration",
    "Environment variables",
    "Add environment variable",
    "Source: Secrets Manager",
    "Save changes",
    "Outgoing network traffic: Custom VPC",
    "Key Vault Secrets User",
    "+ Add",
    "Confirm",
    "deployment slot setting",
    "VNet integration",
    "Route All",
    "Basics",
    "Advanced",
    "Mark as secure",
    "Yes",
    "Review + create",
    "Create",
  ],
  [CLOUD_TROUBLESHOOTING]: ["VPC egress: All traffic"],
  // Azure WAF's mode that only logs, as the Azure portal names it.
  [CLOUD_AZURE_WAF_BLOCKLIST]: ["Detection"],
  [CLOUD_ACCOUNTS]: [
    "Monitoring Reader",
    "Monitoring Viewer",
    "Cloud Asset Viewer",
    "Logs Viewer",
    "Service Health Viewer",
    // The roles a connection reads costs and the ways to spend less with.
    "Cost Management Reader",
    "BigQuery Job User",
    "Compute Recommender Viewer",
    /*
     * The Azure role the content level of the connection's Data security
     * field grants. The field and its levels are Dashboard labels, drawn as
     * each language's Dashboard draws them.
     */
    "Storage Blob Data Reader",
    // The tenant's readers of its reservations and savings plans (#11011).
    "Reservations Reader",
    "Savings plan Reader",
    // The Azure role the connection's Savings actions grant (#11010).
    "OneUptime Savings Actions",
  ],
  [CLOUD_COSTS]: [
    "Cost Management Reader",
    "Monitoring Reader",
    "BigQuery Data Viewer",
    "BigQuery Job User",
    "Compute Recommender Viewer",
    "Reservations Reader",
    "Savings plan Reader",
    // What lists Compute Engine's commitments, which the command grants already.
    "Cloud Asset Viewer",
  ],
  [CLOUD_RESOURCES]: [
    "Monitoring Reader",
    "Direct PUT",
    "HTTP Endpoint",
    "OpenTelemetry 1.0",
    "JSON",
    "Monitoring Viewer",
  ],
  // The streaming page names no console label: its bold words are the dialog's.
  [CLOUD_STREAMING]: [],
  // The Azure roles the command needs, and the one it gives the connection's app.
  [CLOUD_STREAMING_AZURE]: [
    "Owner",
    "Contributor",
    "User Access Administrator",
    "Azure Event Hubs Data Receiver",
  ],
  // The Google Cloud roles the command needs, and the two it grants.
  [CLOUD_STREAMING_GOOGLE_CLOUD]: [
    "Owner",
    "Service Account OpenID Connect Identity Token Creator",
    "Pub/Sub Publisher",
  ],
};

/*
 * A table's create button, drawn as translateNamedAction draws it. The
 * Cloud pages name none: All Environments adds an environment with its
 * Add Cloud Environment guide, a label of its own.
 */
export const CREATE_BUTTONS: Readonly<Record<string, Array<string>>> = {};

/*
 * The pages' own bold leads: neither Dashboard labels nor the consoles'
 * words, so a translation words them freely.
 */
export const PROSE_LEADS: Readonly<Record<string, Array<string>>> = {
  [CLOUD_ENVIRONMENTS]: [
    "A resource detector says where the workload runs.",
    "The environment is the roll-up.",
    "Each running task is an instance.",
    "Each service is an app.",
    "A stream's CloudWatch Logs count too.",
    "An ingestion key.",
    "OpenTelemetry in your application.",
    "Resource detector:",
    "Set by hand:",
    "Azure detectors know less.",
    "Dotted Azure spellings work.",
    "environment key",
    "Instance identity",
    "A revision the app never ran is a deploy.",
    "Going back is a rollback.",
    "Both are changes.",
    "At most 12 new revisions of an app are recorded in an hour.",
    "From your telemetry:",
    "From rules:",
  ],
  [CLOUD_AWS_ECS]: [
    "The ECS detector names the environment.",
    "The task names each instance.",
    "A sidecar collector adds CPU and memory.",
    "An ingestion key.",
    "An ECS cluster and a task definition you can revise",
    "Your application instrumented with an OpenTelemetry SDK",
    "Fargate tasks in private subnets",
    "Security group egress",
    "VPC interface endpoints",
  ],
  [CLOUD_GCP_CLOUD_RUN]: [
    "An ingestion key.",
    "Your application instrumented with an OpenTelemetry SDK",
    "By default",
    "With VPC egress: All traffic",
    "Firewall egress rules",
    "A self-hosted OneUptime inside the VPC",
  ],
  [CLOUD_AZURE_CONTAINER_APPS]: [
    "Dotted spellings work.",
    "The hostname is the replica name.",
    "An ingestion key.",
    "The Azure CLI with the `containerapp` extension",
    "Your application instrumented with an OpenTelemetry SDK",
    "OTLP/gRPC only",
    "Self-hosted:",
    "The apps still set the attributes.",
    "Your `OTEL_RESOURCE_ATTRIBUTES` wins.",
    "Outbound traffic is open by default.",
    "Custom VNets are the exception.",
    "A self-hosted OneUptime inside the VNet",
    "No Azure role is needed for telemetry.",
  ],
  [CLOUD_OTHER_PLATFORMS]: ["Networking:", "What the app's page shows:"],
  [CLOUD_TROUBLESHOOTING]: [
    "`cloud.platform` is missing, or is not a managed value.",
    "The token is wrong.",
    "Egress is blocked.",
    "ECS and Fargate:",
    "Cloud Run:",
    "Container Apps:",
    "Everywhere:",
    "On ECS,",
    "On Cloud Run, Container Apps and the other platforms,",
    "With SDK direct,",
    "A busy environment shows Disconnected:",
    "A staging environment that scales to zero overnight",
    "Stale:",
    "Deleted:",
  ],
  [CLOUD_ACCOUNTS]: [
    "The access can only read.",
    "OneUptime reads on a schedule.",
    "Logs take one more step.",
    "Each resource has a page of its own.",
    "Each account has a page of its own.",
    "Cloud opens on its Overview.",
    "OneUptime AI reads what changed.",
    "A Project Owner or Project Admin.",
    "Your cloud's terminal",
    "An account's page.",
    "A resource's changes.",
    "Incidents and alerts.",
    "A resource's health.",
    "Recommended monitors.",
    "What the accounts cost.",
  ],
  [CLOUD_COSTS]: [
    "Costs come from your cloud's own billing.",
    "A cloud reports the last day or two late.",
    "The month's projection is the last week's pace.",
    "Savings come from your cloud's own recommender.",
    "A connected account.",
    "Cloud's Overview.",
    "Every day's spend.",
    "Every commitment.",
    "An account's costs.",
    "A resource's cost.",
    // Right-sizing on the memory OneUptime's host collector reads (#11013).
    "The VM and the host are one machine",
    "Memory is the host's used memory, without cache and buffers",
    "Where both read memory",
    // Required tags (#11012).
    "Keys match whatever their case.",
    "An allowed value can be a pattern.",
    "One account's own tags.",
    "Nothing is changed in your cloud.",
    "Who is told.",
    "How often.",
    "When it is tagged.",
    "A team-like key",
    "An environment-like key",
    "Any key",
    "A tag that allows one value",
    "Required tags.",
    "What was saved.",
    // Budgets and forecasts (#11008): the list of what you see, and how a forecast is made.
    "Every budget.",
    "The months ahead.",
    "This month",
    "With fewer than 3 full months",
    "From 3 full months",
    "From 12 full months",
    // The scheduled cost reports (#11009).
    "Reports.",
  ],
  // Cost groups (#11006): an example group's name is a lead too.
  [CLOUD_COST_ALLOCATION]: [
    "cost view",
    "cost groups",
    "The first group that matches takes the cost.",
    "Rules read everything a cost carries.",
    "Everything is worked out when you look.",
    "Several views can sort the same spend.",
    "Costs that are read.",
    "Tags or owners, if you want them.",
    "any",
    "all",
    "or",
    "Payments",
    "Once or every month.",
    "On an account or a group.",
    "Always apart.",
    "A view's page",
    "A group's page",
  ],
  [CLOUD_RESOURCES]: [
    "The provider already measures your resources.",
    "A collector you run reads them.",
    "Each resource appears with its first metric.",
    "An ingestion key.",
    "Somewhere to run the OpenTelemetry Collector",
    "Read access to the provider's monitoring API.",
    "Leave `stats` unset.",
    "Data arrives late.",
    "The list is read when the collector starts:",
    "One receiver reads one project:",
    "Reading has a cost and a quota.",
    "Identified by",
    "no metric for 7 days",
    "5,000",
    "Inventory:",
    "Rules:",
    "Azure:",
    "AWS:",
    "Google Cloud:",
    "Any provider:",
    "Only metrics.",
    "Discovery follows the metrics.",
    "No retention setting of its own.",
    "Polling costs money",
  ],
  [CLOUD_STREAMING]: [
    "One stack in each Region.",
    "The stream key says whose it is.",
    "The reads leave streamed metrics to the stream.",
    "Nothing is lost while OneUptime cannot take it.",
    "A connected AWS account.",
    "A Project Owner or Project Admin.",
    "AWS CloudShell in that account",
    "An HTTPS address, on a self-hosted OneUptime.",
  ],
  [CLOUD_STREAMING_AZURE]: [
    "An event hub in each region.",
    "OneUptime reads them.",
    "The reads leave streamed metrics to the stream.",
    "Nothing is lost while OneUptime cannot read.",
    "A connected Azure subscription.",
    "A Project Owner or Project Admin.",
    "Azure Cloud Shell",
    // Who runs Microsoft Entra ID's own command (#10111).
    "For Microsoft Entra ID's logs, a Security Administrator",
    "A way out to Azure, on a self-hosted OneUptime.",
  ],
  [CLOUD_STREAMING_GOOGLE_CLOUD]: [
    "A log sink in each project.",
    "Two checks on every push.",
    "Nothing is lost while OneUptime cannot take it.",
    "A connected Google Cloud project.",
    "A Project Owner or Project Admin.",
    "Google Cloud Shell",
    "An HTTPS address, on a self-hosted OneUptime.",
  ],
  // The two ways a Cloud Armor policy holds the blocklist.
  [CLOUD_ARMOR_BLOCKLIST]: ["Rules.", "Address groups."],
};

/*
 * The setups the platform pages offer, as the in-app guide names its tabs
 * in English. The guide draws each in the reader's language, so a
 * translated page names its tabs, and its comparison table's columns, as
 * that language's Dashboard draws them ("Sidecar-Collector" in German,
 * #13145), and a reader's pick follows them from page to page.
 */
export const SHAPE_TABS: ReadonlyArray<string> = [
  "Sidecar collector",
  "SDK direct",
];

/*
 * The sentences and diagram labels that name the sidecar setup name it as
 * its tab does too, so a reader told to pick a tab finds one of that name
 * (#13145). Where a sentence inflects the tab's words, the forms it may
 * take, in lower case: Russian declines both parts.
 */
export const SIDECAR_SETUP_FORMS: Readonly<Record<string, Array<string>>> = {
  ru: ["коллектора-сайдкара", "коллектором-сайдкаром", "коллекторе-сайдкаре"],
};

/*
 * The tables of Cloud Resources that hold the product's own resource types
 * (codes, the catalog's labels and the service model): a translation keeps
 * every body row as it is, under the heading in the English one's place.
 */
export const IDENTITY_TABLE_HEADINGS: ReadonlyArray<string> = [
  "### Azure",
  "### AWS",
  "### Google Cloud",
];
