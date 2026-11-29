import "./TestEnv";
import assert from "assert";
import { describe, test } from "node:test";
import { resolveIngestionKey } from "../Config";

describe("resolveIngestionKey", () => {
  test("reads ONEUPTIME_INGESTION_KEY when set", () => {
    assert.strictEqual(
      resolveIngestionKey({
        ONEUPTIME_INGESTION_KEY: "  canonical-ingestion-key  ",
      }),
      "canonical-ingestion-key",
    );
  });

  test("falls back to legacy ONEUPTIME_API_KEY when ONEUPTIME_INGESTION_KEY is unset or blank", () => {
    assert.strictEqual(
      resolveIngestionKey({
        ONEUPTIME_API_KEY: "  legacy-key  ",
      }),
      "legacy-key",
    );

    assert.strictEqual(
      resolveIngestionKey({
        ONEUPTIME_INGESTION_KEY: "   ",
        ONEUPTIME_API_KEY: "legacy-key",
      }),
      "legacy-key",
    );
  });

  test("prefers ONEUPTIME_INGESTION_KEY over legacy ONEUPTIME_API_KEY when both are set", () => {
    assert.strictEqual(
      resolveIngestionKey({
        ONEUPTIME_INGESTION_KEY: "canonical-key",
        ONEUPTIME_API_KEY: "legacy-key",
      }),
      "canonical-key",
    );
  });

  test("throws when neither variable is set", () => {
    assert.throws(() => {
      resolveIngestionKey({});
    }, /Missing required environment variable: ONEUPTIME_INGESTION_KEY/);
  });
});
