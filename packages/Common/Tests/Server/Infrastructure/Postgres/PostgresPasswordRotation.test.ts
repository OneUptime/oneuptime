import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import fs from "fs";
import net from "net";
import os from "os";
import path from "path";
import timers from "timers";
import { Pool, PoolClient } from "pg";
import { DataSourceOptions } from "typeorm";
import { PostgresConnectionTarget } from "../../../../Server/Infrastructure/Postgres/PostgresAdminConnection";

/*
 * A POSTGRES PASSWORD ROTATED WITHOUT RESTARTING ANYTHING, THE WHOLE WAY DOWN.
 *
 * With DATABASE_PASSWORD_FILE, the pool's options carry the password as a
 * function (PostgresPassword) that node-postgres calls whenever it opens a
 * connection. PostgresPassword.test.ts holds the options; this suite holds
 * what happens to them, against a Postgres of the test's own that asks for
 * the password in cleartext and records each one it is sent:
 *
 *   - the app's pool, built by TypeORM's own driver, opens its connections
 *     through CancelOnTimeoutClient, which copies the options it is given -
 *     the password among them, a property node-postgres hides;
 *   - typeorm-extension's createDatabase and dropDatabase hand the options
 *     to clients of their own;
 *   - the backup engine keeps one connection target for as long as the
 *     process runs (PostgresAdminConnection.getAppTarget), and connects
 *     through it after a rotation.
 *
 * Right after the password changes on the database, a new connection is
 * refused (28P01) while one already open keeps working; once the file holds
 * the new password, the next connection logs in with it. Nothing restarts.
 *
 * Common's jest environment is jsdom, whose setTimeout returns a bare
 * number with no unref(), and pg-pool unrefs the lifetime timer of each
 * connection; the suite swaps in the real Node timers for its run, as
 * AbandonedStatementsPostgres.test.ts does.
 */

jest.mock("../../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

// typeorm-extension's createDatabase asks locter whether a result is an object.
jest.mock("locter", () => {
  return {
    locate: jest.fn(),
    locateSync: jest.fn(),
    isObject: (value: unknown): boolean => {
      return typeof value === "object" && value !== null;
    },
  };
});

/*
 * ---------------------------------------------------------------------------
 * A Postgres of the test's own: version 3 of the protocol, cleartext password.
 * ---------------------------------------------------------------------------
 */

const PROTOCOL_VERSION_3: number = 196608;
const SSL_REQUEST_CODE: number = 80877103;
const GSS_ENCRYPTION_REQUEST_CODE: number = 80877104;

function int16(value: number): Buffer {
  const buffer: Buffer = Buffer.alloc(2);
  buffer.writeInt16BE(value);
  return buffer;
}

function int32(value: number): Buffer {
  const buffer: Buffer = Buffer.alloc(4);
  buffer.writeInt32BE(value);
  return buffer;
}

function cstring(text: string): Buffer {
  return Buffer.from(`${text}\0`, "utf8");
}

function message(type: string, body: Buffer): Buffer {
  return Buffer.concat([Buffer.from(type), int32(body.length + 4), body]);
}

function readyForQuery(): Buffer {
  return message("Z", Buffer.from("I"));
}

function withoutTerminator(body: Buffer): string {
  const text: string = body.toString("utf8");
  return text.endsWith("\0") ? text.slice(0, -1) : text;
}

// SELECTs answer one row ("1"); anything else is done.
function answer(sql: string): Buffer {
  if (sql.trim().toUpperCase().startsWith("SELECT")) {
    const field: Buffer = Buffer.concat([
      cstring("?column?"),
      int32(0),
      int16(0),
      int32(25), // text
      int16(-1),
      int32(-1),
      int16(0),
    ]);

    return Buffer.concat([
      message("T", Buffer.concat([int16(1), field])),
      message("D", Buffer.concat([int16(1), int32(1), Buffer.from("1")])),
      message("C", cstring("SELECT 1")),
      readyForQuery(),
    ]);
  }

  const command: string = sql
    .trim()
    .split(" ")
    .slice(0, 2)
    .join(" ")
    .toUpperCase();

  return Buffer.concat([message("C", cstring(command)), readyForQuery()]);
}

interface Login {
  user: string;
  password: string;
  accepted: boolean;
}

class FakePostgres {
  // The password the database accepts now.
  public password: string;
  public readonly logins: Array<Login> = [];
  public readonly queries: Array<string> = [];

  private server: net.Server | null = null;
  private readonly sockets: Set<net.Socket> = new Set<net.Socket>();

  public constructor(password: string) {
    this.password = password;
  }

  public async start(): Promise<number> {
    const server: net.Server = net.createServer((socket: net.Socket) => {
      this.serve(socket);
    });
    this.server = server;

    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", resolve);
    });

    return (server.address() as net.AddressInfo).port;
  }

  public async stop(): Promise<void> {
    for (const socket of this.sockets) {
      socket.destroy();
    }

    const server: net.Server | null = this.server;

    if (server) {
      await new Promise<void>((resolve: () => void) => {
        server.close(() => {
          resolve();
        });
      });
    }
  }

  private serve(socket: net.Socket): void {
    this.sockets.add(socket);

    socket.on("close", () => {
      this.sockets.delete(socket);
    });

    socket.on("error", () => {
      // The client went away.
    });

    let buffer: Buffer = Buffer.alloc(0);
    let isStarted: boolean = false;
    let isLoggedIn: boolean = false;
    let user: string = "";

    socket.on("data", (chunk: Buffer) => {
      buffer = Buffer.concat([buffer, chunk]);

      for (;;) {
        if (!isStarted) {
          if (buffer.length < 8 || buffer.length < buffer.readInt32BE(0)) {
            return;
          }

          const length: number = buffer.readInt32BE(0);
          const code: number = buffer.readInt32BE(4);
          const parameters: Array<string> = buffer
            .subarray(8, length)
            .toString("utf8")
            .split("\0");
          buffer = buffer.subarray(length);

          if (
            code === SSL_REQUEST_CODE ||
            code === GSS_ENCRYPTION_REQUEST_CODE
          ) {
            socket.write("N");
            continue;
          }

          if (code !== PROTOCOL_VERSION_3) {
            socket.destroy();
            return;
          }

          for (
            let index: number = 0;
            index + 1 < parameters.length;
            index += 2
          ) {
            if (parameters[index] === "user") {
              user = parameters[index + 1] || "";
            }
          }

          isStarted = true;
          // AuthenticationCleartextPassword.
          socket.write(message("R", int32(3)));
          continue;
        }

        if (buffer.length < 5 || buffer.length < 1 + buffer.readInt32BE(1)) {
          return;
        }

        const type: string = String.fromCharCode(buffer[0]!);
        const length: number = buffer.readInt32BE(1);
        const body: Buffer = buffer.subarray(5, 1 + length);
        buffer = buffer.subarray(1 + length);

        if (type === "p" && !isLoggedIn) {
          const password: string = withoutTerminator(body);
          const accepted: boolean = password === this.password;
          this.logins.push({ user, password, accepted });

          if (!accepted) {
            socket.end(
              message(
                "E",
                Buffer.concat([
                  Buffer.from("S"),
                  cstring("FATAL"),
                  Buffer.from("V"),
                  cstring("FATAL"),
                  Buffer.from("C"),
                  cstring("28P01"),
                  Buffer.from("M"),
                  cstring(`password authentication failed for user "${user}"`),
                  Buffer.from([0]),
                ]),
              ),
            );
            return;
          }

          isLoggedIn = true;
          socket.write(
            Buffer.concat([
              message("R", int32(0)),
              message("K", Buffer.concat([int32(4242), int32(1)])),
              readyForQuery(),
            ]),
          );
          continue;
        }

        if (type === "Q" && isLoggedIn) {
          const sql: string = withoutTerminator(body);
          this.queries.push(sql);
          socket.write(answer(sql));
          continue;
        }

        if (type === "X") {
          socket.end();
          return;
        }
      }
    });
  }
}

/*
 * ---------------------------------------------------------------------------
 * The app's own modules, loaded with the install's settings.
 * ---------------------------------------------------------------------------
 */

type LogCall = Mock<(...args: Array<unknown>) => void>;

interface MockLogger {
  info: LogCall;
  warn: LogCall;
  error: LogCall;
}

interface AdminConnection {
  getAppTarget: () => PostgresConnectionTarget;
  getPassword: (target: PostgresConnectionTarget) => string;
  withClient: <T>(
    target: PostgresConnectionTarget,
    run: (client: {
      query: (sql: string) => Promise<Array<Record<string, unknown>>>;
    }) => Promise<T>,
  ) => Promise<T>;
}

interface AppModules {
  dataSourceOptions: DataSourceOptions;
  // The client the app's pools open their connections with.
  CancelOnTimeoutClient: abstract new (...args: Array<never>) => unknown;
  logger: MockLogger;
  createTypeOrmPool: () => Promise<Pool>;
  createDatabase: () => Promise<void>;
  dropDatabase: () => Promise<void>;
  getSchemaMigrationOptions: (options: DataSourceOptions) => DataSourceOptions;
  adminConnection: AdminConnection;
}

const DATABASE_USER: string = "oneuptime-test";
const PASSWORD_FROM_ENV: string = "password-from-env";

let jsdomSetTimeout: typeof globalThis.setTimeout;
let jsdomClearTimeout: typeof globalThis.clearTimeout;
let directory: string;
let passwordFile: string;
let server: FakePostgres;
let app: AppModules;

/*
 * The file as the kubelet updates a mounted Secret: the new content beside
 * it, renamed over it, so a reader sees the old password or the new one.
 */
function writePasswordFile(password: string): void {
  const nextPath: string = `${passwordFile}.next`;
  fs.writeFileSync(nextPath, password, "utf8");
  fs.renameSync(nextPath, passwordFile);
}

function loadApp(port: number): AppModules {
  const settings: Record<string, string | undefined> = {
    DATABASE_HOST: "127.0.0.1",
    DATABASE_PORT: String(port),
    DATABASE_USERNAME: DATABASE_USER,
    DATABASE_PASSWORD: PASSWORD_FROM_ENV,
    DATABASE_PASSWORD_FILE: passwordFile,
    DATABASE_NAME: "oneuptimedb",
    DATABASE_READ_REPLICA_HOST: undefined,
    RUN_DATABASE_MIGRATIONS_ON_BOOT: "false",
  };
  const previous: Record<string, string | undefined> = {};

  for (const [key, value] of Object.entries(settings)) {
    previous[key] = process.env[key];
    if (value === undefined) {
      delete process.env[key];
    } else {
      process.env[key] = value;
    }
  }

  let loaded: AppModules | null = null;

  try {
    jest.isolateModules(() => {
      /* eslint-disable @typescript-eslint/no-var-requires, @typescript-eslint/no-require-imports */
      const options: DataSourceOptions =
        require("../../../../Server/Infrastructure/Postgres/DataSourceOptions").default;
      const logger: MockLogger =
        require("../../../../Server/Utils/Logger").default;
      const typeorm: typeof import("typeorm") = require("typeorm");
      const Database: {
        createDatabase: () => Promise<void>;
        dropDatabase: () => Promise<void>;
      } = require("../../../../Server/Infrastructure/PostgresDatabase").default;
      const SchemaMigrationRunner: {
        getDataSourceOptions: (options: DataSourceOptions) => DataSourceOptions;
      } =
        require("../../../../Server/Infrastructure/Postgres/SchemaMigrationRunner").default;
      const adminConnection: AdminConnection =
        require("../../../../Server/Infrastructure/Postgres/PostgresAdminConnection").default;
      const CancelOnTimeoutClient: AppModules["CancelOnTimeoutClient"] =
        require("../../../../Server/Infrastructure/Postgres/CancelOnTimeoutClient").default;
      /* eslint-enable @typescript-eslint/no-var-requires, @typescript-eslint/no-require-imports */

      loaded = {
        dataSourceOptions: options,
        CancelOnTimeoutClient,
        logger,
        // The pool the app runs on, built by TypeORM's own driver.
        createTypeOrmPool: async (): Promise<Pool> => {
          const driver: {
            options: DataSourceOptions;
            createPool: (
              options: DataSourceOptions,
              credentials: DataSourceOptions,
            ) => Promise<Pool>;
          } = new typeorm.DataSource(options).driver as unknown as {
            options: DataSourceOptions;
            createPool: (
              options: DataSourceOptions,
              credentials: DataSourceOptions,
            ) => Promise<Pool>;
          };

          return await driver.createPool(driver.options, driver.options);
        },
        createDatabase: async (): Promise<void> => {
          await Database.createDatabase();
        },
        dropDatabase: async (): Promise<void> => {
          await Database.dropDatabase();
        },
        getSchemaMigrationOptions: (
          dataSourceOptions: DataSourceOptions,
        ): DataSourceOptions => {
          return SchemaMigrationRunner.getDataSourceOptions(dataSourceOptions);
        },
        adminConnection,
      };
    });
  } finally {
    for (const [key, value] of Object.entries(previous)) {
      if (value === undefined) {
        delete process.env[key];
      } else {
        process.env[key] = value;
      }
    }
  }

  return loaded!;
}

beforeAll(async () => {
  jsdomSetTimeout = globalThis.setTimeout;
  jsdomClearTimeout = globalThis.clearTimeout;
  globalThis.setTimeout = timers.setTimeout as typeof globalThis.setTimeout;
  globalThis.clearTimeout =
    timers.clearTimeout as typeof globalThis.clearTimeout;

  directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-rotation-"));
  passwordFile = path.join(directory, "password");
  writePasswordFile("password-before-rotation");

  server = new FakePostgres("password-before-rotation");
  app = loadApp(await server.start());
});

afterAll(async () => {
  await server.stop();
  fs.rmSync(directory, { recursive: true, force: true });
  globalThis.setTimeout = jsdomSetTimeout;
  globalThis.clearTimeout = jsdomClearTimeout;
});

beforeEach(() => {
  writePasswordFile("password-before-rotation");
  server.password = "password-before-rotation";
  server.logins.length = 0;
  server.queries.length = 0;
  app.logger.info.mockClear();
  app.logger.warn.mockClear();
  app.logger.error.mockClear();
});

function loginsSeen(): Array<[string, boolean]> {
  return server.logins.map((login: Login): [string, boolean] => {
    return [login.password, login.accepted];
  });
}

// Everything logged, to look for a password in it.
function loggedText(): string {
  return JSON.stringify([
    app.logger.info.mock.calls,
    app.logger.warn.mock.calls,
    app.logger.error.mock.calls,
  ]);
}

describe("the app's pool, as TypeORM builds it", () => {
  test("a password rotated on the database and in the file is used by the next connection, with no restart", async () => {
    const pool: Pool = await app.createTypeOrmPool();
    const held: Array<PoolClient> = [];

    try {
      held.push(await pool.connect());
      // Which copies the options it is given, the password function with them.
      expect(held[0]).toBeInstanceOf(app.CancelOnTimeoutClient);
      expect((await held[0]!.query("SELECT 1")).rows).toEqual([
        { "?column?": "1" },
      ]);

      // Rotated on the database; the Secret (the file) not updated yet.
      server.password = "password-after-rotation";

      // What every new connection met before DATABASE_PASSWORD_FILE...
      await expect(pool.connect()).rejects.toMatchObject({ code: "28P01" });

      // ...while one already open is never asked again.
      expect((await held[0]!.query("SELECT 1")).rows).toHaveLength(1);

      // The kubelet writes the updated Secret into the mounted file.
      writePasswordFile("password-after-rotation");

      held.push(await pool.connect());
      expect((await held[1]!.query("SELECT 1")).rows).toEqual([
        { "?column?": "1" },
      ]);

      expect(loginsSeen()).toEqual([
        /*
         * The connection TypeORM opens to check the pool and gives back,
         * which the first connect() takes again.
         */
        ["password-before-rotation", true],
        ["password-before-rotation", false],
        ["password-after-rotation", true],
      ]);
      expect(
        server.logins.every((login: Login): boolean => {
          return login.user === DATABASE_USER;
        }),
      ).toBe(true);

      // Said once, never with the password.
      expect(app.logger.info).toHaveBeenCalledTimes(1);
      expect(loggedText()).toContain("DATABASE_PASSWORD_FILE");
      expect(loggedText()).not.toContain("password-after-rotation");
    } finally {
      for (const client of held) {
        client.release();
      }

      await pool.end();
    }
  });

  test("keeps logging in with the password it read last while the file is missing, and says so once", async () => {
    const pool: Pool = await app.createTypeOrmPool();

    try {
      fs.rmSync(passwordFile);

      const client: PoolClient = await pool.connect();
      const second: PoolClient = await pool.connect();
      const third: PoolClient = await pool.connect();
      client.release();
      second.release();
      third.release();

      // TypeORM's own connection, taken again, and two opened without the file.
      expect(loginsSeen()).toEqual([
        ["password-before-rotation", true],
        ["password-before-rotation", true],
        ["password-before-rotation", true],
      ]);
      expect(app.logger.error).toHaveBeenCalledTimes(1);
      expect(loggedText()).toContain(passwordFile);
      expect(loggedText()).not.toContain("password-before-rotation");
    } finally {
      await pool.end();
    }
  });

  test("gives the schema migration runner's connection the same password function", () => {
    const password: unknown = (app.dataSourceOptions as { password?: unknown })
      .password;
    const options: DataSourceOptions = app.getSchemaMigrationOptions(
      app.dataSourceOptions,
    );

    expect(typeof password).toBe("function");
    expect((options as { password?: unknown }).password).toBe(password);
  });
});

describe("typeorm-extension's createDatabase and dropDatabase", () => {
  test("log in with the password the file holds now", async () => {
    await app.createDatabase();

    server.password = "password-after-rotation";
    writePasswordFile("password-after-rotation");

    await app.dropDatabase();

    expect(loginsSeen()).toEqual([
      ["password-before-rotation", true],
      ["password-after-rotation", true],
    ]);
    expect(server.queries[0]).toContain("FROM pg_database");
    expect(server.queries[1]).toContain(
      'DROP DATABASE IF EXISTS "oneuptimedb"',
    );
  });
});

describe("the backup engine's admin connection", () => {
  test("logs in with the password the file holds now, through a target made before the rotation", async () => {
    // The backup engine makes its target once and keeps it.
    const target: PostgresConnectionTarget = app.adminConnection.getAppTarget();

    const query: () => Promise<
      Array<Record<string, unknown>>
    > = async (): Promise<Array<Record<string, unknown>>> => {
      return await app.adminConnection.withClient(
        target,
        async (client: {
          query: (sql: string) => Promise<Array<Record<string, unknown>>>;
        }) => {
          return await client.query("SELECT 1");
        },
      );
    };

    expect(await query()).toEqual([{ "?column?": "1" }]);

    server.password = "password-after-rotation";
    writePasswordFile("password-after-rotation");

    expect(await query()).toHaveLength(1);
    // What pg_dump and pg_restore are handed (PGPASSWORD).
    expect(app.adminConnection.getPassword(target)).toBe(
      "password-after-rotation",
    );

    expect(loginsSeen()).toEqual([
      ["password-before-rotation", true],
      ["password-after-rotation", true],
    ]);
  });
});
