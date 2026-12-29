/*
 * The integration pages docs overhaul tasks 28a, 28b and 28c rewrote, by
 * the paths their suites name them with, and the words they keep as the
 * products write them.
 *
 * IntegrationsDocsFacts holds the English pages to the product, and
 * IntegrationsDocsTranslations holds every translation to its English page.
 * They read the page list and the kept words from here, never from each
 * other: importing a .test.ts file runs its tests.
 */

import { DashboardTemplateLabel } from "./DocsDashboardLabels";
import { translatableTerm } from "Common/Types/Translator";

export interface IntegrationsDocsPageEntry {
  page: string;
  // The page's nav link, as the docs' English locale keys it.
  navTitle: string;
}

export const OVERVIEW: string = "integrations/index";
export const ZABBIX: string = "integrations/zabbix";
export const JIRA: string = "integrations/jira";
export const PAGERDUTY: string = "integrations/pagerduty";
export const OPSGENIE: string = "integrations/opsgenie";
export const SERVICENOW: string = "integrations/servicenow";
export const DYNAMICS: string = "integrations/microsoft-dynamics-365";

// Task 28b: the alerting tools that send OneUptime a webhook.
export const ALERTMANAGER: string = "integrations/prometheus-alertmanager";
export const GRAFANA: string = "integrations/grafana";
export const DATADOG: string = "integrations/datadog";
export const NEW_RELIC: string = "integrations/new-relic";

// Task 28b: the Security Events connections.
export const GOOGLE_SECOPS: string = "integrations/google-secops";
export const SENTINEL: string = "integrations/microsoft-sentinel";
export const DEFENDER: string = "integrations/microsoft-defender-xdr";
export const CROWDSTRIKE: string = "integrations/crowdstrike-falcon";

// Task 28c: the other four Security Events connections.
export const SPLUNK: string = "integrations/splunk";
export const ELASTIC: string = "integrations/elastic-security";
export const AWS_SECURITY_HUB: string = "integrations/aws-security-hub";
export const OKTA: string = "integrations/okta";

// The identity connections that followed: Entra ID and Google Workspace.
export const ENTRA_ID: string = "integrations/microsoft-entra-id";
export const GOOGLE_WORKSPACE: string = "integrations/google-workspace";

// What Cloudflare's firewall did at the edge.
export const CLOUDFLARE: string = "integrations/cloudflare";

// The alerts CrowdSec sends, and the bans it holds for the blocklist (#11158).
export const CROWDSEC: string = "integrations/crowdsec";

// Runtime alerts, CVE scan reports and container quarantine for NeuVector (#11811).
export const NEUVECTOR: string = "integrations/neuvector";

// Task 28c: issues opened in GitHub and GitLab, and the chat steps.
export const GITHUB: string = "integrations/github";
export const GITLAB: string = "integrations/gitlab";
export const DISCORD: string = "integrations/discord";
export const TELEGRAM: string = "integrations/telegram";

/*
 * The IRC page, which has suites of its own (IrcIntegrationDocs): named
 * here for the checks that read every integrations page, and for the tab
 * labels the Discord and Telegram pages word as it does.
 */
export const IRC: string = "integrations/irc";

/*
 * The pages these tasks rewrote, in nav order: task 28a's are the first
 * seven links of the Integrations group, and task 28b's follow, with
 * New Relic after Datadog, and Huntress, which has suites of its own, between
 * New Relic and Google SecOps.
 * Task 28c's come after CrowdStrike Falcon, and IRC, which has suites of
 * its own too, is the group's last link.
 */
export const INTEGRATIONS_PAGES: ReadonlyArray<IntegrationsDocsPageEntry> = [
  { page: OVERVIEW, navTitle: "Integrations Overview" },
  { page: ZABBIX, navTitle: "Zabbix" },
  { page: JIRA, navTitle: "Jira" },
  { page: PAGERDUTY, navTitle: "PagerDuty" },
  { page: OPSGENIE, navTitle: "Opsgenie" },
  { page: SERVICENOW, navTitle: "ServiceNow" },
  { page: DYNAMICS, navTitle: "Microsoft Dynamics 365" },
  { page: ALERTMANAGER, navTitle: "Prometheus Alertmanager" },
  { page: GRAFANA, navTitle: "Grafana" },
  { page: DATADOG, navTitle: "Datadog" },
  { page: NEW_RELIC, navTitle: "New Relic" },
  { page: GOOGLE_SECOPS, navTitle: "Google SecOps" },
  { page: SENTINEL, navTitle: "Microsoft Sentinel" },
  { page: DEFENDER, navTitle: "Microsoft Defender XDR" },
  { page: CROWDSTRIKE, navTitle: "CrowdStrike Falcon" },
  { page: SPLUNK, navTitle: "Splunk Enterprise Security" },
  { page: ELASTIC, navTitle: "Elastic Security" },
  { page: AWS_SECURITY_HUB, navTitle: "AWS Security Hub" },
  { page: OKTA, navTitle: "Okta System Log" },
  { page: ENTRA_ID, navTitle: "Microsoft Entra ID" },
  { page: GOOGLE_WORKSPACE, navTitle: "Google Workspace" },
  { page: CLOUDFLARE, navTitle: "Cloudflare" },
  { page: CROWDSEC, navTitle: "CrowdSec" },
  { page: NEUVECTOR, navTitle: "NeuVector" },
  { page: GITHUB, navTitle: "GitHub" },
  { page: GITLAB, navTitle: "GitLab" },
  { page: DISCORD, navTitle: "Discord" },
  { page: TELEGRAM, navTitle: "Telegram" },
];

// How many of the Integrations nav group's first links are task 28a's pages.
export const FIRST_TASK_PAGE_COUNT: number = 7;

// The alerting tools' pages that set up an Incoming Request monitor.
export const ALERTING_PAGES: ReadonlyArray<string> = [
  ALERTMANAGER,
  GRAFANA,
  DATADOG,
];

// The alerting tools' pages that build a workflow step by step, from a Webhook.
export const INBOUND_WORKFLOW_PAGES: ReadonlyArray<string> = [
  ALERTMANAGER,
  GRAFANA,
];

// The Security Events connections' pages: one for every connector.
export const SECURITY_CONNECTION_PAGES: ReadonlyArray<string> = [
  GOOGLE_SECOPS,
  SENTINEL,
  DEFENDER,
  CROWDSTRIKE,
  SPLUNK,
  ELASTIC,
  AWS_SECURITY_HUB,
  OKTA,
  ENTRA_ID,
  GOOGLE_WORKSPACE,
  CLOUDFLARE,
  CROWDSEC,
  NEUVECTOR,
];

// The pages of a workflow that opens an issue for every incident.
export const ISSUE_PAGES: ReadonlyArray<string> = [GITHUB, GITLAB];

// The pages of a chat step, built from a template or from scratch.
export const CHAT_STEP_PAGES: ReadonlyArray<string> = [DISCORD, TELEGRAM];

/*
 * What a workflow step defines itself, named on the page: a step's title,
 * its settings, its outputs and the values it returns, and the comparisons
 * an If / Else block offers. The facts suite holds each to the step
 * catalog. The builder looks each up in the Dashboard's locale, so a
 * translation names the ones a locale has a word for as its Dashboard
 * draws them (#7511, isStepNameOnPage): every step's title since #8359, a
 * record step's as the sentence it was built from (#8708).
 */
const OUTBOUND_STEPS: ReadonlyArray<string> = [
  "On Create Incident",
  "Fields to pass on",
  "API Post (JSON)",
  "Success",
  "URL",
  "Request Body",
  "On Update Incident",
  "Fields to watch",
  "If / Else",
  "Value to check",
  "Comparison",
  "is true",
  "Yes",
];

/*
 * The steps of the workflow an alerting tool's page builds: a Webhook
 * trigger, an If / Else block and a Create One Incident block.
 */
const INBOUND_WORKFLOW_STEPS: ReadonlyArray<string> = [
  "Webhook",
  "Out",
  "If / Else",
  "Value to check",
  "Comparison",
  "is equal to",
  "Compare with",
  "Create One Incident",
  "Yes",
  "Incident Template",
  "JSON Object",
  "No",
];

/*
 * The steps of the Datadog and New Relic templates a page names: the Webhook,
 * the step that reads what the tool sent and how it stops, the step that keeps
 * one record per alert, and the Datadog templates' If / Else.
 */
const ALERTING_TOOL_TEMPLATE_STEPS: ReadonlyArray<string> = [
  "Webhook",
  "Check With JavaScript",
  "Incident From Another Tool",
  "Alert From Another Tool",
  "No",
];

/*
 * The steps of the workflow the GitHub and GitLab pages build: an On Create
 * Incident trigger and an API Post (JSON) block, and the If / Else block and
 * the API block's outputs their tips and troubleshooting name.
 */
const ISSUE_WORKFLOW_STEPS: ReadonlyArray<string> = [
  "On Create Incident",
  "Fields to pass on",
  "API Post (JSON)",
  "Success",
  "URL",
  "Request Headers",
  "Request Body",
  "If / Else",
  "Yes",
  "Error",
  "Response Status",
  "Response Body",
];

export const STEP_NAMES: Readonly<Record<string, ReadonlyArray<string>>> = {
  [OVERVIEW]: [
    "Webhook",
    "If / Else",
    "Create One Incident",
    "On Create Incident",
    "Fields to pass on",
    "API Post (JSON)",
    "Success",
    "URL",
    "Request Headers",
    "Request Body",
  ],
  [ZABBIX]: [
    "Webhook",
    "Check With JavaScript",
    "Incident From Another Tool",
    "Alert From Another Tool",
    "No",
    "Compare with",
    "If / Else",
    "Update Zabbix Problem",
    "Zabbix 6.0",
  ],
  [PAGERDUTY]: [
    ...OUTBOUND_STEPS,
    "Run Custom JavaScript",
    "Arguments",
    "JavaScript Code",
    "No",
  ],
  [OPSGENIE]: [
    ...OUTBOUND_STEPS,
    "Request Headers",
    "Run Custom JavaScript",
    "Arguments",
    "JavaScript Code",
    "No",
  ],
  [SERVICENOW]: [
    ...OUTBOUND_STEPS,
    "Request Headers",
    "API Get (JSON)",
    "API Patch (JSON)",
  ],
  [JIRA]: [
    "If / Else",
    "Value to check",
    "Comparison",
    "is equal to",
    "Compare with",
    "Success",
    "Yes",
    "No",
    "Webhook",
    "JavaScript Code",
    "Run Custom JavaScript",
    "Check With JavaScript",
    "Show On Status Pages",
    "Response Body",
    "Request Body",
    "On Create Incident",
    "Fields to pass on",
    "API Post (JSON)",
    "URL",
    "Request Headers",
    "On Update Incident",
    "Fields to watch",
    "API Get (JSON)",
    "Update One Incident",
    "Query",
    "Data (JSON Object)",
    "Find One Incident State",
    "On Create Alert",
    "On Update Alert",
    "On Create Incident Internal Note",
    "On Create Alert Internal Note",
    "On Create Incident Public Note",
    "Find One Alert State",
    "Update One Alert",
    "Manual",
    "Execute Workflow",
    "Sleep",
  ],
  [DYNAMICS]: [
    "If / Else",
    "Yes",
    "No",
    "JavaScript Code",
    "Run Custom JavaScript",
    "Check With JavaScript",
    "Response Body",
    "Webhook",
    "On Create Incident",
    "Fields to pass on",
    "API Post (JSON)",
    "Success",
    "URL",
    "Request Headers",
    "Request Body",
    "On Update Incident",
    "Fields to watch",
    "Value to check",
    "Comparison",
    "is true",
    "API Get (JSON)",
    "API Patch (JSON)",
    "is equal to",
    "Compare with",
    "Update One Incident",
    "Query",
    "Data (JSON Object)",
    "Find One Incident State",
    "On Create Alert",
    "On Update Alert",
    "Find One Alert State",
    "Update One Alert",
    "Manual",
    "Execute Workflow",
    "Sleep",
  ],
  [ALERTMANAGER]: INBOUND_WORKFLOW_STEPS,
  [GRAFANA]: INBOUND_WORKFLOW_STEPS,
  [DATADOG]: [...ALERTING_TOOL_TEMPLATE_STEPS, "Compare with", "If / Else"],
  [NEW_RELIC]: ALERTING_TOOL_TEMPLATE_STEPS,
  [GITHUB]: ISSUE_WORKFLOW_STEPS,
  [GITLAB]: ISSUE_WORKFLOW_STEPS,
  [DISCORD]: [
    "Send Message to Discord",
    "Message Text",
    "Success",
    "Error",
    "On Create Incident",
    "Fields to pass on",
    "Discord Incoming Webhook URL",
    "On Update Incident",
    "On Create Alert",
    "If / Else",
  ],
  [TELEGRAM]: [
    "Send Message to Telegram",
    "Message Text",
    "Success",
    "Error",
    "Telegram Bot Token",
    "On Create Alert",
    "Fields to pass on",
    "Chat ID",
    "On Create Incident",
    "On Update Incident",
    "If / Else",
  ],
};

/*
 * The names of the Zabbix, Datadog, New Relic, Jira, Dynamics 365, Discord and
 * Telegram templates, the names of the workflows they create, and the settings their create wizard
 * asks for, as the picker and the wizard show them. The Dashboard shows
 * them in English in every language, so the pages keep them as written.
 * The facts suites hold each to the templates.
 */
export const TEMPLATE_NAMES: Readonly<Record<string, ReadonlyArray<string>>> = {
  [ZABBIX]: [
    "Declare an incident for each Zabbix problem",
    "Create an alert for each Zabbix problem",
    // What the create wizard asks who to page by.
    "Who to page for High and Disaster problems",
    /*
     * Zabbix URL is not among them: the wizard's field label looks it up,
     * and it is the Update Zabbix Problem step's setting too, worded in
     * every language since #8359.
     */
    "Zabbix API Token",
    "Acknowledge or close the Zabbix problem with the incident",
    "Copy incident private notes to the Zabbix problem",
  ],
  [DATADOG]: [
    "Declare an incident when a Datadog monitor triggers",
    "Create an alert when a Datadog monitor triggers",
    // What the create wizard asks who to page by.
    "Who to page for P1 and P2 monitors",
  ],
  [NEW_RELIC]: [
    "Declare an incident for each New Relic issue",
    "Create an alert for each New Relic issue",
    // What the create wizard asks who to page by.
    "Who to page for new New Relic issues",
  ],
  [JIRA]: [
    "Create an alert when a Jira issue is created",
    "Create a Jira issue when an alert is created",
    "Jira Site URL",
    "Jira API URL",
    "Jira API Token (base64 of email:token)",
    "Jira Project Key",
    "Jira Issue Type",
    "OneUptime URL",
    "Create a Jira issue when an incident is declared",
    "Declare an incident when a Jira issue is created",
    "Move the Jira issue when the incident is acknowledged or resolved",
  ],
  [DYNAMICS]: [
    "Create an alert when a Dynamics 365 case is created",
    "Create a Dynamics 365 case when an alert is created",
    "Dynamics 365 Environment URL",
    "Directory (Tenant) ID",
    "Application (Client) ID",
    "Client Secret Value",
    "Case Link Column",
    "Customer for New Cases",
    "OneUptime URL",
    "Configuration Item Column",
    "Create a Dynamics 365 case when an incident is declared",
    "Declare an incident when a Dynamics 365 case is created",
  ],
  [DISCORD]: [
    "Tell Discord when an incident opens",
    "Notify Discord on new incident",
    "Discord Webhook URL",
  ],
  [TELEGRAM]: [
    "Tell Telegram when an alert fires",
    "Notify Telegram on new alert",
    "Telegram Chat ID",
  ],
};

/*
 * What another product draws, named on the page: the screens, buttons,
 * fields and events of Zabbix, Jira, PagerDuty, Opsgenie, ServiceNow,
 * Microsoft Entra ID, the Power Platform, Power Automate and the Plug-in
 * Registration Tool. Every language keeps them as written: those products
 * draw them in English for most readers, and a reader looks for them as
 * written. Some are a Dashboard label too ("Add", "Settings → Integrations"),
 * which is why they are listed rather than drawn.
 */
export const OTHER_NAMES: Readonly<Record<string, ReadonlyArray<string>>> = {
  [ZABBIX]: [
    "OneUptime",
    "Alerts → Media types",
    "Administration → Media types",
    "Create media type",
    "Name",
    "Type",
    "Parameters",
    "Script",
    "Message templates",
    "Problem",
    "Problem recovery",
    "Add",
    "Users → Users",
    "Administration → Users",
    "Create user",
    "User role",
    "Media",
    "Send to",
    "When active",
    "Alerts → Actions → Trigger actions",
    "Configuration → Actions",
    "Create action",
    "Conditions",
    "Trigger severity is greater than or equals Warning",
    "Operations",
    "Recovery operations",
    "Test",
    "Reports → Action log",
    // The user role, the user group and the API token the templates that call Zabbix act with.
    "Users → User roles",
    "Access to API",
    "Acknowledge problems",
    "Add problem comments",
    "Close problems",
    "Users → User groups",
    "Read",
    "Read-write",
    "Users → API tokens",
    "Create API token",
    "Set expiration date and time",
    "Auth token",
    "Allow manual close",
    "Problem update",
    "Update operations",
    // The media type's Type, as Zabbix names it (DocsWorkflowStepNames).
    "Webhook",
  ],
  [PAGERDUTY]: [
    "Integrations",
    "Add an integration",
    "Events API V2",
    "Integration Key",
  ],
  [OPSGENIE]: ["API", "API Key", "Settings → Integrations", "Integrations"],
  [SERVICENOW]: ["System Definition → Tables"],
  [JIRA]: [
    "Browse Projects",
    "Create Issues",
    "Edit Issues",
    "Add Comments",
    "Transition Issues",
    "Issue created",
    "Issue updated",
    "Comment created",
    "Create API token",
    "Create API token with scopes",
    "Directory → Service accounts",
    "Settings → System → WebHooks",
    "Advanced",
    "Create a WebHook",
    "Issue related events",
    "Exclude body",
    "Comment updated",
    "Space settings → Automation",
    "Project settings → Automation",
    "Settings → System → Global automation",
    "Work item transitioned",
    "Issue transitioned",
    "Done",
    "Work item updated",
    "Send web request",
    "Web request URL",
    "HTTP method",
    "Custom data",
    "Hide",
    "Profile → Personal access tokens → Create token",
    "Send outgoing web request",
    "Administration → System → General configuration",
  ],
  [DYNAMICS]: [
    "Case",
    "Microsoft Entra ID",
    "App registrations → New registration",
    "Supported account types",
    "Accounts in this organizational directory only",
    "Register",
    "Overview",
    "Application (client) ID",
    "Directory (tenant) ID",
    "Certificates & secrets → Client secrets → New client secret",
    "Value",
    "Manage → Environments",
    "Settings → Users + permissions → Application users",
    "+ New app user",
    "+ Add an app",
    "Add",
    "Business unit",
    "Security roles",
    "Note",
    "Activity",
    "Account",
    "Contact",
    "Save",
    "Create",
    "Tables → Case → Columns",
    "New column",
    "Data type",
    "Single line of text",
    "Logical name",
    "Problem Solved",
    "Environments",
    "Environment URL",
    "Certificates & secrets",
    "Secret ID",
    "Automated cloud flow",
    "Microsoft Dataverse",
    "When a row is added, modified or deleted",
    "Scope",
    "Organization",
    "HTTP",
    "Method",
    "URI",
    "Filter rows",
    "Register New WebHook",
    "HttpHeader",
    "Event Pipeline Stage of Execution",
    "PostOperation",
    "Execution Mode",
    "Asynchronous",
    "Close",
    "Update",
    "Change type",
    "Table name",
    "Select columns",
    "Get a row by ID",
    "Filtering Attributes",
  ],
  // Grafana's screens and fields: its contact point and notification policies.
  [GRAFANA]: [
    "Alerting → Contact points",
    "+ Add contact point",
    "Alerting",
    "Alerts & IRM",
    "Contact points",
    "Notification configuration",
    "Integration",
    "URL",
    "HTTP Method",
    "Save contact point",
    "Alerting → Notification policies",
    "Max Alerts",
    "Test",
    /*
     * The contact point's integration, as Grafana names it: the first
     * Webhook on the page (the others are OneUptime's trigger, drawn).
     */
    "Webhook",
  ],
  // Datadog's monitor states, and the fields of its Webhooks integration.
  [DATADOG]: [
    "Warn",
    "No Data",
    "Name",
    "URL",
    "Payload",
    "Test Notifications",
    "Alert",
  ],
  // New Relic's destination and workflow screens, and when a workflow notifies.
  [NEW_RELIC]: [
    "Alerts → Destinations",
    "Webhook name",
    "Endpoint URL",
    "Use authorization",
    "Alerts → Workflows",
    "Add a workflow",
    "Update message",
    "Notify when",
    "Activated",
    "Acknowledged",
    "Closed",
    "Activate workflow",
    "Send test notification",
    // The destination's type, as New Relic names it (DocsWorkflowStepNames).
    "Webhook",
  ],
  // A SOAR playbook's HTTP request action, Google Cloud and SecOps.
  [GOOGLE_SECOPS]: [
    "HTTP request",
    "Method",
    "URL",
    "Body",
    "Chronicle API Viewer",
    // The role a key that sends events to Google SecOps needs.
    "Chronicle API Editor",
    "Keys",
    "JSON",
    "SIEM Settings → Profile",
  ],
  // The Azure portal and Microsoft Entra ID.
  [SENTINEL]: [
    "Microsoft Entra ID",
    "App registrations → New registration",
    "Supported account types",
    "Accounts in this organizational directory only",
    "Register",
    "Overview",
    "Certificates & secrets → Client secrets → New client secret",
    "Add",
    "Value",
    "Secret ID",
    "Access control (IAM) → Add → Add role assignment",
    "Role",
    "Microsoft Sentinel Reader",
    "Members",
    "User, group, or service principal",
    "Select members",
    "Review + assign",
    // Where a destination's table, rule and role are made.
    "Tables → Create → New custom log (DCR-based)",
    "Monitoring Metrics Publisher",
    "JSON View",
  ],
  [DEFENDER]: [
    "Microsoft Entra ID",
    "App registrations → New registration",
    "Supported account types",
    "Accounts in this organizational directory only",
    "Register",
    "Overview",
    "API permissions → Add a permission → Microsoft Graph → Application permissions",
    "Add permissions",
    "Grant admin consent for",
    "Granted",
    "Certificates & secrets → Client secrets → New client secret",
    "Add",
    "Value",
    "Secret ID",
    "Certificates & secrets",
    // Blocking (#10346): the Defender API's permission, and the portal's switches it needs.
    "API permissions → Add a permission → APIs my organization uses",
    "Application permissions",
    "Settings → Endpoints → Advanced features",
    "Custom network indicators",
    "Allow or block file",
  ],
  // The Falcon console.
  [CROWDSTRIKE]: [
    "Support and resources → API clients and keys",
    "Create API client",
    "API scopes",
    "Alerts → Read",
    "API clients and keys",
    "Endpoint security → Endpoint detections",
    "Next-Gen SIEM → Alerts",
    // Blocking files (#10346): the API client's IOC Management scopes.
    "IOC Management → Read",
    "Write",
  ],
  // Splunk Web's token settings.
  [SPLUNK]: [
    "Settings → Tokens",
    "Enable Token Authentication",
    "New Token",
    "User",
    "Audience",
    "Expiration",
    "Create",
    // Where a destination's HTTP Event Collector token is made.
    "Settings → Data inputs → HTTP Event Collector",
    "Global Settings",
  ],
  // Kibana.
  [ELASTIC]: [
    "Stack Management → API keys",
    "Create API key",
    "Base64",
    // The key a destination writes with, as Kibana shows it.
    "Encoded",
  ],
  // The AWS console: Security Hub and IAM.
  [AWS_SECURITY_HUB]: [
    "Security Hub → Settings → Regions",
    "Policies → Create policy",
    "JSON",
    "Users → Create user",
    "Security credentials → Access keys → Create access key",
    "Third-party service",
  ],
  // The Okta Admin Console.
  [OKTA]: [
    "Admin Console",
    "Security → API",
    "Tokens",
    "Create token",
    "Any IP",
    "Token Value",
  ],
  // The Microsoft Entra admin center, and Audit in the Microsoft Purview portal.
  [ENTRA_ID]: [
    "Audit",
    "Start recording user and admin activity",
    "App registrations",
    "New registration",
    "Supported account types",
    "Accounts in this organizational directory only",
    "Register",
    "Overview",
    "API permissions → Add a permission → Microsoft Graph → Application permissions",
    "Add permissions",
    "Add a permission → Office 365 Management APIs → Application permissions",
    "Grant admin consent for",
    "Granted",
    "Certificates & secrets → Client secrets → New client secret",
    "Add",
    "Value",
    "Secret ID",
  ],
  // The Google Cloud console and the Google Admin console.
  [GOOGLE_WORKSPACE]: [
    "APIs & Services → Library",
    "Admin SDK API",
    "Enable",
    "IAM & Admin → Service accounts → Create service account",
    "Done",
    "Unique ID",
    "Keys",
    "Add key → Create new key → JSON",
    "Security → Access and data control → API controls → Manage domain-wide delegation",
    "Add new",
    "Client ID",
    "OAuth scope",
    "Authorize",
    "Manage domain-wide delegation",
    "Account → Admin roles",
  ],
  // The Cloudflare dashboard's API token form.
  [CLOUDFLARE]: [
    "My Profile → API Tokens",
    "Create Token",
    "Create Custom Token",
    "Permissions",
    "Zone Resources",
    "Continue to summary",
  ],
  // A fine-grained token's permission, as GitHub's settings name it.
  [GITHUB]: ["Issues", "Read and write"],
  // A GitLab project's overview and settings.
  [GITLAB]: ["Copy project ID", "Settings → Access tokens"],
  // A Discord channel's settings and permissions.
  [DISCORD]: [
    "Manage Webhooks",
    "Edit Channel",
    "Integrations → Webhooks",
    "New Webhook",
    "Copy Webhook URL",
  ],
};

/*
 * Bold names no Dashboard locale has as a label, kept as written in every
 * language: the ⋯ menu, a symbol everywhere, and a custom field's name,
 * which is code. (The grant type, Client Credentials, is a label of the
 * SMTP form's OAuth answers now, and reads the same in every language:
 * i18n/SameAsEnglish.json. What the OAuth 2.0 variable's card says once a
 * token is fetched, Access Token Fetched, was drawn in English and kept
 * here until c29ecc007f5 (#6868) gave it a key worded in every locale: each
 * language's page names it as its Dashboard draws it.)
 */
export const KEPT_AS_WRITTEN: Readonly<Record<string, ReadonlyArray<string>>> =
  {
    /*
     * (The Alertmanager watchdog's conditions, Recieved In Minutes and Not
     * Recieved In Minutes, were kept too until 31eadaee92e gave them keys,
     * worded in every language in f155e8e0998: the criteria form draws them
     * translated, so the page names them as drawn.)
     */
    [DYNAMICS]: ["⋯", "`customFields.dynamicsCaseId`."],
    /*
     * What the Security Events connection pages name that no Dashboard
     * locale words: the providers' titles and the checks a test reports,
     * which the server names (#6701). A version is a version. (The Health
     * states, Data to import and the run details' counts and fields are
     * labels since #6658: the Dashboard draws them through the locales, so
     * each language's page names them as drawn. Instance resource name,
     * Service account JSON, Directory (tenant) ID, Application (client) ID,
     * Subscription ID, the Azure clouds, Access key ID, Secret access key,
     * Waiting for first poll and Okta System Log are labels too. Since #6700
     * so is every setting the connector catalog names - Resource group,
     * Workspace name, Falcon cloud, Splunk management URL, Authentication
     * token, Kibana URL, Kibana space, Session token, Okta organization URL,
     * API token, Event filter, Administrator email - which the connection
     * form draws through the locales. And the labels the Dashboard builds
     * from a sentence and a value - Preview detections, Returned by Google
     * SecOps, Remove the stored Password - are TEMPLATE_LABELS since #6703:
     * each language's page names them as its Dashboard fills them.)
     */
    [GOOGLE_SECOPS]: [
      "Read late alerts by detection time",
      "Authenticate with Google",
      "Read rule detections",
      "Read curated rule detections",
      "Read the alerts view",
      "Detections available to import",
      "Background workers",
      "Poll scheduler",
      "Security event storage",
      "13.0.0",
    ],
    [SENTINEL]: [
      "Microsoft Sentinel",
      "Authenticate with Microsoft Entra",
      "Read incidents",
      "Incidents available to import",
      "Background workers",
      "Poll scheduler",
      "Security event storage",
    ],
    [DEFENDER]: [
      "Microsoft Defender XDR",
      "Authenticate with Microsoft Entra",
      "Read alerts from Microsoft Graph",
      "Alerts available to import",
      "Block with Microsoft Defender",
      "Background workers",
      "Poll scheduler",
      "Security event storage",
    ],
    [CROWDSTRIKE]: [
      "CrowdStrike Falcon",
      "US-1 (api.crowdstrike.com)",
      "US-2 (api.us-2.crowdstrike.com)",
      "EU-1 (api.eu-1.crowdstrike.com)",
      "US-GOV-1 (api.laggar.gcw.crowdstrike.com)",
      "Authenticate with CrowdStrike Falcon",
      "Read alerts from the Falcon Alerts API",
      "Alerts available to import",
      "Block with CrowdStrike Falcon",
      "Background workers",
      "Poll scheduler",
      "Security event storage",
    ],
    [SPLUNK]: [
      "Splunk Enterprise Security",
      "Authenticate with Splunk",
      "Run the search on Splunk",
      "Notable events available to import",
      "Background workers",
      "Poll scheduler",
      "Security event storage",
    ],
    [ELASTIC]: [
      "Elastic Security",
      "Authenticate with Kibana",
      "Read detection alerts",
      "Alerts available to import",
      "Background workers",
      "Poll scheduler",
      "Security event storage",
    ],
    [AWS_SECURITY_HUB]: [
      "AWS Security Hub",
      "Authenticate with AWS",
      // A connection's IAM role (#14913).
      "Sign in to the IAM role",
      "Read findings",
      // The poller's hourly sweep (LATE_SWEEP_CHECK_NAME, #12570).
      "Read late records",
      "Findings available to import",
      "Background workers",
      "Poll scheduler",
      "Security event storage",
    ],
    [OKTA]: [
      "Authenticate with Okta",
      "Read System Log events",
      "Events available to import",
      "Background workers",
      "Poll scheduler",
      "Security event storage",
    ],
    [ENTRA_ID]: [
      "Authenticate with Microsoft Entra",
      "Read sign-ins",
      "Read directory changes",
      "Read risk detections",
      "Read background and app sign-ins",
      "Read the Microsoft 365 audit log",
      // The poller's hourly sweep (LATE_SWEEP_CHECK_NAME, #12570).
      "Read late records",
      "Records available to import",
      "Background workers",
      "Poll scheduler",
      "Security event storage",
    ],
    [GOOGLE_WORKSPACE]: [
      "Authenticate with Google",
      "Read the audit logs",
      "Read Drive activity",
      // The scope security cases read groups with (#11552).
      "Read groups for security cases",
      // The poller's hourly sweep (LATE_SWEEP_CHECK_NAME, #12365).
      "Read late records",
      "Read late OAuth token activity",
      "Activities available to import",
      "Background workers",
      "Poll scheduler",
      "Security event storage",
    ],
    [CLOUDFLARE]: [
      "Cloudflare",
      "Verify the API token",
      "List the zones",
      "Read firewall events",
      "What each zone's plan gives",
      "Firewall events available to import",
      "Background workers",
      "Poll scheduler",
      "Security event storage",
      // The checks blocking adds to a test (CloudflareBlocking.checkWriteAccess).
      "How blocking is set up",
      "Edit the lists",
      "Edit custom rules in each zone",
      "Edit IP Access Rules",
      // Challenge This Network's permission, where every block takes a list (#10894).
      "Challenge a network by its ASN",
    ],
    /*
     * The checks CrowdSec's test reports, which the server names (#11158).
     * (CrowdSec's own name was kept too until the threat intel feed's
     * CrowdSec step gave it a key, the same in every language, #11521.)
     */
    [CROWDSEC]: [
      "Reach CrowdSec's Local API",
      "Sign in to the Local API",
      "Read CrowdSec's allowlists",
      "Block with CrowdSec",
      "Background workers",
      "Security event storage",
      "Alerts received",
    ],
    // Server test check names and brand name kept as written (#11811).
    [NEUVECTOR]: ["NeuVector", "Background workers"],
    // The button that inserts a value into a step's setting: a symbol.
    [DISCORD]: ["{ }"],
    [TELEGRAM]: ["{ }"],
  };

/*
 * Bold labels the Dashboard builds from a sentence and a value (#6703), by
 * page: the diagnostics' Preview button names the records the connector
 * imports, the run details name the provider a count was returned by, and
 * the connection form's switch to remove a stored secret names the setting.
 * No locale has the English label as a key, so each is named with the
 * template and the values the Dashboard fills it with (drawnTemplateLabel),
 * and each language's page quotes it as that language's Dashboard draws it.
 */
function preview(records: string): DashboardTemplateLabel {
  return {
    label: `Preview ${records}`,
    template: "Preview {{records}}",
    // connectorRecordsTerm: the records' name, cased as inside a sentence.
    values: { records: translatableTerm(records, { inSentence: true }) },
  };
}

function removeStored(field: string): DashboardTemplateLabel {
  return {
    label: `Remove the stored ${field}`,
    template: "Remove the stored {{field}}",
    // The setting's title, as the form names it.
    values: { field: translatableTerm(field) },
  };
}

export const TEMPLATE_LABELS: Readonly<
  Record<string, ReadonlyArray<DashboardTemplateLabel>>
> = {
  [GOOGLE_SECOPS]: [
    preview("detections"),
    {
      label: "Returned by Google SecOps",
      template: "Returned by {{provider}}",
      // The provider's title: a name, drawn as written.
      values: { provider: "Google SecOps" },
    },
  ],
  [SENTINEL]: [preview("incidents")],
  [DEFENDER]: [preview("alerts")],
  [CROWDSTRIKE]: [preview("alerts")],
  [SPLUNK]: [
    removeStored("Authentication token"),
    removeStored("Password"),
    preview("notable events"),
  ],
  [ELASTIC]: [preview("alerts")],
  [AWS_SECURITY_HUB]: [removeStored("Session token"), preview("findings")],
  [OKTA]: [preview("log events")],
  [ENTRA_ID]: [preview("records")],
  [GOOGLE_WORKSPACE]: [preview("audit events")],
  [CLOUDFLARE]: [preview("firewall events")],
};

// The plans the pages name: the Dashboard shows a plan's name as written.
export const PLAN_NAMES: Readonly<Record<string, ReadonlyArray<string>>> = {
  [ZABBIX]: ["Growth"],
  [DATADOG]: ["Growth"],
  [NEW_RELIC]: ["Growth"],
  [PAGERDUTY]: ["Growth"],
  [OPSGENIE]: ["Growth"],
  [SERVICENOW]: ["Growth"],
  [JIRA]: ["Growth"],
  [DYNAMICS]: ["Growth"],
  [GITHUB]: ["Growth"],
  [GITLAB]: ["Growth"],
  [DISCORD]: ["Growth"],
  [TELEGRAM]: ["Growth"],
};

/*
 * Bold words that are emphasis or a list item's lead, not a label of any
 * product: a translation words them freely. "OneUptime → Jira" heads a
 * group of templates in a table, which the picker does not draw.
 */
export const PROSE: Readonly<Record<string, ReadonlyArray<string>>> = {
  [OVERVIEW]: [
    "Inbound",
    "Outbound",
    "Outbound:",
    "Inbound:",
    "Built-in integrations",
  ],
  [ZABBIX]: [
    "With the templates",
    "With the monitor",
    "Treat the URL like a password.",
    "Links go to your Zabbix.",
    "Keep the API token to what the workflow does.",
    "Send only what needs an incident.",
    "Self-hosted?",
  ],
  [JIRA]: [
    "project",
    "space",
    "issue",
    "work item",
    "Jira Cloud",
    "OneUptime → Jira",
    "Jira → OneUptime",
    "No public notes.",
    "No status page.",
    "Two severities, so Medium becomes Low.",
    "Alert links and labels.",
    "Numbers say what they number.",
    "Private alerts.",
    "Monitors raise alerts on their own, and can raise a lot of them.",
    "service account",
    "turn it on first",
    "Using both templates that create a record?",
    "Jira only calls HTTPS, on its allowed ports.",
    "Anyone who has the URL can trigger the workflow.",
    "Every event is a run.",
    "An issue is linked to an incident or to an alert, never both.",
    "A record has one issue.",
    "Markers in the text.",
    "Labels on new issues.",
    "States only move forward, on both sides.",
    "Only forward.",
    "The usual names first.",
    "Never a guess that drops the work.",
    "Two ways to the same status.",
    "Jira Cloud only.",
    "Incidents declared from Jira are quiet.",
    "Private incidents and alerts stay in OneUptime.",
    "Nothing moves backwards.",
    "Every alert gets an issue.",
    "The first few seconds can miss the issue.",
    "Private and public mean different things in Jira.",
    "Edit comments say how the record stands, not what changed.",
    "Formatting does not cross over.",
    "Workflows created before the Jira Site URL link the issue at the site the event names.",
    "A bad or expired token rarely says so.",
    "The same event can arrive twice.",
    "Atlassian Document Format",
    "Priority",
    "Assignee",
    "Labels",
    "Components",
    "Custom fields",
    "Comment",
    "Transition",
    "The Jira Site URL is your base URL",
    "Personal access tokens",
    "Automation is built in",
    "Webhook delivery is asynchronous",
  ],
  [DYNAMICS]: [
    "OneUptime → Dynamics 365",
    "Dynamics 365 → OneUptime",
    "Monitors raise alerts on their own, and can raise a lot of them.",
    "How the templates sign in.",
    "turn it on first",
    "Anyone who has the URL can trigger the workflow.",
    "Every event is a run",
    "Using both create-from-case templates?",
    "A case is linked to an incident or to an alert, never both.",
    "A record has one case.",
    "Markers in the text.",
    "The link from the first save.",
    "States only move forward, on both sides.",
    "Microsoft's commercial cloud.",
    "Dynamics 365 can refuse to resolve a case.",
    "Records and cases never move backwards.",
    "Notes and descriptions are plain text.",
    "Edited notes are not copied",
    "Private incidents and alerts stay in OneUptime",
    "Every case gets a record.",
    "The same event can arrive twice.",
  ],
  [ALERTMANAGER]: ["Treat the URL like a password.", "Self-hosted?"],
  [GRAFANA]: ["Treat the URL like a password.", "Self-hosted?"],
  [DATADOG]: [
    "Treat the URL like a password.",
    "Links go to Datadog.",
    "Self-hosted?",
  ],
  [NEW_RELIC]: [
    "Treat the URL like a password.",
    "Links go to New Relic.",
    "Self-hosted?",
  ],
  [GOOGLE_SECOPS]: [
    "Rule detections by created time.",
    "Curated rule detections by created time.",
    "The alerts view by detection time.",
    "sweeps the alerts view over the 24 hours before its window",
    "created time",
    "24 hours",
    "1 minute",
    "20",
    "200",
    "16",
    "4 minutes",
    "Narrow.",
    "Grow back.",
    "Move past a single minute.",
    "Data to import.",
    "Rule run frequency and detection latency.",
    "Read the last run's counts.",
    "Is anything polling at all?",
    "Look in the right place.",
    "Google's own severity",
    "The alert's severity",
    "The rule's `meta` severity.",
    "The rule's `$risk_score` outcome",
    "Health is Partial import",
    "running app and worker image versions",
    "Connections move automatically.",
    "Recent run history comes along.",
    "The earlier rows are disabled, not deleted.",
    "A connection that cannot be moved stays where it was.",
    "The API routes changed.",
    "Events carry a new connection attribute.",
    "Search.",
    "Correlation.",
    "Detection rules.",
    "Monitors.",
    "Dashboards and AI.",
  ],
  [SENTINEL]: [
    "Creation time is the cursor.",
    "The first poll looks back 24 hours",
    "Every later poll starts 1 minute before the saved cursor",
    "A poll reads at most 24 hours past the cursor.",
    "Duplicates are dropped by the incident's GUID",
    "Narrow.",
    "Grow back.",
    "Move past a single minute.",
    "Search.",
    "Correlation.",
    "Detection rules.",
    "Monitors.",
  ],
  [DEFENDER]: [
    "Creation time is the cursor.",
    "The first poll looks back 24 hours",
    "Every later poll starts 1 minute before the saved cursor",
    "A poll reads at most 24 hours past the cursor.",
    "Duplicates are dropped by the alert's `id`",
    "A failed run changes nothing.",
    "Narrow.",
    "Grow back.",
    "Move past a single minute.",
    "Search.",
    "Correlation.",
    "Detection rules.",
    "Monitors.",
  ],
  [CROWDSTRIKE]: [
    "Creation time is the cursor.",
    "The first poll looks back 24 hours",
    "Every later poll starts 1 minute before the saved cursor",
    "A poll reads at most 24 hours past the cursor.",
    "Duplicates are dropped by `composite_id`",
    "Each window costs",
    "Narrow.",
    "Grow back.",
    "Move past a single minute.",
    "Search.",
    "Correlation.",
    "Detection rules.",
    "Monitors.",
  ],
  [SPLUNK]: [
    "Creation time is the cursor.",
    "The first poll looks back 24 hours",
    "Every later poll starts 1 minute before the saved cursor",
    "A poll reads at most 24 hours past the cursor.",
    "Duplicates are dropped by `event_id`",
    "Narrow.",
    "Grow back.",
    "Move past a single minute.",
    "Search.",
    "Correlation.",
    "Detection rules.",
    "Monitors.",
  ],
  [ELASTIC]: [
    "Creation time is the cursor.",
    "The first poll looks back 24 hours",
    "Every later poll starts 1 minute before the saved cursor",
    "A poll reads at most 24 hours past the cursor.",
    "Duplicates are dropped by the alert's `_id`",
    "Narrow.",
    "Grow back.",
    "Move past a single minute.",
    "Search.",
    "Correlation.",
    "Detection rules.",
    "Monitors.",
  ],
  [AWS_SECURITY_HUB]: [
    "Creation time is the cursor.",
    "The first poll looks back 24 hours",
    "Every later poll starts 10 minutes before the saved cursor.",
    "A poll reads at most 24 hours past the cursor.",
    "Duplicates are dropped by the finding's `Id`",
    "Narrow.",
    "Grow back.",
    "Move past a single minute.",
    "Search.",
    "Correlation.",
    "Detection rules.",
    "Monitors.",
  ],
  [OKTA]: [
    "Publish time is the cursor.",
    "The first poll looks back 24 hours",
    "Every later poll starts 5 minutes before the saved cursor.",
    "A poll reads at most 24 hours past the cursor.",
    "Duplicates are dropped by `uuid`",
    "Narrow.",
    "Grow back.",
    "Move past a single minute.",
    "Search.",
    "Correlation.",
    "Detection rules.",
    "Monitors.",
  ],
  [ENTRA_ID]: [
    "Records are read by when Entra ID recorded them",
    "The first poll looks back 24 hours",
    "Every later poll starts 10 minutes before the saved cursor.",
    "A poll reads at most 24 hours past the cursor.",
    "A tenant without Microsoft Entra ID P1 or P2",
    "A failed run changes nothing.",
    "Narrow.",
    "Grow back.",
    "Move past a single minute.",
  ],
  [GOOGLE_WORKSPACE]: [
    "Activities are read by when they happened.",
    "The first poll looks back 24 hours",
    "Every later poll starts 5 minutes before the saved cursor",
    "A poll reads at most 24 hours past the cursor.",
    "Drive is read one event at a time",
    "A failed run changes nothing.",
    "Narrow.",
    "Grow back.",
    "Move past a single minute.",
  ],
  [CLOUDFLARE]: [
    "Events are read by when they happened at the edge.",
    "The first poll looks back 24 hours",
    "Every later poll starts 10 minutes before the saved cursor",
    "A poll reads at most 24 hours past the cursor.",
    "Zones are read in turn",
    "Cloudflare's rate limits are kept.",
    "A zone the token cannot read holds nothing up.",
    "A failed run changes nothing.",
    "Narrow.",
    "Grow back.",
    "Move past a single minute.",
  ],
  [NEUVECTOR]: [
    "Containers and pods only:",
    "Pod container resolution:",
    "Ambiguity protection:",
    "Protected Entities:",
  ],
  [GITHUB]: ["GitHub Enterprise Server.", "Assign it.", "Only some incidents."],
  [GITLAB]: [
    "A GitLab of your own.",
    "The project's path for its ID.",
    "Assign it.",
    "Only some incidents.",
  ],
  [DISCORD]: [
    "outbound",
    "Format with Discord's Markdown.",
    "Mind the 2,000-character limit.",
    "Post more than new incidents.",
    "Only Discord's own addresses.",
  ],
  [TELEGRAM]: [
    "outbound",
    "Plain text.",
    "Mind the 4,096-character limit.",
    "Incidents too.",
    "The token's shape is checked.",
  ],
};

/*
 * The variables an Incoming Request monitor's grouping adds to its incident
 * templates, named after the last segment of the grouping path, which an
 * alerting tool's page uses in a title or names. The facts suites hold each
 * to the grouping the page sets.
 */
export const GROUPING_VARIABLES: Readonly<
  Record<string, ReadonlyArray<string>>
> = {
  [ALERTMANAGER]: ["fingerprint"],
  [GRAFANA]: ["fingerprint"],
};

/*
 * The double braces a page writes that are another tool's, not a reference the
 * workflow runtime reads: the variables of New Relic's payload template, as
 * the page's payload writes them. The New Relic facts hold each to that payload.
 */
export const OTHER_TOOL_VARIABLES: Readonly<
  Record<string, ReadonlyArray<string>>
> = {
  /*
   * CrowdSec's notification template (#11158): Go's, rendering the alerts
   * as JSON. CrowdSecDocsFacts holds it to the notification Send alerts
   * hands out.
   */
  [CROWDSEC]: [".|toJson"],
  [NEW_RELIC]: [
    "json issueId",
    "json issuePageUrl",
    "json annotations.title.[0]",
    "json priority",
    "json entitiesData.names",
    "json totalIncidents",
    "json state",
    "json isAcknowledged",
    "json triggerEvent",
    "json isCorrelated",
    "createdAt",
    "updatedAt",
    "json accumulations.source",
    "json accumulations.policyName",
    "json accumulations.conditionName",
    "json workflowName",
  ],
};

/*
 * Names a translation writes as the English does, in prose and tables too:
 * products, tools, protocols and the like. A line made of them alone is not
 * a line left untranslated.
 */
export const PRODUCT_NAMES: ReadonlyArray<string> = [
  "OneUptime Cloud",
  "OneUptime",
  "Zabbix",
  "Jira Service Management",
  "Jira Data Center",
  "Jira Cloud",
  "Jira Server",
  "Jira",
  "Atlassian",
  "PagerDuty",
  "Opsgenie",
  "ServiceNow",
  "Microsoft Dynamics 365",
  "Dynamics 365 Customer Service",
  "Dynamics 365",
  "Dynamics",
  "Dataverse",
  "Power Automate",
  "Power Platform",
  "Microsoft Entra ID",
  "Entra ID",
  "Microsoft",
  "Azure",
  "Prometheus Alertmanager",
  "Alertmanager",
  "Grafana OnCall",
  "Grafana",
  "Datadog",
  "Huntress",
  "Google SecOps",
  "Microsoft Sentinel",
  "Microsoft Defender XDR",
  "CrowdStrike Falcon",
  "Splunk Enterprise Security",
  "Splunk On-Call",
  "Splunk",
  "Elastic Security",
  "AWS Security Hub",
  "Okta System Log",
  "Okta",
  "Cloudflare WAF",
  "Cloudflare",
  "NeuVector",
  "incident.io",
  "UptimeRobot",
  "Atlassian Statuspage",
  "Better Stack",
  "Pingdom",
  "StatusCake",
  "Uptime Kuma",
  "Zendesk",
  "New Relic",
  "GitHub",
  "GitLab",
  "Slack",
  "Microsoft Teams",
  "Mattermost",
  "Discord",
  "Telegram",
  "Twilio",
  "SendGrid Inbound Email",
  "SendGrid",
  "IRC",
  "AWS",
  "SNS",
  "REST",
  "JSON",
  "JQL",
  "HTTPS",
  "HTTP",
  "OAuth",
  "API",
  "URL",
  "Linux",
  "macOS",
];
