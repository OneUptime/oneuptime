import { MCP_RUNNER_PROXY_METADATA_KEY } from "../Types/AI/ExternalMcpServer/McpRunnerProxy";
import { JSONObject, JSONValue } from "../Types/JSON";

/*
 * A SAVED CREDENTIAL IS SENT ONLY TO THE ADDRESS IT WAS ENTERED FOR.
 *
 * Each setting that keeps a credential beside an address names here which of
 * its fields are the address, and which credentials are sent there. A change
 * of the address asks for those credentials again. The same address in
 * another spelling is no change.
 *
 * The server holds every save and every test to this
 * (rust/crates/ou-model-hooks/src/saved_credentials.rs). The forms ask by it
 * before Save is pressed, and the Terraform provider sends the configured
 * credentials along with a changed address by it. The test beside this file
 * writes the rules and what they say of an address to a file the Rust tests
 * read.
 */

// What a part of an address is, and so which spellings of it are the same.
export enum AddressPart {
  Url = "url",
  Host = "host",
  Port = "port",
  // A name, such as a tenant's.
  Name = "name",
  // The Runner an MCP server is reached through, in its headers.
  Runner = "runner",
}

export interface AddressField {
  field: string;
  part: AddressPart;
  // The name that is meant where none is given.
  usual?: string | undefined;
}

export interface CredentialBinding {
  address: Array<AddressField>;
  /*
   * The columns that are sent there. Left out where one column holds all of
   * the setting's credentials: every one of them is.
   */
  credentials?: Array<string> | undefined;
}

export interface SavedCredentialSetting {
  /*
   * The two columns that hold the settings and the credentials of a
   * connection as a document each. Left out where each is a column.
   */
  documents?: { settings: string; credentials: string } | undefined;
  bindings: Array<CredentialBinding>;
}

/*
 * A SETTING THAT IS SIGNED IN TO IN ANOTHER WAY KEEPS ONLY THE CREDENTIAL IT
 * THEN USES.
 *
 * The columns that say how, and the credentials the ways use. The server
 * removes the others as it saves such a change
 * (rust/crates/ou-domain-core/src/cloud_parity/notification_hooks.rs). The
 * Terraform provider sends only what changed, so it sends the configured
 * credentials along with the change: one that was removed before is there
 * again.
 */
export interface SignInSetting {
  ways: Array<string>;
  credentials: Array<string>;
}

export const SignInSettings: Record<string, SignInSetting> = {
  ProjectSMTPConfig: {
    ways: ["transportType", "authType", "amazonSesAuthenticationType"],
    credentials: [
      "password",
      "clientSecret",
      "amazonSesAccessKeyId",
      "amazonSesSecretAccessKey",
      "sendgridApiKey",
      "mailgunApiKey",
      "postmarkServerToken",
      "resendApiKey",
    ],
  },
};

const url: (field: string) => AddressField = (field: string): AddressField => {
  return { field, part: AddressPart.Url };
};

const host: (field: string) => AddressField = (field: string): AddressField => {
  return { field, part: AddressPart.Host };
};

const port: (field: string) => AddressField = (field: string): AddressField => {
  return { field, part: AddressPart.Port };
};

const name: (field: string, usual?: string) => AddressField = (
  field: string,
  usual?: string,
): AddressField => {
  return usual
    ? { field, part: AddressPart.Name, usual }
    : { field, part: AddressPart.Name };
};

// The cloud a Microsoft tenant is in.
const cloud: AddressField = name("cloud", "public");

const connection: (
  address: Array<AddressField>,
  documents?: { settings: string; credentials: string },
) => SavedCredentialSetting = (
  address: Array<AddressField>,
  documents?: { settings: string; credentials: string },
): SavedCredentialSetting => {
  return {
    documents: documents || { settings: "config", credentials: "secrets" },
    bindings: [{ address }],
  };
};

// By the name of the table.
export const SavedCredentialSettings: Record<string, SavedCredentialSetting> = {
  DataSource: {
    bindings: [
      {
        address: [
          name("dataSourceType"),
          url("url"),
          host("databaseHost"),
          port("databasePort"),
        ],
        credentials: ["password", "apiToken", "customHeaders"],
      },
    ],
  },
  DataBiConnection: {
    bindings: [{ address: [url("baseUrl")], credentials: ["credentials"] }],
  },
  ThreatIntelFeed: {
    bindings: [
      {
        address: [url("apiRootUrl"), url("listUrl")],
        credentials: ["apiToken", "basicAuthPassword"],
      },
    ],
  },
  ProjectSMTPConfig: {
    bindings: [
      {
        address: [host("hostname"), port("port")],
        credentials: ["password", "clientSecret"],
      },
      { address: [url("tokenUrl")], credentials: ["clientSecret"] },
    ],
  },
  ExternalMcpServer: {
    bindings: [
      {
        address: [url("url"), { field: "headers", part: AddressPart.Runner }],
        credentials: ["bearerToken", "headers", "oauthClientSecret"],
      },
      { address: [url("oauthTokenUrl")], credentials: ["oauthClientSecret"] },
    ],
  },
  WorkflowVariable: {
    bindings: [
      {
        address: [url("oauthTokenUrl")],
        credentials: ["oauthClientSecret", "oauthRefreshToken"],
      },
    ],
  },
  LlmProvider: {
    bindings: [{ address: [url("baseUrl")], credentials: ["apiKey"] }],
  },
  NetworkDevice: {
    bindings: [
      {
        /*
         * Where SNMP is sent. The DNS name and the other addresses only say
         * which device a flow, a trap or a log line came from.
         */
        address: [host("hostname"), port("snmpPort")],
        credentials: [
          "snmpCommunityString",
          "snmpV3Auth",
          "snmpV3AuthKey",
          "snmpV3PrivKey",
        ],
      },
    ],
  },
  NetworkDeviceDiscoveryScan: {
    bindings: [
      {
        address: [name("cidr"), port("snmpPort")],
        credentials: [
          "snmpCommunityString",
          "snmpConfigs",
          "snmpV3AuthKey",
          "snmpV3PrivKey",
        ],
      },
    ],
  },
  ProjectOIDC: {
    bindings: [
      {
        address: [url("discoveryURL"), url("issuerURL")],
        credentials: ["clientSecret"],
      },
    ],
  },
  DashboardOIDC: {
    bindings: [
      {
        address: [url("discoveryURL"), url("issuerURL")],
        credentials: ["clientSecret"],
      },
    ],
  },
  FormOIDC: {
    bindings: [
      {
        address: [url("discoveryURL"), url("issuerURL")],
        credentials: ["clientSecret"],
      },
    ],
  },
  StatusPageOIDC: {
    bindings: [
      {
        address: [url("discoveryURL"), url("issuerURL")],
        credentials: ["clientSecret"],
      },
    ],
  },
  SecurityEventConnection: connection([
    url("url"),
    url("kibanaUrl"),
    url("orgUrl"),
    url("lapiUrl"),
    url("controllerUrl"),
    name("tenantId"),
    cloud,
    name("region"),
    name("accountId"),
    name("instanceResourceName"),
  ]),
  SecurityEventDestination: connection([
    url("hecUrl"),
    url("elasticsearchUrl"),
    url("logsIngestionEndpoint"),
    name("tenantId"),
    cloud,
    name("region"),
    name("instanceResourceName"),
  ]),
  AuditLogExport: connection([
    url("url"),
    url("endpoint"),
    host("host"),
    port("port"),
    name("accountName"),
    cloud,
  ]),
  CloudConnection: connection([name("tenantId"), cloud]),
  LlmObservabilityConnection: connection([name("tenantId"), cloud]),
  VideoCallConnection: connection([name("tenantId"), name("accountId")]),
  DeviceManagementConnection: connection([name("region", "na")]),
  ProjectCallSMSConfig: connection(
    [
      url("url"),
      url("callUrl"),
      url("tokenUrl"),
      url("gatewayUrl"),
      url("endpoint"),
      url("cognitiveServicesEndpoint"),
      host("host"),
      port("port"),
      host("sipPbxHost"),
      port("sipPbxPort"),
    ],
    { settings: "providerConfig", credentials: "providerSecrets" },
  ),
};

/*
 * The switch a form has beside an optional credential at another address: it
 * removes what is stored.
 */
export function removeStoredFieldName(fieldName: string): string {
  return `${fieldName}__removeStored`;
}

/*
 * A value as text without the spaces around it: as a form holds it, as the
 * API answers it (`{ _type, value }`), or as one of our own types (a URL, a
 * port).
 */
function textOf(value: unknown): string {
  if (value === undefined || value === null) {
    return "";
  }

  if (typeof value === "object") {
    const typed: JSONObject = value as JSONObject;

    if (typed["_type"] !== undefined && typed["value"] !== undefined) {
      return textOf(typed["value"]);
    }
  }

  return String(value).trim();
}

/*
 * A URL in its one spelling: the host name in small letters, no usual port,
 * no slash at the end. What follows a `#` is never sent.
 */
function readUrl(text: string): string {
  let parsed: globalThis.URL;

  try {
    parsed = new globalThis.URL(text);
  } catch {
    return text.replace(/\/+$/, "");
  }

  parsed.hash = "";
  parsed.pathname = parsed.pathname.replace(/\/+$/, "");

  return parsed.toString();
}

function readHost(text: string): string {
  return text
    .replace(/^[[\]]+|[[\]]+$/g, "")
    .replace(/\.+$/, "")
    .toLowerCase();
}

// The Runner the headers name, where the server is not reached directly.
function readRunner(headers: unknown): string {
  let parsed: unknown = headers;

  if (typeof headers === "string") {
    try {
      parsed = JSON.parse(headers);
    } catch {
      return "";
    }
  }

  const runner: JSONValue | undefined = (parsed as JSONObject | null)?.[
    MCP_RUNNER_PROXY_METADATA_KEY
  ];

  if (!runner || typeof runner !== "object") {
    return "";
  }

  const proxy: JSONObject = runner as JSONObject;

  return JSON.stringify([
    textOf(proxy["runnerId"]).toLowerCase(),
    proxy["transportMode"] ?? null,
    readUrl(textOf(proxy["targetUrl"])),
    proxy["stdio"] ?? null,
  ]);
}

function readAddress(address: AddressField, settings: JSONObject): string {
  const given: unknown = settings[address.field];
  const text: string = textOf(given);

  switch (address.part) {
    case AddressPart.Url:
      return readUrl(text);
    case AddressPart.Host:
      return readHost(text);
    case AddressPart.Port:
      return text;
    case AddressPart.Runner:
      return readRunner(given);
    default:
      return (text || address.usual || "").toLowerCase();
  }
}

export default class SavedCredentials {
  public static getSetting(tableName: string): SavedCredentialSetting | null {
    return SavedCredentialSettings[tableName] || null;
  }

  // Whether the table keeps a credential of its own in `column`.
  public static isCredential(tableName: string, column: string): boolean {
    const bindings: Array<CredentialBinding> =
      this.getSetting(tableName)?.bindings || [];

    return bindings.some((binding: CredentialBinding): boolean => {
      return Boolean(binding.credentials?.includes(column));
    });
  }

  // Settings with changes over them: what a change leaves out is as it was.
  public static withChanges(saved: unknown, changes: unknown): JSONObject {
    const settings: JSONObject = { ...(saved as JSONObject) };

    for (const [field, value] of Object.entries(
      (changes || {}) as JSONObject,
    )) {
      if (value !== undefined) {
        settings[field] = value;
      }
    }

    return settings;
  }

  /*
   * Whether `changed` settings send `credential` to another address than the
   * `saved` ones. An address that is taken away is sent nothing, but a port
   * that is left out is the usual one.
   */
  public static isMoved(data: {
    tableName: string;
    // A column. Left out where one column holds all of the credentials.
    credential?: string | undefined;
    saved: JSONObject;
    changed: JSONObject;
  }): boolean {
    const bindings: Array<CredentialBinding> =
      this.getSetting(data.tableName)?.bindings || [];

    return bindings.some((binding: CredentialBinding): boolean => {
      if (
        binding.credentials &&
        data.credential &&
        !binding.credentials.includes(data.credential)
      ) {
        return false;
      }

      return binding.address.some((address: AddressField): boolean => {
        const next: string = readAddress(address, data.changed);

        return (
          readAddress(address, data.saved) !== next &&
          (next !== "" ||
            address.part === AddressPart.Port ||
            address.part === AddressPart.Runner)
        );
      });
    });
  }
}
