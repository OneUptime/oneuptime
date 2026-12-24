import ProductKey from "../../../Types/Product/ProductKey";
import {
  PRODUCTS_WITH_KNOWN_USAGE,
  PRODUCT_USAGE_MILESTONES,
  ProductUsage,
  toProductUsage,
} from "../../../Types/Product/ProductUsage";
import { parseProjectProductsAnswer } from "../../../Types/Product/ProjectProductsAnswer";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * WHAT A PROJECT USES, AS THE RUST SERVER ANSWERS IT, IS READ BY THE DASHBOARD (#17103).
 *
 * The Rust tests hold GET /api/project-products to the usage in
 * rust/crates/ou-domain-core/tests/fixtures/node_project_usage.json, for a
 * project with nothing in it, one with its first telemetry and one with a
 * record of every product. This holds the same file to the rules the
 * Dashboard reads: a word or a product it does not know is dropped without a
 * word, and Search, Home and the header then leave the product out.
 */

const FIXTURE_FILE: string = path.resolve(
  __dirname,
  "../../../../..",
  "rust/crates/ou-domain-core/tests/fixtures/node_project_usage.json",
);

const PROJECTS: Record<string, (product: ProductKey) => boolean> = {
  empty: (): boolean => {
    return false;
  },
  firstData: (product: ProductKey): boolean => {
    return PRODUCT_USAGE_MILESTONES[product] !== undefined;
  },
  everything: (): boolean => {
    return true;
  },
};

describe("RustProjectUsageGuard", () => {
  const fixture: JSONObject = JSON.parse(
    fs.readFileSync(FIXTURE_FILE, "utf8"),
  ) as JSONObject;

  test("the fixture holds the three projects", () => {
    expect(Object.keys(fixture)).toEqual(Object.keys(PROJECTS));
  });

  test.each(Object.keys(PROJECTS))(
    "the Dashboard reads every product of the project with %s",
    (project: string) => {
      const expected: Partial<Record<ProductKey, ProductUsage>> = {};

      for (const product of PRODUCTS_WITH_KNOWN_USAGE) {
        expected[product] = toProductUsage({
          product: product,
          hasSomething: PROJECTS[project]!(product),
        });
      }

      expect(fixture[project]).toEqual(expected);
      expect(
        parseProjectProductsAnswer({ usage: fixture[project] })?.usage,
      ).toEqual(expected);
    },
  );
});
