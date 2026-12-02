import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import os from "os";
import path from "path";
import { PostgresConnectionOptions } from "typeorm/driver/postgres/PostgresConnectionOptions";
import { PostgresPasswordSource } from "../../../../Server/Infrastructure/Postgres/PostgresPassword";
import { PostgresConnectionTarget } from "../../../../Server/Infrastructure/Postgres/PostgresAdminConnection";
import logger from "../../../../Server/Utils/Logger";

/*
 * DATABASE_PASSWORD_FILE: the Postgres password read from a file for every
 * new connection, so a password rotated in a Kubernetes Secret reaches a
 * running pod. DATABASE_PASSWORD was read once at boot: after a rotation the
 * pool's new connections were refused, readiness failed, and nothing ever
 * restarted the pod (liveness does not depend on Postgres).
 */

let directory: string;

/*
 * Replaces the file the way the kubelet updates a mounted Secret: the new
 * content is written beside it and renamed over it, so a reader sees the old
 * password or the new one, never part of either.
 */
function writePasswordFile(filePath: string, password: string): void {
  const nextPath: string = `${filePath}.next`;
  fs.writeFileSync(nextPath, password, "utf8");
  fs.renameSync(nextPath, filePath);
}

function connectionPassword(option: unknown): string {
  expect(typeof option).toBe("function");
  return (option as () => string)();
}

type LoggedCalls = { mock: { calls: Array<Array<unknown>> } };

// Everything the spies were called with, to look for a password in it.
function loggedText(spies: Array<LoggedCalls>): string {
  return JSON.stringify(
    spies.flatMap((spy: LoggedCalls) => {
      return spy.mock.calls;
    }),
  );
}

function withEnv(
  env: Record<string, string | undefined>,
  load: () => void,
): void {
  jest.isolateModules(() => {
    const previous: Record<string, string | undefined> = {};

    for (const [key, value] of Object.entries(env)) {
      previous[key] = process.env[key];
      if (value === undefined) {
        delete process.env[key];
      } else {
        process.env[key] = value;
      }
    }

    try {
      load();
    } finally {
      for (const [key, value] of Object.entries(previous)) {
        if (value === undefined) {
          delete process.env[key];
        } else {
          process.env[key] = value;
        }
      }
    }
  });
}

function loadDataSourceOptions(
  env: Record<string, string | undefined>,
): PostgresConnectionOptions {
  let loaded!: PostgresConnectionOptions;

  withEnv(env, () => {
    /* eslint-disable @typescript-eslint/no-var-requires, @typescript-eslint/no-require-imports */
    const mod: {
      default: PostgresConnectionOptions;
    } = require("../../../../Server/Infrastructure/Postgres/DataSourceOptions");
    /* eslint-enable @typescript-eslint/no-var-requires, @typescript-eslint/no-require-imports */
    loaded = mod.default;
  });

  return loaded;
}

beforeEach(() => {
  directory = fs.mkdtempSync(path.join(os.tmpdir(), "postgres-password-"));
});

afterEach(() => {
  fs.rmSync(directory, { recursive: true, force: true });
  jest.restoreAllMocks();
});

describe("PostgresPasswordSource", () => {
  test("without a file, the pool gets DATABASE_PASSWORD itself, as before", () => {
    const source: PostgresPasswordSource = new PostgresPasswordSource({
      passwordFile: "",
      fallbackPassword: "from-the-environment",
    });

    expect(source.forConnections()).toBe("from-the-environment");
    expect(source.read()).toBe("from-the-environment");
  });

  test("with a file, every new connection reads it, so a rotated password is used without a restart", () => {
    const passwordFile: string = path.join(directory, "password");
    writePasswordFile(passwordFile, "before-rotation");

    const infoSpy: jest.SpiedFunction<typeof logger.info> = jest.spyOn(
      logger,
      "info",
    );
    const source: PostgresPasswordSource = new PostgresPasswordSource({
      passwordFile,
      fallbackPassword: "stale-environment-value",
    });
    const option: unknown = source.forConnections();

    expect(connectionPassword(option)).toBe("before-rotation");
    expect(connectionPassword(option)).toBe("before-rotation");

    writePasswordFile(passwordFile, "after-rotation");

    expect(connectionPassword(option)).toBe("after-rotation");
    expect(loggedText([infoSpy])).toContain(
      "The Postgres password in DATABASE_PASSWORD_FILE",
    );
    expect(loggedText([infoSpy])).not.toContain("before-rotation");
    expect(loggedText([infoSpy])).not.toContain("after-rotation");
  });

  test("uses the file's content exactly, as DATABASE_PASSWORD gets it from the same Secret", () => {
    const passwordFile: string = path.join(directory, "password");
    writePasswordFile(passwordFile, " spaced and newline-ended \n");

    const source: PostgresPasswordSource = new PostgresPasswordSource({
      passwordFile,
      fallbackPassword: "unused",
    });

    expect(source.read()).toBe(" spaced and newline-ended \n");
  });

  test("uses DATABASE_PASSWORD while the file cannot be read, says so once, and the file once it can", () => {
    const passwordFile: string = path.join(directory, "not-mounted-yet");
    const errorSpy: jest.SpiedFunction<typeof logger.error> = jest.spyOn(
      logger,
      "error",
    );
    const infoSpy: jest.SpiedFunction<typeof logger.info> = jest.spyOn(
      logger,
      "info",
    );

    const source: PostgresPasswordSource = new PostgresPasswordSource({
      passwordFile,
      fallbackPassword: "from-the-environment",
    });

    expect(source.read()).toBe("from-the-environment");
    expect(source.read()).toBe("from-the-environment");
    expect(errorSpy).toHaveBeenCalledTimes(1);
    expect(loggedText([errorSpy])).toContain("Using DATABASE_PASSWORD");

    writePasswordFile(passwordFile, "from-the-file");

    expect(source.read()).toBe("from-the-file");
    expect(loggedText([infoSpy])).toContain("again");
    expect(loggedText([errorSpy, infoSpy])).not.toContain("from-the-file");
    expect(loggedText([errorSpy, infoSpy])).not.toContain(
      "from-the-environment",
    );
  });

  test("keeps the last password read from the file when the file goes missing or empty", () => {
    const passwordFile: string = path.join(directory, "password");
    writePasswordFile(passwordFile, "rotated-password");

    jest.spyOn(logger, "error");

    const source: PostgresPasswordSource = new PostgresPasswordSource({
      passwordFile,
      fallbackPassword: "stale-environment-value",
    });

    expect(source.read()).toBe("rotated-password");

    writePasswordFile(passwordFile, "");
    expect(source.read()).toBe("rotated-password");

    fs.rmSync(passwordFile);
    expect(source.read()).toBe("rotated-password");
  });
});

describe("DataSourceOptions with DATABASE_PASSWORD_FILE", () => {
  test("hands the primary and a replica without a password of its own the file's current password", () => {
    const passwordFile: string = path.join(directory, "password");
    writePasswordFile(passwordFile, "before-rotation");

    const options: PostgresConnectionOptions = loadDataSourceOptions({
      DATABASE_PASSWORD: "stale-environment-value",
      DATABASE_PASSWORD_FILE: passwordFile,
      DATABASE_READ_REPLICA_HOST: "oneuptime-postgresql-cnpg-ro",
      DATABASE_READ_REPLICA_PASSWORD: undefined,
    });

    expect(connectionPassword(options.password)).toBe("before-rotation");
    expect(connectionPassword(options.replication?.master.password)).toBe(
      "before-rotation",
    );
    expect(connectionPassword(options.replication?.slaves[0]?.password)).toBe(
      "before-rotation",
    );

    writePasswordFile(passwordFile, "after-rotation");

    expect(connectionPassword(options.password)).toBe("after-rotation");
    expect(connectionPassword(options.replication?.slaves[0]?.password)).toBe(
      "after-rotation",
    );
  });

  test("keeps a replica's own DATABASE_READ_REPLICA_PASSWORD", () => {
    const passwordFile: string = path.join(directory, "password");
    writePasswordFile(passwordFile, "primary-password");

    const options: PostgresConnectionOptions = loadDataSourceOptions({
      DATABASE_PASSWORD_FILE: passwordFile,
      DATABASE_READ_REPLICA_HOST: "replica.db.internal",
      DATABASE_READ_REPLICA_PASSWORD: "replica-password",
    });

    expect(options.replication?.slaves[0]?.password).toBe("replica-password");
    expect(connectionPassword(options.replication?.master.password)).toBe(
      "primary-password",
    );
  });

  test("without DATABASE_PASSWORD_FILE, the pool keeps DATABASE_PASSWORD as a string", () => {
    const options: PostgresConnectionOptions = loadDataSourceOptions({
      DATABASE_PASSWORD: "from-the-environment",
      DATABASE_PASSWORD_FILE: undefined,
      DATABASE_READ_REPLICA_HOST: undefined,
    });

    expect(options.password).toBe("from-the-environment");
  });
});

describe("PostgresAdminConnection with DATABASE_PASSWORD_FILE", () => {
  interface AdminConnection {
    getAppTarget: () => PostgresConnectionTarget;
    getPassword: (target: PostgresConnectionTarget) => string;
    getClientConfig: (target: PostgresConnectionTarget) => {
      password?: unknown;
    };
  }

  function loadAdminConnection(
    env: Record<string, string | undefined>,
  ): AdminConnection {
    let loaded!: AdminConnection;

    withEnv(env, () => {
      /* eslint-disable @typescript-eslint/no-var-requires, @typescript-eslint/no-require-imports */
      const mod: {
        default: AdminConnection;
      } = require("../../../../Server/Infrastructure/Postgres/PostgresAdminConnection");
      /* eslint-enable @typescript-eslint/no-var-requires, @typescript-eslint/no-require-imports */
      loaded = mod.default;
    });

    return loaded;
  }

  /*
   * The backup engine makes its target once, when it is created, and keeps it
   * for as long as the process runs (BackupAPI.runner, BackupScheduler), so a
   * target made before a rotation must log in with the rotated password.
   */
  test("connects backups and restores with the file's current password, through a target made before the rotation", () => {
    const passwordFile: string = path.join(directory, "password");
    writePasswordFile(passwordFile, "before-rotation");

    const admin: AdminConnection = loadAdminConnection({
      DATABASE_PASSWORD: "stale-environment-value",
      DATABASE_PASSWORD_FILE: passwordFile,
    });
    const target: PostgresConnectionTarget = admin.getAppTarget();

    expect(admin.getPassword(target)).toBe("before-rotation");
    expect(
      connectionPassword(admin.getClientConfig(target).password),
    ).toBe("before-rotation");

    writePasswordFile(passwordFile, "after-rotation");

    // What pg_dump and pg_restore are handed, and what a connection sends.
    expect(admin.getPassword(target)).toBe("after-rotation");
    expect(
      connectionPassword(admin.getClientConfig(target).password),
    ).toBe("after-rotation");
    expect(
      admin.getPassword(
        // As the backup engine connects to the maintenance database.
        { ...target, database: "postgres" },
      ),
    ).toBe("after-rotation");
  });

  test("without DATABASE_PASSWORD_FILE, a target carries DATABASE_PASSWORD as a string, as before", () => {
    const admin: AdminConnection = loadAdminConnection({
      DATABASE_PASSWORD: "from-the-environment",
      DATABASE_PASSWORD_FILE: undefined,
    });
    const target: PostgresConnectionTarget = admin.getAppTarget();

    expect(target.password).toBe("from-the-environment");
    expect(admin.getPassword(target)).toBe("from-the-environment");
  });
});
