import { JSONObject, JSONValue } from "../../Types/JSON";
import URL from "../../Types/API/URL";
import Port from "../../Types/Port";
import SavedCredentials, {
  AddressField,
  AddressPart,
  CredentialBinding,
  SavedCredentialSetting,
  SavedCredentialSettings,
} from "../../Utils/SavedCredentials";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE FORMS ASK FOR A SAVED CREDENTIAL BY THE RULE THE SERVER KEEPS TO (#18850).
 *
 * The server holds every save and every test to its own Rust rule
 * (rust/crates/ou-model-hooks/src/saved_credentials.rs). The rules of this
 * code, and what it makes of each spelling of an address below, are written
 * to a file the Rust tests hold theirs to: a rule changed here alone fails
 * this test, and then the Rust one. Run it with
 * UPDATE_RUST_SAVED_CREDENTIALS=1 to write the file.
 */

const FIXTURE_FILE: string = path.resolve(
  __dirname,
  "../../../..",
  "rust/crates/ou-model-hooks/tests/fixtures/saved_credentials.json",
);

const RUNNER: JSONObject = {
  runnerId: "5b0c1e2a-0000-4000-8000-000000000001",
  transportMode: "PrivateHttp",
  targetUrl: "https://one.internal/mcp",
};

function throughRunner(runner: JSONObject): JSONObject {
  return { "X-Team": "one", _oneuptimeRunnerProxy: { ...RUNNER, ...runner } };
}

interface Spelling {
  part: AddressPart;
  usual?: string;
  saved: JSONValue;
  changed: JSONValue;
}

const SPELLINGS: Array<Spelling> = [
  // The same address.
  ...[
    ["https://one.example.com", "https://one.example.com/"],
    ["https://one.example.com/a/", " HTTPS://ONE.example.com:443/a "],
    ["http://one.example.com:80/", "http://one.example.com#top"],
    ["https://one.example.com?b=1", "https://one.example.com/?b=1"],
    ["not an address", "not an address/"],
    ["https://one.example.com", ""],
    ["https://one.example.com", null],
    // Another one.
    ["https://one.example.com", "https://two.example.com"],
    ["https://one.example.com", "http://one.example.com"],
    ["https://one.example.com", "https://one.example.com:8443"],
    ["https://one.example.com/a", "https://one.example.com/A"],
    ["https://one.example.com?b=1", "https://one.example.com?b=2"],
    ["https://one.example.com", "https://one.example.com@two.example.com"],
    ["", "https://one.example.com"],
  ].map(([saved, changed]: Array<string | null>): Spelling => {
    return { part: AddressPart.Url, saved: saved!, changed: changed! };
  }),
  ...[
    ["one.example.com", " One.Example.com. "],
    ["[2001:DB8::1]", "2001:db8::1"],
    ["one.example.com", null],
    ["one.example.com", "two.example.com"],
    [null, "one.example.com"],
  ].map(([saved, changed]: Array<string | null>): Spelling => {
    return { part: AddressPart.Host, saved: saved!, changed: changed! };
  }),
  { part: AddressPart.Port, saved: 5432, changed: "5432" },
  { part: AddressPart.Port, saved: null, changed: "" },
  { part: AddressPart.Port, saved: 5432, changed: 5433 },
  { part: AddressPart.Port, saved: 5432, changed: null },
  { part: AddressPart.Port, saved: null, changed: 5432 },
  { part: AddressPart.Name, saved: "one", changed: "ONE " },
  { part: AddressPart.Name, saved: "one", changed: null },
  { part: AddressPart.Name, saved: "one", changed: "two" },
  { part: AddressPart.Name, saved: null, changed: "one" },
  { part: AddressPart.Name, usual: "public", saved: "", changed: "Public" },
  { part: AddressPart.Name, usual: "public", saved: "usgov", changed: null },
  { part: AddressPart.Name, usual: "public", saved: null, changed: "usgov" },
  {
    part: AddressPart.Runner,
    saved: throughRunner({ claimTimeoutMs: 1000 }),
    changed: throughRunner({
      runnerId: "5B0C1E2A-0000-4000-8000-000000000001",
      targetUrl: "https://ONE.internal/mcp/",
      claimTimeoutMs: 2000,
    }),
  },
  {
    part: AddressPart.Runner,
    saved: throughRunner({}),
    changed: throughRunner({ targetUrl: "https://two.internal/mcp" }),
  },
  {
    part: AddressPart.Runner,
    saved: throughRunner({}),
    changed: throughRunner({
      runnerId: "5b0c1e2a-0000-4000-8000-000000000002",
    }),
  },
  {
    part: AddressPart.Runner,
    saved: { "X-Team": "one" },
    changed: throughRunner({}),
  },
  {
    part: AddressPart.Runner,
    saved: throughRunner({}),
    changed: { "X-Team": "one" },
  },
];

// A table of the rules with an address of this part.
function isMoved(spelling: Spelling): boolean {
  for (const [tableName, setting] of Object.entries(SavedCredentialSettings)) {
    for (const binding of setting.bindings) {
      const field: AddressField | undefined = binding.address.find(
        (address: AddressField): boolean => {
          return (
            address.part === spelling.part && address.usual === spelling.usual
          );
        },
      );

      if (field) {
        return SavedCredentials.isMoved({
          tableName,
          credential: binding.credentials?.[0],
          saved: { [field.field]: spelling.saved },
          changed: { [field.field]: spelling.changed },
        });
      }
    }
  }

  throw new Error(`No rule has a ${spelling.part}`);
}

function described(): JSONObject {
  const rules: JSONObject = {};

  for (const [tableName, setting] of Object.entries(SavedCredentialSettings)) {
    rules[tableName] = setting.bindings.map(
      (binding: CredentialBinding): JSONObject => {
        return {
          address: binding.address.map((address: AddressField): JSONObject => {
            return {
              field: address.field,
              part: address.part,
              usual: address.usual || "",
            };
          }),
          credentials: binding.credentials || null,
        };
      },
    );
  }

  return {
    rules,
    addresses: SPELLINGS.map((spelling: Spelling): JSONObject => {
      return {
        part: spelling.part,
        usual: spelling.usual || "",
        saved: spelling.saved,
        changed: spelling.changed,
        isMoved: isMoved(spelling),
      };
    }),
  };
}

describe("a saved credential and the address it was entered for", () => {
  test("is asked for by the rule the server keeps to", () => {
    const text: string = `${JSON.stringify(described(), null, 2)}\n`;

    if (process.env["UPDATE_RUST_SAVED_CREDENTIALS"] === "1") {
      fs.writeFileSync(FIXTURE_FILE, text);
    }

    expect(fs.readFileSync(FIXTURE_FILE, "utf8")).toBe(text);
  });

  test("another spelling of an address is the same address", () => {
    const moved: Array<boolean> = SPELLINGS.map(isMoved);

    expect(
      SPELLINGS.filter((_: Spelling, index: number): boolean => {
        return !moved[index];
      }).map((spelling: Spelling): JSONValue => {
        return spelling.changed;
      }),
    ).toEqual([
      "https://one.example.com/",
      " HTTPS://ONE.example.com:443/a ",
      "http://one.example.com#top",
      "https://one.example.com/?b=1",
      "not an address/",
      "",
      null,
      " One.Example.com. ",
      "2001:db8::1",
      null,
      "5432",
      "",
      "ONE ",
      null,
      "Public",
      expect.objectContaining({
        _oneuptimeRunnerProxy: expect.objectContaining({
          claimTimeoutMs: 2000,
        }),
      }),
    ]);
  });

  test("a credential is asked for by the address it is sent to alone", () => {
    const saved: JSONObject = {
      hostname: "mail.example.com",
      port: 587,
      tokenUrl: "https://sign-in.example.com/token",
    };
    const asked: (changed: JSONObject) => Array<string> = (
      changed: JSONObject,
    ): Array<string> => {
      return ["password", "clientSecret"].filter(
        (credential: string): boolean => {
          return SavedCredentials.isMoved({
            tableName: "ProjectSMTPConfig",
            credential,
            saved,
            changed: { ...saved, ...changed },
          });
        },
      );
    };

    expect(asked({ username: "ops" })).toEqual([]);
    expect(asked({ hostname: "MAIL.example.com" })).toEqual([]);
    expect(asked({ port: 2525 })).toEqual(["password", "clientSecret"]);
    expect(asked({ tokenUrl: "https://sign-in.example.com/2" })).toEqual([
      "clientSecret",
    ]);
  });

  test("a network device's SNMP credentials go to its hostname, not its DNS name or its other addresses", () => {
    const isMovedBy: (changed: JSONObject) => boolean = (
      changed: JSONObject,
    ): boolean => {
      const saved: JSONObject = { hostname: "10.0.0.1", snmpPort: 161 };

      return SavedCredentials.isMoved({
        tableName: "NetworkDevice",
        credential: "snmpCommunityString",
        saved,
        changed: { ...saved, ...changed },
      });
    };

    expect(isMovedBy({ dnsName: "core-1.example.com" })).toBe(false);
    expect(isMovedBy({ otherAddresses: "10.0.0.2" })).toBe(false);
    expect(isMovedBy({ hostname: "10.0.0.2" })).toBe(true);
    expect(isMovedBy({ snmpPort: 1161 })).toBe(true);
  });

  test("an address is read as a form, the API and our own types hold it", () => {
    const isMovedTo: (url: unknown, port: unknown) => boolean = (
      url: unknown,
      port: unknown,
    ): boolean => {
      return SavedCredentials.isMoved({
        tableName: "DataSource",
        saved: { url: "https://metrics.example.com/api", databasePort: 9090 },
        changed: { url, databasePort: port } as JSONObject,
      });
    };

    expect(
      isMovedTo(URL.fromString("https://metrics.example.com/api"), "9090"),
    ).toBe(false);
    expect(
      isMovedTo(
        { _type: "URL", value: "https://metrics.example.com/api/" },
        new Port(9090),
      ),
    ).toBe(false);
    expect(
      isMovedTo(
        { _type: "URL", value: "https://metrics.example.com/other" },
        9090,
      ),
    ).toBe(true);
  });

  test("every rule names an address, and a table without one asks for nothing", () => {
    for (const setting of Object.values(SavedCredentialSettings)) {
      const { bindings }: SavedCredentialSetting = setting;

      expect(bindings.length).toBeGreaterThan(0);

      for (const binding of bindings) {
        expect(binding.address.length).toBeGreaterThan(0);
        // A column setting names its credentials, a connection has them all.
        expect(Boolean(binding.credentials)).toBe(!setting.documents);
      }
    }

    expect(SavedCredentials.getSetting("Monitor")).toBeNull();
    expect(
      SavedCredentials.isMoved({
        tableName: "Monitor",
        saved: { url: "https://one.example.com" },
        changed: { url: "https://two.example.com" },
      }),
    ).toBe(false);
  });
});
