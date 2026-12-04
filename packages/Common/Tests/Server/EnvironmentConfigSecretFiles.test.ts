import {
  afterAll,
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import fs from "fs";
import os from "os";
import path from "path";
import { escapeRegExp } from "../../Utils/RegExpEscape";

/*
 * A server whose secrets come from files (#12881): ENCRYPTION_SECRET_FILE
 * names a file that holds ENCRYPTION_SECRET, as Docker secrets, a Vault agent
 * or a CSI secrets volume put it, and ENCRYPTION_SECRET itself is not set.
 * The server starts, with the file's key, and reads what it encrypted with
 * that key before. The same for the other secrets: the file wins over the
 * variable, and the process says so as it starts.
 *
 * EnvironmentConfig reads process.env at module load, so every case sets the
 * environment, resets the module registry and imports afresh.
 */

interface SecretFileReadShape {
  setting: string;
  fileSetting: string;
  path: string;
  replacedSetting: boolean;
}

interface EnvironmentConfigShape {
  EncryptionSecret: { toString: () => string };
  IsEncryptionSecretInsecure: boolean;
  EncryptionSecretWarning: string | null;
  ClusterKey: { toString: () => string };
  RedisPassword: string;
  ClickhousePassword: string;
  SecretFileReads: ReadonlyArray<SecretFileReadShape>;
}

interface EncryptionShape {
  default: {
    encrypt: (text: string) => Promise<string>;
    decrypt: (text: string) => Promise<string>;
  };
}

const MANAGED_KEYS: Array<string> = [
  "ENCRYPTION_SECRET",
  "ENCRYPTION_SECRET_FILE",
  "ONEUPTIME_SECRET",
  "ONEUPTIME_SECRET_FILE",
  "VALKEY_PASSWORD",
  "VALKEY_PASSWORD_FILE",
  "REDIS_PASSWORD",
  "CLICKHOUSE_PASSWORD",
  "CLICKHOUSE_PASSWORD_FILE",
  "GLOBAL_EMAIL_SMTP_PASSWORD",
  "GLOBAL_EMAIL_SMTP_PASSWORD_FILE",
  "LOG_FORMAT",
];

// A key of an operator's own, and what OneUptime stored encrypted with it.
const KEY: string = "8f2a6c1e9b4d7f3a0c5e8b2d6f9a1c4e7b0d3f6a9c2e5b8d";
const STORED_PLAIN_TEXT: string = "an integration's access token";

const DIRECTORY: string = fs.mkdtempSync(
  path.join(os.tmpdir(), "oneuptime-environment-secret-files-"),
);

const originalEnv: NodeJS.ProcessEnv = { ...process.env };

/*
 * The line a message is said in as the process starts: in the shape of every
 * other line OneUptime logs (#12829), its time and INFO before it.
 */
function loggedLine(message: string): RegExp {
  return new RegExp(
    `^\\d{4}-\\d{2}-\\d{2}T[\\d:.]+Z INFO ${escapeRegExp(message)}$`,
  );
}

function secretFile(name: string, contents: string): string {
  const file: string = path.join(DIRECTORY, name);

  fs.writeFileSync(file, contents, { mode: 0o600 });

  return file;
}

function setEnvironment(overrides: Record<string, string>): void {
  for (const key of MANAGED_KEYS) {
    delete process.env[key];
  }

  Object.assign(process.env, overrides);
  jest.resetModules();
}

async function loadConfig(
  overrides: Record<string, string>,
): Promise<EnvironmentConfigShape> {
  setEnvironment(overrides);

  return (await import(
    "../../Server/EnvironmentConfig"
  )) as unknown as EnvironmentConfigShape;
}

async function loadEncryption(
  overrides: Record<string, string>,
): Promise<EncryptionShape> {
  setEnvironment(overrides);

  return (await import(
    "../../Server/Utils/Encryption"
  )) as unknown as EncryptionShape;
}

// Each secret read from a file is said as the process starts: not here.
beforeEach(() => {
  jest.spyOn(console, "log").mockImplementation(() => {});
});

afterEach(() => {
  process.env = { ...originalEnv };
  jest.restoreAllMocks();
  jest.resetModules();
});

afterAll(() => {
  fs.rmSync(DIRECTORY, { recursive: true, force: true });
});

describe("ENCRYPTION_SECRET_FILE, with no ENCRYPTION_SECRET", () => {
  it("starts with the file's key, and reads what was encrypted with that key before", async () => {
    // An install that kept its key in config.env, and stored a secret.
    const before: EncryptionShape = await loadEncryption({
      ENCRYPTION_SECRET: KEY,
    });
    const stored: string = await before.default.encrypt(STORED_PLAIN_TEXT);

    // The same key moved to a file, as `echo` writes it: with a line break.
    const after: EncryptionShape = await loadEncryption({
      ENCRYPTION_SECRET_FILE: secretFile("encryption_secret", `${KEY}\n`),
    });

    expect(await after.default.decrypt(stored)).toBe(STORED_PLAIN_TEXT);

    const config: EnvironmentConfigShape = (await import(
      "../../Server/EnvironmentConfig"
    )) as unknown as EnvironmentConfigShape;

    expect(config.EncryptionSecret.toString()).toBe(KEY);
    // Not the unset key's warning, nor its stand-in "secret".
    expect(config.IsEncryptionSecretInsecure).toBe(false);
    expect(config.EncryptionSecretWarning).toBeNull();
  });

  it("is the key that counts: another one does not read what was stored", async () => {
    const before: EncryptionShape = await loadEncryption({
      ENCRYPTION_SECRET: KEY,
    });
    const stored: string = await before.default.encrypt(STORED_PLAIN_TEXT);
    const other: EncryptionShape = await loadEncryption({
      ENCRYPTION_SECRET_FILE: secretFile(
        "another_secret",
        "c7e1a9f3b5d2486e0a1c3e5f7b9d2a4c",
      ),
    });

    const read: string | null = await other.default
      .decrypt(stored)
      .catch((): null => {
        return null;
      });

    expect(read).not.toBe(STORED_PLAIN_TEXT);
  });

  it("says, as the process starts, where the key was read from, and not the key", async () => {
    const said: Array<string> = [];
    jest.spyOn(console, "log").mockImplementation((...line: unknown[]) => {
      said.push(line.join(" "));
    });
    const file: string = secretFile("encryption_secret", KEY);

    const config: EnvironmentConfigShape = await loadConfig({
      ENCRYPTION_SECRET_FILE: file,
    });

    expect(config.SecretFileReads).toEqual([
      {
        setting: "ENCRYPTION_SECRET",
        fileSetting: "ENCRYPTION_SECRET_FILE",
        path: file,
        replacedSetting: false,
      },
    ]);
    expect(said).toContainEqual(
      expect.stringMatching(
        loggedLine(
          `ENCRYPTION_SECRET is read from ${file}, the file ENCRYPTION_SECRET_FILE names.`,
        ),
      ),
    );
    expect(said.join("\n")).not.toContain(KEY);
  });

  it("says it as one JSON object with LOG_FORMAT=json, as every other line (#12829)", async () => {
    const said: Array<string> = [];
    jest.spyOn(console, "log").mockImplementation((...line: unknown[]) => {
      said.push(line.join(" "));
    });
    const file: string = secretFile("encryption_secret", KEY);

    await loadConfig({ ENCRYPTION_SECRET_FILE: file, LOG_FORMAT: "json" });

    const line: string | undefined = said.find((entry: string) => {
      return entry.includes("ENCRYPTION_SECRET_FILE");
    });

    expect(JSON.parse(line || "null")).toMatchObject({
      level: "INFO",
      message: `ENCRYPTION_SECRET is read from ${file}, the file ENCRYPTION_SECRET_FILE names.`,
    });
  });

  it("stops the process, naming the setting and the file, when the file cannot be read", async () => {
    const missing: string = path.join(DIRECTORY, "not-mounted");

    await expect(
      loadConfig({ ENCRYPTION_SECRET_FILE: missing }),
    ).rejects.toThrow(
      `ENCRYPTION_SECRET_FILE is ${missing}, but OneUptime cannot read that file`,
    );
  });
});

describe("a secret in a file and in its variable", () => {
  it("is the file's, and the process says the variable is not used", async () => {
    const said: Array<string> = [];
    jest.spyOn(console, "log").mockImplementation((...line: unknown[]) => {
      said.push(line.join(" "));
    });
    const file: string = secretFile(
      "oneuptime_secret",
      "cluster-key-from-file",
    );

    const config: EnvironmentConfigShape = await loadConfig({
      ONEUPTIME_SECRET: "cluster-key-from-variable",
      ONEUPTIME_SECRET_FILE: file,
    });

    expect(config.ClusterKey.toString()).toBe("cluster-key-from-file");
    expect(said).toContainEqual(
      expect.stringMatching(
        loggedLine(
          `ONEUPTIME_SECRET is read from ${file}, the file ONEUPTIME_SECRET_FILE names. ONEUPTIME_SECRET is set too, and is not used: the file wins.`,
        ),
      ),
    );
  });
});

describe("the datastores' passwords and the server's email secrets", () => {
  it("come from their files, for every reader of the process's environment", async () => {
    const config: EnvironmentConfigShape = await loadConfig({
      // Compose and the chart set both names of the cache's password.
      VALKEY_PASSWORD: "cache-password-from-variable",
      REDIS_PASSWORD: "cache-password-from-variable",
      VALKEY_PASSWORD_FILE: secretFile("valkey", "cache-password-from-file"),
      CLICKHOUSE_PASSWORD_FILE: secretFile("clickhouse", "clickhouse-pass\n"),
      GLOBAL_EMAIL_SMTP_PASSWORD_FILE: secretFile("smtp", "smtp-pass"),
    });

    expect(config.RedisPassword).toBe("cache-password-from-file");
    expect(config.ClickhousePassword).toBe("clickhouse-pass");
    // Read by Utils/ServerEmailSettings from process.env when mail is sent.
    expect(process.env["GLOBAL_EMAIL_SMTP_PASSWORD"]).toBe("smtp-pass");
  });
});
