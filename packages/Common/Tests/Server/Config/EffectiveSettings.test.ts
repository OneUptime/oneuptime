import { describe, expect, test } from "@jest/globals";
import {
  PROCESS_SETTINGS_KEPT,
  getEffectiveSettings,
  getProcessSettings,
  getSupportBundleSettings,
} from "../../../Server/Config/EffectiveSettings";
import { SETTINGS } from "../../../Server/Config/Settings";
import {
  SettingDefinition,
  isSecretSetting,
} from "../../../Types/Configuration/Setting";
import { EffectiveSetting } from "../../../Server/Config/SettingValues";

/*
 * Every setting of the list as a process runs with it (#12879, #12880):
 * the support bundle lists each, with where its value comes from, and each
 * process tells the others the values it runs with, so Admin Dashboard >
 * Settings > Configuration shows one that differs between roles or pods.
 * No secret's value is in either.
 */

const ENV: Record<string, string> = {
  LOG_LEVEL: "debug",
  DISABLE_INSTANCE_CHECK_IN: "yes",
  HOST: "oneuptime.acme.org",
  ENCRYPTION_SECRET: "a-real-encryption-secret-value",
  DATABASE_PASSWORD: "a-real-database-password",
  ONEUPTIME_SECRET: "please-change-this-to-random-value",
  REDIS_HOST: "cache.internal",
  PATH: "/usr/local/bin:/usr/bin",
};

const SECRET_VALUES: Array<string> = [
  "a-real-encryption-secret-value",
  "a-real-database-password",
  "please-change-this-to-random-value",
];

type BundleEntry = Record<string, string | null>;

const entryOf: (entries: Array<BundleEntry>, name: string) => BundleEntry = (
  entries: Array<BundleEntry>,
  name: string,
): BundleEntry => {
  const entry: BundleEntry | undefined = entries.find(
    (candidate: BundleEntry): boolean => {
      return candidate["name"] === name;
    },
  );

  if (!entry) {
    throw new Error(`${name} is not listed`);
  }

  return entry;
};

describe("the support bundle's settings", () => {
  const entries: Array<BundleEntry> = getSupportBundleSettings(ENV);

  test("lists every setting of the list, once, in its order", () => {
    expect(
      entries.map((entry: BundleEntry): string | null => {
        return entry["name"] || null;
      }),
    ).toEqual(
      SETTINGS.map((setting: SettingDefinition): string => {
        return setting.name;
      }),
    );
  });

  test("each with the value it runs with and where that comes from", () => {
    expect(entryOf(entries, "LOG_LEVEL")).toEqual({
      name: "LOG_LEVEL",
      value: "DEBUG",
      source: "environment",
    });
    expect(entryOf(entries, "HOST")).toEqual({
      name: "HOST",
      value: "oneuptime.acme.org",
      source: "environment",
    });
    // Its default, as a value OneUptime cannot read leaves it, with why.
    expect(entryOf(entries, "DISABLE_INSTANCE_CHECK_IN")).toEqual({
      name: "DISABLE_INSTANCE_CHECK_IN",
      value: "false",
      source: "default",
      invalid: "expected true or false",
    });
    // Read under the name it replaced.
    expect(entryOf(entries, "VALKEY_HOST")).toEqual({
      name: "VALKEY_HOST",
      value: "cache.internal",
      source: "environment",
      readFrom: "REDIS_HOST",
    });
  });

  test("a secret only as set, a placeholder or unset: never its value", () => {
    expect(entryOf(entries, "ENCRYPTION_SECRET")).toEqual({
      name: "ENCRYPTION_SECRET",
      secret: "set",
      source: "environment",
    });
    expect(entryOf(entries, "ONEUPTIME_SECRET")["secret"]).toBe("placeholder");
    expect(entryOf(entries, "CLICKHOUSE_PASSWORD")["secret"]).toBe("unset");

    const text: string = JSON.stringify(entries);

    for (const value of SECRET_VALUES) {
      expect(text).not.toContain(value);
    }

    for (const entry of entries) {
      const definition: SettingDefinition | undefined = SETTINGS.find(
        (setting: SettingDefinition): boolean => {
          return setting.name === entry["name"];
        },
      );

      if (definition && isSecretSetting(definition)) {
        expect(Object.keys(entry).sort()).toEqual(
          ["name", "secret", "source"]
            .concat(entry["readFrom"] !== undefined ? ["readFrom"] : [])
            .sort(),
        );
      }
    }
  });
});

describe("what a process tells the others it runs with", () => {
  test("OneUptime's own settings set to another value than their default", () => {
    const settings: Record<string, string> = getProcessSettings(ENV);

    expect(settings["LOG_LEVEL"]).toBe("DEBUG");
    expect(settings["HOST"]).toBe("oneuptime.acme.org");
    // Read under the name it replaced, it runs with it all the same.
    expect(settings["VALKEY_HOST"]).toBe("cache.internal");
    // Left at its default, by a value it cannot read.
    expect(settings["DISABLE_INSTANCE_CHECK_IN"]).toBeUndefined();
    // The system's own.
    expect(settings["PATH"]).toBeUndefined();
  });

  test("never a secret, and at most PROCESS_SETTINGS_KEPT", () => {
    const settings: Record<string, string> = getProcessSettings(ENV);
    const text: string = JSON.stringify(settings);

    for (const value of SECRET_VALUES) {
      expect(text).not.toContain(value);
    }

    expect(settings["ENCRYPTION_SECRET"]).toBeUndefined();
    expect(Object.keys(settings).length).toBeLessThanOrEqual(
      PROCESS_SETTINGS_KEPT,
    );
  });

  test("getEffectiveSettings reads process.env when given nothing", () => {
    const settings: Array<EffectiveSetting> = getEffectiveSettings();

    expect(settings).toHaveLength(SETTINGS.length);
  });
});
