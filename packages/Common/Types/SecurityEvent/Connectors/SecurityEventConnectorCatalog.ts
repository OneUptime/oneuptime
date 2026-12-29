import IconProp from "../../Icon/IconProp";
import ProviderLogo from "../../ProviderLogo/ProviderLogo";
import {
  CROWDSEC_CA_CERTIFICATE_KEY,
  CROWDSEC_CHALLENGE_WITH_CAPTCHA_KEY,
  CROWDSEC_CLIENT_CERTIFICATE_KEY,
  CROWDSEC_CLIENT_KEY_KEY,
} from "../CrowdSec/CrowdSecConnectionSettings";
import {
  NEUVECTOR_API_KEY_KEY,
  NEUVECTOR_CA_CERTIFICATE_KEY,
  NEUVECTOR_CONTROLLER_URL_KEY,
  NEUVECTOR_PASSWORD_KEY,
  NEUVECTOR_USERNAME_KEY,
} from "../NeuVector/NeuVectorConnectionSettings";
import { GOOGLE_SECOPS_SUPPORTED_REGIONS } from "../GoogleSecOpsRegion";
import { ConnectorFieldChoicesFromProvider } from "./ConnectorFieldChoices";
import SecurityEventConnectorProvider from "./SecurityEventConnectorProvider";
import { translationKey } from "../../Translator";

/*
 * Everything the product needs to know about a provider that is NOT code:
 * what to call it, which fields its connection form asks for, which of
 * those are secrets, where its docs live, and how it attributes the
 * events it imports. Shared by the dashboard (form generation, table
 * labels, provider picker), the server (validation of config and secrets
 * on create/update) and the docs tests (every provider has a page that
 * names every field).
 *
 * Field keys are the keys stored in SecurityEventConnection.config
 * (non-secret, readable) and SecurityEventConnection.secrets (encrypted,
 * write-only) respectively. Connectors read their settings by these keys.
 *
 * Words a reader sees in the connection form - a provider's description, a
 * field's title, description and choices, a placeholder written as words -
 * are wrapped in translationKey(), so the Dashboard's extractor reads them
 * into its locales and the form draws them in the reader's language. Names
 * (Microsoft Sentinel, CrowdStrike Falcon) and placeholders that show a
 * value to type (a GUID, an address, a query) stay as written.
 */

export type SecurityEventConnectorCategory =
  | "SIEM"
  | "EDR / XDR"
  | "Cloud security"
  | "Network security"
  | "Identity";

/*
 * In the order the connection form groups the products. Each is a key: the
 * form, the provider tiles and the Events card draw it in the reader's
 * language.
 */
export const SecurityEventConnectorCategories: Array<SecurityEventConnectorCategory> =
  [
    translationKey("SIEM"),
    translationKey("EDR / XDR"),
    translationKey("Cloud security"),
    translationKey("Network security"),
    translationKey("Identity"),
  ];

/*
 * "json" is a multi-line JSON document edited in a code editor, such as a
 * Google Cloud service-account key. It is stored as the pasted text, never
 * parsed into an object: the connector parses it, and the secrets blob only
 * holds scalar values.
 *
 * "pem" is a certificate or a private key in PEM, pasted whole into a box
 * of several lines (CrowdSec's CA certificate, a machine's client
 * certificate and key, #11517). Stored as the text, lines and all; the
 * connector checks it.
 */
export type ConnectorFieldType =
  | "text"
  | "url"
  | "password"
  | "number"
  | "toggle"
  | "dropdown"
  | "json"
  | "pem";

export interface ConnectorFieldOption {
  label: string;
  value: string;
  /*
   * What the choice means, in one line. A connection's form draws a field
   * whose choices say so as cards, one under the other, so they are compared
   * before one is picked; any other list is a dropdown.
   */
  description?: string | undefined;
}

export interface ConnectorField {
  key: string;
  title: string;
  description: string;
  type: ConnectorFieldType;
  required: boolean;
  placeholder?: string | undefined;
  options?: Array<ConnectorFieldOption> | undefined;
  defaultValue?: string | boolean | number | undefined;
  /*
   * A choice about what the connection does rather than where it connects:
   * the form asks it with the connection's other options (Open Cases From),
   * on its last step, instead of with the product's settings.
   */
  isOption?: boolean | undefined;
  /*
   * A setting most people leave as it is - optional, with a default the
   * description names: the form folds it under More fields.
   */
  isAdvanced?: boolean | undefined;
  /*
   * The choices are the product's own, read with the credentials on the
   * form: a Cloudflare token's accounts and zones (ConnectorFieldChoices).
   * The form asks such a field after the credentials, as a picker of what
   * they can read, never as a box to type an ID into.
   */
  choicesFromProvider?: ConnectorFieldChoicesFromProvider | undefined;
}

/*
 * One of the choices of another setting of the same connection: the setting's
 * key, and the values of it that count. A connection that does not say counts
 * as the setting's default (isConnectorSettingChosen).
 */
export interface ConnectorSettingChoice {
  key: string;
  values: Array<string>;
}

// A setting of a security event connection.
export interface SecurityEventConnectorField extends ConnectorField {
  /*
   * Keeps the setting to a choice of another config field - AWS's access key
   * to signing in with one: the form asks for it, and the server asks for it
   * and keeps it, only with that choice (isConnectorFieldAsked).
   */
  showWhen?: ConnectorSettingChoice | undefined;
  /*
   * Folded under More fields with this choice of another setting only, and
   * asked where it stands in the catalog with any other: AWS's IAM role is
   * what few give beside an access key, and what most have in mind who sign
   * in without one.
   */
  isAdvancedWhen?: ConnectorSettingChoice | undefined;
}

/*
 * What a "pem" field shows while it is empty: PEM's own first line, the
 * same in every language, so never a key of the locales (#11517).
 */
export const CROWDSEC_CERTIFICATE_PLACEHOLDER: string =
  "-----BEGIN CERTIFICATE-----";
export const CROWDSEC_PRIVATE_KEY_PLACEHOLDER: string =
  "-----BEGIN PRIVATE KEY-----";

/*
 * The connection setting that closes a product's alerts when the security
 * case they opened is closed in OneUptime (SecurityCaseSourceAlerts): a
 * toggle in the catalog of every provider whose alerts OneUptime can close.
 */
export const CLOSE_ALERTS_WHEN_CASE_CLOSES_KEY: string =
  "closeAlertsWhenCaseCloses";

/*
 * The Microsoft Entra ID connection's option that also reads the Microsoft
 * 365 audit log (Exchange, SharePoint, OneDrive, Teams) through the Office
 * 365 Management Activity API, with the same app registration.
 */
export const MICROSOFT_365_AUDIT_KEY: string = "includeMicrosoft365Audit";

/*
 * The Microsoft Entra ID connection's option that also reads the sign-ins
 * apps make for people in the background, and apps' own, that failed.
 */
export const ENTRA_BACKGROUND_SIGN_INS_KEY: string = "includeBackgroundSignIns";

// The Google Workspace connection's option that also reads Drive activity.
export const GOOGLE_WORKSPACE_DRIVE_KEY: string = "includeDrive";

/*
 * The setting that lets OneUptime enforce the project's blocklist through
 * a connection (#10346): Microsoft Defender's indicators block domains,
 * URLs, addresses and files on every machine, CrowdStrike Falcon's custom
 * IOCs block files. Off until someone turns it on, with the permission it
 * takes, and checked before every call that changes anything there: no
 * connection may change what it was only allowed to read.
 */
export const BLOCK_INDICATORS_KEY: string = "blockIndicators";

/*
 * How a connection to AWS Security Hub signs in (#14913): with an access key
 * of its own, as every one did before there was a choice, or as the server
 * OneUptime runs on, which whoever runs that server has to allow. With either,
 * the role a connection names is signed in to first.
 */
export const AWS_SIGN_IN_METHOD_KEY: string = "authMethod";
export const AWS_SIGN_IN_WITH_ACCESS_KEY: string = "access-key";
export const AWS_SIGN_IN_AS_SERVER: string = "server-identity";
export const AWS_REGION_KEY: string = "region";
export const AWS_ROLE_ARN_KEY: string = "roleArn";

// Whether a connection's settings let OneUptime block through it.
export function isBlockingTurnedOn(
  config: Record<string, unknown> | null | undefined,
): boolean {
  return Boolean(config) && config![BLOCK_INDICATORS_KEY] === true;
}

/*
 * A two-option presentation of alertingOnly: the alerting records are
 * always imported (a fixed, checked option) and a second option adds the
 * non-alerting ones. Checking the second option stores alertingOnly=false.
 */
export interface ConnectorAlertingOnlyControl {
  // Label of the control, e.g. "Data to import".
  title: string;
  description: string;
  // The always-imported option, e.g. "Alerts".
  alertingLabel: string;
  // Why the always-imported option cannot be cleared.
  alertingHint: string;
  // The optional option, e.g. "Detections".
  nonAlertingLabel: string;
  // How the two settings read in a table or a summary.
  alertingOnlySummary: string;
  withNonAlertingSummary: string;
}

/*
 * A re-read, on a slow beat, of what a provider makes readable later than
 * its cursorOverlapInMinutes covers (#12365): once every everyMinutes of
 * UTC time, one scheduled poll also reads again from lookBackMinutes before
 * its saved cursor up to where its window starts, and the id dedupe drops
 * what was imported before. A record made readable up to lookBackMinutes -
 * everyMinutes late is so read within everyMinutes of becoming readable,
 * while each poll's own overlap stays as short as most records are late.
 */
export interface SecurityEventConnectorLateSweep {
  everyMinutes: number;
  lookBackMinutes: number;
}

export interface SecurityEventConnectorDefinition {
  provider: SecurityEventConnectorProvider;
  title: string;
  // Stored on every imported event; also the dedupe scope.
  vendorName: string;
  productName: string;
  description: string;
  category: SecurityEventConnectorCategory;
  /*
   * A mark of its own for the product, where a generic icon is all there
   * is room for. No two providers share one.
   */
  icon: IconProp;
  /*
   * The product's official logo, drawn beside its name wherever the
   * product is named: the Add connection picker, the Connections empty
   * state, the connections list.
   */
  logo: ProviderLogo;
  // Docs path under /docs, e.g. "/docs/integrations/microsoft-sentinel".
  docsPath: string;
  defaultPollIntervalInMinutes: number;
  configFields: Array<SecurityEventConnectorField>;
  secretFields: Array<SecurityEventConnectorField>;
  /*
   * Whether the provider distinguishes alerting from non-alerting records
   * so the "alerts only" toggle on the connection means something.
   */
  supportsAlertingOnlyToggle: boolean;
  /*
   * How the connection form and diagnostics present alertingOnly, for a
   * provider whose own vocabulary is not "alerts only". Absent means the
   * generic "Alerts only" toggle. Only meaningful with
   * supportsAlertingOnlyToggle.
   */
  alertingOnlyControl?: ConnectorAlertingOnlyControl | undefined;
  // What one imported record is, in the customer's own vocabulary.
  importedRecordName: string;
  /*
   * How far before the saved cursor each poll starts. The creation
   * timestamp a source filters on is not always the moment the record
   * became readable: AWS Security Hub filters on the provider's CreatedAt,
   * which can precede delivery to Security Hub by many minutes, and Okta
   * documents that bounded System Log requests can omit delayed events.
   * Records re-read inside the overlap are dropped by the id dedupe, so a
   * generous overlap costs requests, never duplicates - on every poll: a
   * two hour overlap read 25 times what a five minute poll imports (#12365).
   * Where only a few records are that late, keep the overlap to what most
   * are and read the rest again in a lateSweep.
   */
  cursorOverlapInMinutes: number;
  /*
   * The provider's late sweep (SecurityEventConnectorLateSweep), for
   * records made readable later than the overlap. Absent: no sweep.
   */
  lateSweep?: SecurityEventConnectorLateSweep | undefined;
  /*
   * None of what the provider imports is an alert (OCSF Detection or
   * Incident Finding, IMPORTED_ALERT_CLASS_UIDS): Cloudflare's firewall
   * events are requests. So none opens a case on its own, the form does not
   * ask Open Cases From, and cases come from the detection rules that read
   * the events. Absent means the provider imports alerts.
   */
  importsNoAlerts?: boolean | undefined;
  /*
   * The product sends its alerts to OneUptime, rather than OneUptime
   * polling it for them: CrowdSec's http notification plugin posts each
   * alert to the ingest endpoint, naming the connection (#11158). Such a
   * connection is never polled - it has no poll interval, no Run now, no
   * preview or import of a time range - and its alerts open cases as a
   * polled product's do, at its Open Cases From. Absent means it is polled.
   */
  alertsArePushed?: boolean | undefined;
  /*
   * For a product that sends its alerts: how to send one now, in the
   * product's own words, for a connection none has arrived through yet.
   */
  howToSendTestAlert?: string | undefined;
  /*
   * What the form says of the product's settings, above them, where they
   * are not values from its console: CrowdSec's are for blocking alone,
   * and left empty for a connection that only receives alerts. Absent
   * means "Values from your {{vendor}} console. ...".
   */
  settingsDescription?: string | undefined;
}

/*
 * The most zones one Cloudflare connection reads. Each zone is its own query
 * on every poll, and Cloudflare's GraphQL Analytics API allows 300 queries
 * in five minutes: fifty zones read every five minutes leave room for the
 * rest of what reads the account. An account with more zones takes a second
 * connection for the rest.
 */
export const CLOUDFLARE_MAX_ZONES_PER_CONNECTION: number = 50;

const MICROSOFT_CLOUD_OPTIONS: Array<ConnectorFieldOption> = [
  { label: translationKey("Azure public cloud"), value: "public" },
  { label: translationKey("Azure Government (US)"), value: "usgov" },
];

/*
 * Microsoft Entra ID's clouds, one for each Microsoft 365 plan: a GCC tenant
 * signs in to the public cloud but reads its audit log from GCC's own
 * address, and DoD has addresses of its own (MicrosoftEntraIdClient).
 */
const MICROSOFT_ENTRA_ID_CLOUD_OPTIONS: Array<ConnectorFieldOption> = [
  { label: translationKey("Azure public cloud"), value: "public" },
  {
    label: translationKey("Azure public cloud, Microsoft 365 GCC"),
    value: "gcc",
  },
  { label: translationKey("Azure Government (US), GCC High"), value: "usgov" },
  { label: translationKey("Azure Government (US), DoD"), value: "dod" },
];

export const SecurityEventConnectorCatalog: Array<SecurityEventConnectorDefinition> =
  [
    {
      provider: SecurityEventConnectorProvider.MicrosoftSentinel,
      title: "Microsoft Sentinel",
      vendorName: "Microsoft",
      productName: "Microsoft Sentinel",
      description: translationKey(
        "Import Sentinel incidents from a Log Analytics workspace as Incident Finding events.",
      ),
      category: "SIEM",
      icon: IconProp.ShieldCheck,
      logo: ProviderLogo.MicrosoftSentinel,
      docsPath: "/docs/integrations/microsoft-sentinel",
      defaultPollIntervalInMinutes: 5,
      supportsAlertingOnlyToggle: false,
      importedRecordName: "incident",
      cursorOverlapInMinutes: 1,
      configFields: [
        {
          key: "tenantId",
          title: translationKey("Directory (tenant) ID"),
          description: translationKey(
            "The Microsoft Entra tenant that owns the app registration.",
          ),
          type: "text",
          required: true,
          placeholder: "00000000-0000-0000-0000-000000000000",
        },
        {
          key: "clientId",
          title: translationKey("Application (client) ID"),
          description: translationKey(
            "The app registration granted the Microsoft Sentinel Reader role on the workspace.",
          ),
          type: "text",
          required: true,
          placeholder: "00000000-0000-0000-0000-000000000000",
        },
        {
          key: "subscriptionId",
          title: translationKey("Subscription ID"),
          description: translationKey(
            "The Azure subscription that contains the workspace.",
          ),
          type: "text",
          required: true,
        },
        {
          key: "resourceGroup",
          title: translationKey("Resource group"),
          description: translationKey(
            "The resource group of the Log Analytics workspace.",
          ),
          type: "text",
          required: true,
        },
        {
          key: "workspaceName",
          title: translationKey("Workspace name"),
          description: translationKey(
            "The Log Analytics workspace Microsoft Sentinel is enabled on.",
          ),
          type: "text",
          required: true,
        },
        {
          key: "cloud",
          title: translationKey("Cloud"),
          description: translationKey(
            "Which Azure cloud hosts the tenant and workspace.",
          ),
          type: "dropdown",
          // Left out, the connector reads the public cloud (defaultValue).
          required: false,
          options: MICROSOFT_CLOUD_OPTIONS,
          defaultValue: "public",
          isAdvanced: true,
        },
      ],
      secretFields: [
        {
          key: "clientSecret",
          title: translationKey("Client secret"),
          description: translationKey(
            "A client secret of the app registration.",
          ),
          type: "password",
          required: true,
        },
      ],
    },
    {
      provider: SecurityEventConnectorProvider.MicrosoftDefenderXdr,
      title: "Microsoft Defender XDR",
      vendorName: "Microsoft",
      productName: "Microsoft Defender XDR",
      description: translationKey(
        "Import Defender XDR alerts through the Microsoft Graph security API as Detection Finding events.",
      ),
      category: "EDR / XDR",
      icon: IconProp.ShieldExclamation,
      logo: ProviderLogo.MicrosoftDefender,
      docsPath: "/docs/integrations/microsoft-defender-xdr",
      defaultPollIntervalInMinutes: 5,
      supportsAlertingOnlyToggle: false,
      importedRecordName: "alert",
      cursorOverlapInMinutes: 1,
      configFields: [
        {
          key: "tenantId",
          title: translationKey("Directory (tenant) ID"),
          description: translationKey(
            "The Microsoft Entra tenant that owns the app registration.",
          ),
          type: "text",
          required: true,
          placeholder: "00000000-0000-0000-0000-000000000000",
        },
        {
          key: "clientId",
          title: translationKey("Application (client) ID"),
          description: translationKey(
            "The app registration granted the SecurityAlert.Read.All application permission.",
          ),
          type: "text",
          required: true,
          placeholder: "00000000-0000-0000-0000-000000000000",
        },
        {
          key: "cloud",
          title: translationKey("Cloud"),
          description: translationKey("Which Azure cloud hosts the tenant."),
          type: "dropdown",
          // Left out, the connector reads the public cloud (defaultValue).
          required: false,
          options: MICROSOFT_CLOUD_OPTIONS,
          defaultValue: "public",
          isAdvanced: true,
        },
        {
          key: BLOCK_INDICATORS_KEY,
          title: translationKey(
            "Block domains, addresses and files with Defender",
          ),
          description: translationKey(
            "OneUptime adds Defender indicators for what you block. Needs the WindowsDefenderATP permission Ti.ReadWrite.All, with admin consent.",
          ),
          type: "toggle",
          required: false,
          defaultValue: false,
          isOption: true,
        },
      ],
      secretFields: [
        {
          key: "clientSecret",
          title: translationKey("Client secret"),
          description: translationKey(
            "A client secret of the app registration.",
          ),
          type: "password",
          required: true,
        },
      ],
    },
    {
      provider: SecurityEventConnectorProvider.CrowdStrikeFalcon,
      title: "CrowdStrike Falcon",
      vendorName: "CrowdStrike",
      productName: "Falcon",
      description: translationKey(
        "Import Falcon alerts (endpoint, identity and cloud detections) as Detection Finding events.",
      ),
      category: "EDR / XDR",
      icon: IconProp.Bolt,
      logo: ProviderLogo.CrowdStrike,
      docsPath: "/docs/integrations/crowdstrike-falcon",
      defaultPollIntervalInMinutes: 5,
      supportsAlertingOnlyToggle: false,
      importedRecordName: "alert",
      cursorOverlapInMinutes: 1,
      configFields: [
        {
          key: "clientId",
          title: translationKey("Client ID"),
          description: translationKey(
            "The Falcon API client ID. The client needs the Alerts: Read scope.",
          ),
          type: "text",
          required: true,
        },
        {
          key: "cloud",
          title: translationKey("Falcon cloud"),
          description: translationKey(
            "The CrowdStrike cloud your customer ID (CID) is hosted in; it decides the API hostname.",
          ),
          type: "dropdown",
          required: true,
          options: [
            { label: "US-1 (api.crowdstrike.com)", value: "us-1" },
            { label: "US-2 (api.us-2.crowdstrike.com)", value: "us-2" },
            { label: "EU-1 (api.eu-1.crowdstrike.com)", value: "eu-1" },
            {
              label: "US-GOV-1 (api.laggar.gcw.crowdstrike.com)",
              value: "us-gov-1",
            },
          ],
          defaultValue: "us-1",
        },
        /*
         * Files only: Falcon prevents a file's hash on Windows, Mac and
         * Linux, and only detects a domain or an address there.
         */
        {
          key: BLOCK_INDICATORS_KEY,
          title: translationKey("Block files with CrowdStrike"),
          description: translationKey(
            "OneUptime adds custom IOCs that stop a file running on every computer. Needs the IOC Management: Read and Write scopes.",
          ),
          type: "toggle",
          required: false,
          defaultValue: false,
          isOption: true,
        },
      ],
      secretFields: [
        {
          key: "clientSecret",
          title: translationKey("Client secret"),
          description: translationKey("The Falcon API client secret."),
          type: "password",
          required: true,
        },
      ],
    },
    {
      provider: SecurityEventConnectorProvider.SplunkEnterpriseSecurity,
      title: "Splunk Enterprise Security",
      vendorName: "Splunk",
      productName: "Splunk Enterprise Security",
      description: translationKey(
        "Import notable events from Splunk Enterprise Security (or any saved search) as Detection Finding events.",
      ),
      category: "SIEM",
      icon: IconProp.Search,
      logo: ProviderLogo.Splunk,
      docsPath: "/docs/integrations/splunk",
      defaultPollIntervalInMinutes: 5,
      supportsAlertingOnlyToggle: false,
      importedRecordName: "notable event",
      cursorOverlapInMinutes: 1,
      configFields: [
        {
          key: "url",
          title: translationKey("Splunk management URL"),
          description: translationKey(
            "The REST API base URL of the search head, usually on port 8089.",
          ),
          type: "url",
          required: true,
          placeholder: "https://splunk.example.com:8089",
        },
        {
          key: "searchString",
          /*
           * A noun, as every other setting's title is: "Search" is the
           * button's verb ("Suchen", "Rechercher") in most languages.
           */
          title: translationKey("Search query"),
          description: translationKey(
            "The SPL that selects the events to import. The connector adds the time range itself; do not include earliest or latest.",
          ),
          type: "text",
          required: false,
          placeholder: "index=notable",
          defaultValue: "index=notable",
        },
        {
          key: "username",
          title: translationKey("Username"),
          description: translationKey(
            "Only when authenticating with a password instead of an authentication token.",
          ),
          type: "text",
          required: false,
        },
      ],
      secretFields: [
        {
          key: "apiToken",
          title: translationKey("Authentication token"),
          description: translationKey(
            "A Splunk authentication token (Settings > Tokens). Leave empty when using username and password.",
          ),
          type: "password",
          required: false,
        },
        {
          key: "password",
          title: translationKey("Password"),
          description: translationKey(
            "The password for the username above. Leave empty when using an authentication token.",
          ),
          type: "password",
          required: false,
        },
      ],
    },
    {
      provider: SecurityEventConnectorProvider.ElasticSecurity,
      title: "Elastic Security",
      vendorName: "Elastic",
      productName: "Elastic Security",
      description: translationKey(
        "Import detection alerts from Elastic Security through the Kibana detections API as Detection Finding events.",
      ),
      category: "SIEM",
      icon: IconProp.Database,
      logo: ProviderLogo.Elastic,
      docsPath: "/docs/integrations/elastic-security",
      defaultPollIntervalInMinutes: 5,
      supportsAlertingOnlyToggle: false,
      importedRecordName: "alert",
      cursorOverlapInMinutes: 1,
      configFields: [
        {
          key: "kibanaUrl",
          title: translationKey("Kibana URL"),
          description: translationKey(
            "The base URL of Kibana, without a trailing path.",
          ),
          type: "url",
          required: true,
          placeholder: "https://kibana.example.com",
        },
        {
          key: "space",
          title: translationKey("Kibana space"),
          description: translationKey(
            "The space that holds the detection rules. Leave empty for the default space.",
          ),
          type: "text",
          required: false,
        },
      ],
      secretFields: [
        {
          key: "apiKey",
          title: translationKey("API key"),
          description: translationKey(
            "A Kibana API key (the base64 encoded id:key value) with read access to detection alerts.",
          ),
          type: "password",
          required: true,
        },
      ],
    },
    {
      provider: SecurityEventConnectorProvider.AwsSecurityHub,
      title: "AWS Security Hub",
      vendorName: "Amazon Web Services",
      productName: "AWS Security Hub",
      description: translationKey(
        "Import Security Hub findings (GuardDuty, Inspector, Macie, IAM Access Analyzer and partner products) as Detection and Compliance Finding events.",
      ),
      category: "Cloud security",
      icon: IconProp.Cloud,
      logo: ProviderLogo.AwsSecurityHub,
      docsPath: "/docs/integrations/aws-security-hub",
      defaultPollIntervalInMinutes: 5,
      supportsAlertingOnlyToggle: false,
      importedRecordName: "finding",
      /*
       * A finding's CreatedAt is the time its service set, and the finding
       * reaches Security Hub after it: AWS documents GuardDuty's new
       * findings as sent within five minutes, and AWS Config's and AWS
       * Health's as usually within five minutes, and a delivery through
       * EventBridge that fails is retried for up to 24 hours
       * (securityhub-internal-providers). So each poll re-reads the ten
       * minutes before its cursor, twice the five most arrive within, and
       * once an hour a poll re-reads the three hours before it for what is
       * up to two hours late, a retried delivery among them; the id dedupe
       * drops what was imported. The 30 minute overlap this replaces re-read
       * seven times what a five minute poll imports, and nothing over half
       * an hour late (#12570).
       */
      cursorOverlapInMinutes: 10,
      lateSweep: { everyMinutes: 60, lookBackMinutes: 180 },
      configFields: [
        {
          key: "region",
          title: translationKey("Region"),
          description: translationKey(
            "The AWS region of the Security Hub administrator or aggregation account.",
          ),
          type: "text",
          required: true,
          placeholder: "us-east-1",
        },
        {
          // The form asks it only where the server lets the second be chosen.
          key: "authMethod",
          title: translationKey("How OneUptime signs in"),
          description: translationKey(
            "Both can go on to sign in to an IAM role, such as one in another AWS account.",
          ),
          type: "dropdown",
          // Left out, the connector signs in with the access key (defaultValue).
          required: false,
          options: [
            {
              label: translationKey("Access key"),
              value: "access-key",
              description: translationKey(
                "An IAM user's access key ID and secret access key, stored encrypted.",
              ),
            },
            {
              label: translationKey("This server's AWS identity"),
              value: "server-identity",
              description: translationKey(
                "The role AWS gives this server on Amazon EKS, ECS or EC2. No key is stored, and its credentials renew on their own.",
              ),
            },
          ],
          defaultValue: "access-key",
        },
        {
          key: "accessKeyId",
          title: translationKey("Access key ID"),
          description: translationKey(
            "An IAM access key with the securityhub:GetFindings permission.",
          ),
          type: "text",
          required: true,
          placeholder: "AKIA...",
          showWhen: { key: "authMethod", values: ["access-key"] },
        },
        {
          key: "roleArn",
          title: translationKey("IAM role ARN"),
          description: translationKey(
            "A role OneUptime signs in to before it reads findings, such as one in the Security Hub administrator account.",
          ),
          type: "text",
          required: false,
          placeholder: "arn:aws:iam::123456789012:role/OneUptimeSecurityHub",
          isAdvancedWhen: { key: "authMethod", values: ["access-key"] },
        },
      ],
      secretFields: [
        {
          key: "secretAccessKey",
          title: translationKey("Secret access key"),
          description: translationKey(
            "The secret access key for the access key ID above.",
          ),
          type: "password",
          required: true,
          showWhen: { key: "authMethod", values: ["access-key"] },
        },
        {
          key: "sessionToken",
          title: translationKey("Session token"),
          description: translationKey(
            "Only for temporary credentials. Leave empty for a long-lived access key.",
          ),
          type: "password",
          required: false,
          showWhen: { key: "authMethod", values: ["access-key"] },
        },
      ],
    },
    {
      provider: SecurityEventConnectorProvider.OktaSystemLog,
      title: "Okta System Log",
      vendorName: "Okta",
      productName: "Okta System Log",
      description: translationKey(
        "Import authentication, MFA, account and policy events from the Okta System Log as OCSF identity events.",
      ),
      category: "Identity",
      icon: IconProp.Key,
      logo: ProviderLogo.Okta,
      docsPath: "/docs/integrations/okta",
      defaultPollIntervalInMinutes: 5,
      supportsAlertingOnlyToggle: false,
      importedRecordName: "log event",
      /*
       * Okta warns that a bounded request (since and until) can leave out
       * delayed events, which it calls rare (System Log query guide), and
       * put the delay at up to ten seconds, with a 20 second buffer to
       * allow (release 2018.20). So each poll re-reads the five minutes
       * before its cursor, many times that buffer, and the uuid dedupe
       * drops what was imported. The 15 minute overlap this replaces re-read
       * four times what a five minute poll imports (#12570).
       */
      cursorOverlapInMinutes: 5,
      configFields: [
        {
          key: "orgUrl",
          title: translationKey("Okta organization URL"),
          description: translationKey(
            "Your Okta org URL, without a trailing path.",
          ),
          type: "url",
          required: true,
          placeholder: "https://acme.okta.com",
        },
        {
          key: "filter",
          title: translationKey("Event filter"),
          description: translationKey(
            "Optional Okta System Log filter expression. Leave empty to import the security-relevant event families the connector selects by default.",
          ),
          type: "text",
          required: false,
          placeholder: 'eventType sw "user.session" or eventType sw "security"',
        },
      ],
      secretFields: [
        {
          key: "apiToken",
          title: translationKey("API token"),
          description: translationKey(
            "An Okta API token (SSWS) for a read-only administrator.",
          ),
          type: "password",
          required: true,
        },
      ],
    },
    {
      provider: SecurityEventConnectorProvider.MicrosoftEntraId,
      title: "Microsoft Entra ID",
      vendorName: "Microsoft",
      productName: "Microsoft Entra ID",
      description: translationKey(
        "Import sign-ins, directory changes and Identity Protection's risk detections from Microsoft Entra ID, and the Microsoft 365 audit log if you choose, as OCSF identity events.",
      ),
      category: "Identity",
      icon: IconProp.Identification,
      logo: ProviderLogo.MicrosoftEntraId,
      docsPath: "/docs/integrations/microsoft-entra-id",
      defaultPollIntervalInMinutes: 5,
      supportsAlertingOnlyToggle: false,
      importedRecordName: "record",
      /*
       * Microsoft last published its sign-in and audit logs' latency as two
       * minutes at the 95th percentile and five at the 99th, and documents
       * Identity Protection's real-time risk detections as taking five to
       * ten minutes to reach its reports; its engineers put the slowest
       * records at up to two hours. So each poll re-reads the ten minutes
       * before its cursor, and once an hour a poll re-reads the three hours
       * before it for what is up to two hours late; the id dedupe drops what
       * was imported. The Microsoft 365 audit log is listed by when each of
       * its blobs became available, so the sweep leaves it out
       * (MicrosoftEntraIdConnector). The 30 minute overlap this replaces
       * re-read seven times what a five minute poll imports, and nothing
       * over half an hour late (#12570).
       */
      cursorOverlapInMinutes: 10,
      lateSweep: { everyMinutes: 60, lookBackMinutes: 180 },
      configFields: [
        {
          key: "tenantId",
          title: translationKey("Directory (tenant) ID"),
          description: translationKey(
            "The Microsoft Entra tenant to read sign-ins and directory changes from.",
          ),
          type: "text",
          required: true,
          placeholder: "00000000-0000-0000-0000-000000000000",
        },
        {
          key: "clientId",
          title: translationKey("Application (client) ID"),
          description: translationKey(
            "The app registration granted the AuditLog.Read.All and IdentityRiskEvent.Read.All application permissions.",
          ),
          type: "text",
          required: true,
          placeholder: "00000000-0000-0000-0000-000000000000",
        },
        {
          key: "cloud",
          title: translationKey("Cloud"),
          description: translationKey(
            "Which Microsoft cloud hosts the tenant, by its Microsoft 365 plan.",
          ),
          type: "dropdown",
          // Left out, the connector reads the public cloud (defaultValue).
          required: false,
          options: MICROSOFT_ENTRA_ID_CLOUD_OPTIONS,
          defaultValue: "public",
          isAdvanced: true,
        },
        {
          key: ENTRA_BACKGROUND_SIGN_INS_KEY,
          title: translationKey("Background and app sign-ins"),
          /*
           * Plain words first, then the names the Entra admin center's
           * Sign-in logs give the two lists.
           */
          description: translationKey(
            "Also import failed sign-ins apps make in the background: non-interactive user sign-ins and service principal sign-ins.",
          ),
          type: "toggle",
          required: false,
          defaultValue: false,
          isOption: true,
        },
        {
          key: MICROSOFT_365_AUDIT_KEY,
          title: translationKey("Microsoft 365 audit log"),
          description: translationKey(
            "Also import Exchange, SharePoint, OneDrive and Teams activity. The app registration needs the ActivityFeed.Read permission of the Office 365 Management APIs.",
          ),
          type: "toggle",
          required: false,
          defaultValue: false,
          isOption: true,
        },
      ],
      secretFields: [
        {
          key: "clientSecret",
          title: translationKey("Client secret"),
          description: translationKey(
            "A client secret of the app registration.",
          ),
          type: "password",
          required: true,
        },
      ],
    },
    {
      provider: SecurityEventConnectorProvider.GoogleWorkspace,
      title: "Google Workspace",
      vendorName: "Google",
      productName: "Google Workspace",
      description: translationKey(
        "Import sign-ins, admin changes, OAuth grants and account security events from Google Workspace's audit logs as OCSF identity events.",
      ),
      category: "Identity",
      icon: IconProp.BuildingOffice,
      logo: ProviderLogo.GoogleWorkspace,
      docsPath: "/docs/integrations/google-workspace",
      defaultPollIntervalInMinutes: 5,
      supportsAlertingOnlyToggle: false,
      // Drawn plural with an "s": Preview audit events, Read audit events.
      importedRecordName: "audit event",
      /*
       * Google documents its audit logs as arriving minutes to hours after
       * the activity, by application ("Data retention and lag times"):
       * sign-ins, admin, SAML and Drive within a couple of minutes, account
       * security within tens of minutes, OAuth tokens a couple of hours. So
       * each poll re-reads the five minutes before its cursor (the
       * connector reads account security an hour back), once an hour a poll
       * re-reads the three hours before it for whatever is up to two hours
       * late, and the connector sweeps OAuth token activity over the day
       * before every six hours; the id dedupe drops what was imported. The
       * two hour overlap this replaces re-read 25 times what a five minute
       * poll imports (#12365).
       */
      cursorOverlapInMinutes: 5,
      lateSweep: { everyMinutes: 60, lookBackMinutes: 180 },
      configFields: [
        {
          key: "adminEmail",
          title: translationKey("Administrator email"),
          description: translationKey(
            "A Google Workspace administrator who may read the audit logs. The service account reads them as this person, through domain-wide delegation.",
          ),
          type: "text",
          required: true,
          placeholder: "admin@example.com",
        },
        {
          key: GOOGLE_WORKSPACE_DRIVE_KEY,
          title: translationKey("Drive activity"),
          description: translationKey(
            "Also import files shared outside the organization, made public or downloaded in Google Drive.",
          ),
          type: "toggle",
          required: false,
          defaultValue: false,
          isOption: true,
        },
      ],
      secretFields: [
        {
          key: "serviceAccountJson",
          title: translationKey("Service account JSON"),
          /*
           * The scopes its client ID is delegated: the audit scope polling
           * reads with, and the group member scope a security case reads
           * a group's member back with (#10901) - optional, and asked for
           * here, where the delegation is set up.
           */
          description: translationKey(
            "A service-account key (JSON) delegated admin.reports.audit.readonly. Add admin.directory.group.member.readonly so security cases can read groups.",
          ),
          type: "json",
          required: true,
          placeholder: '{ "client_email": "...", "private_key": "..." }',
        },
      ],
    },
    {
      provider: SecurityEventConnectorProvider.Cloudflare,
      title: "Cloudflare",
      vendorName: "Cloudflare",
      productName: "Cloudflare WAF",
      description: translationKey(
        "Import what Cloudflare's firewall did with the requests it blocked, challenged or logged, as HTTP Activity events with each request's Ray ID.",
      ),
      category: "Cloud security",
      icon: IconProp.Globe,
      logo: ProviderLogo.Cloudflare,
      docsPath: "/docs/integrations/cloudflare",
      defaultPollIntervalInMinutes: 5,
      supportsAlertingOnlyToggle: false,
      // Drawn plural with an "s": Preview firewall events, Read firewall events.
      importedRecordName: "firewall event",
      /*
       * Cloudflare's analytics are queryable a minute or two after the
       * request, later when the edge is busy: each poll re-reads the ten
       * minutes before its cursor, and the Ray ID dedupe drops what it has.
       */
      cursorOverlapInMinutes: 10,
      importsNoAlerts: true,
      configFields: [
        {
          key: "accountId",
          title: translationKey("Account"),
          description: translationKey(
            "The Cloudflare account to read, from the accounts your API token can read.",
          ),
          type: "text",
          required: true,
          placeholder: translationKey("Select an account"),
          choicesFromProvider: { isMultiple: false },
        },
        {
          key: "zoneIds",
          title: translationKey("Zones"),
          description: translationKey(
            "Leave empty to read every zone in the account, including zones added later.",
          ),
          type: "text",
          required: false,
          // Nothing picked is every zone: the placeholder says so.
          placeholder: translationKey("All zones"),
          choicesFromProvider: { isMultiple: true, parentKey: "accountId" },
        },
      ],
      secretFields: [
        {
          key: "apiToken",
          title: translationKey("API token"),
          description: translationKey(
            "A Cloudflare API token that can only read: Zone > Analytics > Read and Zone > Zone > Read, on the zones to import.",
          ),
          type: "password",
          required: true,
        },
      ],
    },
    {
      provider: SecurityEventConnectorProvider.CrowdSec,
      title: "CrowdSec",
      vendorName: "CrowdSec",
      productName: "CrowdSec",
      description: translationKey(
        "Receive the alerts CrowdSec's notification plugin sends as Detection Finding events, and ban the addresses you block through its Local API.",
      ),
      category: "Network security",
      icon: IconProp.UserGroup,
      logo: ProviderLogo.CrowdSec,
      docsPath: "/docs/integrations/crowdsec",
      // Never polled (alertsArePushed): the interval is never read.
      defaultPollIntervalInMinutes: 5,
      supportsAlertingOnlyToggle: false,
      importedRecordName: "alert",
      cursorOverlapInMinutes: 0,
      alertsArePushed: true,
      howToSendTestAlert:
        "Add the connection's notification to CrowdSec as its Send alerts says, then send a test alert on the CrowdSec host: sudo cscli notifications test oneuptime",
      settingsDescription: translationKey(
        "Only to block addresses in CrowdSec. Leave them empty to receive its alerts alone.",
      ),
      configFields: [
        {
          key: "lapiUrl",
          title: translationKey("Local API URL"),
          description: translationKey(
            "Where OneUptime reaches CrowdSec's Local API, over https wherever it crosses a network.",
          ),
          type: "url",
          required: false,
          placeholder: "https://crowdsec.example.com:8080",
        },
        {
          key: "machineId",
          title: translationKey("Machine ID"),
          description: translationKey(
            "The machine OneUptime signs in as with a password. Add one on the CrowdSec host with sudo cscli machines add oneuptime --auto -f -",
          ),
          type: "text",
          required: false,
          placeholder: "oneuptime",
        },
        {
          key: BLOCK_INDICATORS_KEY,
          title: translationKey("Block addresses with CrowdSec"),
          description: translationKey(
            "OneUptime bans each address, range and AS you block in CrowdSec, until the block ends. Needs the Local API URL and a machine.",
          ),
          type: "toggle",
          required: false,
          defaultValue: false,
          isOption: true,
        },
        {
          key: CROWDSEC_CHALLENGE_WITH_CAPTCHA_KEY,
          title: translationKey("Challenge with a captcha"),
          description: translationKey(
            "Your bouncers can show a captcha: OneUptime challenges with a captcha decision. A firewall bouncer cannot, and lets the address through.",
          ),
          type: "toggle",
          required: false,
          defaultValue: false,
          isOption: true,
        },
      ],
      secretFields: [
        {
          key: "password",
          title: translationKey("Machine password"),
          description: translationKey(
            "Only to block addresses in CrowdSec: the password cscli printed for the machine. Leave it empty for a machine with a client certificate.",
          ),
          type: "password",
          required: false,
        },
        {
          key: CROWDSEC_CA_CERTIFICATE_KEY,
          title: translationKey("CA certificate"),
          description: translationKey(
            "Your own CA's certificate, in PEM, when it signed the Local API's: OneUptime checks the Local API's certificate against it.",
          ),
          type: "pem",
          required: false,
          isAdvanced: true,
          placeholder: CROWDSEC_CERTIFICATE_PLACEHOLDER,
        },
        {
          key: CROWDSEC_CLIENT_CERTIFICATE_KEY,
          title: translationKey("Client certificate"),
          description: translationKey(
            "For a machine that signs in with a TLS certificate in place of a password: its certificate, in PEM, signed by the CA the Local API trusts.",
          ),
          type: "pem",
          required: false,
          isAdvanced: true,
          placeholder: CROWDSEC_CERTIFICATE_PLACEHOLDER,
        },
        {
          key: CROWDSEC_CLIENT_KEY_KEY,
          title: translationKey("Client key"),
          description: translationKey(
            "The client certificate's private key, in PEM, without a passphrase.",
          ),
          type: "pem",
          required: false,
          isAdvanced: true,
          placeholder: CROWDSEC_PRIVATE_KEY_PLACEHOLDER,
        },
      ],
    },
    {
      provider: SecurityEventConnectorProvider.NeuVector,
      title: "NeuVector",
      vendorName: "NeuVector",
      productName: "NeuVector",
      description: translationKey(
        "Receive NeuVector container runtime alerts and CVE scan reports, and quarantine compromised containers through its REST API.",
      ),
      category: "EDR / XDR",
      icon: IconProp.Cube,
      logo: ProviderLogo.NeuVector,
      docsPath: "/docs/integrations/neuvector",
      // Never polled (alertsArePushed): the interval is never read.
      defaultPollIntervalInMinutes: 5,
      supportsAlertingOnlyToggle: false,
      importedRecordName: "alert",
      cursorOverlapInMinutes: 0,
      alertsArePushed: true,
      howToSendTestAlert:
        "Add the connection's JSON webhook and a Response Rule in NeuVector as its Send alerts says, then trigger a matching event in the cluster.",
      settingsDescription: translationKey(
        "Only to quarantine containers in NeuVector. Leave them empty to receive alerts and CVE reports alone.",
      ),
      configFields: [
        {
          key: NEUVECTOR_CONTROLLER_URL_KEY,
          title: translationKey("Controller URL"),
          description: translationKey(
            "Where OneUptime reaches the NeuVector controller REST API, over https (typically port 10443).",
          ),
          type: "url",
          required: false,
          placeholder: "https://neuvector-controller.example.com:10443",
        },
        {
          key: NEUVECTOR_USERNAME_KEY,
          title: translationKey("Username"),
          description: translationKey(
            "Only when signing in with a NeuVector user account instead of an API key. Needs a role allowed to quarantine workloads.",
          ),
          type: "text",
          required: false,
          isAdvanced: true,
          placeholder: "oneuptime",
        },
      ],
      secretFields: [
        {
          key: NEUVECTOR_API_KEY_KEY,
          title: translationKey("API key"),
          description: translationKey(
            "A NeuVector API key (name:secret) with permission to view and quarantine workloads. Recommended over username and password.",
          ),
          type: "password",
          required: false,
        },
        {
          key: NEUVECTOR_PASSWORD_KEY,
          title: translationKey("Password"),
          description: translationKey(
            "The password for the NeuVector user account above, when not using an API key.",
          ),
          type: "password",
          required: false,
          isAdvanced: true,
        },
        {
          key: NEUVECTOR_CA_CERTIFICATE_KEY,
          title: translationKey("CA certificate"),
          description: translationKey(
            "Your cluster or private CA's certificate, in PEM, when it signed the controller's certificate: OneUptime verifies against it.",
          ),
          type: "pem",
          required: false,
          isAdvanced: true,
          placeholder: CROWDSEC_CERTIFICATE_PLACEHOLDER,
        },
      ],
    },
    {
      provider: SecurityEventConnectorProvider.GoogleSecOps,
      title: "Google SecOps",
      /*
       * Byte for byte what the retired Google SecOps poller stamped: these
       * two names are the duplicate lookup's scope and the telemetry service
       * the events attach to, so connections carried over from it recognize
       * the detections they already imported.
       */
      vendorName: "Google",
      productName: "Google SecOps",
      description: translationKey(
        "Import Google SecOps (Chronicle) alerts and rule detections as Detection Finding events.",
      ),
      category: "SIEM",
      icon: IconProp.ViewfinderCircle,
      logo: ProviderLogo.GoogleSecurityOperations,
      docsPath: "/docs/integrations/google-secops",
      defaultPollIntervalInMinutes: 5,
      supportsAlertingOnlyToggle: true,
      alertingOnlyControl: {
        title: translationKey("Data to import"),
        description: translationKey(
          "Alerts are always imported because Google's API always returns them. Select Detections to also import rule matches that did not generate an alert.",
        ),
        alertingLabel: translationKey("Alerts"),
        alertingHint: translationKey(
          "Google's alerts API always includes alerts.",
        ),
        nonAlertingLabel: translationKey("Detections"),
        alertingOnlySummary: translationKey("Alerts only"),
        withNonAlertingSummary: translationKey("Alerts and detections"),
      },
      importedRecordName: "detection",
      cursorOverlapInMinutes: 1,
      configFields: [
        {
          key: "region",
          title: translationKey("Region"),
          description: translationKey(
            "The Google SecOps regional endpoint that matches the location in your instance resource name.",
          ),
          type: "dropdown",
          required: true,
          placeholder: translationKey("Select a region"),
          /*
           * No default on purpose: a preselected "us" would let a tenant in
           * Europe or Asia save the wrong regional endpoint without noticing.
           */
          options: GOOGLE_SECOPS_SUPPORTED_REGIONS.map(
            (region: string): ConnectorFieldOption => {
              return { label: region, value: region };
            },
          ),
        },
        {
          key: "instanceResourceName",
          title: translationKey("Instance resource name"),
          description: translationKey(
            "The Chronicle instance resource name, from your SecOps SIEM Settings > Profile.",
          ),
          type: "text",
          required: true,
          placeholder:
            "projects/{project}/locations/{location}/instances/{instance}",
        },
        {
          key: CLOSE_ALERTS_WHEN_CASE_CLOSES_KEY,
          title: translationKey("Close alerts when their case closes"),
          description: translationKey(
            "Closing a security case closes its Google SecOps alerts too, with the case's verdict and closing note. The connection's service account needs the Chronicle API Editor role.",
          ),
          type: "toggle",
          required: false,
          defaultValue: false,
          isOption: true,
        },
      ],
      secretFields: [
        {
          key: "serviceAccountJson",
          title: translationKey("Service account JSON"),
          description: translationKey(
            "A Google Cloud service-account key (JSON) with the Chronicle API Viewer role.",
          ),
          type: "json",
          required: true,
          placeholder: '{ "client_email": "...", "private_key": "..." }',
        },
      ],
    },
  ];

export function getSecurityEventConnectorDefinition(
  provider: string | undefined,
): SecurityEventConnectorDefinition | undefined {
  return SecurityEventConnectorCatalog.find(
    (definition: SecurityEventConnectorDefinition): boolean => {
      return definition.provider === provider;
    },
  );
}

/*
 * Whether a connection set up as `config` made one of these choices. One that
 * does not say made the setting's default, as the server reads it.
 */
export function isConnectorSettingChosen(data: {
  definition: Pick<SecurityEventConnectorDefinition, "configFields">;
  choice: ConnectorSettingChoice;
  config: Record<string, unknown> | null | undefined;
}): boolean {
  const { definition, choice, config }: typeof data = data;
  const said: string = String(config?.[choice.key] ?? "").trim();
  const setting: ConnectorField | undefined = definition.configFields.find(
    (field: ConnectorField): boolean => {
      return field.key === choice.key;
    },
  );

  return choice.values.includes(said || String(setting?.defaultValue ?? ""));
}

/*
 * Whether a connection set up as `config` has a setting or a credential
 * (SecurityEventConnectorField.showWhen): one it does not have is not asked
 * for, and not sent.
 */
export function isConnectorFieldAsked(data: {
  definition: Pick<SecurityEventConnectorDefinition, "configFields">;
  field: SecurityEventConnectorField;
  config: Record<string, unknown> | null | undefined;
}): boolean {
  const choice: ConnectorSettingChoice | undefined = data.field.showWhen;

  return (
    !choice ||
    isConnectorSettingChosen({
      definition: data.definition,
      choice,
      config: data.config,
    })
  );
}

/*
 * The credentials a connection set up as `config` has: none for one that
 * signs in to AWS as the server OneUptime runs on.
 */
export function getAskedConnectorSecrets(data: {
  definition: SecurityEventConnectorDefinition;
  config: Record<string, unknown> | null | undefined;
}): Array<SecurityEventConnectorField> {
  const { definition, config }: typeof data = data;

  return definition.secretFields.filter(
    (field: SecurityEventConnectorField): boolean => {
      return isConnectorFieldAsked({ definition, field, config });
    },
  );
}

/*
 * Whether a provider sends its alerts to OneUptime rather than being
 * polled (alertsArePushed): such a connection has no poll, preview or
 * import of a time range to run.
 */
export function areSecurityEventConnectorAlertsPushed(
  provider: string | undefined,
): boolean {
  return (
    getSecurityEventConnectorDefinition(provider)?.alertsArePushed === true
  );
}

// What a pushed provider's connection says when asked to poll, preview or import.
export const PUSHED_ALERTS_NOTHING_TO_POLL: string =
  "This connection's alerts are sent to OneUptime as they happen, so there is nothing to poll, preview or import.";

export function getSecurityEventConnectorTitle(
  provider: string | undefined,
): string {
  return getSecurityEventConnectorDefinition(provider)?.title || provider || "";
}
