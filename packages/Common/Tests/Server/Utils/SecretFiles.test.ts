import { afterAll, describe, expect, it } from "@jest/globals";
import fs from "fs";
import os from "os";
import path from "path";
import {
  SECRETS_READ_FROM_FILES,
  SecretFileRead,
  describeSecretFileRead,
  readSecretsFromFiles,
} from "../../../Server/Utils/SecretFiles";
import { SERVER_EMAIL_SECRET_VARIABLES } from "../../../Types/Email/ServerEmailEnvironment";

/*
 * Each secret can come from a file (#12881): with NAME_FILE set, NAME is the
 * file's contents, without the spaces and line breaks around them, and wins
 * over NAME when both are set. A file OneUptime cannot read, or an empty one,
 * stops it, saying which, and never what the file holds.
 */

const DIRECTORY: string = fs.mkdtempSync(
  path.join(os.tmpdir(), "oneuptime-secret-files-"),
);

// A file holding `contents`, as Docker secrets or a CSI volume mount one.
function secretFile(name: string, contents: string): string {
  const file: string = path.join(DIRECTORY, name);

  fs.writeFileSync(file, contents, { mode: 0o600 });

  return file;
}

afterAll(() => {
  fs.rmSync(DIRECTORY, { recursive: true, force: true });
});

describe("readSecretsFromFiles", () => {
  it("leaves the environment as it is when no NAME_FILE is set", () => {
    const env: NodeJS.ProcessEnv = {
      ENCRYPTION_SECRET: "from-the-variable",
      ENCRYPTION_SECRET_FILE: "   ",
    };

    expect(readSecretsFromFiles(env)).toEqual([]);
    expect(env).toEqual({
      ENCRYPTION_SECRET: "from-the-variable",
      ENCRYPTION_SECRET_FILE: "   ",
    });
  });

  it("puts the file's contents in NAME, without the spaces and line breaks around them", () => {
    const file: string = secretFile("encryption_secret", "  0123abcd\n\n");
    const env: NodeJS.ProcessEnv = { ENCRYPTION_SECRET_FILE: ` ${file} ` };

    expect(readSecretsFromFiles(env)).toEqual([
      {
        setting: "ENCRYPTION_SECRET",
        fileSetting: "ENCRYPTION_SECRET_FILE",
        path: file,
        replacedSetting: false,
      },
    ]);
    expect(env["ENCRYPTION_SECRET"]).toBe("0123abcd");
  });

  it("lets the file win when NAME is set too, and says so", () => {
    const file: string = secretFile("valkey_password", "from-the-file");
    const env: NodeJS.ProcessEnv = {
      VALKEY_PASSWORD: "from-the-variable",
      VALKEY_PASSWORD_FILE: file,
    };
    const reads: Array<SecretFileRead> = readSecretsFromFiles(env);

    expect(env["VALKEY_PASSWORD"]).toBe("from-the-file");
    expect(reads).toHaveLength(1);
    expect(reads[0]!.replacedSetting).toBe(true);
    expect(describeSecretFileRead(reads[0]!)).toBe(
      `VALKEY_PASSWORD is read from ${file}, the file VALKEY_PASSWORD_FILE names. VALKEY_PASSWORD is set too, and is not used: the file wins.`,
    );
  });

  it("says nothing of NAME when it already holds the file's value, as in a worker whose environment is a copy of the server's", () => {
    const file: string = secretFile("encryption_secret_again", "same-key\n");
    const env: NodeJS.ProcessEnv = {
      ENCRYPTION_SECRET: "same-key",
      ENCRYPTION_SECRET_FILE: file,
    };
    const reads: Array<SecretFileRead> = readSecretsFromFiles(env);

    expect(reads[0]!.replacedSetting).toBe(false);
    expect(describeSecretFileRead(reads[0]!)).toBe(
      `ENCRYPTION_SECRET is read from ${file}, the file ENCRYPTION_SECRET_FILE names.`,
    );
  });

  it("says where a setting set nowhere else was read from, and never its value", () => {
    const file: string = secretFile("smtp_password", "hunter2-hunter2");
    const env: NodeJS.ProcessEnv = { GLOBAL_EMAIL_SMTP_PASSWORD_FILE: file };
    const said: string = describeSecretFileRead(readSecretsFromFiles(env)[0]!);

    expect(said).toBe(
      `GLOBAL_EMAIL_SMTP_PASSWORD is read from ${file}, the file GLOBAL_EMAIL_SMTP_PASSWORD_FILE names.`,
    );
    expect(said).not.toContain("hunter2");
  });

  it("reads each setting that names a file, and only those", () => {
    const encryption: string = secretFile("encryption", "key-one");
    const twilio: string = secretFile("twilio", "token-two");
    const env: NodeJS.ProcessEnv = {
      ENCRYPTION_SECRET_FILE: encryption,
      GLOBAL_TWILIO_AUTH_TOKEN_FILE: twilio,
      ONEUPTIME_SECRET: "left-alone",
    };

    expect(
      readSecretsFromFiles(env).map((read: SecretFileRead): string => {
        return read.setting;
      }),
    ).toEqual(["ENCRYPTION_SECRET", "GLOBAL_TWILIO_AUTH_TOKEN"]);
    expect(env["ENCRYPTION_SECRET"]).toBe("key-one");
    expect(env["GLOBAL_TWILIO_AUTH_TOKEN"]).toBe("token-two");
    expect(env["ONEUPTIME_SECRET"]).toBe("left-alone");
  });

  it("stops, naming the setting and the file, when the file cannot be read", () => {
    const missing: string = path.join(DIRECTORY, "not-there");
    const env: NodeJS.ProcessEnv = {
      ENCRYPTION_SECRET: "from-the-variable",
      ENCRYPTION_SECRET_FILE: missing,
    };

    expect(() => {
      return readSecretsFromFiles(env);
    }).toThrow(
      `ENCRYPTION_SECRET_FILE is ${missing}, but OneUptime cannot read that file (ENOENT`,
    );
    // Nothing falls back to the variable without a word.
    expect(env["ENCRYPTION_SECRET"]).toBe("from-the-variable");
  });

  it("stops when the file is empty, rather than run with no secret", () => {
    const file: string = secretFile("empty", " \n");

    expect(() => {
      return readSecretsFromFiles({ CLICKHOUSE_PASSWORD_FILE: file });
    }).toThrow(
      `CLICKHOUSE_PASSWORD_FILE is ${file}, but that file is empty. Put CLICKHOUSE_PASSWORD in it, or remove CLICKHOUSE_PASSWORD_FILE to have OneUptime use CLICKHOUSE_PASSWORD.`,
    );
  });

  it("reads ENCRYPTION_SECRET_PREVIOUS from ENCRYPTION_SECRET_PREVIOUS_FILE, trimmed, and lets the file win over ENCRYPTION_SECRET_PREVIOUS (#13039)", () => {
    const currentFile: string = secretFile(
      "encryption_secret_current",
      "new-key\n",
    );
    const previousFile: string = secretFile(
      "encryption_secret_previous",
      "  old-key\r\n",
    );
    const env: NodeJS.ProcessEnv = {
      ENCRYPTION_SECRET_FILE: currentFile,
      ENCRYPTION_SECRET_PREVIOUS: "stale-key-from-var",
      ENCRYPTION_SECRET_PREVIOUS_FILE: ` ${previousFile} `,
    };
    const reads: Array<SecretFileRead> = readSecretsFromFiles(env);

    expect(reads).toEqual([
      {
        setting: "ENCRYPTION_SECRET",
        fileSetting: "ENCRYPTION_SECRET_FILE",
        path: currentFile,
        replacedSetting: false,
      },
      {
        setting: "ENCRYPTION_SECRET_PREVIOUS",
        fileSetting: "ENCRYPTION_SECRET_PREVIOUS_FILE",
        path: previousFile,
        replacedSetting: true,
      },
    ]);
    expect(env["ENCRYPTION_SECRET"]).toBe("new-key");
    expect(env["ENCRYPTION_SECRET_PREVIOUS"]).toBe("old-key");
    expect(describeSecretFileRead(reads[1]!)).toBe(
      `ENCRYPTION_SECRET_PREVIOUS is read from ${previousFile}, the file ENCRYPTION_SECRET_PREVIOUS_FILE names. ENCRYPTION_SECRET_PREVIOUS is set too, and is not used: the file wins.`,
    );
  });

  it("stops when ENCRYPTION_SECRET_PREVIOUS_FILE cannot be read or is empty (#13039)", () => {
    const missing: string = path.join(DIRECTORY, "missing-previous");
    const empty: string = secretFile("empty-previous", "  \n");

    expect(() => {
      return readSecretsFromFiles({
        ENCRYPTION_SECRET_PREVIOUS_FILE: missing,
      });
    }).toThrow(
      `ENCRYPTION_SECRET_PREVIOUS_FILE is ${missing}, but OneUptime cannot read that file (ENOENT`,
    );

    expect(() => {
      return readSecretsFromFiles({
        ENCRYPTION_SECRET_PREVIOUS_FILE: empty,
      });
    }).toThrow(
      `ENCRYPTION_SECRET_PREVIOUS_FILE is ${empty}, but that file is empty. Put ENCRYPTION_SECRET_PREVIOUS in it, or remove ENCRYPTION_SECRET_PREVIOUS_FILE to have OneUptime use ENCRYPTION_SECRET_PREVIOUS.`,
    );
  });

  it("never says what a file it cannot use holds", () => {
    let said: string = "";

    try {
      readSecretsFromFiles({ VAPID_PRIVATE_KEY_FILE: "/secrets/vapid" }, () => {
        throw new Error("EACCES: permission denied, open '/secrets/vapid'");
      });
    } catch (error) {
      said = (error as Error).message;
    }

    expect(said).toBe(
      "VAPID_PRIVATE_KEY_FILE is /secrets/vapid, but OneUptime cannot read that file (EACCES: permission denied, open '/secrets/vapid'). Put VAPID_PRIVATE_KEY in that file, readable by the user OneUptime runs as, or remove VAPID_PRIVATE_KEY_FILE to have OneUptime use VAPID_PRIVATE_KEY.",
    );
  });
});

describe("SECRETS_READ_FROM_FILES", () => {
  it("is every secret the issue names: the keys, the datastores', the server's email and Twilio secrets", () => {
    expect([...SECRETS_READ_FROM_FILES].sort()).toEqual(
      [
        "ENCRYPTION_SECRET",
        "ENCRYPTION_SECRET_PREVIOUS",
        "ONEUPTIME_SECRET",
        "REGISTER_PROBE_KEY",
        "CLICKHOUSE_PASSWORD",
        "VALKEY_PASSWORD",
        "VALKEY_SENTINEL_PASSWORD",
        "VALKEY_QUEUE_PASSWORD",
        "VALKEY_QUEUE_SENTINEL_PASSWORD",
        ...SERVER_EMAIL_SECRET_VARIABLES,
        "GLOBAL_TWILIO_AUTH_TOKEN",
        "VAPID_PRIVATE_KEY",
        "LETS_ENCRYPT_ACCOUNT_KEY",
      ].sort(),
    );
  });

  it("lists each once", () => {
    expect(new Set(SECRETS_READ_FROM_FILES).size).toBe(
      SECRETS_READ_FROM_FILES.length,
    );
  });
});
