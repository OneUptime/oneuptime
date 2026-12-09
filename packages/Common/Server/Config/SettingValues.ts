import {
  SettingDefinition,
  SettingType,
  isSecretSetting,
} from "../../Types/Configuration/Setting";

/*
 * WHAT EACH SETTING IS TO ONEUPTIME, AS IT RUNS (#12879, #12880).
 *
 * A value read as the server's parsers read it (Utils/EnvParse.ts), with
 * the list's type, default and the values it takes (Settings.ts). The
 * support bundle (AdminHealth.getRedactedConfig), OneUptime Health and
 * Admin Dashboard > Settings > Configuration read settings through it.
 * Scripts/Install/SettingValues.js reads config.env the same way for npm
 * run config -- check, npm start and npm run doctor, which run before
 * anything is installed and so cannot read this: Tests/Server/Config/
 * SettingValues.test.ts runs the same values through both and holds them
 * to the same answer.
 *
 * Pure, but for what reads process.env: no value of a secret ever leaves
 * it, only whether one is set (SecretState).
 */

export enum SettingValueState {
  // Empty or not there: its default applies.
  Unset = "unset",
  // Read as written.
  Valid = "valid",
  // Read, but spelt another way than OneUptime spells it: debug is DEBUG.
  Respelled = "respelled",
  // Not read: its default applies instead.
  Invalid = "invalid",
}

export interface SettingValueReading {
  state: SettingValueState;
  // Valid and Respelled: the value as OneUptime reads it.
  value?: string | undefined;
  // Invalid: why, in the words of the server's log.
  reason?: string | undefined;
  // Invalid: what it takes: ["true", "false"], or ["a whole number, 1 or more"].
  expected?: Array<string> | undefined;
}

// Where the value a setting runs with comes from.
export enum SettingSource {
  // Not set, or set to a value OneUptime cannot read: its default.
  Default = "default",
  // config.env on Docker Compose; the chart's value or extraEnv on Kubernetes.
  Environment = "environment",
  // A page of the Admin Dashboard, saved (startingValueOf, overridesPage).
  AdminDashboard = "admin-dashboard",
}

// All that is ever said of a secret's value.
export enum SecretState {
  Set = "set",
  // One this repository ships, which everybody knows: please-change-this-...
  Placeholder = "placeholder",
  Unset = "unset",
}

/*
 * The mark of every placeholder config.example.env ships
 * (EnvironmentConfig.ShippedSecretPlaceholderMark).
 */
export const SHIPPED_PLACEHOLDER_MARK: string = "please-change-this";

// Digits alone, with a minus sign: what parseInt reads whole.
const WHOLE_DIGITS: RegExp = /^-?\d+$/;

// "a", "a or b", "a, b or c".
export const listedValues: (values: ReadonlyArray<string>) => string = (
  values: ReadonlyArray<string>,
): string => {
  if (values.length <= 1) {
    return values.join("");
  }

  return `${values.slice(0, -1).join(", ")} or ${values[values.length - 1]}`;
};

const isUnsetValue: (raw: string | null | undefined) => boolean = (
  raw: string | null | undefined,
): boolean => {
  return raw === undefined || raw === null || raw.trim() === "";
};

const rangeProblemOf: (
  definition: SettingDefinition,
  value: number,
) => string | null = (
  definition: SettingDefinition,
  value: number,
): string | null => {
  if (
    definition.min !== undefined &&
    (definition.isMinExcluded
      ? value <= definition.min
      : value < definition.min)
  ) {
    return definition.isMinExcluded
      ? `must be more than ${definition.min}`
      : `must be at least ${definition.min}`;
  }

  if (definition.max !== undefined && value > definition.max) {
    return `must be at most ${definition.max}`;
  }

  return null;
};

const numberExpected: (
  definition: SettingDefinition,
  noun: string,
) => string = (definition: SettingDefinition, noun: string): string => {
  if (definition.min !== undefined && definition.max !== undefined) {
    return `${noun} from ${definition.min} to ${definition.max}`;
  }

  if (definition.min !== undefined) {
    return definition.isMinExcluded
      ? `${noun} more than ${definition.min}`
      : `${noun}, ${definition.min} or more`;
  }

  if (definition.max !== undefined) {
    return `${noun}, at most ${definition.max}`;
  }

  return noun;
};

/*
 * How OneUptime reads `raw` for the setting. A setting of any type but
 * true-or-false, a word of a few, or a number (text, an address, a secret)
 * is read as written.
 */
export const readSettingValue: (
  definition: SettingDefinition,
  raw: string | null | undefined,
) => SettingValueReading = (
  definition: SettingDefinition,
  raw: string | null | undefined,
): SettingValueReading => {
  if (raw === undefined || raw === null || isUnsetValue(raw)) {
    return { state: SettingValueState.Unset };
  }

  const trimmed: string = raw.trim();

  if (definition.type === SettingType.Boolean) {
    let read: string = definition.isExact ? raw : trimmed.toLowerCase();

    // Another spelling the server reads as true or false: 0.
    if (!definition.isExact && definition.aliases?.[read] !== undefined) {
      read = definition.aliases[read] as string;
    }

    if (read === "true" || read === "false") {
      return {
        state:
          raw === read ? SettingValueState.Valid : SettingValueState.Respelled,
        value: read,
      };
    }

    return {
      state: SettingValueState.Invalid,
      reason: definition.isExact
        ? "expected true or false, exactly as written"
        : "expected true or false",
      expected: ["true", "false"],
    };
  }

  if (definition.type === SettingType.Enum) {
    const values: ReadonlyArray<string> = definition.values || [];
    const aliases: Readonly<Record<string, string>> = definition.aliases || {};
    let found: string | undefined = undefined;

    if (definition.isExact) {
      found = values.includes(raw) ? raw : undefined;
    } else {
      found = values.find((candidate: string): boolean => {
        return candidate.toLowerCase() === trimmed.toLowerCase();
      });

      if (found === undefined) {
        const alias: string | undefined = Object.keys(aliases).find(
          (spelling: string): boolean => {
            return spelling.toLowerCase() === trimmed.toLowerCase();
          },
        );

        found = alias !== undefined ? aliases[alias] : undefined;
      }
    }

    if (found !== undefined) {
      return {
        state:
          raw === found ? SettingValueState.Valid : SettingValueState.Respelled,
        value: found,
      };
    }

    return {
      state: SettingValueState.Invalid,
      reason: `expected ${listedValues(values)}${definition.isExact ? ", exactly as written" : ""}`,
      expected: values.slice(),
    };
  }

  if (
    definition.type === SettingType.Integer ||
    definition.type === SettingType.Duration ||
    definition.type === SettingType.Number
  ) {
    const isWhole: boolean = definition.type !== SettingType.Number;
    // Digits alone, as parseIntEnvVar reads them, unless it is read as any number (1e3).
    const isDigitsOnly: boolean = isWhole && !definition.isAnyNumberForm;
    const value: number = Number(trimmed);
    const noun: string = isWhole ? "a whole number" : "a number";

    if (
      (isDigitsOnly && !WHOLE_DIGITS.test(trimmed)) ||
      !Number.isFinite(value) ||
      (isWhole && !Number.isSafeInteger(value))
    ) {
      return {
        state: SettingValueState.Invalid,
        reason: isWhole ? "expected a whole number" : "expected a number",
        expected: [numberExpected(definition, noun)],
      };
    }

    const problem: string | null = rangeProblemOf(definition, value);

    if (problem) {
      return {
        state: SettingValueState.Invalid,
        reason: problem,
        expected: [numberExpected(definition, noun)],
      };
    }

    return { state: SettingValueState.Valid, value: String(value) };
  }

  return { state: SettingValueState.Valid, value: raw };
};

// Whether a secret's value is one everybody knows: unset, "secret", or a placeholder config.example.env ships.
export const getSecretState: (raw: string | null | undefined) => SecretState = (
  raw: string | null | undefined,
): SecretState => {
  if (raw === undefined || raw === null || isUnsetValue(raw)) {
    return SecretState.Unset;
  }

  const trimmed: string = raw.trim();

  return trimmed === "secret" || trimmed.includes(SHIPPED_PLACEHOLDER_MARK)
    ? SecretState.Placeholder
    : SecretState.Set;
};

/*
 * A value with the password of an address taken out: a URL's user and
 * password (https://user:password@host) are never shown, whichever setting
 * holds it.
 */
export const withoutCredentials: (value: string) => string = (
  value: string,
): string => {
  return value.replace(
    /([a-z][a-z0-9+.-]*:\/\/)([^/@\s]+)@/gi,
    (_match: string, scheme: string): string => {
      return `${scheme}***@`;
    },
  );
};

export interface EffectiveSetting {
  name: string;
  isSecret: boolean;
  /*
   * Not a secret: the value OneUptime runs with, as config.env would hold
   * it, without the credentials of an address; null for none. A secret:
   * always null.
   */
  value: string | null;
  // A secret: whether it is set, a placeholder or unset. Not a secret: null.
  secretState: SecretState | null;
  source: SettingSource;
  /*
   * The name the value was read from when it is not the setting's own: the
   * older name a release replaced it with this one (REDIS_HOST for
   * VALKEY_HOST), or NAME_FILE for a secret read from a file. null when
   * read under its own name, or not read at all.
   */
  readFrom: string | null;
  // How the value set was read: Unset when none is.
  state: SettingValueState;
  // Invalid: why, and what it takes.
  reason: string | null;
  expected: Array<string> | null;
}

export interface EffectiveSettingOptions {
  /*
   * What the page of the Admin Dashboard the setting is a starting value of
   * (startingValueOf) saved, as config.env would hold it; null or undefined
   * while the page was never saved.
   */
  saved?: string | null | undefined;
  /*
   * The older names the setting replaced, newest first (the settings whose
   * replacedBy is this one): each read while the setting itself is unset,
   * as the server reads them.
   */
  olderNames?: ReadonlyArray<string> | undefined;
}

/*
 * The value a setting runs with, and where it comes from: the environment
 * when set to a value OneUptime reads (under its own name, or an older one
 * while its own is unset), else its default. A setting that is only a
 * starting value of a page of the Admin Dashboard (startingValueOf) gives
 * way to what the page saved. One that overrides a page (overridesPage)
 * decides while it is set, and is unset otherwise: the page's own settings
 * then apply, which the page shows.
 */
export const getEffectiveSetting: (
  definition: SettingDefinition,
  env: Readonly<Record<string, string | undefined>>,
  options?: EffectiveSettingOptions | undefined,
) => EffectiveSetting = (
  definition: SettingDefinition,
  env: Readonly<Record<string, string | undefined>>,
  options?: EffectiveSettingOptions | undefined,
): EffectiveSetting => {
  let raw: string | undefined = env[definition.name];
  let readFrom: string | null = null;

  if (isUnsetValue(raw)) {
    for (const olderName of options?.olderNames || []) {
      if (!isUnsetValue(env[olderName])) {
        raw = env[olderName];
        readFrom = olderName;
        break;
      }
    }
  }

  const isSecret: boolean = isSecretSetting(definition);
  const reading: SettingValueReading = readSettingValue(definition, raw);
  const saved: string | null | undefined = options?.saved;
  let source: SettingSource = SettingSource.Default;
  let value: string | null =
    definition.defaultValue !== undefined && definition.defaultValue !== ""
      ? definition.defaultValue
      : null;

  if (
    reading.state === SettingValueState.Valid ||
    reading.state === SettingValueState.Respelled
  ) {
    source = SettingSource.Environment;
    value = reading.value === undefined ? null : reading.value;
  }

  if (definition.startingValueOf && saved !== undefined && saved !== null) {
    source = SettingSource.AdminDashboard;
    value = saved;
  }

  /*
   * A secret read from its file (NAME_FILE, #12881): the server puts the
   * file's contents in its place as it starts, but DATABASE_PASSWORD's for
   * each connection, so the file alone says it is set.
   */
  const fileName: string = `${definition.name}_FILE`;
  const isReadFromFile: boolean =
    isSecret && isUnsetValue(raw) && !isUnsetValue(env[fileName]);

  if (isReadFromFile) {
    source = SettingSource.Environment;
    readFrom = fileName;
  }

  return {
    name: definition.name,
    isSecret: isSecret,
    value: isSecret || value === null ? null : withoutCredentials(value),
    secretState: isSecret
      ? isReadFromFile
        ? SecretState.Set
        : getSecretState(raw)
      : null,
    source: source,
    readFrom:
      reading.state === SettingValueState.Unset && !isReadFromFile
        ? null
        : readFrom,
    state: reading.state,
    reason: reading.reason || null,
    expected: reading.expected || null,
  };
};
