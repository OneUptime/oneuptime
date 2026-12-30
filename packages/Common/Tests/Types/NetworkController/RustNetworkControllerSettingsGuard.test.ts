import {
  readMerakiApiKey,
  toNetworkControllerConfigJson,
  validateNetworkControllerConfig,
} from "../../../Types/NetworkController/NetworkControllerConnectionSettings";
import NetworkControllerProvider, {
  getNetworkControllerProviderTitle,
} from "../../../Types/NetworkController/NetworkControllerProvider";
import { JSONObject, JSONValue } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * WHAT THE RUST SERVER SAVES AND REFUSES OF A CONNECTION TO MERAKI IS WHAT THIS CODE SAYS (#17518).
 *
 * The Dashboard reads and shows a connection's settings with this code, and
 * the server checks them with its own Rust rules
 * (rust/crates/ou-domain-core/src/network_controller/saved_settings.rs)
 * before it saves them. The connections below, and what this code makes of
 * each, are written to a file the Rust tests send to the API, one by one: a
 * rule changed here alone fails this test, and then the Rust one. Run it
 * with UPDATE_RUST_NETWORK_CONTROLLER_SETTINGS=1 to write the file.
 */

const FIXTURE_FILE: string = path.resolve(
  __dirname,
  "../../../../..",
  "rust/crates/ou-domain-core/tests/fixtures/network_controller_settings.json",
);

interface Connection {
  config: JSONObject;
  secrets: JSONObject;
}

interface Expected extends Connection {
  saved?: { name: string; config: JSONObject; secrets: JSONObject };
  refusal?: string;
}

const MERAKI: Connection = {
  config: { organizationId: "549236", organizationName: "Acme" },
  secrets: { apiKey: "a-meraki-dashboard-api-key" },
};

// The connection with one of its settings, or its API key, set to each of the values.
function changed(
  part: "config" | "secrets",
  key: string,
  values: Array<JSONValue>,
): Array<Connection> {
  return values.map((value: JSONValue): Connection => {
    return { ...MERAKI, [part]: { ...MERAKI[part], [key]: value } };
  });
}

const CONNECTIONS: Array<Connection> = [
  MERAKI,
  ...changed("config", "region", ["canada", "", null, "mars", 5]),
  ...changed("config", "organizationId", [
    " 549236 ",
    549236,
    "",
    null,
    "54 92",
    "5".repeat(65),
    true,
  ]),
  ...changed("config", "organizationName", [
    "",
    " Acme\tNorth ",
    "Acme ".repeat(30),
  ]),
  ...changed("config", "readIntervalInMinutes", [
    60,
    "60",
    "",
    null,
    7,
    "soon",
  ]),
  ...changed("config", "readInterval", [60]),
  ...changed("secrets", "apiKey", [
    " a-meraki-dashboard-api-key ",
    "",
    "too-short-for-a-key",
    "two words that are no key",
    5,
  ]),
];

function expected(connection: Connection): Expected {
  try {
    const config: JSONObject = toNetworkControllerConfigJson(
      validateNetworkControllerConfig(connection.config, {
        requireOrganization: true,
      }),
    );
    const apiKey: string = readMerakiApiKey(connection.secrets["apiKey"]);
    const name: string =
      (config["organizationName"] as string) ||
      getNetworkControllerProviderTitle(NetworkControllerProvider.Meraki);

    return {
      ...connection,
      saved: { name: name.substring(0, 50), config, secrets: { apiKey } },
    };
  } catch (error) {
    return { ...connection, refusal: (error as Error).message };
  }
}

describe("a network controller connection on the Rust server", () => {
  test("is saved and refused as this code says", () => {
    const text: string = `${JSON.stringify(CONNECTIONS.map(expected), null, 2)}\n`;

    if (process.env["UPDATE_RUST_NETWORK_CONTROLLER_SETTINGS"] === "1") {
      fs.writeFileSync(FIXTURE_FILE, text);
    }

    expect(fs.readFileSync(FIXTURE_FILE, "utf8")).toBe(text);
  });
});
