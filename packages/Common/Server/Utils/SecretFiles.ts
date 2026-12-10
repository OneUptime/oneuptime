import fs from "fs";

/*
 * EACH SECRET CAN COME FROM A FILE (#12881)
 *
 * ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret has OneUptime read
 * ENCRYPTION_SECRET from that file, as DATABASE_PASSWORD_FILE has it read the
 * database's password. A secret in an environment variable is shown to
 * anyone who may run `docker inspect`, or read the pod's spec; a file is not.
 * Docker secrets, a Vault agent or a CSI secrets volume put a secret in one.
 *
 * EnvironmentConfig calls readSecretsFromFiles before it reads any setting:
 * each setting below whose NAME_FILE is set takes the file's contents,
 * without the spaces and line breaks around them, in process.env. So every
 * read of the setting in the process - EnvironmentConfig's, the server's
 * email and Twilio settings', any other - gets the file's value. When NAME is
 * set too, the file wins, and the process says so as it starts. A file is
 * read once, then: OneUptime is restarted to take a changed one.
 * DATABASE_PASSWORD_FILE is not one of these: PostgresPassword reads it for
 * every new connection, exactly as written.
 *
 * A NAME_FILE that names a file OneUptime cannot read, or an empty one, stops
 * the process, saying which setting and which file, and never what the file
 * holds. Going on would encrypt with another key, or sign in with another
 * password, than the one the operator gave, without a word.
 *
 * Only the current names of the cache's passwords take a file: VALKEY_*,
 * which win over the REDIS_* names they had (EnvironmentConfig's
 * getCacheEnvVar), so a file given for them wins over both.
 */

/*
 * The settings that may come from a file, written out: the parser that finds
 * every setting the server reads (Tests/Ops/Utils/ServerEnvironmentReads.js)
 * reads this list, and Docker Compose hands each NAME_FILE in config.env to
 * the app (docker-compose.base.yml's x-settings-by-name).
 */
export const SECRETS_READ_FROM_FILES: ReadonlyArray<string> = [
  "ENCRYPTION_SECRET",
  "ENCRYPTION_SECRET_PREVIOUS",
  "ONEUPTIME_SECRET",
  "REGISTER_PROBE_KEY",
  "CLICKHOUSE_PASSWORD",
  "VALKEY_PASSWORD",
  "VALKEY_SENTINEL_PASSWORD",
  "VALKEY_QUEUE_PASSWORD",
  "VALKEY_QUEUE_SENTINEL_PASSWORD",
  // The server's email secrets (SERVER_EMAIL_SECRET_VARIABLES).
  "GLOBAL_EMAIL_SMTP_PASSWORD",
  "GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET",
  "GLOBAL_EMAIL_SENDGRID_API_KEY",
  "GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY",
  "GLOBAL_EMAIL_MAILGUN_API_KEY",
  "GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN",
  "GLOBAL_EMAIL_RESEND_API_KEY",
  // The server's Twilio account's secret.
  "GLOBAL_TWILIO_AUTH_TOKEN",
  "VAPID_PRIVATE_KEY",
  "LETS_ENCRYPT_ACCOUNT_KEY",
];

// A setting read from a file.
export interface SecretFileRead {
  setting: string;
  fileSetting: string;
  path: string;
  // The setting was set too, to another value, which the file's replaced.
  replacedSetting: boolean;
}

export type ReadSecretFile = (path: string) => string;

const readFromDisk: ReadSecretFile = (path: string): string => {
  return fs.readFileSync(path, "utf8");
};

/*
 * The error's own words. Not `instanceof Error`: the file system's errors
 * come from another realm under Jest, and fail that test there.
 */
const reasonOf: (error: unknown) => string = (error: unknown): string => {
  const message: unknown =
    error && typeof error === "object"
      ? (error as { message?: unknown }).message
      : undefined;

  return typeof message === "string" && message ? message : String(error);
};

/*
 * Puts the file's contents in `env` for each setting whose NAME_FILE is set,
 * and returns what it read, from where. Throws, naming the setting and the
 * file, when a file cannot be read or is empty.
 */
export function readSecretsFromFiles(
  env: NodeJS.ProcessEnv,
  readFile: ReadSecretFile = readFromDisk,
): Array<SecretFileRead> {
  const reads: Array<SecretFileRead> = [];

  for (const setting of SECRETS_READ_FROM_FILES) {
    /*
     * Read as env[`${setting}_FILE`] rather than env[fileSetting]: the parser
     * that finds the server's settings follows the one, not the other.
     */
    const fileSetting: string = `${setting}_FILE`;
    const path: string = (env[`${setting}_FILE`] || "").trim();

    if (!path) {
      continue;
    }

    let value: string;

    try {
      value = readFile(path).trim();
    } catch (error) {
      throw new Error(
        `${fileSetting} is ${path}, but OneUptime cannot read that file (${reasonOf(error)}). Put ${setting} in that file, readable by the user OneUptime runs as, or remove ${fileSetting} to have OneUptime use ${setting}.`,
      );
    }

    if (!value) {
      throw new Error(
        `${fileSetting} is ${path}, but that file is empty. Put ${setting} in it, or remove ${fileSetting} to have OneUptime use ${setting}.`,
      );
    }

    /*
     * NAME set to another value. Not NAME already the file's value, as in a
     * worker or a process the server starts, whose environment is a copy of
     * the server's: nobody set that one.
     */
    const given: string = (env[setting] || "").trim();

    reads.push({
      setting,
      fileSetting,
      path,
      replacedSetting: Boolean(given) && given !== value,
    });
    env[setting] = value;
  }

  return reads;
}

// What the process says as it starts about a setting read from a file.
export function describeSecretFileRead(read: SecretFileRead): string {
  const said: string = `${read.setting} is read from ${read.path}, the file ${read.fileSetting} names.`;

  return read.replacedSetting
    ? `${said} ${read.setting} is set too, and is not used: the file wins.`
    : said;
}
