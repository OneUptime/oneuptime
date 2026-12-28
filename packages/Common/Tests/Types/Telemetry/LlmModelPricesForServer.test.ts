/*
 * The server prices an AI call from its own copy of these prices,
 * rust/crates/ou-telemetry/src/llm_model_prices.json. A price changed here
 * and not there is a cost, and with it a budget, that is wrong.
 */

import {
  LlmCostCatalogUtil,
  LlmModelPrice,
  LlmModelPricingCatalog,
} from "../../../Types/Telemetry/LlmCostCatalog";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

const CRATE: string = path.resolve(
  __dirname,
  "../../../../../rust/crates/ou-telemetry",
);
const GENERATE: string =
  "Run node Scripts/RustCodegen/GenerateLlmModelPrices.js and commit what it writes.";

// A model, its prompt, answer, cache read and cache write tokens, and the cost.
type CallCost = [string, number, number, number, number, number | null];

function readJson(file: string): unknown {
  return JSON.parse(fs.readFileSync(path.join(CRATE, file), "utf8"));
}

describe("the server's copy of the AI model prices", () => {
  test("is the catalog", () => {
    const written: string = JSON.stringify(
      readJson("src/llm_model_prices.json"),
    );

    if (written !== JSON.stringify(LlmModelPricingCatalog)) {
      throw new Error(
        `rust/crates/ou-telemetry/src/llm_model_prices.json is not what LlmCostCatalog.ts says. ${GENERATE}`,
      );
    }
  });

  test("is tested with what calls to every model cost here", () => {
    const { calls } = readJson("tests/fixtures/node_llm_call_costs.json") as {
      calls: Array<CallCost>;
    };
    const outdated: Array<CallCost> = calls.filter((call: CallCost) => {
      return (
        LlmCostCatalogUtil.computeCostInUSD({
          model: call[0],
          inputTokens: call[1],
          outputTokens: call[2],
          cacheReadTokens: call[3],
          cacheWriteTokens: call[4],
        }) !== call[5]
      );
    });
    const models: Set<string> = new Set(
      calls.map((call: CallCost) => {
        return call[0];
      }),
    );
    const missing: Array<string> = LlmModelPricingCatalog.map(
      (price: LlmModelPrice) => {
        return price.modelPrefix;
      },
    ).filter((model: string) => {
      return !models.has(model);
    });

    if (outdated.length > 0 || missing.length > 0) {
      throw new Error(
        `node_llm_call_costs.json does not say what calls cost here: ${JSON.stringify({ outdated, missing })}. ${GENERATE}`,
      );
    }

    expect(calls.length).toBeGreaterThan(LlmModelPricingCatalog.length);
  });
});
