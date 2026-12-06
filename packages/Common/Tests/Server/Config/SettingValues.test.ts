import path from "path";
import { describe, expect, test } from "@jest/globals";
import {
  SETTINGS,
  getSettingDefinition,
} from "../../../Server/Config/Settings";
import {
  EffectiveSetting,
  SecretState,
  SettingSource,
  SettingValueReading,
  SettingValueState,
  getEffectiveSetting,
  getSecretState,
  readSettingValue,
  withoutCredentials,
} from "../../../Server/Config/SettingValues";
import {
  SettingDefinition,
  SettingType,
} from "../../../Types/Configuration/Setting";
import { InstallationHealthFindingId } from "../../../Types/InstallationHealth/InstallationHealth";

/*
 * What each value of a setting is to OneUptime (#12879, #12880): read as
 * the server's parsers read it (Utils/EnvParse.ts), for OneUptime Health,
 * the support bundle and Admin Dashboard > Settings > Configuration. The
 * install scripts read config.env with Scripts/Install/SettingValues.js,
 * which cannot import this: both are held here to the same answer.
 */

const REPOSITORY_ROOT: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "..",
);

interface ScriptReading {
  state: string;
  value?: string;
  reason?: string;
  expected?: Array<string>;
}

interface ScriptFinding {
  // The id npm run doctor -- --json names it by, and the setting it is about (#12821).
  id: string;
  component?: string | undefined;
  level: string;
  name: string;
  message: string;
  fix: string;
}

interface SettingValuesScript {
  readSettingRegistry: () => {
    byName: Map<string, Record<string, unknown>>;
  } | null;
  readSettingValue: (
    setting: Record<string, unknown>,
    raw: string | undefined,
  ) => ScriptReading;
  settingValueFindings: (
    settings: Map<string, string>,
    registry: unknown,
    options?: { where?: string; apply?: string },
  ) => Array<ScriptFinding>;
}

// eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
const script: SettingValuesScript = require(
  path.join(REPOSITORY_ROOT, "Scripts/Install/SettingValues.js"),
) as SettingValuesScript;

const definitionOf: (name: string) => SettingDefinition = (
  name: string,
): SettingDefinition => {
  const definition: SettingDefinition | undefined = getSettingDefinition(name);

  if (!definition) {
    throw new Error(`${name} is not in the list`);
  }

  return definition;
};

describe("reading a value as the server reads it", () => {
  test("true or false, in any case, around spaces; anything else is not read", () => {
    const definition: SettingDefinition = definitionOf(
      "DISABLE_INSTANCE_CHECK_IN",
    );

    expect(readSettingValue(definition, "true")).toEqual({
      state: SettingValueState.Valid,
      value: "true",
    });
    expect(readSettingValue(definition, " TRUE ")).toEqual({
      state: SettingValueState.Respelled,
      value: "true",
    });
    expect(readSettingValue(definition, "yes")).toEqual({
      state: SettingValueState.Invalid,
      reason: "expected true or false",
      expected: ["true", "false"],
    });
    expect(readSettingValue(definition, "")).toEqual({
      state: SettingValueState.Unset,
    });
    expect(readSettingValue(definition, undefined)).toEqual({
      state: SettingValueState.Unset,
    });
  });

  test("a switch the server reads 0 of as false says so, and anything else leaves its default", () => {
    const definition: SettingDefinition = definitionOf(
      "TELEMETRY_WAIT_FOR_ASYNC_INSERT",
    );

    expect(readSettingValue(definition, "0")).toEqual({
      state: SettingValueState.Respelled,
      value: "false",
    });
    expect(readSettingValue(definition, "False")).toEqual({
      state: SettingValueState.Respelled,
      value: "false",
    });
    expect(readSettingValue(definition, "1").state).toBe(
      SettingValueState.Invalid,
    );
    // AnalyticsDatabaseService reads anything else as true: its default.
    expect(definition.defaultValue).toBe("true");
  });

  test("a switch something else reads exactly so is read only as written", () => {
    const definition: SettingDefinition = definitionOf("PROVISION_SSL");

    expect(definition.isExact).toBe(true);
    expect(readSettingValue(definition, "TRUE").state).toBe(
      SettingValueState.Invalid,
    );
    expect(readSettingValue(definition, "TRUE").reason).toBe(
      "expected true or false, exactly as written",
    );
  });

  test("a word of a few, in any case, and its other spellings (#12873)", () => {
    const definition: SettingDefinition = definitionOf("LOG_LEVEL");

    expect(readSettingValue(definition, "debug")).toEqual({
      state: SettingValueState.Respelled,
      value: "DEBUG",
    });
    expect(readSettingValue(definition, "warning")).toEqual({
      state: SettingValueState.Respelled,
      value: "WARN",
    });
    expect(readSettingValue(definition, "INFO")).toEqual({
      state: SettingValueState.Valid,
      value: "INFO",
    });
    expect(readSettingValue(definition, "verbose")).toEqual({
      state: SettingValueState.Invalid,
      reason: "expected DEBUG, INFO, WARN, ERROR or OFF",
      expected: ["DEBUG", "INFO", "WARN", "ERROR", "OFF"],
    });
  });

  test("a whole number, written as one, in its range", () => {
    const definition: SettingDefinition = {
      name: "SOME_COUNT",
      type: SettingType.Integer,
      min: 1,
      max: 10,
    };

    expect(readSettingValue(definition, " 5 ")).toEqual({
      state: SettingValueState.Valid,
      value: "5",
    });
    expect(readSettingValue(definition, "30s")).toEqual({
      state: SettingValueState.Invalid,
      reason: "expected a whole number",
      expected: ["a whole number from 1 to 10"],
    });
    expect(readSettingValue(definition, "0").reason).toBe("must be at least 1");
    expect(readSettingValue(definition, "11").reason).toBe(
      "must be at most 10",
    );
    expect(
      readSettingValue(
        { name: "A", type: SettingType.Number, min: 0, isMinExcluded: true },
        "0",
      ),
    ).toEqual({
      state: SettingValueState.Invalid,
      reason: "must be more than 0",
      expected: ["a number more than 0"],
    });
    expect(
      readSettingValue({ name: "A", type: SettingType.Number }, "1e3"),
    ).toEqual({ state: SettingValueState.Valid, value: "1000" });
  });

  test("a whole number parseNumberEnvVar reads is written any way a number is", () => {
    const definition: SettingDefinition = {
      name: "SOME_COUNT",
      type: SettingType.Integer,
      min: 0,
      isAnyNumberForm: true,
    };

    expect(readSettingValue(definition, "1e3")).toEqual({
      state: SettingValueState.Valid,
      value: "1000",
    });
    expect(readSettingValue(definition, "10.0")).toEqual({
      state: SettingValueState.Valid,
      value: "10",
    });
    expect(readSettingValue(definition, "1.5").reason).toBe(
      "expected a whole number",
    );
    // parseIntEnvVar reads digits alone.
    expect(
      readSettingValue({ name: "A", type: SettingType.Integer }, "1e3").state,
    ).toBe(SettingValueState.Invalid);
  });

  test("text, an address or a secret is read as written", () => {
    expect(
      readSettingValue({ name: "A", type: SettingType.String }, " x "),
    ).toEqual({ state: SettingValueState.Valid, value: " x " });
  });
});

describe("the install scripts read each value the same way", () => {
  const registry: ReturnType<SettingValuesScript["readSettingRegistry"]> =
    script.readSettingRegistry();
  const values: Array<string> = [
    "",
    " ",
    "true",
    "TRUE",
    " false ",
    "yes",
    "1",
    "0",
    "-1",
    "5",
    " 5 ",
    "30s",
    "1.5",
    "1e3",
    "99999999999999999999",
    "debug",
    "warning",
    "INFO",
    "http",
    "HTTPS",
    "json",
    "SendGrid",
    "sendgrid",
    "unknown",
  ];

  test("SettingRegistry.json holds every setting of the list", () => {
    expect(registry).not.toBeNull();
    expect(registry?.byName.size).toBe(SETTINGS.length);
  });

  test("every setting of a type the server checks, with every kind of value, reads the same in both", () => {
    const differences: Array<string> = [];
    let compared: number = 0;

    for (const definition of SETTINGS) {
      if (
        definition.type === SettingType.String ||
        definition.type === SettingType.Secret ||
        definition.type === SettingType.Url ||
        definition.type === SettingType.Host
      ) {
        continue;
      }

      const entry: Record<string, unknown> | undefined = registry?.byName.get(
        definition.name,
      );

      for (const value of values) {
        const fromServer: SettingValueReading = readSettingValue(
          definition,
          value,
        );
        const fromScript: ScriptReading = script.readSettingValue(
          entry || {},
          value,
        );

        compared++;

        if (
          JSON.stringify({
            state: fromServer.state,
            value: fromServer.value,
            reason: fromServer.reason,
            expected: fromServer.expected,
          }) !==
          JSON.stringify({
            state: fromScript.state,
            value: fromScript.value,
            reason: fromScript.reason,
            expected: fromScript.expected,
          })
        ) {
          differences.push(`${definition.name}=${JSON.stringify(value)}`);
        }
      }
    }

    expect(compared).toBeGreaterThan(1000);
    expect(differences).toEqual([]);
  });

  test("npm run config -- check says the three of the issue with the right spellings (#12879)", () => {
    const findings: Array<ScriptFinding> = script.settingValueFindings(
      new Map<string, string>([
        ["DISABLE_INSTANCE_CHECK_IN", "yes"],
        ["LOG_LEVEL", "debug"],
        ["HOST", "oneuptime.example.com"],
      ]),
      registry,
    );

    expect(findings).toEqual([
      {
        // The server's own id for a value it cannot read.
        id: InstallationHealthFindingId.InvalidEnvironmentConfig,
        component: "DISABLE_INSTANCE_CHECK_IN",
        level: "warn",
        name: "DISABLE_INSTANCE_CHECK_IN",
        message:
          "DISABLE_INSTANCE_CHECK_IN=yes in config.env is not a value OneUptime reads (expected true or false), so it uses false instead.",
        fix: "Write DISABLE_INSTANCE_CHECK_IN=true or DISABLE_INSTANCE_CHECK_IN=false in config.env, then run npm start.",
      },
      {
        id: "setting-value-respelled",
        component: "LOG_LEVEL",
        level: "note",
        name: "LOG_LEVEL",
        message: "LOG_LEVEL=debug in config.env works, as DEBUG.",
        fix: "Write it LOG_LEVEL=DEBUG, as OneUptime spells it.",
      },
    ]);
  });

  test("a secret's value is never in what it says", () => {
    const findings: Array<ScriptFinding> = script.settingValueFindings(
      new Map<string, string>([["DATABASE_PASSWORD", "hunter2"]]),
      registry,
    );

    expect(JSON.stringify(findings)).not.toContain("hunter2");
  });
});

describe("a secret is only ever set, a placeholder or unset", () => {
  test("a value everybody knows is a placeholder", () => {
    expect(getSecretState(undefined)).toBe(SecretState.Unset);
    expect(getSecretState("  ")).toBe(SecretState.Unset);
    expect(getSecretState("secret")).toBe(SecretState.Placeholder);
    expect(getSecretState("please-change-this-to-random-value")).toBe(
      SecretState.Placeholder,
    );
    expect(getSecretState("a3f9c0de")).toBe(SecretState.Set);
  });

  test("an address keeps its host, without the user and password in it", () => {
    expect(withoutCredentials("https://user:pass@example.com/x")).toBe(
      "https://***@example.com/x",
    );
    expect(withoutCredentials("redis://:secret@valkey:6379")).toBe(
      "redis://***@valkey:6379",
    );
    expect(withoutCredentials("example.com")).toBe("example.com");
  });
});

describe("the value a setting runs with, and where it came from", () => {
  test("LOG_LEVEL from the environment, read as the server reads it", () => {
    const effective: EffectiveSetting = getEffectiveSetting(
      definitionOf("LOG_LEVEL"),
      { LOG_LEVEL: "debug" },
    );

    expect(effective).toEqual({
      name: "LOG_LEVEL",
      isSecret: false,
      value: "DEBUG",
      secretState: null,
      source: SettingSource.Environment,
      readFrom: null,
      state: SettingValueState.Respelled,
      reason: null,
      expected: null,
    });
  });

  test("a value OneUptime cannot read leaves the default, and says why", () => {
    const effective: EffectiveSetting = getEffectiveSetting(
      definitionOf("LOG_LEVEL"),
      { LOG_LEVEL: "verbose" },
    );

    expect(effective.value).toBe("INFO");
    expect(effective.source).toBe(SettingSource.Default);
    expect(effective.state).toBe(SettingValueState.Invalid);
    expect(effective.reason).toBe("expected DEBUG, INFO, WARN, ERROR or OFF");
  });

  test("unset is the default", () => {
    expect(getEffectiveSetting(definitionOf("LOG_LEVEL"), {})).toEqual(
      expect.objectContaining({
        value: "INFO",
        source: SettingSource.Default,
        state: SettingValueState.Unset,
      }),
    );
  });

  test("a secret's value is never there: only whether it is set", () => {
    const effective: EffectiveSetting = getEffectiveSetting(
      definitionOf("ENCRYPTION_SECRET"),
      { ENCRYPTION_SECRET: "a-real-secret-value" },
    );

    expect(effective.value).toBeNull();
    expect(effective.secretState).toBe(SecretState.Set);
    expect(JSON.stringify(effective)).not.toContain("a-real-secret-value");
    expect(
      getEffectiveSetting(definitionOf("ENCRYPTION_SECRET"), {
        ENCRYPTION_SECRET: "please-change-this-to-random-value",
      }).secretState,
    ).toBe(SecretState.Placeholder);
  });

  test("a secret read from its file is set, from the file's name", () => {
    const effective: EffectiveSetting = getEffectiveSetting(
      definitionOf("DATABASE_PASSWORD"),
      { DATABASE_PASSWORD_FILE: "/run/secrets/database_password" },
    );

    expect(effective.secretState).toBe(SecretState.Set);
    expect(effective.source).toBe(SettingSource.Environment);
    expect(effective.readFrom).toBe("DATABASE_PASSWORD_FILE");
    expect(JSON.stringify(effective)).not.toContain("/run/secrets");
  });

  test("an older name is read while the setting's own is unset, and named", () => {
    const definition: SettingDefinition = definitionOf("VALKEY_HOST");
    const olderNames: Array<string> = SETTINGS.filter(
      (setting: SettingDefinition): boolean => {
        return setting.replacedBy === "VALKEY_HOST";
      },
    ).map((setting: SettingDefinition): string => {
      return setting.name;
    });

    expect(olderNames).toEqual(["REDIS_HOST"]);
    expect(
      getEffectiveSetting(
        definition,
        { REDIS_HOST: "cache.internal" },
        { olderNames },
      ),
    ).toEqual(
      expect.objectContaining({
        value: "cache.internal",
        source: SettingSource.Environment,
        readFrom: "REDIS_HOST",
      }),
    );
    expect(
      getEffectiveSetting(
        definition,
        { VALKEY_HOST: "valkey", REDIS_HOST: "cache.internal" },
        { olderNames },
      ),
    ).toEqual(expect.objectContaining({ value: "valkey", readFrom: null }));
  });

  test("a starting value gives way to what its page saved", () => {
    const definition: SettingDefinition = definitionOf("SERVER_PRODUCTS");

    expect(
      getEffectiveSetting(
        definition,
        { SERVER_PRODUCTS: "everything" },
        { saved: "monitoring" },
      ),
    ).toEqual(
      expect.objectContaining({
        value: "monitoring",
        source: SettingSource.AdminDashboard,
      }),
    );
    expect(
      getEffectiveSetting(definition, { SERVER_PRODUCTS: "everything" }),
    ).toEqual(
      expect.objectContaining({
        value: "everything",
        source: SettingSource.Environment,
      }),
    );
  });

  test("an address's password is never in the value", () => {
    const effective: EffectiveSetting = getEffectiveSetting(
      { name: "SOME_PUBLIC_URL", type: SettingType.Url, isSecret: false },
      { SOME_PUBLIC_URL: "https://user:pass@example.com" },
    );

    expect(effective.value).toBe("https://***@example.com");
  });
});
