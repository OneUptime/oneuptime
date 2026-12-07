import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: jest.fn(),
      isConnected: jest.fn(() => {
        return false;
      }),
      checkConnnectionStatus: jest.fn(),
    },
  };
});

jest.mock("../../../../Server/Utils/Logger");

import SaltedAES from "../../../../Server/Utils/SaltedAES";
import TableColumnType from "../../../../Types/Database/TableColumnType";
import ObjectID from "../../../../Types/ObjectID";
import { DataSource } from "typeorm";

/*
 * Rotating ENCRYPTION_SECRET (#12875), as Postgres runs it, over a database
 * an installation running with the previous key wrote: SMTP and SSO
 * settings, probe, runner, agent and ingestion keys encrypted with it, and
 * API keys, the master API key, a SCIM token, a password and a blocklist
 * feed's secret kept only as a hash keyed by it.
 *
 * Opt in with RUN_POSTGRES_ENCRYPTION_SECRET_ROTATION_TESTS=true against a
 * database the registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_ENCRYPTION_SECRET_ROTATION_TESTS=true \
 *   ENCRYPTION_SECRET_ROTATION_TEST_DATABASE_HOST=127.0.0.1 \
 *   ENCRYPTION_SECRET_ROTATION_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Utils/EncryptionSecretRotation/EncryptionSecretRotationPostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml, right after
 * that job has applied every registered migration to an empty database. It
 * works on structure-only clones (LIKE ... INCLUDING ALL) of the tables it
 * seeds, in a uniquely named schema that is dropped afterwards, and hands
 * the rotation those tables alone.
 *
 * Each "process" is a fresh module registry, with its own DataSource,
 * started with the given ENCRYPTION_SECRET and ENCRYPTION_SECRET_PREVIOUS -
 * as OneUptime is restarted with them. The tests run in order, as an
 * operator does: restart with both keys, dry run, rotate (stopped part way,
 * then run again), present the credentials, take the previous key out.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_ENCRYPTION_SECRET_ROTATION_TESTS"] === "true"
    ? describe
    : describe.skip;

// Loading every entity, in each process, takes a while on a busy runner.
const SETUP_TIMEOUT_MS: number = 5 * 60 * 1000;
const TEST_TIMEOUT_MS: number = 3 * 60 * 1000;

const PREVIOUS_SECRET: string =
  "3c6f9a1e0b7d4f2a8e5c1b9d7a3f6e0c2b8d4a1f9e7c5b3a0d6f2e8c4a1b7d9e";
const CURRENT_SECRET: string =
  "9e2b7d4a1f8c5e3b0a6d9f2c7e4b1a8d5f3c0e6b9a2d7f4c1e8b5a3d0f6c9e2b";
// A key this database never had.
const WRONG_SECRET: string =
  "0a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f9";

const ZERO_ID: string = "00000000-0000-0000-0000-000000000000";

// The tables cloned, seeded and handed to the rotation.
const CLONED_TABLES: Array<string> = [
  "AIAgent",
  "ApiKey",
  "EncryptionSecretPendingRehash",
  "GlobalConfig",
  "InstanceEncryptionKeyCheck",
  "Probe",
  "ProjectOIDC",
  "ProjectSCIM",
  "ProjectSMTPConfig",
  "Runner",
  "SecurityBlocklistFeed",
  "TelemetryIngestionKey",
  "User",
];

const PASSWORD: string = "a password chosen before the rotation";

type Secrets = { current: string; previous: string | null };

// A value the previous key encrypted: where it is, and its text.
interface SeededValue {
  table: string;
  column: string;
  id: string;
  text: string;
}

interface Seeded {
  values: Array<SeededValue>;
  ingestionKey: { id: string; secretKey: string };
  presentedApiKey: { id: string; key: string; name: string };
  forgottenApiKey: { id: string; key: string; name: string };
  masterApiKey: string;
  scim: { id: string; token: string };
  user: { id: string };
  feed: { id: string; secret: string };
}

interface ReadsById {
  findOneById: (findBy: {
    id: ObjectID;
    select: Record<string, boolean>;
    props: { isRoot: boolean };
  }) => Promise<unknown>;
}

interface ReadsOneBy {
  findOneBy: (findBy: {
    query: Record<string, unknown>;
    select: Record<string, boolean>;
    props: { isRoot: boolean };
  }) => Promise<unknown>;
}

type RotationModule =
  typeof import("../../../../Server/Utils/EncryptionSecretRotation/EncryptionSecretRotation");

interface AppProcess {
  database: DataSource;
  ObjectID: typeof ObjectID;
  HashedString: typeof import("../../../../Types/HashedString").default;
  PresentedKey: typeof import("../../../../Server/Utils/PresentedKey/PresentedKey").default;
  HashedApiKey: typeof import("../../../../Server/Utils/APIKey/HashedApiKey").default;
  MasterApiKey: typeof import("../../../../Server/Utils/MasterApiKey").default;
  RehashOnUse: typeof import("../../../../Server/Utils/EncryptionSecretRotation/RehashOnUse").default;
  ApiKeyService: typeof import("../../../../Server/Services/ApiKeyService").default;
  UserService: typeof import("../../../../Server/Services/UserService").default;
  ProjectSCIMService: ReadsOneBy;
  SecurityBlocklistFeedService: typeof import("../../../../Server/Services/SecurityBlocklistFeedService").default;
  TelemetryIngestionKeyService: typeof import("../../../../Server/Services/TelemetryIngestionKeyService").default;
  ProjectMiddleware: typeof import("../../../../Server/Middleware/ProjectAuthorization").default;
  // The service each seeded value is read through, by its table.
  readers: Record<string, ReadsById>;
  rotation: RotationModule;
  RotationTables: typeof import("../../../../Server/Utils/EncryptionSecretRotation/RotationTables").default;
}

interface RotationRun {
  outcome: number;
  output: string;
}

const ORIGINAL_SECRETS: Record<string, string | undefined> = {
  ENCRYPTION_SECRET: process.env["ENCRYPTION_SECRET"],
  ENCRYPTION_SECRET_PREVIOUS: process.env["ENCRYPTION_SECRET_PREVIOUS"],
};

function setVariable(name: string, value: string | null | undefined): void {
  if (value === null || value === undefined) {
    delete process.env[name];
  } else {
    process.env[name] = value;
  }
}

function useSecrets(secrets: Secrets): void {
  setVariable("ENCRYPTION_SECRET", secrets.current);
  setVariable("ENCRYPTION_SECRET_PREVIOUS", secrets.previous);
}

function restoreSecrets(): void {
  for (const name of Object.keys(ORIGINAL_SECRETS)) {
    setVariable(name, ORIGINAL_SECRETS[name]);
  }
}

// The text a key reads a stored value as; null when it does not.
function readsWith(stored: unknown, secret: string): string | null {
  if (typeof stored !== "string") {
    return null;
  }

  try {
    return SaltedAES.decryptStrict(stored, SaltedAES.passphraseOf(secret));
  } catch {
    return null;
  }
}

// Which of the two keys encrypted a stored value.
function keyOf(stored: unknown): "previous" | "current" | "both" | "neither" {
  const byPrevious: boolean = readsWith(stored, PREVIOUS_SECRET) !== null;
  const byCurrent: boolean = readsWith(stored, CURRENT_SECRET) !== null;

  if (byPrevious && byCurrent) {
    return "both";
  }

  if (byPrevious) {
    return "previous";
  }

  return byCurrent ? "current" : "neither";
}

describePostgres("Rotating ENCRYPTION_SECRET on Postgres (#12875)", () => {
  const schema: string = `encryption_secret_rotation_${ObjectID.generate()
    .toString()
    .replace(/-/g, "")}`;

  // The connection the schema is made, seeded and read through.
  let admin: DataSource;
  // Each process's own DataSource, closed after the test that started it.
  const processDatabases: Array<DataSource> = [];
  let seeded: Seeded;

  function connectionOptions(): {
    host: string;
    port: number;
    username: string;
    password: string;
    database: string;
  } {
    return {
      host:
        process.env["ENCRYPTION_SECRET_ROTATION_TEST_DATABASE_HOST"] ||
        "localhost",
      port: Number(
        process.env["ENCRYPTION_SECRET_ROTATION_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["ENCRYPTION_SECRET_ROTATION_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
    };
  }

  // A process of this installation, started with these keys.
  async function startProcess(secrets: Secrets): Promise<AppProcess> {
    useSecrets(secrets);
    jest.resetModules();

    const typeorm: typeof import("typeorm") = await import("typeorm");
    const entities: Array<unknown> = (
      await import("../../../../Models/DatabaseModels/Index")
    ).default as Array<unknown>;
    const database: DataSource = new typeorm.DataSource({
      type: "postgres",
      ...connectionOptions(),
      entities: entities as Array<never>,
      schema,
      synchronize: false,
      extra: { options: `-c search_path=${schema},public` },
    });

    await database.initialize();
    processDatabases.push(database);

    const PostgresAppInstance: {
      isConnected: () => boolean;
      getDataSource: () => DataSource | null;
    } = (await import("../../../../Server/Infrastructure/PostgresDatabase"))
      .default as never;

    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);

    const readerOf: (service: unknown) => ReadsById = (
      service: unknown,
    ): ReadsById => {
      return service as ReadsById;
    };

    return {
      database,
      ObjectID: (await import("../../../../Types/ObjectID")).default,
      HashedString: (await import("../../../../Types/HashedString")).default,
      PresentedKey: (
        await import("../../../../Server/Utils/PresentedKey/PresentedKey")
      ).default,
      HashedApiKey: (
        await import("../../../../Server/Utils/APIKey/HashedApiKey")
      ).default,
      MasterApiKey: (await import("../../../../Server/Utils/MasterApiKey"))
        .default,
      RehashOnUse: (
        await import(
          "../../../../Server/Utils/EncryptionSecretRotation/RehashOnUse"
        )
      ).default,
      ApiKeyService: (await import("../../../../Server/Services/ApiKeyService"))
        .default,
      UserService: (await import("../../../../Server/Services/UserService"))
        .default,
      ProjectSCIMService: (
        await import("../../../../Server/Services/ProjectSCIMService")
      ).default as unknown as ReadsOneBy,
      SecurityBlocklistFeedService: (
        await import("../../../../Server/Services/SecurityBlocklistFeedService")
      ).default,
      TelemetryIngestionKeyService: (
        await import("../../../../Server/Services/TelemetryIngestionKeyService")
      ).default,
      ProjectMiddleware: (
        await import("../../../../Server/Middleware/ProjectAuthorization")
      ).default,
      readers: {
        AIAgent: readerOf(
          (await import("../../../../Server/Services/AIAgentService")).default,
        ),
        GlobalConfig: readerOf(
          (await import("../../../../Server/Services/GlobalConfigService"))
            .default,
        ),
        Probe: readerOf(
          (await import("../../../../Server/Services/ProbeService")).default,
        ),
        ProjectOIDC: readerOf(
          (await import("../../../../Server/Services/ProjectOidcService"))
            .default,
        ),
        ProjectSMTPConfig: readerOf(
          (await import("../../../../Server/Services/ProjectSmtpConfigService"))
            .default,
        ),
        Runner: readerOf(
          (await import("../../../../Server/Services/RunnerService")).default,
        ),
        TelemetryIngestionKey: readerOf(
          (
            await import(
              "../../../../Server/Services/TelemetryIngestionKeyService"
            )
          ).default,
        ),
      },
      rotation: await import(
        "../../../../Server/Utils/EncryptionSecretRotation/EncryptionSecretRotation"
      ),
      RotationTables: (
        await import(
          "../../../../Server/Utils/EncryptionSecretRotation/RotationTables"
        )
      ).default,
    };
  }

  /*
   * What an installation running with the previous key wrote: every value
   * encrypted and every hash made by a process started with it alone.
   */
  async function seed(): Promise<Seeded> {
    useSecrets({ current: PREVIOUS_SECRET, previous: null });
    jest.resetModules();

    const Encryption: typeof import("../../../../Server/Utils/Encryption").default =
      (await import("../../../../Server/Utils/Encryption")).default;
    const HashedApiKey: typeof import("../../../../Server/Utils/APIKey/HashedApiKey").default =
      (await import("../../../../Server/Utils/APIKey/HashedApiKey")).default;
    const MasterApiKey: typeof import("../../../../Server/Utils/MasterApiKey").default =
      (await import("../../../../Server/Utils/MasterApiKey")).default;
    const PresentedKey: typeof import("../../../../Server/Utils/PresentedKey/PresentedKey").default =
      (await import("../../../../Server/Utils/PresentedKey/PresentedKey"))
        .default;
    const PasswordHash: typeof import("../../../../Server/Utils/PasswordHash").default =
      (await import("../../../../Server/Utils/PasswordHash")).default;
    const { ENCRYPTION_KEY_CHECK_TEXT } = await import(
      "../../../../Server/Utils/EncryptionKeyCheck"
    );

    const newId: () => string = (): string => {
      return ObjectID.generate().toString();
    };
    const projectId: string = newId();
    const values: Array<SeededValue> = [];

    const insert: (
      table: string,
      row: Record<string, unknown>,
    ) => Promise<void> = async (
      table: string,
      row: Record<string, unknown>,
    ): Promise<void> => {
      const columns: Array<string> = Object.keys(row);

      await admin.query(
        `INSERT INTO "${schema}"."${table}" (${columns
          .map((column: string): string => {
            return `"${column}"`;
          })
          .join(", ")}) VALUES (${columns
          .map((_column: string, index: number): string => {
            return `$${index + 1}`;
          })
          .join(", ")})`,
        columns.map((column: string): unknown => {
          return row[column];
        }),
      );
    };

    // A row holding one value the previous key encrypts.
    const insertEncrypted: (data: {
      table: string;
      column: string;
      text: string;
      row: Record<string, unknown>;
    }) => Promise<string> = async (data: {
      table: string;
      column: string;
      text: string;
      row: Record<string, unknown>;
    }): Promise<string> => {
      const id: string = (data.row["_id"] as string | undefined) || newId();

      await insert(data.table, {
        _id: id,
        version: 1,
        ...data.row,
        [data.column]: await Encryption.encrypt(data.text),
      });
      values.push({
        table: data.table,
        column: data.column,
        id,
        text: data.text,
      });

      return id;
    };

    const masterApiKey: string = newId();

    await insertEncrypted({
      table: "GlobalConfig",
      column: "smtpPassword",
      text: "the instance's SMTP password",
      row: {
        _id: ZERO_ID,
        masterApiKey: MasterApiKey.hash(masterApiKey),
        isMasterApiKeyEnabled: true,
      },
    });
    await insertEncrypted({
      table: "ProjectSMTPConfig",
      column: "password",
      text: "a project's SMTP password",
      row: {
        name: "Project SMTP",
        slug: "project-smtp",
        fromEmail: "alerts@example.com",
        fromName: "Alerts",
        projectId,
      },
    });
    await insertEncrypted({
      table: "ProjectOIDC",
      column: "clientSecret",
      text: "an SSO client secret",
      row: {
        name: "Project SSO",
        description: "Sign in with the identity provider",
        clientId: "oneuptime",
        discoveryURL:
          "https://idp.example.com/.well-known/openid-configuration",
        issuerURL: "https://idp.example.com",
        emailClaimName: "email",
        nameClaimName: "name",
        scopes: "openid email profile",
        projectId,
      },
    });
    await insertEncrypted({
      table: "Probe",
      column: "key",
      text: newId(),
      row: { name: "Probe", slug: "probe", probeVersion: "1.0.0" },
    });
    await insertEncrypted({
      table: "Runner",
      column: "key",
      text: newId(),
      row: { name: "Runner", slug: "runner" },
    });
    await insertEncrypted({
      table: "AIAgent",
      column: "key",
      text: newId(),
      row: { name: "AI Agent", slug: "ai-agent", aiAgentVersion: "1.0.0" },
    });

    const ingestionSecretKey: string = newId();
    const ingestionKeyId: string = await insertEncrypted({
      table: "TelemetryIngestionKey",
      column: "secretKey",
      text: ingestionSecretKey,
      row: {
        name: "Ingestion key",
        projectId,
        secretKeyHash: PresentedKey.hash(
          ingestionSecretKey,
          TableColumnType.ObjectID,
        ),
      },
    });

    const insertApiKey: (
      name: string,
    ) => Promise<{ id: string; key: string; name: string }> = async (
      name: string,
    ): Promise<{ id: string; key: string; name: string }> => {
      const id: string = newId();
      const key: string = newId();

      await insert("ApiKey", {
        _id: id,
        version: 1,
        name,
        slug: name.toLowerCase().replace(/ /g, "-"),
        projectId,
        apiKey: HashedApiKey.hash(key),
        expiresAt: new Date(Date.now() + 365 * 24 * 60 * 60 * 1000),
      });

      return { id, key, name };
    };

    const presentedApiKey: { id: string; key: string; name: string } =
      await insertApiKey("Deploy pipeline");
    const forgottenApiKey: { id: string; key: string; name: string } =
      await insertApiKey("Forgotten script");

    const scim: { id: string; token: string } = {
      id: newId(),
      token: "the identity provider's bearer token",
    };

    await insert("ProjectSCIM", {
      _id: scim.id,
      version: 1,
      name: "Identity provider",
      projectId,
      bearerToken: PresentedKey.toStoredHash(scim.token),
    });

    const user: { id: string } = { id: newId() };
    const salt: string = PasswordHash.generateSalt();

    await insert("User", {
      _id: user.id,
      version: 1,
      email: "person@example.com",
      slug: "person",
      password: await PasswordHash.hash({ plainValue: PASSWORD, salt }),
      passwordSalt: salt,
    });

    const feed: { id: string; secret: string } = {
      id: newId(),
      secret: "ab".repeat(32),
    };

    await insert("SecurityBlocklistFeed", {
      _id: feed.id,
      version: 1,
      name: "Firewall feed",
      projectId,
      secret: PresentedKey.hash(feed.secret, TableColumnType.HashedString),
    });

    // As #12874 writes it at the first boot.
    await insert("InstanceEncryptionKeyCheck", {
      _id: ZERO_ID,
      version: 1,
      keyCheck: await Encryption.encrypt(ENCRYPTION_KEY_CHECK_TEXT),
    });

    return {
      values,
      ingestionKey: { id: ingestionKeyId, secretKey: ingestionSecretKey },
      presentedApiKey,
      forgottenApiKey,
      masterApiKey,
      scim,
      user,
      feed,
    };
  }

  async function rotate(
    appProcess: AppProcess,
    data: {
      apply: boolean;
      previousSecret: string | null;
      batchSize?: number;
      // The rotation is stopped at this UPDATE: as when it is killed.
      stopAtUpdate?: number;
    },
  ): Promise<RotationRun> {
    const lines: Array<string> = [];
    // The rotation's database, as RotateEncryptionSecret.ts hands it over.
    const database: ReturnType<RotationModule["default"]["databaseOf"]> =
      appProcess.rotation.default.databaseOf(appProcess.database);
    let updates: number = 0;

    const stoppable: (
      query: (sql: string, params?: Array<unknown>) => Promise<unknown>,
    ) => (sql: string, params?: Array<unknown>) => Promise<unknown> = (
      query: (sql: string, params?: Array<unknown>) => Promise<unknown>,
    ): ((sql: string, params?: Array<unknown>) => Promise<unknown>) => {
      return async (sql: string, params?: Array<unknown>): Promise<unknown> => {
        if (
          data.stopAtUpdate !== undefined &&
          sql.trim().startsWith("UPDATE ") &&
          ++updates >= data.stopAtUpdate
        ) {
          throw new Error("The rotation was stopped.");
        }

        return await query(sql, params);
      };
    };

    const outcome: number = await appProcess.rotation.default.run({
      database: {
        query: stoppable(database.query),
        transaction: <T>(
          work: (
            query: (sql: string, params?: Array<unknown>) => Promise<unknown>,
          ) => Promise<T>,
        ): Promise<T> => {
          return database.transaction(
            (
              query: (sql: string, params?: Array<unknown>) => Promise<unknown>,
            ): Promise<T> => {
              return work(stoppable(query));
            },
          );
        },
      },
      tables: appProcess.RotationTables.findEncrypted(
        appProcess.database,
      ).filter((table: { table: string }): boolean => {
        return CLONED_TABLES.includes(table.table);
      }),
      rehashedOnUse: appProcess.RotationTables.findRehashedOnUse(
        appProcess.database,
      ).filter((column: { table: string }): boolean => {
        return CLONED_TABLES.includes(column.table);
      }),
      apply: data.apply,
      currentSecret: CURRENT_SECRET,
      previousSecret: data.previousSecret,
      batchSize: data.batchSize,
      output: (line: string): void => {
        lines.push(line);
      },
    });

    return { outcome, output: lines.join("\n") };
  }

  // Every cloned table's rows, but `except`'s, as one value to compare.
  async function snapshot(except: Array<string> = []): Promise<string> {
    const tables: Array<unknown> = [];

    for (const table of CLONED_TABLES) {
      if (!except.includes(table)) {
        tables.push(
          await admin.query(
            `SELECT * FROM "${schema}"."${table}" ORDER BY "_id"`,
          ),
        );
      }
    }

    return JSON.stringify(tables);
  }

  async function storedValue(value: {
    table: string;
    column: string;
    id: string;
  }): Promise<unknown> {
    const rows: Array<Record<string, unknown>> = await admin.query(
      `SELECT "${value.column}" AS "value" FROM "${schema}"."${value.table}" WHERE "_id" = $1`,
      [value.id],
    );

    return rows[0]?.["value"];
  }

  async function keyCheckRow(): Promise<{
    keyCheck: string | null;
    rotationKeyCheck: string | null;
  }> {
    const rows: Array<{
      keyCheck: string | null;
      rotationKeyCheck: string | null;
    }> = await admin.query(
      `SELECT "keyCheck", "rotationKeyCheck" FROM "${schema}"."InstanceEncryptionKeyCheck"`,
    );

    expect(rows).toHaveLength(1);

    return rows[0]!;
  }

  async function pendingCredentials(): Promise<Array<string>> {
    const rows: Array<{ credential: string }> = await admin.query(
      `SELECT "credentialTable" || '.' || "credentialColumn" || ' ' || "credentialId"::text AS "credential" FROM "${schema}"."EncryptionSecretPendingRehash" ORDER BY 1`,
    );

    return rows.map((row: { credential: string }): string => {
      return row.credential;
    });
  }

  // Every seeded value, as the process's own services read it.
  async function readThroughServices(
    appProcess: AppProcess,
  ): Promise<Array<{ value: string; read: string }>> {
    const reads: Array<{ value: string; read: string }> = [];

    for (const value of seeded.values) {
      const record: Record<string, unknown> | null = (await appProcess.readers[
        value.table
      ]!.findOneById({
        id: new appProcess.ObjectID(value.id),
        select: { _id: true, [value.column]: true },
        props: { isRoot: true },
      })) as Record<string, unknown> | null;

      reads.push({
        value: `${value.table}.${value.column}`,
        read: String(record?.[value.column]),
      });
    }

    return reads;
  }

  function texts(): Array<{ value: string; read: string }> {
    return seeded.values.map(
      (value: SeededValue): { value: string; read: string } => {
        return { value: `${value.table}.${value.column}`, read: value.text };
      },
    );
  }

  async function findsIngestionKey(appProcess: AppProcess): Promise<boolean> {
    const found: unknown =
      await appProcess.TelemetryIngestionKeyService.findOneByPresentedKey({
        column: "secretKey",
        presentedKey: new appProcess.ObjectID(seeded.ingestionKey.secretKey),
        select: { _id: true },
        props: { isRoot: true },
      });

    return (
      (found as { id?: { toString: () => string } } | null)?.id?.toString() ===
      seeded.ingestionKey.id
    );
  }

  async function findsScimConnectionBy(
    appProcess: AppProcess,
    storedHash: string,
  ): Promise<boolean> {
    const found: unknown = await appProcess.ProjectSCIMService.findOneBy({
      query: {
        _id: new appProcess.ObjectID(seeded.scim.id),
        bearerToken: new appProcess.HashedString(storedHash, true),
      },
      select: { _id: true },
      props: { isRoot: true },
    });

    return Boolean(found);
  }

  async function signsIn(
    appProcess: AppProcess,
    password: string,
  ): Promise<boolean> {
    const user: unknown = await appProcess.UserService.findOneById({
      id: new appProcess.ObjectID(seeded.user.id),
      select: { _id: true, password: true, passwordSalt: true },
      props: { isRoot: true },
    });

    return await appProcess.UserService.verifyHashedColumnValue({
      item: user as never,
      columnName: "password",
      plainValue: password,
    });
  }

  async function readFeed(appProcess: AppProcess): Promise<{
    _id: unknown;
    secret: unknown;
    previousSecret: unknown;
    previousSecretExpiresAt: unknown;
  }> {
    return (await appProcess.SecurityBlocklistFeedService.findOneById({
      id: new appProcess.ObjectID(seeded.feed.id),
      select: {
        _id: true,
        secret: true,
        previousSecret: true,
        previousSecretExpiresAt: true,
      },
      props: { isRoot: true },
    })) as never;
  }

  beforeAll(async () => {
    admin = new DataSource({
      type: "postgres",
      ...connectionOptions(),
      entities: [],
      synchronize: false,
    });
    await admin.initialize();
    await admin.query(`CREATE SCHEMA "${schema}"`);

    for (const table of CLONED_TABLES) {
      await admin.query(
        `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
      );
    }

    seeded = await seed();
  }, SETUP_TIMEOUT_MS);

  afterEach(async () => {
    jest.restoreAllMocks();

    while (processDatabases.length > 0) {
      const database: DataSource = processDatabases.pop()!;

      if (database.isInitialized) {
        await database.destroy();
      }
    }

    restoreSecrets();
  });

  afterAll(async () => {
    if (admin?.isInitialized) {
      await admin.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await admin.destroy();
    }

    restoreSecrets();
    jest.resetModules();
  });

  test(
    "restarted with both keys, OneUptime reads every value the previous key encrypted, and finds an ingestion key by the lookup hash it made",
    async () => {
      const appProcess: AppProcess = await startProcess({
        current: CURRENT_SECRET,
        previous: PREVIOUS_SECRET,
      });

      expect(await readThroughServices(appProcess)).toEqual(texts());
      expect(await findsIngestionKey(appProcess)).toBe(true);

      for (const value of seeded.values) {
        expect({
          value: `${value.table}.${value.column}`,
          key: keyOf(await storedValue(value)),
        }).toEqual({
          value: `${value.table}.${value.column}`,
          key: "previous",
        });
      }
    },
    TEST_TIMEOUT_MS,
  );

  test(
    "the dry run counts what it re-encrypts and lists what is kept as a hash, and changes nothing",
    async () => {
      const appProcess: AppProcess = await startProcess({
        current: CURRENT_SECRET,
        previous: PREVIOUS_SECRET,
      });
      const before: string = await snapshot();

      const run: RotationRun = await rotate(appProcess, {
        apply: false,
        previousSecret: PREVIOUS_SECRET,
      });

      expect(run.outcome).toBe(appProcess.rotation.RotationOutcome.Done);
      expect(await snapshot()).toBe(before);

      expect(run.output).toContain("Dry run: no stored value is changed.");
      expect(run.output).toContain(
        "Of 7 stored values sampled, 7 decrypt with ENCRYPTION_SECRET_PREVIOUS and 0 are already encrypted with ENCRYPTION_SECRET.",
      );
      expect(run.output).toContain("7 rows hold encrypted values, in 7 tables");

      for (const table of [
        "AIAgent",
        "GlobalConfig",
        "Probe",
        "ProjectOIDC",
        "ProjectSMTPConfig",
        "Runner",
        "TelemetryIngestionKey",
      ]) {
        expect(run.output).toContain(`\n  ${table}: 1 row`);
      }

      expect(run.output).toContain("  2 API keys (ApiKey.apiKey)");
      expect(run.output).toContain(
        `    - "${seeded.forgottenApiKey.name}" (id ${seeded.forgottenApiKey.id}, project `,
      );
      expect(run.output).toContain("  1 API key (GlobalConfig.masterApiKey)");
      expect(run.output).toContain("  1 token (ProjectSCIM.bearerToken)");
      expect(run.output).toContain(
        "  1 blocklist feed secret (SecurityBlocklistFeed.secret)",
      );
      expect(run.output).toContain("  1 password (User.password)");
      expect(run.output).toContain(appProcess.rotation.WHAT_ROTATING_BREAKS);
    },
    TEST_TIMEOUT_MS,
  );

  test(
    "refuses, and changes nothing, when ENCRYPTION_SECRET_PREVIOUS is not the key the database was encrypted with",
    async () => {
      const appProcess: AppProcess = await startProcess({
        current: CURRENT_SECRET,
        previous: WRONG_SECRET,
      });
      const before: string = await snapshot();

      const run: RotationRun = await rotate(appProcess, {
        apply: true,
        previousSecret: WRONG_SECRET,
      });

      expect(run.outcome).toBe(appProcess.rotation.RotationOutcome.Refused);
      expect(run.output).toContain(
        "ENCRYPTION_SECRET_PREVIOUS is not the key this database was encrypted with",
      );
      expect(run.output).toContain("Nothing was changed.");
      expect(await snapshot()).toBe(before);
    },
    TEST_TIMEOUT_MS,
  );

  test(
    "stopped part way, it leaves each value encrypted with one key or the other, read as it was, and the database still the previous key's",
    async () => {
      const appProcess: AppProcess = await startProcess({
        current: CURRENT_SECRET,
        previous: PREVIOUS_SECRET,
      });

      /*
       * One row a transaction; stopped at its fifth UPDATE - the first
       * writes down the key it rotates to, the next three re-encrypt a row
       * each, and the fifth is never made.
       */
      await expect(
        rotate(appProcess, {
          apply: true,
          previousSecret: PREVIOUS_SECRET,
          batchSize: 1,
          stopAtUpdate: 5,
        }),
      ).rejects.toThrow("The rotation was stopped.");

      const keys: Array<string> = [];

      for (const value of seeded.values) {
        const stored: unknown = await storedValue(value);
        const key: string = keyOf(stored);

        keys.push(key);
        expect({
          value: `${value.table}.${value.column}`,
          text: readsWith(
            stored,
            key === "current" ? CURRENT_SECRET : PREVIOUS_SECRET,
          ),
        }).toEqual({
          value: `${value.table}.${value.column}`,
          text: value.text,
        });
      }

      expect(
        keys.filter((key: string): boolean => {
          return key === "current";
        }),
      ).toHaveLength(3);
      expect(
        keys.filter((key: string): boolean => {
          return key === "previous";
        }),
      ).toHaveLength(seeded.values.length - 3);

      // An ingestion key's lookup hash is the key's that encrypted it.
      const secretKey: unknown = await storedValue({
        table: "TelemetryIngestionKey",
        column: "secretKey",
        id: seeded.ingestionKey.id,
      });
      const secretKeyHash: unknown = await storedValue({
        table: "TelemetryIngestionKey",
        column: "secretKeyHash",
        id: seeded.ingestionKey.id,
      });

      expect(secretKeyHash).toBe(
        appProcess.PresentedKey.hashUnder(
          seeded.ingestionKey.secretKey,
          TableColumnType.ObjectID,
          new appProcess.ObjectID(
            keyOf(secretKey) === "current" ? CURRENT_SECRET : PREVIOUS_SECRET,
          ),
        ),
      );

      // Not marked as the new key's: a process with the old key alone starts.
      const check: {
        keyCheck: string | null;
        rotationKeyCheck: string | null;
      } = await keyCheckRow();

      expect(keyOf(check.keyCheck)).toBe("previous");
      expect(keyOf(check.rotationKeyCheck)).toBe("current");

      // Every credential kept as a hash is listed, as not hashed again yet.
      expect(await pendingCredentials()).toEqual(
        [
          `ApiKey.apiKey ${seeded.presentedApiKey.id}`,
          `ApiKey.apiKey ${seeded.forgottenApiKey.id}`,
          `GlobalConfig.masterApiKey ${ZERO_ID}`,
          `ProjectSCIM.bearerToken ${seeded.scim.id}`,
          `SecurityBlocklistFeed.secret ${seeded.feed.id}`,
          `User.password ${seeded.user.id}`,
        ].sort(),
      );

      // And OneUptime, running with both keys meanwhile, reads every value.
      expect(await readThroughServices(appProcess)).toEqual(texts());
      expect(await findsIngestionKey(appProcess)).toBe(true);
    },
    TEST_TIMEOUT_MS,
  );

  test(
    "run again, it carries on to the end: every value and lookup hash is the new key's, and the database is marked as the new key's",
    async () => {
      const appProcess: AppProcess = await startProcess({
        current: CURRENT_SECRET,
        previous: PREVIOUS_SECRET,
      });
      const pendingBefore: Array<string> = await pendingCredentials();

      const run: RotationRun = await rotate(appProcess, {
        apply: true,
        previousSecret: PREVIOUS_SECRET,
      });

      expect(run.outcome).toBe(appProcess.rotation.RotationOutcome.Done);
      expect(run.output).toContain(
        "Done: every value ENCRYPTION_SECRET_PREVIOUS encrypted is encrypted with ENCRYPTION_SECRET",
      );

      for (const value of seeded.values) {
        const stored: unknown = await storedValue(value);

        expect({
          value: `${value.table}.${value.column}`,
          key: keyOf(stored),
          text: readsWith(stored, CURRENT_SECRET),
        }).toEqual({
          value: `${value.table}.${value.column}`,
          key: "current",
          text: value.text,
        });
      }

      expect(
        await storedValue({
          table: "TelemetryIngestionKey",
          column: "secretKeyHash",
          id: seeded.ingestionKey.id,
        }),
      ).toBe(
        appProcess.PresentedKey.hashUnder(
          seeded.ingestionKey.secretKey,
          TableColumnType.ObjectID,
          new appProcess.ObjectID(CURRENT_SECRET),
        ),
      );

      expect(keyOf((await keyCheckRow()).keyCheck)).toBe("current");

      // Run again, the rotation began once: its list is as it was left.
      expect(await pendingCredentials()).toEqual(pendingBefore);
      expect(run.output).toContain(
        "Kept only as a hash of ENCRYPTION_SECRET_PREVIOUS, and not presented since the rotation began",
      );
      expect(run.output).toContain("  2 API keys (ApiKey.apiKey)");
    },
    TEST_TIMEOUT_MS,
  );

  test(
    "run once it has finished, it re-encrypts nothing",
    async () => {
      const appProcess: AppProcess = await startProcess({
        current: CURRENT_SECRET,
        previous: PREVIOUS_SECRET,
      });
      // The key check is written again, with a salt of its own.
      const before: string = await snapshot(["InstanceEncryptionKeyCheck"]);

      const run: RotationRun = await rotate(appProcess, {
        apply: true,
        previousSecret: PREVIOUS_SECRET,
      });

      expect(run.outcome).toBe(appProcess.rotation.RotationOutcome.Done);
      expect(run.output).toContain(
        "The database is marked as encrypted with ENCRYPTION_SECRET: the rotation has finished",
      );
      expect(run.output).toContain(
        "Nothing is left encrypted with ENCRYPTION_SECRET_PREVIOUS.",
      );
      expect(await snapshot(["InstanceEncryptionKeyCheck"])).toBe(before);
      expect(keyOf((await keyCheckRow()).keyCheck)).toBe("current");
    },
    TEST_TIMEOUT_MS,
  );

  test(
    "with both keys set, each credential kept as a hash is hashed again with the new key the first time it is presented, and taken off the list",
    async () => {
      const appProcess: AppProcess = await startProcess({
        current: CURRENT_SECRET,
        previous: PREVIOUS_SECRET,
      });
      const currentSecret: ObjectID = new appProcess.ObjectID(CURRENT_SECRET);

      // An API key.
      const apiKey: { id: { toString: () => string } } | null =
        (await appProcess.ApiKeyService.findApiKey(
          new appProcess.ObjectID(seeded.presentedApiKey.key),
        )) as { id: { toString: () => string } } | null;

      expect(apiKey?.id.toString()).toBe(seeded.presentedApiKey.id);
      expect(
        await storedValue({
          table: "ApiKey",
          column: "apiKey",
          id: seeded.presentedApiKey.id,
        }),
      ).toBe(
        appProcess.HashedApiKey.hashUnder(
          seeded.presentedApiKey.key,
          currentSecret,
        ),
      );

      // The master API key.
      expect(
        await appProcess.ProjectMiddleware.isMasterApiKey(
          new appProcess.ObjectID(seeded.masterApiKey),
        ),
      ).toBe(true);
      expect(
        await storedValue({
          table: "GlobalConfig",
          column: "masterApiKey",
          id: ZERO_ID,
        }),
      ).toBe(
        appProcess.MasterApiKey.hashUnder(seeded.masterApiKey, currentSecret),
      );

      // A password: signing in derives its hash again, with a new salt.
      const passwordBefore: unknown = await storedValue({
        table: "User",
        column: "password",
        id: seeded.user.id,
      });

      expect(await signsIn(appProcess, "not the password")).toBe(false);
      expect(await signsIn(appProcess, PASSWORD)).toBe(true);
      expect(
        await storedValue({
          table: "User",
          column: "password",
          id: seeded.user.id,
        }),
      ).not.toBe(passwordBefore);

      // A SCIM token, found by the hash the previous key made (findConnection).
      const currentTokenHash: string = appProcess.PresentedKey.toStoredHash(
        seeded.scim.token,
      );
      const previousTokenHash: string =
        appProcess.PresentedKey.toStoredHashUnder(
          seeded.scim.token,
          new appProcess.ObjectID(PREVIOUS_SECRET),
        );

      expect(await findsScimConnectionBy(appProcess, currentTokenHash)).toBe(
        false,
      );
      expect(await findsScimConnectionBy(appProcess, previousTokenHash)).toBe(
        true,
      );
      await appProcess.RehashOnUse.replaceHash({
        tableName: "ProjectSCIM",
        columnName: "bearerToken",
        recordId: seeded.scim.id,
        previousHash: previousTokenHash,
        currentHash: currentTokenHash,
      });
      expect(
        await storedValue({
          table: "ProjectSCIM",
          column: "bearerToken",
          id: seeded.scim.id,
        }),
      ).toBe(currentTokenHash);

      // A blocklist feed's secret.
      const feed: Awaited<ReturnType<typeof readFeed>> =
        await readFeed(appProcess);
      const now: Date = new Date();

      expect(
        await appProcess.SecurityBlocklistFeedService.matchSecretAcrossEncryptionSecretRotation(
          {
            feed: feed as never,
            presented: seeded.feed.secret,
            now,
            match: appProcess.SecurityBlocklistFeedService.matchSecret({
              feed: feed as never,
              presented: seeded.feed.secret,
              now,
            }),
          },
        ),
      ).toBe("Current");
      expect(
        await storedValue({
          table: "SecurityBlocklistFeed",
          column: "secret",
          id: seeded.feed.id,
        }),
      ).toBe(
        appProcess.PresentedKey.hashUnder(
          seeded.feed.secret,
          TableColumnType.HashedString,
          currentSecret,
        ),
      );

      // Only the API key never presented is left on the list.
      expect(await pendingCredentials()).toEqual([
        `ApiKey.apiKey ${seeded.forgottenApiKey.id}`,
      ]);

      const run: RotationRun = await rotate(appProcess, {
        apply: false,
        previousSecret: PREVIOUS_SECRET,
      });

      expect(run.output).toContain("  1 API key (ApiKey.apiKey)");
      expect(run.output).toContain(
        `    - "${seeded.forgottenApiKey.name}" (id ${seeded.forgottenApiKey.id}, project `,
      );
      expect(run.output).not.toContain(seeded.presentedApiKey.name);
      expect(run.output).not.toContain("User.password");
    },
    TEST_TIMEOUT_MS,
  );

  test(
    "with ENCRYPTION_SECRET_PREVIOUS taken out, the new key alone reads every value and takes each credential presented meanwhile, and one never presented is refused",
    async () => {
      const appProcess: AppProcess = await startProcess({
        current: CURRENT_SECRET,
        previous: null,
      });

      expect(appProcess.RehashOnUse.getPreviousSecret()).toBeNull();
      expect(await readThroughServices(appProcess)).toEqual(texts());
      expect(await findsIngestionKey(appProcess)).toBe(true);

      const presented: { id: { toString: () => string } } | null =
        (await appProcess.ApiKeyService.findApiKey(
          new appProcess.ObjectID(seeded.presentedApiKey.key),
        )) as { id: { toString: () => string } } | null;

      expect(presented?.id.toString()).toBe(seeded.presentedApiKey.id);
      expect(
        await appProcess.ApiKeyService.findApiKey(
          new appProcess.ObjectID(seeded.forgottenApiKey.key),
        ),
      ).toBeNull();

      expect(
        await appProcess.ProjectMiddleware.isMasterApiKey(
          new appProcess.ObjectID(seeded.masterApiKey),
        ),
      ).toBe(true);

      expect(await signsIn(appProcess, PASSWORD)).toBe(true);
      expect(await signsIn(appProcess, "not the password")).toBe(false);

      expect(
        await findsScimConnectionBy(
          appProcess,
          appProcess.PresentedKey.toStoredHash(seeded.scim.token),
        ),
      ).toBe(true);

      const feed: Awaited<ReturnType<typeof readFeed>> =
        await readFeed(appProcess);

      expect(
        appProcess.SecurityBlocklistFeedService.matchSecret({
          feed: feed as never,
          presented: seeded.feed.secret,
          now: new Date(),
        }),
      ).toBe("Current");
    },
    TEST_TIMEOUT_MS,
  );
});
