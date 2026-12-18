import {
  ALWAYS_ASK_CHANGES,
  AlwaysAskChange,
  AlwaysAskRecordWrite,
  AlwaysAskWrite,
  AlwaysAskWriteFound,
  findAlwaysAskChanges,
  getAsksInEveryModeRefusal,
} from "../../../Types/AI/AIAlwaysAskChanges";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE RUST MCP SERVER ASKS A PERSON BEFORE THE CHANGES NODE'S DID, AND
 * REFUSES AN AGENT'S IN THE SAME WORDS.
 *
 * Rust's ou-mcp has its own copy of the changes OneUptime asks a person
 * before in every mode (Types/AI/AIAlwaysAskChanges), and judges every
 * write an agent sends against it (ou_mcp::always_ask). Its tests hold the
 * copy, what it finds in a write, and its refusals to what the TypeScript
 * answers, kept in rust/crates/ou-mcp/tests/fixtures/
 * node_always_ask_changes.json. This holds the file to what the TypeScript
 * answers now: a change added, or one judged or worded anew, fails this
 * until the file is written again with what this prints - and then the Rust
 * tests fail until the Rust copy says the same.
 */

const REPOSITORY_DIRECTORY: string = path.resolve(__dirname, "../../../../..");
const RUST_FIXTURE_FILE: string = path.join(
  REPOSITORY_DIRECTORY,
  "rust/crates/ou-mcp/tests/fixtures/node_always_ask_changes.json",
);

const CONNECTION_ID: string = "550e8400-e29b-41d4-a716-446655440000";

// A playbook's step that suspends somebody, as one saved it.
const suspend: (step: JSONObject) => JSONObject = (
  step: JSONObject,
): JSONObject => {
  return {
    id: "suspend",
    action: "Suspend Okta User",
    config: { connectionId: CONNECTION_ID },
    ...step,
  };
};

// A playbook's step that closes a store to the public.
const closeStore: (step: JSONObject) => JSONObject = (
  step: JSONObject,
): JSONObject => {
  return {
    id: "close",
    action: "Block Data Store Public Access",
    config: {},
    ...step,
  };
};

const UNAPPROVED: JSONObject = {
  steps: [suspend({ requiresApproval: false })],
};

interface WriteAsked {
  tableName: string;
  write: AlwaysAskWrite;
  // What each write sends, and what the record holds: null where it was not read.
  writes: Array<[JSONObject | undefined, JSONObject | null]>;
}

const { Create, Update, Delete } = AlwaysAskWrite;

// The writes the Rust tests read what Node finds in.
const WRITES_ASKED: Array<WriteAsked> = [
  {
    tableName: "DataSecurityIssue",
    write: Update,
    writes: [
      [{ status: "Accepted" }, null],
      [{ status: " accepted " }, null],
      [{ status: "Not an issue" }, null],
      [{ status: "Open" }, null],
      [{ status: "Resolved" }, null],
      [{ status: 3 }, null],
      [{ assignedToUserId: CONNECTION_ID }, null],
      [{}, null],
    ],
  },
  {
    tableName: "DataSecurityIssue",
    write: Create,
    writes: [[{ status: "Accepted" }, null]],
  },
  {
    tableName: "DataSecurityIssue",
    write: Delete,
    writes: [[undefined, null]],
  },
  {
    tableName: "DataStoreFinding",
    write: Update,
    writes: [
      ...[
        true,
        "true",
        " YES ",
        "tr",
        "on",
        "o",
        "1",
        1,
        false,
        "false",
        "off",
        0,
        2,
        "",
        " true",
        null,
      ].map((value: unknown): [JSONObject, null] => {
        return [{ isSuppressed: value } as JSONObject, null];
      }),
      [{ isConfirmed: true }, null],
      [{ isConfirmed: false }, null],
      [{ isConfirmed: true, isSuppressed: true }, null],
      [{ note: "looked at" }, null],
    ],
  },
  ...[
    "DataStoreOwnerUser",
    "DataStoreOwnerTeam",
    "DataSecurityAiProposal",
  ].flatMap((tableName: string): Array<WriteAsked> => {
    return [Create, Update, Delete].map((write: AlwaysAskWrite): WriteAsked => {
      return { tableName, write, writes: [[{}, null]] };
    });
  }),
  ...[
    "DataSecurityResidencyRule",
    "DataStoreOwnerRule",
    "DataStoreLabelRule",
  ].flatMap((tableName: string): Array<WriteAsked> => {
    return [
      { tableName, write: Create, writes: [[{ isEnabled: false }, null]] },
      {
        tableName,
        write: Update,
        writes: [
          [{ name: "Renamed" }, null],
          [{ isEnabled: false }, null],
          [{ isEnabled: "true" }, null],
          [{ allowedRegions: [] }, null],
          [{ dataCategories: null }, null],
          [{ matchLabels: [] }, null],
          [{ ownerTeams: [] }, null],
          [{ notifyOwners: false }, null],
          [{ labelsToAdd: [CONNECTION_ID] }, null],
        ],
      },
      { tableName, write: Delete, writes: [[undefined, null]] },
    ];
  }),
  ...[
    ["DataSecuritySetting", "disabledDataTypeIds"],
    ["DataStore", "scanExclusions"],
  ].flatMap(([tableName, column]: Array<string>): Array<WriteAsked> => {
    const list: (value: unknown) => JSONObject = (
      value: unknown,
    ): JSONObject => {
      return { [column!]: value } as JSONObject;
    };

    return [
      {
        tableName: tableName!,
        write: Create,
        writes: [
          [list(["email"]), null],
          [list([]), null],
          [{ name: "Store" }, null],
        ],
      },
      {
        tableName: tableName!,
        write: Update,
        writes: [
          [list(["email"]), null],
          [list(["email"]), list([])],
          [list(["email"]), list([" email "])],
          [list(["Email"]), list(["email"])],
          [list(["email", "phone"]), list(["email"])],
          [list(["email"]), list(["email", "phone"])],
          [list([]), null],
          [list(null), null],
          [list("email"), list(["email"])],
          [list([3]), list([3])],
          [{ name: "Renamed" }, null],
        ],
      },
    ];
  }),
  ...["LogScrubRule", "TraceScrubRule"].flatMap(
    (tableName: string): Array<WriteAsked> => {
      return [Create, Update, Delete].map(
        (write: AlwaysAskWrite): WriteAsked => {
          return { tableName, write, writes: [[{ name: "Emails" }, null]] };
        },
      );
    },
  ),
  {
    tableName: "SecurityPlaybook",
    write: Create,
    writes: [
      [UNAPPROVED, null],
      [{ steps: [suspend({})] }, null],
      [{ steps: [suspend({ requiresApproval: true })] }, null],
      [{ steps: JSON.stringify(UNAPPROVED["steps"]) }, null],
      [{ steps: [closeStore({})] }, null],
      [{ steps: [closeStore({ requiresApproval: true })] }, null],
      [{ steps: [], isEnabled: true, trigger: "Manual" }, null],
      [{ name: "Contain" }, null],
    ],
  },
  {
    tableName: "SecurityPlaybook",
    write: Update,
    writes: [
      [UNAPPROVED, null],
      [UNAPPROVED, { steps: [] }],
      [UNAPPROVED, { steps: [suspend({})] }],
      [UNAPPROVED, UNAPPROVED],
      [
        { steps: [suspend({ requiresApproval: false, id: "another" })] },
        UNAPPROVED,
      ],
      [
        {
          steps: [
            suspend({
              requiresApproval: false,
              config: { connectionId: "650e8400-e29b-41d4-a716-446655440000" },
            }),
          ],
        },
        UNAPPROVED,
      ],
      [{ steps: "not json" }, UNAPPROVED],
      [{ steps: { id: "suspend" } }, UNAPPROVED],
      [{ steps: [{ action: "Dance" }] }, UNAPPROVED],
      [{ steps: null }, null],
      [{ name: "Renamed" }, UNAPPROVED],
      [{ isEnabled: true }, UNAPPROVED],
      [{ isEnabled: false }, UNAPPROVED],
      [{ isEnabled: true }, { steps: [suspend({})] }],
      [{ isEnabled: true }, null],
      [{ trigger: "Case Opened" }, UNAPPROVED],
      [{ detectionRuleIds: [] }, { steps: [] }],
      [{ ...UNAPPROVED, isEnabled: true }, UNAPPROVED],
    ],
  },
  ...[Update, Delete].map((write: AlwaysAskWrite): WriteAsked => {
    return {
      tableName: "Label",
      write,
      writes: [
        "Production",
        "prod",
        "PRD",
        "env: live",
        "Environment=Customer Production",
        "app-env: prod-eu",
        "my production",
        "live-traffic",
        "pre-prod",
        "dev",
        "",
        null,
      ].flatMap(
        (
          name: string | null,
        ): Array<[JSONObject | undefined, JSONObject | null]> => {
          const stored: JSONObject = { name };

          return write === Delete
            ? [[undefined, stored]]
            : [
                [{ name: "dev" }, stored],
                [{ name: "prod" }, stored],
                [{ color: "#000000" }, stored],
              ];
        },
      ),
    };
  }),
  {
    tableName: "Label",
    write: Delete,
    writes: [[undefined, null]],
  },
  {
    tableName: "Label",
    write: Update,
    writes: [
      [{ name: "dev" }, null],
      [{ name: "live" }, null],
    ],
  },
  {
    tableName: "Host",
    write: Update,
    writes: [
      ...[
        "Disabled",
        "RequireApproval",
        "Automatic",
        "BypassApproval",
        "Odd",
      ].flatMap((mode: string): Array<[JSONObject, JSONObject | null]> => {
        return [
          [{ aiRemediationMode: mode }, null],
          [{ aiRemediationMode: mode }, { aiRemediationMode: "Disabled" }],
          [{ aiRemediationMode: mode }, { aiRemediationMode: "Automatic" }],
          [{ aiRemediationMode: mode }, { aiRemediationMode: null }],
        ];
      }),
      [{ aiRemediationMode: null }, null],
      [{ aiCommandAllowlist: ["ls *"] }, null],
      [{ aiCommandAllowlist: ["ls *"] }, { aiCommandAllowlist: [" ls * "] }],
      [{ aiCommandAllowlist: ["LS *"] }, { aiCommandAllowlist: ["ls *"] }],
      [{ aiCommandAllowlist: [] }, { aiCommandAllowlist: ["ls *"] }],
      [{ name: "db-1" }, null],
    ],
  },
  {
    tableName: "Host",
    write: Create,
    writes: [[{ aiRemediationMode: "BypassApproval" }, null]],
  },
  {
    tableName: "Monitor",
    write: Update,
    writes: [[{ status: "Accepted", isSuppressed: true }, null]],
  },
];

// What the fixture holds, as the TypeScript answers it now.
const getNodeAnswers: () => JSONObject = (): JSONObject => {
  return JSON.parse(
    JSON.stringify({
      changes: ALWAYS_ASK_CHANGES.map((change: AlwaysAskChange) => {
        return {
          name: change.name,
          product: change.product,
          byAskAi: Boolean(change.action),
          onlyWhen: change.onlyWhen || null,
          asksBecause: change.asksBecause,
          records: change.records.map((record: AlwaysAskRecordWrite) => {
            return {
              tableName: record.tableName,
              writes: record.writes,
              columns: record.columns || [],
              comparesWith: record.comparesWith || [],
              written: record.written,
              page: record.page,
            };
          }),
          refusals: [null, "https://oneuptime.test/dashboard/page"].map(
            (pageUrl: string | null) => {
              return getAsksInEveryModeRefusal({
                action: "update_record",
                reason: change.asksBecause,
                pageUrl,
                product: change.product,
                byAskAi: Boolean(change.action),
              });
            },
          ),
        };
      }),
      answers: WRITES_ASKED.flatMap((asked: WriteAsked) => {
        return asked.writes.map(
          ([data, stored]: [JSONObject | undefined, JSONObject | null]) => {
            return {
              tableName: asked.tableName,
              write: asked.write,
              data: data || null,
              stored,
              found: findAlwaysAskChanges({
                tableName: asked.tableName,
                write: asked.write,
                data,
                stored,
              }).map((each: AlwaysAskWriteFound) => {
                return each.change.name;
              }),
            };
          },
        );
      }),
    }),
  ) as JSONObject;
};

describe("RustAlwaysAskGuard", () => {
  test("the Rust MCP server's copy of the changes a person is asked before, what it finds in a write and its refusals are what the TypeScript answers now", () => {
    const fixture: JSONObject = JSON.parse(
      fs.readFileSync(RUST_FIXTURE_FILE, "utf8"),
    ) as JSONObject;

    // On a difference, write this to the fixture: JSON.stringify(answers, null, 1).
    expect(fixture).toEqual(getNodeAnswers());
  });
});
