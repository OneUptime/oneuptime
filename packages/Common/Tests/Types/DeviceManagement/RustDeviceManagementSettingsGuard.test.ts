import {
  readEsperApiKey,
  readIntuneClientSecret,
  readSotiClientSecret,
  readSotiPassword,
  readWorkspaceOneApiKey,
  readWorkspaceOneClientSecret,
  readWorkspaceOnePassword,
  toDeviceManagementConfigJson,
  validateDeviceManagementConfig,
} from "../../../Types/DeviceManagement/DeviceManagementConnectionSettings";
import DeviceManagementProvider, {
  getDeviceManagementProviderShortTitle,
} from "../../../Types/DeviceManagement/DeviceManagementProvider";
import { JSONObject, JSONValue } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * WHAT THE RUST SERVER SAVES AND REFUSES OF A DEVICE MANAGEMENT CONNECTION IS WHAT THIS CODE SAYS (#17489).
 *
 * The Dashboard reads and shows a connection's settings with this code, and
 * the server checks them with its own Rust rules
 * (rust/crates/ou-domain-core/src/device_management/saved_settings.rs)
 * before it saves them. The connections below, and what this code makes of
 * each, are written to a file the Rust tests send to the API, one by one: a
 * rule changed here alone fails this test, and then the Rust one. Run it
 * with UPDATE_RUST_DEVICE_MANAGEMENT_SETTINGS=1 to write the file.
 */

const FIXTURE_FILE: string = path.resolve(
  __dirname,
  "../../../../..",
  "rust/crates/ou-domain-core/tests/fixtures/device_management_settings.json",
);

interface Connection {
  provider: DeviceManagementProvider;
  config: JSONObject;
  secrets: JSONObject;
}

interface Expected extends Connection {
  saved?: { name: string; config: JSONObject; secrets: JSONObject };
  refusal?: string;
}

const GUID: string = "0192f1a0-0000-7000-8000-0000000000c1";

const ESPER: Connection = {
  provider: DeviceManagementProvider.Esper,
  config: { tenant: "acme" },
  secrets: { apiKey: "an-esper-api-key" },
};
const INTUNE: Connection = {
  provider: DeviceManagementProvider.Intune,
  config: { tenant: "contoso.onmicrosoft.com", clientId: GUID },
  secrets: { clientSecret: "an~intune.client-secret" },
};
const WORKSPACE_ONE: Connection = {
  provider: DeviceManagementProvider.WorkspaceOne,
  config: { tenant: "https://as1234.awmdm.com", clientId: "a-client-id" },
  secrets: { clientSecret: "a-client-secret" },
};
const WORKSPACE_ONE_ACCOUNT: Connection = {
  provider: DeviceManagementProvider.WorkspaceOne,
  config: {
    tenant: "uem.example.com",
    authMethod: "basic",
    username: "ACME\\oneuptime",
  },
  secrets: { password: " as typed ", apiKey: "a-rest-api-key" },
};
const SOTI: Connection = {
  provider: DeviceManagementProvider.Soti,
  config: {
    tenant: "acme.mobicontrolcloud.com",
    clientId: "a-client-id",
    username: "reader",
  },
  secrets: { clientSecret: "a-client-secret", password: "a-password" },
};

// The connection with one of its settings, or one of its credentials, set to each of the values.
function changed(
  connection: Connection,
  part: "config" | "secrets",
  key: string,
  values: Array<JSONValue>,
): Array<Connection> {
  return values.map((value: JSONValue): Connection => {
    return { ...connection, [part]: { ...connection[part], [key]: value } };
  });
}

const CONNECTIONS: Array<Connection> = [
  ESPER,
  ...changed(ESPER, "config", "tenant", [
    " ACME ",
    "acme.esper.cloud",
    "https://acme-api.esper.cloud/api/",
    "acme.example.com",
    "-acme",
    "",
    null,
    5,
  ]),
  ...changed(ESPER, "config", "readIntervalInMinutes", [
    60,
    "60",
    "",
    null,
    7,
    "soon",
    true,
  ]),
  ...changed(ESPER, "config", "readinterval", [60]),
  ...changed(ESPER, "secrets", "apiKey", [
    "Bearer 0123456789ab",
    " 0123456789ab ",
    "",
    "short",
    "two words of a key",
    5,
  ]),
  INTUNE,
  ...changed(INTUNE, "config", "tenant", [
    `{${GUID.toUpperCase()}}`,
    "common",
    "",
  ]),
  ...changed(INTUNE, "config", "clientId", [
    GUID.toUpperCase(),
    "not-a-guid",
    null,
  ]),
  ...changed(INTUNE, "config", "cloud", ["usgov", "", "mars", 5]),
  ...changed(INTUNE, "config", "region", ["emea"]),
  ...changed(INTUNE, "secrets", "clientSecret", [GUID, "", "short"]),
  WORKSPACE_ONE,
  ...changed(WORKSPACE_ONE, "config", "tenant", [
    "https://cn1234.awmdm.com/AirWatch",
    "uem.example.com:8443",
    "http://uem.example.com",
    "2130706433",
    "",
  ]),
  ...changed(WORKSPACE_ONE, "config", "clientId", ["abc", null]),
  ...changed(WORKSPACE_ONE, "config", "region", ["emea", "mars"]),
  ...changed(WORKSPACE_ONE, "config", "authMethod", ["oauth", "password"]),
  // Of the other way to sign in: taken, and not kept.
  ...changed(WORKSPACE_ONE, "config", "username", ["reader"]),
  ...changed(WORKSPACE_ONE, "config", "cloud", ["public"]),
  ...changed(WORKSPACE_ONE, "secrets", "clientSecret", ["", "short"]),
  WORKSPACE_ONE_ACCOUNT,
  ...changed(WORKSPACE_ONE_ACCOUNT, "config", "username", ["", "a\nline"]),
  ...changed(WORKSPACE_ONE_ACCOUNT, "secrets", "password", ["", "   "]),
  ...changed(WORKSPACE_ONE_ACCOUNT, "secrets", "apiKey", ["", "short"]),
  SOTI,
  ...changed(SOTI, "config", "tenant", [
    "https://ACME.mobicontrolcloud.com/MobiControl",
    "10.1.2.3:443",
    "soti.example.com:0",
    "",
  ]),
  ...changed(SOTI, "config", "clientId", ["", "abc"]),
  ...changed(SOTI, "config", "username", [" reader ", ""]),
  ...changed(SOTI, "config", "region", ["emea"]),
  ...changed(SOTI, "secrets", "clientSecret", [""]),
  ...changed(SOTI, "secrets", "password", ["", 5]),
];

// The credentials a connection takes, by its service and how it signs in, and how each is read.
function credentialsOf(
  connection: Connection,
  config: JSONObject,
): Record<string, (value: unknown) => string> {
  switch (connection.provider) {
    case DeviceManagementProvider.Intune:
      return { clientSecret: readIntuneClientSecret };
    case DeviceManagementProvider.WorkspaceOne:
      return config["authMethod"] === "basic"
        ? {
            password: readWorkspaceOnePassword,
            apiKey: readWorkspaceOneApiKey,
          }
        : { clientSecret: readWorkspaceOneClientSecret };
    case DeviceManagementProvider.Soti:
      return { clientSecret: readSotiClientSecret, password: readSotiPassword };
    default:
      return { apiKey: readEsperApiKey };
  }
}

function expected(connection: Connection): Expected {
  try {
    const config: JSONObject = toDeviceManagementConfigJson(
      validateDeviceManagementConfig(connection.config, {
        requireTenant: true,
        provider: connection.provider,
      }),
    );
    const secrets: JSONObject = {};

    for (const [key, read] of Object.entries(
      credentialsOf(connection, config),
    )) {
      secrets[key] = read(connection.secrets[key]);
    }

    const service: string = getDeviceManagementProviderShortTitle(
      connection.provider,
    );

    return {
      ...connection,
      saved: { name: `${service} ${config["tenant"]}`, config, secrets },
    };
  } catch (error) {
    return { ...connection, refusal: (error as Error).message };
  }
}

describe("a device management connection on the Rust server", () => {
  test("is saved and refused as this code says", () => {
    const text: string = `${JSON.stringify(CONNECTIONS.map(expected), null, 2)}\n`;

    if (process.env["UPDATE_RUST_DEVICE_MANAGEMENT_SETTINGS"] === "1") {
      fs.writeFileSync(FIXTURE_FILE, text);
    }

    expect(fs.readFileSync(FIXTURE_FILE, "utf8")).toBe(text);
  });
});
