import { describe, expect, test } from "@jest/globals";
import {
  ProcessSettingsView,
  getConfigurationAnswer,
} from "../../../Server/Config/ConfigurationPage";
import {
  ConfigurationAnswer,
  ConfigurationRow,
} from "../../../Types/Configuration/ConfigurationAnswer";

/*
 * Admin Dashboard > Settings > Configuration (#12880): every setting of
 * OneUptime's own with the value it runs with, where that comes from,
 * whether OneUptime could read it, what a change needs and the line that
 * changes it; where the processes do not agree, the value in each role. A
 * secret is only set, a placeholder or unset.
 */

const ENV: Record<string, string> = {
  LOG_LEVEL: "verbose",
  HOST: "oneuptime.acme.org",
  HTTP_PROTOCOL: "https",
  DISABLE_INSTANCE_CHECK_IN: "true",
  ENCRYPTION_SECRET: "a-real-encryption-secret-value",
  DATABASE_PASSWORD: "a-real-database-password",
  ONEUPTIME_SECRET: "please-change-this-to-random-value",
  VALKEY_PASSWORD: "a-real-cache-password",
  PATH: "/usr/bin",
};

const SECRET_VALUES: Array<string> = [
  "a-real-encryption-secret-value",
  "a-real-database-password",
  "a-real-cache-password",
  "please-change-this-to-random-value",
];

const answerOf: (
  installKind: string,
  views?: Array<ProcessSettingsView>,
) => ConfigurationAnswer = (
  installKind: string,
  views?: Array<ProcessSettingsView>,
): ConfigurationAnswer => {
  return getConfigurationAnswer({
    env: ENV,
    installKind: installKind,
    views: views || [],
  });
};

const rowOf: (answer: ConfigurationAnswer, name: string) => ConfigurationRow = (
  answer: ConfigurationAnswer,
  name: string,
): ConfigurationRow => {
  const row: ConfigurationRow | undefined = answer.settings.find(
    (candidate: ConfigurationRow): boolean => {
      return candidate.name === name;
    },
  );

  if (!row) {
    throw new Error(`${name} is not listed`);
  }

  return row;
};

describe("each setting's row", () => {
  test("LOG_LEVEL: the level it runs with, where it comes from, that a change needs npm start, and its value marked as one OneUptime cannot read", () => {
    const row: ConfigurationRow = rowOf(
      answerOf("docker-compose"),
      "LOG_LEVEL",
    );

    expect(row).toEqual(
      expect.objectContaining({
        group: "own-logs",
        value: "INFO",
        defaultValue: "INFO",
        source: "default",
        restart: "process",
        warning:
          "LOG_LEVEL=verbose is not a value OneUptime reads (expected DEBUG, INFO, WARN, ERROR or OFF), so it runs with INFO instead.",
        change: "LOG_LEVEL=INFO in config.env, then npm start",
        takes: "DEBUG, INFO, WARN, ERROR or OFF",
      }),
    );
  });

  test("on Kubernetes the line to change is the chart's value", () => {
    const answer: ConfigurationAnswer = answerOf("kubernetes");

    expect(rowOf(answer, "LOG_LEVEL").change).toBe(
      'logLevel: "INFO" in values.yaml, then helm upgrade',
    );
    expect(rowOf(answer, "DISABLE_INSTANCE_CHECK_IN").change).toBe(
      "instanceCheckIn.disabled: true in values.yaml, then helm upgrade",
    );
  });

  test("a secret is only set, a placeholder or unset, and no secret's value is anywhere in the answer", () => {
    const answer: ConfigurationAnswer = answerOf("docker-compose");

    expect(rowOf(answer, "ENCRYPTION_SECRET")).toEqual(
      expect.objectContaining({
        isSecret: true,
        value: null,
        secretState: "set",
        defaultValue: null,
        change: "ENCRYPTION_SECRET=<new value> in config.env, then npm start",
      }),
    );
    expect(rowOf(answer, "ONEUPTIME_SECRET")).toEqual(
      expect.objectContaining({
        secretState: "placeholder",
        warning:
          "ONEUPTIME_SECRET is still the placeholder config.example.env ships, which everybody knows.",
      }),
    );
    expect(rowOf(answer, "CLICKHOUSE_PASSWORD").secretState).toBe("unset");

    const text: string = JSON.stringify(answerOf("kubernetes"));

    for (const value of SECRET_VALUES) {
      expect(text).not.toContain(value);
    }
  });

  test("ENCRYPTION_SECRET_PREVIOUS_FILE is shown as a path and marks ENCRYPTION_SECRET_PREVIOUS as set without exposing the secret (#13039)", () => {
    const filePath: string = "/mnt/secrets/encryption-secret-previous";
    const answer: ConfigurationAnswer = getConfigurationAnswer({
      env: {
        ...ENV,
        ENCRYPTION_SECRET_PREVIOUS_FILE: filePath,
      },
      installKind: "kubernetes",
      views: [],
    });

    expect(rowOf(answer, "ENCRYPTION_SECRET_PREVIOUS_FILE")).toEqual(
      expect.objectContaining({
        isSecret: false,
        value: filePath,
        source: "environment",
        change:
          'encryptionSecretRotation.previousSecret.file: "/mnt/secrets/encryption-secret-previous" in values.yaml, then helm upgrade',
      }),
    );
    expect(rowOf(answer, "ENCRYPTION_SECRET_PREVIOUS")).toEqual(
      expect.objectContaining({
        isSecret: true,
        value: null,
        secretState: "set",
        source: "environment",
        readFrom: "ENCRYPTION_SECRET_PREVIOUS_FILE",
      }),
    );
  });

  test("the system's names and those OneUptime sets for each container are not listed", () => {
    const names: Array<string> = answerOf("docker-compose").settings.map(
      (row: ConfigurationRow): string => {
        return row.name;
      },
    );

    expect(names).not.toContain("PATH");
    expect(names).not.toContain("APP_ROLE");
    expect(names).toContain("HOST");
  });

  test("a setting that is only a page's starting value says its page holds it", () => {
    const row: ConfigurationRow = rowOf(
      answerOf("docker-compose"),
      "SERVER_PRODUCTS",
    );

    expect(row.restart).toBe("live");
    expect(row.page).toBe("/admin/settings/products");
    expect(row.change).toMatch(/^On its page, \/admin\/settings\/products:/);
  });
});

describe("a value that differs between roles", () => {
  test("is shown for each role, with its pods", () => {
    const answer: ConfigurationAnswer = answerOf("kubernetes", [
      { role: "all", hostname: "ou-app-1", settings: { LOG_LEVEL: "DEBUG" } },
      { role: "all", hostname: "ou-app-2", settings: { LOG_LEVEL: "DEBUG" } },
      { role: "worker", hostname: "ou-worker-1", settings: {} },
      // A process from before #12880 says nothing.
      { role: "ingest", hostname: "ou-ingest-1", settings: null },
    ]);

    expect(answer.hasRoles).toBe(true);
    expect(rowOf(answer, "LOG_LEVEL").roles).toEqual([
      { role: "all", value: "DEBUG", hosts: ["ou-app-1", "ou-app-2"] },
      { role: "worker", value: "INFO", hosts: ["ou-worker-1"] },
    ]);
    // Where every process agrees, nothing.
    expect(rowOf(answer, "HOST").roles).toEqual([]);
  });

  test("never for a secret", () => {
    const answer: ConfigurationAnswer = answerOf("kubernetes", [
      { role: "all", hostname: "a", settings: { ENCRYPTION_SECRET: "x" } },
      { role: "worker", hostname: "b", settings: {} },
    ]);

    expect(rowOf(answer, "ENCRYPTION_SECRET").roles).toEqual([]);
  });
});

describe("copy as config.env and as values.yaml", () => {
  test("the settings set to another value than their default, without a secret", () => {
    const answer: ConfigurationAnswer = answerOf("docker-compose");

    expect(answer.copyAsConfigEnv).toContain("HOST=oneuptime.acme.org\n");
    expect(answer.copyAsConfigEnv).toContain(
      "DISABLE_INSTANCE_CHECK_IN=true\n",
    );
    // Its default: nothing to copy. A value OneUptime cannot read: neither.
    expect(answer.copyAsConfigEnv).not.toContain("LOG_LEVEL");
    expect(answer.copyAsValuesYaml).toContain('host: "oneuptime.acme.org"\n');
    expect(answer.copyAsValuesYaml).toContain(
      "instanceCheckIn:\n  disabled: true\n",
    );

    for (const value of SECRET_VALUES) {
      expect(answer.copyAsConfigEnv).not.toContain(value);
      expect(answer.copyAsValuesYaml).not.toContain(value);
    }
  });
});
