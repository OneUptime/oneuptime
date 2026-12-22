import { describe, expect, test } from "@jest/globals";
import { JSONObject } from "../../../Types/JSON";
import {
  collectSecretStrings,
  extractProviderBucket,
  mergeFlatProviderSecrets,
  mergeKeyedProviderConfig,
  mergeKeyedProviderSecrets,
  parseProviderSecretsJSON,
  stringifyProviderSecretsJSON,
} from "../../../Types/CallAndSMS/ProviderSecretMerge";

describe("ProviderSecretMerge helpers", () => {
  test("parses JSON strings, objects, and safely ignores malformed input", () => {
    expect(parseProviderSecretsJSON('{"apiKey":"abc"}')).toEqual({
      apiKey: "abc",
    });
    expect(parseProviderSecretsJSON({ apiKey: "xyz" })).toEqual({
      apiKey: "xyz",
    });
    expect(parseProviderSecretsJSON("not-json")).toEqual({});
    expect(parseProviderSecretsJSON("[]")).toEqual({});
    expect(parseProviderSecretsJSON(null)).toEqual({});
    expect(parseProviderSecretsJSON("")).toEqual({});
  });

  test("stringifies non-empty secrets and returns null when empty", () => {
    expect(
      stringifyProviderSecretsJSON({
        apiKey: "secret",
        blank: "   ",
        gone: null,
      }),
    ).toBe('{"apiKey":"secret"}');
    expect(stringifyProviderSecretsJSON({ blank: "" })).toBeNull();
    expect(stringifyProviderSecretsJSON(null)).toBeNull();
  });

  test("mergeFlatProviderSecrets preserves omitted or blank keys, updates non-empty, and clears null", () => {
    const existing: JSONObject = {
      apiKey: "old-key",
      authToken: "old-token",
    };
    const merged: JSONObject = mergeFlatProviderSecrets(existing, {
      apiKey: "",
      authToken: "new-token",
      extra: "added",
    });

    expect(merged).toEqual({
      apiKey: "old-key",
      authToken: "new-token",
      extra: "added",
    });

    const cleared: JSONObject = mergeFlatProviderSecrets(merged, {
      apiKey: null,
    });
    expect(cleared).toEqual({
      authToken: "new-token",
      extra: "added",
    });

    expect(mergeFlatProviderSecrets(merged, null)).toEqual({});
  });

  test("mergeFlatProviderSecrets ignores prototype pollution keys", () => {
    const malicious: unknown = JSON.parse(
      '{"__proto__":{"polluted":true},"apiKey":"ok"}',
    );
    const merged: JSONObject = mergeFlatProviderSecrets({}, malicious);
    expect(merged).toEqual({ apiKey: "ok" });
    expect(({} as Record<string, unknown>)["polluted"]).toBeUndefined();
  });

  test("mergeKeyedProviderSecrets preserves untouched providers on GlobalConfig", () => {
    const existing: string = JSON.stringify({
      SMPP: { password: "smpp-password" },
      Telnyx: { apiKey: "telnyx-key-1" },
    });

    const updated: JSONObject = mergeKeyedProviderSecrets(
      existing,
      { Telnyx: { apiKey: "telnyx-key-2" } },
      "Telnyx",
    );

    expect(updated).toEqual({
      SMPP: { password: "smpp-password" },
      Telnyx: { apiKey: "telnyx-key-2" },
    });

    // Flat incoming update scoped to activeProvider also works
    const updatedFlat: JSONObject = mergeKeyedProviderSecrets(
      updated,
      { password: "smpp-password-2" },
      "SMPP",
    );
    expect(updatedFlat).toEqual({
      SMPP: { password: "smpp-password-2" },
      Telnyx: { apiKey: "telnyx-key-2" },
    });
  });

  test("mergeKeyedProviderConfig preserves untouched providers", () => {
    const existing: JSONObject = {
      SMPP: { host: "smsc.local", port: 2775 },
      Telnyx: { fromNumber: "+15551234567" },
    };

    const next: JSONObject | null = mergeKeyedProviderConfig(
      existing,
      { host: "smsc2.local", port: 2776 },
      "SMPP",
    );

    expect(next).toEqual({
      SMPP: { host: "smsc2.local", port: 2776 },
      Telnyx: { fromNumber: "+15551234567" },
    });
  });

  test("extractProviderBucket reads keyed buckets without leaking other providers", () => {
    const keyed: JSONObject = {
      SMPP: { host: "smsc.local" },
      Telnyx: { fromNumber: "+15550001111" },
    };
    expect(extractProviderBucket(keyed, "SMPP")).toEqual({
      host: "smsc.local",
    });
    expect(extractProviderBucket(keyed, "Plivo")).toEqual({});

    // Flat object falls back directly
    expect(extractProviderBucket({ host: "smsc.local" }, "SMPP")).toEqual({
      host: "smsc.local",
    });
  });

  test("collectSecretStrings finds nested secrets >= 4 chars", () => {
    const list: Array<string> = collectSecretStrings({
      apiKey: "super-secret-token",
      short: "abc",
      nested: { privateKey: "pem-key-data" },
    });
    expect(list).toEqual(["super-secret-token", "pem-key-data"]);
  });
});
