import {
  DatabasePassword,
  DatabasePasswordFile,
} from "../../EnvironmentConfig";
import logger from "../../Utils/Logger";
import fs from "fs";

/*
 * The password OneUptime connects to its Postgres with.
 *
 * DATABASE_PASSWORD is read once, when the process starts. A password rotated
 * after that never reached a running process. Its pool replaced every
 * connection within DATABASE_CONNECTION_MAX_LIFETIME_MS, Postgres refused
 * each new one, and the pod stayed unready until something restarted it.
 *
 * With DATABASE_PASSWORD_FILE set, node-postgres asks for the password each
 * time it opens a connection, and gets the file's content as it is then. The
 * Helm chart mounts the password's Secret at that file, and the kubelet keeps
 * the file current when the Secret changes, so a rotated password is used
 * from the next connection on. Connections already open stay open: Postgres
 * does not end a session when its role's password changes.
 *
 * The file's whole content is the password, exactly as the Secret holds it,
 * and so exactly what DATABASE_PASSWORD gets from the same Secret: nothing is
 * trimmed. When the file cannot be read, or is empty, the last password read
 * from it is used, and before any was, DATABASE_PASSWORD. Each change is
 * logged once. The password never is.
 */

export type PostgresPasswordOption = string | (() => string);

type ReadFile = (filePath: string) => string;

const LOG_ATTRIBUTES: { component: string } = {
  component: "PostgresPassword",
};

export class PostgresPasswordSource {
  private readonly passwordFile: string;
  private readonly fallbackPassword: string;
  private readonly readFile: ReadFile;
  private lastPasswordFromFile: string | null = null;
  private isFileFailing: boolean = false;

  public constructor(options: {
    passwordFile: string;
    fallbackPassword: string;
    readFile?: ReadFile | undefined;
  }) {
    this.passwordFile = options.passwordFile;
    this.fallbackPassword = options.fallbackPassword;
    this.readFile =
      options.readFile ||
      ((filePath: string): string => {
        return fs.readFileSync(filePath, "utf8");
      });
  }

  // The password a connection opened now authenticates with.
  public read(): string {
    if (!this.passwordFile) {
      return this.fallbackPassword;
    }

    let password: string;

    try {
      password = this.readFile(this.passwordFile);
    } catch (err) {
      return this.useFallback(err instanceof Error ? err.message : String(err));
    }

    if (password.length === 0) {
      return this.useFallback("the file is empty");
    }

    if (this.isFileFailing) {
      this.isFileFailing = false;
      logger.info(
        `Reading the Postgres password from DATABASE_PASSWORD_FILE (${this.passwordFile}) again.`,
        LOG_ATTRIBUTES,
      );
    }

    if (
      this.lastPasswordFromFile !== null &&
      password !== this.lastPasswordFromFile
    ) {
      logger.info(
        `The Postgres password in DATABASE_PASSWORD_FILE (${this.passwordFile}) changed. New connections use the new one.`,
        LOG_ATTRIBUTES,
      );
    }

    this.lastPasswordFromFile = password;
    return password;
  }

  /*
   * The password for a pool's options. Without a file it is DATABASE_PASSWORD
   * itself, so nothing changes for an install that does not use one. With a
   * file it is a function, which node-postgres calls for every new
   * connection.
   */
  public forConnections(): PostgresPasswordOption {
    if (!this.passwordFile) {
      return this.fallbackPassword;
    }

    return (): string => {
      return this.read();
    };
  }

  private useFallback(reason: string): string {
    const hasReadFile: boolean = this.lastPasswordFromFile !== null;

    if (!this.isFileFailing) {
      this.isFileFailing = true;
      logger.error(
        `Could not read the Postgres password from DATABASE_PASSWORD_FILE (${this.passwordFile}): ${reason}. Using ${hasReadFile ? "the last password read from it" : "DATABASE_PASSWORD"} until it can be read.`,
        LOG_ATTRIBUTES,
      );
    }

    return this.lastPasswordFromFile ?? this.fallbackPassword;
  }
}

const PostgresPassword: PostgresPasswordSource = new PostgresPasswordSource({
  passwordFile: DatabasePasswordFile,
  fallbackPassword: DatabasePassword,
});

export default PostgresPassword;
