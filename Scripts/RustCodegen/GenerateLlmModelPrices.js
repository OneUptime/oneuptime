#!/usr/bin/env node
"use strict";

/*
 * Writes down, for the Rust server, what calls to the AI models cost
 * (packages/Common/Types/Telemetry/LlmCostCatalog.ts). The Dashboard keeps
 * reading the TypeScript; the server prices a call from this copy when it is
 * stored.
 *
 *   node Scripts/RustCodegen/GenerateLlmModelPrices.js
 *
 * writes
 *   rust/crates/ou-telemetry/src/llm_model_prices.json: the prices
 *   rust/crates/ou-telemetry/tests/fixtures/node_llm_call_costs.json: what
 *     the TypeScript says calls to each model cost, and which price it finds
 *     for a model's name, which the server's tests compare with their own
 *
 * Run it after changing the prices:
 * packages/Common/Tests/Types/Telemetry/LlmModelPricesForServer.test.ts
 * fails until it is.
 */

const fs = require("fs");
const Module = require("module");
const path = require("path");
const ts = require("typescript");

const REPO_ROOT = path.resolve(__dirname, "../..");
const CATALOG = path.join(
  REPO_ROOT,
  "packages/Common/Types/Telemetry/LlmCostCatalog.ts",
);
const CRATE = path.join(REPO_ROOT, "rust/crates/ou-telemetry");
const PRICES_OUT = path.join(CRATE, "src/llm_model_prices.json");
const COSTS_OUT = path.join(CRATE, "tests/fixtures/node_llm_call_costs.json");

// The names of models as providers, clouds and gateways write them.
const MODEL_NAMES = [
  "claude-opus-4-5-20251101",
  "anthropic.claude-opus-4-5-20251101-v1:0",
  "us.anthropic.claude-opus-4-5-20251101-v1:0",
  "global.anthropic.claude-sonnet-5-5",
  "claude-opus-4-5@20251101",
  "anthropic/claude-opus-4.5",
  "anthropic/claude-sonnet-5.5",
  "openrouter/anthropic/claude-fable-5.1",
  "claude-opus-4-20250514",
  "claude-opus-4@20250514",
  "claude-opus-4-0",
  "Claude-Haiku-4-5-20251001",
  "claude-opus-5-6",
  "us.anthropic.claude-sonnet-5-6",
  "anthropic/claude-fable-5.2",
  "claude-opus-4-99",
  "claude-sonnet-99",
  "claude-opus-latest",
  "claude-mythos-preview",
  "databricks-claude-opus-4-5",
  "claude-3-5-haiku-20241022",
  "claude-3-7-sonnet-latest",
  "anthropic/claude-3.5-haiku",
  "gpt-5-2025-08-07",
  "gpt-5.2-2025-12-11",
  "gpt-5.99",
  "openai/gpt-6.2-sol",
  "gpt-6.3-astra-law",
  "gpt-50",
  "openai/gpt-5.5",
  "openrouter/openai/gpt-4o:latest",
  "gpt-4o-2024-05-13",
  "gpt-4o-mini-2024-07-18",
  "gpt-4-0613",
  "gpt-4-32k",
  "gpt-3.5-turbo-1106",
  "o1-pro-2025-03-19",
  "o3-pro-2025-06-10",
  " GPT-4o-Mini ",
  "models/gemini-2.5-pro",
  "publishers/google/models/gemini-2.5-flash-lite",
  "google/gemini-2.0-flash-lite-001",
  "gemini-99-pro",
  "models/gemini-3.8-flash",
  "google/gemini-4-carbon",
  "publishers/google/models/gemini-helium",
  "gemini-3.1-pro-preview-customtools",
  "gemini-3.1-flash-lite-preview",
  "gemini-3.5-flash-lite",
  "gemini-3.5-flash",
  "gemini-3.8-flash-tts",
  "gemini-3.8-flash-lite-tts",
  "gemini-3.1-flash-lite-image",
  "gemini-3.1-flash-image",
  "gemini-3.99-flash",
  "gemini-flash-latest",
  "mistral.mistral-large-2407-v1:0",
  "mistral-large-latest",
  "deepseek/deepseek-chat",
  "xai/grok-4",
  "grok-4-1-fast",
  "command-r-plus-08-2024",
  "us.amazon.nova-pro-v1:0",
  "meta.llama3-1-8b-instruct-v1:0",
  "llama-3.3-70b-versatile",
  "us.",
  "",
];

Module._extensions[".ts"] = (module, filename) => {
  const compiled = ts.transpileModule(fs.readFileSync(filename, "utf8"), {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
      esModuleInterop: true,
    },
    fileName: filename,
  }).outputText;

  module._compile(compiled, filename);
};

const { LlmCostCatalogUtil, LlmModelPricingCatalog } = require(CATALOG);

/*
 * The calls each model is priced for, as [prompt tokens, answer tokens,
 * tokens read from the prompt cache, tokens written to it]: a short one, a
 * long one, and for a model with a price for long prompts the last prompt
 * that is short and the first that is long, as the call says it and as its
 * cached tokens add up to it.
 */
function callsOf(price) {
  const calls = [
    [1_000, 500, 0, 0],
    [1_000, 500, 400, 100],
    [300_000, 500, 100_000, 50_000],
  ];

  if (price.longPrompt) {
    const long = price.longPrompt.fromPromptTokens;

    calls.push(
      [long - 1, 500, 100_000, 1_000],
      [long, 500, 100_000, 1_000],
      [10, 500, long - 11, 10],
      [10, 500, long - 10, 10],
    );
  }

  return calls;
}

const calls = LlmModelPricingCatalog.flatMap((price) => {
  return callsOf(price).map((tokens) => {
    const [inputTokens, outputTokens, cacheReadTokens, cacheWriteTokens] =
      tokens;
    const cost = LlmCostCatalogUtil.computeCostInUSD({
      model: price.modelPrefix,
      inputTokens,
      outputTokens,
      cacheReadTokens,
      cacheWriteTokens,
    });

    return [price.modelPrefix, ...tokens, cost];
  });
});

const names = MODEL_NAMES.map((name) => {
  const price = LlmCostCatalogUtil.findPriceForModel(name);

  return [name, price ? price.modelPrefix : null];
});

function lines(rows) {
  return rows
    .map((row) => {
      return `  ${JSON.stringify(row)}`;
    })
    .join(",\n");
}

fs.writeFileSync(PRICES_OUT, `[\n${lines(LlmModelPricingCatalog)}\n]\n`);
fs.writeFileSync(
  COSTS_OUT,
  `{\n "calls": [\n${lines(calls)}\n ],\n "names": [\n${lines(names)}\n ]\n}\n`,
);

for (const out of [PRICES_OUT, COSTS_OUT]) {
  // eslint-disable-next-line no-console
  console.log(`Wrote ${path.relative(REPO_ROOT, out)}`);
}
