import ProductKey, { PRODUCT_KEYS } from "../../../Types/Product/ProductKey";
import { getProductTitle } from "../../../Types/Product/ProductCatalog";
import {
  PRODUCT_RECORD_TABLES,
  getProductsOfRecordTable,
} from "../../../Types/Product/ProductRecordTables";
import {
  ServerProductOffReason,
  ServerProductsSettings,
  getProductOffMessage,
  getServerProductsOff,
  isSwitchableProduct,
  parseServerProductsSettings,
  parseServerProductsStartingValue,
} from "../../../Types/Product/ServerProducts";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE RUST SERVER PRODUCTS ANSWER AS NODE'S DO.
 *
 * Rust's ou-db-pg reads which products this server switches off
 * (ou_db_pg::server_products), with its own copy of the product keys and
 * titles and of every product's record tables
 * (server_products/record_tables.rs). Its tests hold that copy, and its
 * reading of SERVER_PRODUCTS and GlobalConfig.serverProducts, to what Node's
 * rules answered, kept in rust/crates/ou-db-pg/tests/fixtures/
 * node_server_products.json. This holds the file to what Node's rules answer
 * now: a product, a title or a record table added or changed here fails this
 * until the file is written again with what this prints - and then the Rust
 * tests fail until record_tables.rs names the same tables.
 */

const REPOSITORY_DIRECTORY: string = path.resolve(__dirname, "../../../../..");
const RUST_FIXTURE_FILE: string = path.join(
  REPOSITORY_DIRECTORY,
  "rust/crates/ou-db-pg/tests/fixtures/node_server_products.json",
);

// The values the Rust tests read Node's answers for.
const STARTING_VALUES: Array<string> = [
  "",
  "   ",
  "everything",
  "Everything",
  "monitoring-and-status-pages",
  "incident-response",
  " Incident-Response ",
  "monitors, incidents, status-pages",
  "monitors incidents,,status-pages",
  "monitors,monitors,typo,typo,logs",
  "users,teams,project-settings",
  "nothing-known",
  "users, nothing-known",
  "monitors,incidents,on-call,status-pages,scheduled-maintenance",
  "incident-response,monitors",
  "logs",
  "﻿monitors incidents　status-pages",
  "monitors\u0085",
  "MONITORS,Incidents",
];

const SAVED_SETTINGS: Array<unknown> = [
  null,
  "text",
  [],
  {},
  { off: "monitors" },
  { off: [] },
  { off: ["logs", "monitors", "users", "unknown", "logs", 3] },
  {
    off: ["monitors"],
    changedAt: "2026-01-02T03:04:05.000Z",
    changedByUserId: "u1",
  },
  { off: ["monitors"], changedAt: 5, changedByUserId: false },
];

const OFF_CASES: Array<{
  settings: ServerProductsSettings | null;
  startingValue: Array<ProductKey>;
  isTelemetryIngestionStopped: boolean;
}> = [
  { settings: null, startingValue: [], isTelemetryIngestionStopped: false },
  {
    settings: null,
    startingValue: [ProductKey.Logs, ProductKey.Monitors],
    isTelemetryIngestionStopped: false,
  },
  {
    settings: null,
    startingValue: [ProductKey.Logs, ProductKey.Users],
    isTelemetryIngestionStopped: true,
  },
  {
    settings: {
      off: [ProductKey.Incidents],
      changedAt: null,
      changedByUserId: null,
    },
    startingValue: [ProductKey.Logs],
    isTelemetryIngestionStopped: false,
  },
  {
    settings: { off: [], changedAt: null, changedByUserId: null },
    startingValue: [ProductKey.Logs],
    isTelemetryIngestionStopped: true,
  },
];

// What the fixture holds, as Node's rules answer it now.
const getNodeAnswers: () => JSONObject = (): JSONObject => {
  const tables: JSONObject = {};

  for (const product of Object.keys(PRODUCT_RECORD_TABLES) as Array<
    keyof typeof PRODUCT_RECORD_TABLES
  >) {
    for (const table of PRODUCT_RECORD_TABLES[product] || []) {
      tables[table] = [...getProductsOfRecordTable(table)];
    }
  }

  return JSON.parse(
    JSON.stringify({
      products: PRODUCT_KEYS.map((key: ProductKey) => {
        return {
          key: key,
          title: getProductTitle(key),
          isSwitchable: isSwitchableProduct(key),
        };
      }),
      tables: tables,
      startingValues: STARTING_VALUES.map((value: string) => {
        return {
          value: value,
          answer: parseServerProductsStartingValue(value),
        };
      }),
      settings: SAVED_SETTINGS.map((value: unknown) => {
        return { value: value, answer: parseServerProductsSettings(value) };
      }),
      offCases: OFF_CASES.map((data: (typeof OFF_CASES)[number]) => {
        return { ...data, answer: getServerProductsOff(data) };
      }),
      messages: PRODUCT_KEYS.flatMap((key: ProductKey) => {
        return [
          ServerProductOffReason.SwitchedOff,
          ServerProductOffReason.TelemetryIngestionStopped,
        ].map((reason: ServerProductOffReason) => {
          return {
            product: key,
            reason: reason,
            message: getProductOffMessage({ product: key, reason: reason }),
          };
        });
      }),
    }),
  ) as JSONObject;
};

describe("RustServerProductsGuard", () => {
  test("the Rust tests' copy of Node's server products answers is what Node answers now", () => {
    const fixture: JSONObject = JSON.parse(
      fs.readFileSync(RUST_FIXTURE_FILE, "utf8"),
    ) as JSONObject;

    // On a difference, write this to the fixture: JSON.stringify(answers, null, 1).
    expect(fixture).toEqual(getNodeAnswers());
  });
});
