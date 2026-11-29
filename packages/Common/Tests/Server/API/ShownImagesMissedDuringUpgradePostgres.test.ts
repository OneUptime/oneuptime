jest.mock("../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: jest.fn().mockReturnValue(null),
      isConnected: jest.fn().mockReturnValue(false),
    },
  };
});

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      getLogLevel: jest.fn().mockReturnValue("INFO"),
    },
    getLogAttributesFromRequest: jest.fn().mockReturnValue({}),
  };
});

// Avoid the unrelated PasswordHash TS5.9 Buffer/BinaryLike compile failure.
jest.mock("../../../Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: class PasswordHashStub {},
  };
});

jest.mock("../../../Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    IsBillingEnabled: false,
  };
});

// The data source below is built here; the app's own needs no migrations.
jest.mock("../../../Server/Infrastructure/Postgres/DataSourceOptions", () => {
  return {};
});

// The audit trail of a write is kept elsewhere.
jest.mock("../../../Server/Services/AuditLogService", () => {
  return {
    __esModule: true,
    default: {
      recordCreate: jest.fn(),
      recordUpdate: jest.fn(),
      recordDelete: jest.fn(),
    },
  };
});

import FileAPI from "../../../Server/API/FileAPI";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import { PostgresRow } from "../../../Server/Infrastructure/Postgres/PostgresAdminConnection";
import {
  BACKFILL_SHOWN_IMAGES_SQL,
  getShownImageSourceSql,
  SHOWN_IMAGE_SOURCES,
  ShownImageSource,
} from "../../../Server/Infrastructure/Postgres/SchemaMigrations/1809187821479-BackfillShownImages";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import DatabaseService from "../../../Server/Services/DatabaseService";
import GlobalConfigService from "../../../Server/Services/GlobalConfigService";
import IncidentInternalNoteService from "../../../Server/Services/IncidentInternalNoteService";
import IncidentNoteTemplateService from "../../../Server/Services/IncidentNoteTemplateService";
import IncidentService from "../../../Server/Services/IncidentService";
import ProjectService from "../../../Server/Services/ProjectService";
import UserService from "../../../Server/Services/UserService";
import ShownImageAccess from "../../../Server/Utils/File/ShownImageAccess";
import ShownImages from "../../../Server/Utils/File/ShownImages";
import ShownImagesMissedDuringUpgrade, {
  FIRST_RUN_MARKER,
  getTableMarkerName,
  RECORDED_MARKER,
  RecordMissedOutcome,
  RecordMissedStatementRunner,
  SAVED_SINCE,
} from "../../../Server/Utils/File/ShownImagesMissedDuringUpgrade";
import JSONWebToken from "../../../Server/Utils/JsonWebToken";
import RealtimeAccessChanges from "../../../Server/Utils/Realtime/RealtimeAccessChanges";
import { expressErrorHandler } from "../../../Server/Utils/StartServer";
import Entities from "../../../Models/DatabaseModels/Index";
import IncidentNoteTemplate from "../../../Models/DatabaseModels/IncidentNoteTemplate";
import CustomFieldType from "../../../Types/CustomField/CustomFieldType";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import Dictionary from "../../../Types/Dictionary";
import MimeType from "../../../Types/File/MimeType";
import { JSONObject } from "../../../Types/JSON";
import JSONWebTokenData from "../../../Types/JsonWebTokenData";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { getJestSpyOn } from "../../Spy";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import CookieParser from "cookie-parser";
import express from "express";
import fs from "fs";
import http from "http";
import { SpyInstance } from "jest-mock";
import { AddressInfo } from "net";
import timers from "timers";
import { DataSource, Logger, QueryRunner } from "typeorm";

if (
  typeof (globalThis as unknown as { setImmediate?: unknown }).setImmediate !==
  "function"
) {
  (globalThis as unknown as { setImmediate: unknown }).setImmediate =
    timers.setImmediate;
}

/*
 * A ROLLING UPGRADE, ON A MIGRATED POSTGRES, THROUGH THE IMAGE ROUTE
 * (#11554).
 *
 *   GET /file/image/access-token/:token
 *
 * The upgrade from a release before ShownImage, as it happens: the
 * migration's own backfill (BackfillShownImages) reads the records already
 * there; then servers of the release before go on saving - through
 * DatabaseService as that release has it, with no ShownImages to record
 * what a write shows, and as the rows those writes leave - while the new
 * release rolls out; then the ShownImages:RecordMissedDuringUpgrade job
 * runs, as the Workers run it, its first run and a day after it
 * (ShownImagesMissedDuringUpgrade). Through a real Express app: the
 * production FileAPI router, the real session reading, the real project
 * permission lookup, and every record read as the person through its own
 * service. Only the caches, the audit log, live updates and the session
 * token's signature are stubbed.
 *
 * What it pins:
 *
 *   - on the old code, an image pasted into a record a server of the
 *     release before saved after the backfill is refused to the record's
 *     readers, as if it did not exist, and shown to its uploader alone;
 *   - the job's first run, and every run within the day after it, records
 *     nothing - a server of the release before may still be saving, as a
 *     pod of a Helm rollout does hours in - and the day after, it records
 *     every such record's images, those saved hours into the rollout too;
 *   - then the image is served to the people who may read the record, and
 *     to them alone: not to a member whose role reads only monitors, nor to
 *     one limited to a label the record lacks, another project's member or
 *     nobody signed in; an image only a Text custom field names, one a
 *     record no longer shows, another project's image whose address was
 *     copied in, a deleted record's and a deleted file's are refused still,
 *     and so is an image no record shows;
 *   - an install that upgraded to 18.1.0 before the job existed has the
 *     records saved during that rollout read again too; a record saved
 *     before SAVED_SINCE is not read;
 *   - every run after is one read of its markers;
 *   - and what it costs on a big install, against the backfill's read of
 *     the same table.
 *
 * Opt in with RUN_POSTGRES_SHOWN_IMAGES_MISSED_TESTS=true against a database
 * the registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_SHOWN_IMAGES_MISSED_TESTS=true \
 *   SHOWN_IMAGES_MISSED_TEST_DATABASE_HOST=127.0.0.1 \
 *   SHOWN_IMAGES_MISSED_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/API/ShownImagesMissedDuringUpgradePostgres.test.ts
 *
 * SHOWN_IMAGES_MISSED_SCALE_INCIDENTS sets how many incidents the busy
 * project holds (100,000 by default; half as many notes), and
 * SHOWN_IMAGES_MISSED_MEASUREMENT_FILE, when set, is where the measurements
 * are written. The tables it writes, and every table the job reads, are
 * cloned, structure only (LIKE ... INCLUDING ALL), into a uniquely named
 * schema that search_path puts first; every other table a read joins is
 * found, empty, in public. It is dropped afterwards.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_SHOWN_IMAGES_MISSED_TESTS"] === "true"
    ? describe
    : describe.skip;

const ACCESS_TABLES: Array<string> = [
  "Project",
  "User",
  "Team",
  "TeamMember",
  "TeamPermission",
  "TeamPermissionLabel",
  "Label",
  "File",
  "Incident",
  "IncidentLabel",
  "IncidentOwnerUser",
  "IncidentOwnerTeam",
  "IncidentCustomField",
  "IncidentInternalNote",
  "IncidentNoteTemplate",
  "Monitor",
  "MonitorLabel",
  "ShownImage",
  "DataMigrations",
];

// Every table the job reads, too: it reads none outside the schema.
const TABLES: Array<string> = Array.from(
  new Set<string>([
    ...ACCESS_TABLES,
    ...SHOWN_IMAGE_SOURCES.map((source: ShownImageSource): string => {
      return source.table;
    }),
  ]),
);

const HOST: string = "https://oneuptime.example.com";
const DAY_IN_MS: number = 24 * 60 * 60 * 1000;
const HOUR_IN_MS: number = 60 * 60 * 1000;

const SCALE_INCIDENTS: number = Number(
  process.env["SHOWN_IMAGES_MISSED_SCALE_INCIDENTS"] || "100000",
);

// A picture's first bytes, then filler.
const PNG_SIGNATURE: Array<number> = [
  0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a,
];

const png: (fill: number, size?: number) => Buffer = (
  fill: number,
  size: number = 96,
): Buffer => {
  const bytes: Buffer = Buffer.alloc(size, fill);
  Buffer.from(PNG_SIGNATURE).copy(bytes, 0);
  return bytes;
};

const newToken: () => string = (): string => {
  return (
    ObjectID.generate().toString().replace(/-/g, "") +
    ObjectID.generate().toString().replace(/-/g, "")
  );
};

interface StoredImage {
  id: ObjectID;
  token: string;
  url: string;
  bytes: Buffer;
}

interface HttpAnswer {
  status: number;
  body: Buffer;
}

const markdownOf: (image: StoredImage) => string = (
  image: StoredImage,
): string => {
  return `![screenshot.png](${image.url})`;
};

function get(data: {
  port: number;
  path: string;
  bearer?: string | undefined;
}): Promise<HttpAnswer> {
  return new Promise<HttpAnswer>(
    (resolve: (answer: HttpAnswer) => void, reject: (e: Error) => void) => {
      const request: http.ClientRequest = http.request(
        {
          host: "127.0.0.1",
          port: data.port,
          path: data.path,
          method: "GET",
          headers: data.bearer
            ? { authorization: `Bearer ${data.bearer}` }
            : {},
        },
        (response: http.IncomingMessage) => {
          const chunks: Array<Buffer> = [];

          response.on("data", (chunk: Buffer) => {
            chunks.push(chunk);
          });

          response.on("end", () => {
            resolve({
              status: response.statusCode || 0,
              body: Buffer.concat(chunks),
            });
          });
        },
      );

      request.on("error", reject);
      request.end();
    },
  );
}

/*
 * Counts the statements the database is sent while counting is on: the
 * measure of what a run costs that does not depend on the machine.
 */
class StatementCounter implements Logger {
  public counting: boolean = false;
  public statements: Array<string> = [];

  public logQuery(query: string): void {
    if (this.counting) {
      this.statements.push(query);
    }
  }

  public logQueryError(): void {}
  public logQuerySlow(): void {}
  public logSchemaBuild(): void {}
  public logMigration(): void {}
  public log(): void {}

  public start(): void {
    this.statements = [];
    this.counting = true;
  }

  public stop(): number {
    this.counting = false;
    return this.statements.length;
  }
}

// The buffers a plan read, cached or not, and how long it ran, from EXPLAIN's JSON.
interface PlanCost {
  buffers: number;
  milliseconds: number;
}

/*
 * The buffers of the node that did the most: a node counts its children's,
 * and a statement's CTE is a child of the node that reads it, or of none.
 */
const mostBuffersOf: (node: Record<string, unknown>) => number = (
  node: Record<string, unknown>,
): number => {
  const own: number =
    Number(node["Shared Hit Blocks"] || 0) +
    Number(node["Shared Read Blocks"] || 0);
  const children: Array<Record<string, unknown>> =
    (node["Plans"] as Array<Record<string, unknown>> | undefined) || [];

  return Math.max(
    own,
    ...children.map((child: Record<string, unknown>): number => {
      return mostBuffersOf(child);
    }),
  );
};

const readPlanCost: (explained: unknown) => PlanCost = (
  explained: unknown,
): PlanCost => {
  const rows: Array<Record<string, unknown>> = explained as Array<
    Record<string, unknown>
  >;
  const first: unknown = rows[0]?.["QUERY PLAN"];
  const document: Array<Record<string, unknown>> = (
    typeof first === "string" ? JSON.parse(first) : first
  ) as Array<Record<string, unknown>>;

  return {
    buffers: mostBuffersOf(document[0]!["Plan"] as Record<string, unknown>),
    milliseconds: Number(document[0]!["Execution Time"] || 0),
  };
};

describePostgres(
  "a rolling upgrade's records, recorded a day later, held to the records the person may read, against a migrated Postgres",
  () => {
    const schema: string = `shown_images_missed_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;

    const projectId: ObjectID = ObjectID.generate();
    const otherProjectId: ObjectID = ObjectID.generate();
    const busyProjectId: ObjectID = ObjectID.generate();
    const shownLabelId: ObjectID = ObjectID.generate();

    const counter: StatementCounter = new StatementCounter();
    const measurements: JSONObject = {};

    let database: DataSource;
    let server: http.Server;
    let port: number;

    // The people, by what they may read.
    const people: Dictionary<ObjectID> = {};
    // The images, by what shows them.
    const images: Dictionary<StoredImage> = {};
    // The records, by what they are.
    const records: Dictionary<ObjectID> = {};

    // When the Workers first ran the job: the upgrade, for the day's wait.
    let firstRunAt: Date;

    const insert: (
      table: string,
      row: Dictionary<unknown>,
    ) => Promise<void> = async (
      table: string,
      row: Dictionary<unknown>,
    ): Promise<void> => {
      const columns: Array<string> = Object.keys(row);

      await database.query(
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
          const value: unknown = row[column];

          if (value instanceof ObjectID) {
            return value.toString();
          }

          if (
            value &&
            typeof value === "object" &&
            !Buffer.isBuffer(value) &&
            !(value instanceof Date)
          ) {
            return JSON.stringify(value);
          }

          return value;
        }),
      );
    };

    const insertImage: (data: {
      key: string;
      projectId?: ObjectID;
      uploadedBy?: ObjectID;
      isDeleted?: boolean;
      fill: number;
    }) => Promise<StoredImage> = async (data: {
      key: string;
      projectId?: ObjectID;
      uploadedBy?: ObjectID;
      isDeleted?: boolean;
      fill: number;
    }): Promise<StoredImage> => {
      const id: ObjectID = ObjectID.generate();
      const token: string = newToken();
      const bytes: Buffer = png(data.fill);

      await insert("File", {
        _id: id,
        projectId: data.projectId || projectId,
        createdByUserId: data.uploadedBy || people["uploader"]!,
        name: `${data.key}.png`,
        slug: `file-${id.toString()}`,
        fileType: MimeType.png,
        file: bytes,
        imageAccessToken: token,
        isPublic: false,
        deletedAt: data.isDeleted ? new Date() : null,
        version: 1,
      });

      const image: StoredImage = {
        id: id,
        token: token,
        url: `${HOST}/file/image/access-token/${token}`,
        bytes: bytes,
      };

      images[data.key] = image;

      return image;
    };

    /*
     * An incident as a server writes its row: saved now, unless `savedAt`
     * says when. A server of the release before records nothing else.
     */
    const insertIncident: (data: {
      key: string;
      projectId?: ObjectID;
      description?: string;
      customFields?: JSONObject;
      labelIds?: Array<ObjectID>;
      isDeleted?: boolean;
      savedAt?: Date;
    }) => Promise<ObjectID> = async (data: {
      key: string;
      projectId?: ObjectID;
      description?: string;
      customFields?: JSONObject;
      labelIds?: Array<ObjectID>;
      isDeleted?: boolean;
      savedAt?: Date;
    }): Promise<ObjectID> => {
      const id: ObjectID = ObjectID.generate();

      await insert("Incident", {
        _id: id,
        projectId: data.projectId || projectId,
        title: `Incident ${data.key}`,
        slug: `incident-${id.toString()}`,
        currentIncidentStateId: ObjectID.generate(),
        incidentSeverityId: ObjectID.generate(),
        description: data.description || null,
        customFields: data.customFields || null,
        deletedAt: data.isDeleted ? new Date() : null,
        version: 1,
        ...(data.savedAt
          ? { createdAt: data.savedAt, updatedAt: data.savedAt }
          : {}),
      });

      for (const labelId of data.labelIds || []) {
        await insert("IncidentLabel", { incidentId: id, labelId: labelId });
      }

      records[data.key] = id;

      return id;
    };

    const insertNote: (data: {
      key: string;
      incidentKey: string;
      note: string;
      savedAt?: Date;
    }) => Promise<ObjectID> = async (data: {
      key: string;
      incidentKey: string;
      note: string;
      savedAt?: Date;
    }): Promise<ObjectID> => {
      const id: ObjectID = ObjectID.generate();

      await insert("IncidentInternalNote", {
        _id: id,
        projectId: projectId,
        incidentId: records[data.incidentKey]!,
        note: data.note,
        version: 1,
        ...(data.savedAt
          ? { createdAt: data.savedAt, updatedAt: data.savedAt }
          : {}),
      });

      records[data.key] = id;

      return id;
    };

    /*
     * An update as TypeORM writes one, the release before's included: the
     * columns set, "updatedAt" by the database's clock, the version.
     */
    const updateIncident: (
      key: string,
      set: Dictionary<unknown>,
    ) => Promise<void> = async (
      key: string,
      set: Dictionary<unknown>,
    ): Promise<void> => {
      const columns: Array<string> = Object.keys(set);

      await database.query(
        `UPDATE "${schema}"."Incident" SET ${columns
          .map((column: string, index: number): string => {
            return `"${column}" = $${index + 2}`;
          })
          .join(
            ", ",
          )}, "updatedAt" = CURRENT_TIMESTAMP, "version" = "version" + 1 WHERE "_id" = $1`,
        [
          records[key]!.toString(),
          ...columns.map((column: string): unknown => {
            const value: unknown = set[column];

            return value && typeof value === "object"
              ? JSON.stringify(value)
              : value;
          }),
        ],
      );
    };

    // A person who is a member of the project, through a team of their own.
    const addPerson: (data: {
      key: string;
      projectId?: ObjectID;
      permissions: Array<{
        permission: Permission;
        labelIds?: Array<ObjectID>;
      }>;
    }) => Promise<ObjectID> = async (data: {
      key: string;
      projectId?: ObjectID;
      permissions: Array<{
        permission: Permission;
        labelIds?: Array<ObjectID>;
      }>;
    }): Promise<ObjectID> => {
      const userId: ObjectID = ObjectID.generate();
      const teamId: ObjectID = ObjectID.generate();
      const teamProjectId: ObjectID = data.projectId || projectId;

      await insert("User", {
        _id: userId,
        name: `Person ${data.key}`,
        email: `${userId.toString()}@example.com`,
        slug: userId.toString(),
        version: 1,
      });
      await insert("Team", {
        _id: teamId,
        projectId: teamProjectId,
        name: `Team ${data.key}`,
        slug: teamId.toString(),
        version: 1,
      });
      await insert("TeamMember", {
        _id: ObjectID.generate(),
        projectId: teamProjectId,
        teamId: teamId,
        userId: userId,
        hasAcceptedInvitation: true,
        version: 1,
      });

      for (const row of data.permissions) {
        const permissionId: ObjectID = ObjectID.generate();

        await insert("TeamPermission", {
          _id: permissionId,
          projectId: teamProjectId,
          teamId: teamId,
          permission: row.permission,
          isBlockPermission: false,
          scope:
            row.labelIds && row.labelIds.length > 0
              ? PermissionScope.Labels
              : PermissionScope.All,
          version: 1,
        });

        for (const labelId of row.labelIds || []) {
          await insert("TeamPermissionLabel", {
            teamPermissionId: permissionId,
            labelId: labelId,
          });
        }
      }

      people[data.key] = userId;

      return userId;
    };

    // The image's address, asked for as this person (or by nobody).
    const ask: (
      imageKey: string,
      personKey?: string,
    ) => Promise<HttpAnswer> = async (
      imageKey: string,
      personKey?: string,
    ): Promise<HttpAnswer> => {
      // Each answer is decided from the database, not from an earlier one.
      ShownImageAccess.forget();

      return await get({
        port: port,
        path: `/file/image/access-token/${images[imageKey]!.token}`,
        bearer: personKey ? people[personKey]!.toString() : undefined,
      });
    };

    const expectServed: (answer: HttpAnswer, imageKey: string) => void = (
      answer: HttpAnswer,
      imageKey: string,
    ): void => {
      expect(answer.status).toBe(200);
      expect(answer.body.equals(images[imageKey]!.bytes)).toBe(true);
    };

    // Answered exactly as for an image that does not exist, with none of its bytes.
    const expectNotServed: (answer: HttpAnswer, imageKey: string) => void = (
      answer: HttpAnswer,
      imageKey: string,
    ): void => {
      expect(answer.status).toBe(404);
      expect(answer.body.toString("utf8")).toContain("File not found");
      expect(answer.body.includes(images[imageKey]!.bytes)).toBe(false);
    };

    // Who gets each image now: the person's key, or "-" for nobody signed in.
    const whoGets: (
      imageKey: string,
      personKeys: Array<string>,
    ) => Promise<Array<string>> = async (
      imageKey: string,
      personKeys: Array<string>,
    ): Promise<Array<string>> => {
      const served: Array<string> = [];

      for (const personKey of personKeys) {
        const answer: HttpAnswer = await ask(
          imageKey,
          personKey === "-" ? undefined : personKey,
        );

        if (answer.status === 200) {
          expectServed(answer, imageKey);
          served.push(personKey);
        } else {
          expectNotServed(answer, imageKey);
        }
      }

      return served;
    };

    const EVERYONE: Array<string> = [
      "-",
      "outsider",
      "monitorsOnly",
      "incidentReader",
      "noteReader",
      "labelled",
      "admin",
      "uploader",
    ];

    const shownImageRows: (imageKey: string) => Promise<Array<string>> = async (
      imageKey: string,
    ): Promise<Array<string>> => {
      const rows: Array<{ recordTableName: string; recordId: string }> =
        await database.query(
          `SELECT "recordTableName", "recordId" FROM "${schema}"."ShownImage" WHERE "fileId" = $1 ORDER BY "recordTableName", "recordId"`,
          [images[imageKey]!.id.toString()],
        );

      return rows.map(
        (row: { recordTableName: string; recordId: string }): string => {
          return `${row.recordTableName}:${row.recordId}`;
        },
      );
    };

    const countRows: (table: string) => Promise<number> = async (
      table: string,
    ): Promise<number> => {
      const rows: Array<{ count: number }> = await database.query(
        `SELECT count(*)::int AS "count" FROM "${schema}"."${table}"`,
      );

      return rows[0]!.count;
    };

    // A table's statement in a transaction of its own, as the Workers run it.
    const tableStatements: Array<string> = [];
    const runStatement: RecordMissedStatementRunner = async (data: {
      sql: string;
      params: Array<unknown>;
      statementTimeoutInMs: number;
      lockTimeoutInMs: number;
    }): Promise<Array<PostgresRow>> => {
      tableStatements.push(data.sql);

      const queryRunner: QueryRunner = database.createQueryRunner();
      await queryRunner.connect();

      try {
        return await ShownImagesMissedDuringUpgrade.runInTransaction(
          {
            query: async (
              sql: string,
              params?: Array<unknown>,
            ): Promise<Array<PostgresRow>> => {
              return (await queryRunner.query(
                sql,
                params,
              )) as Array<PostgresRow>;
            },
          },
          data,
        );
      } finally {
        await queryRunner.release();
      }
    };

    // One run of the job, as the Workers run it, at `now`.
    const runJob: (now: Date) => Promise<RecordMissedOutcome> = async (
      now: Date,
    ): Promise<RecordMissedOutcome> => {
      return await ShownImagesMissedDuringUpgrade.run({
        runner: database,
        now: now,
        runStatement: runStatement,
      });
    };

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["SHOWN_IMAGES_MISSED_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["SHOWN_IMAGES_MISSED_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["SHOWN_IMAGES_MISSED_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        synchronize: false,
        logging: ["query", "error"],
        logger: counter,
        extra: { options: `-c search_path=${schema},public` },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      for (const table of TABLES) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      getJestSpyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      getJestSpyOn(PostgresAppInstance, "getDataSource").mockReturnValue(
        database,
      );

      // The session token names the person; it is not a signed token here.
      getJestSpyOn(JSONWebToken, "decode").mockImplementation(((
        accessToken: string,
      ): JSONWebTokenData => {
        return {
          userId: new ObjectID(accessToken),
          isMasterAdmin: false,
          isGlobalLogin: true,
        } as JSONWebTokenData;
      }) as never);

      // Permissions are read from the tables every time: nothing is cached.
      getJestSpyOn(GlobalCache, "getJSONObject").mockResolvedValue(
        null as never,
      );
      getJestSpyOn(GlobalCache, "setJSON").mockResolvedValue(
        undefined as never,
      );
      getJestSpyOn(GlobalCache, "deleteKey").mockResolvedValue(
        undefined as never,
      );
      getJestSpyOn(RealtimeAccessChanges, "announce").mockReturnValue(
        undefined as never,
      );
      getJestSpyOn(UserService, "isUserBlocked").mockResolvedValue(
        false as never,
      );
      getJestSpyOn(UserService, "updateLastActive").mockResolvedValue(
        undefined as never,
      );
      getJestSpyOn(ProjectService, "updateLastActive").mockResolvedValue(
        undefined as never,
      );
      getJestSpyOn(ProjectService, "getRequireSsoForLogin").mockResolvedValue(
        false as never,
      );
      getJestSpyOn(
        GlobalConfigService,
        "getRequireSsoForLogin",
      ).mockResolvedValue(false as never);
      getJestSpyOn(
        DatabaseService.prototype,
        "onTriggerWorkflow",
      ).mockResolvedValue(undefined as never);
      getJestSpyOn(
        DatabaseService.prototype,
        "onTriggerRealtime",
      ).mockResolvedValue(undefined as never);

      // The services the records are read through, built before any read.
      expect(IncidentService).toBeTruthy();
      expect(IncidentInternalNoteService).toBeTruthy();
      expect(IncidentNoteTemplateService).toBeTruthy();

      for (const [id, name] of [
        [projectId, "Home project"],
        [otherProjectId, "Other project"],
        [busyProjectId, "Busy project"],
      ] as Array<[ObjectID, string]>) {
        await insert("Project", {
          _id: id,
          name: name,
          slug: id.toString(),
          version: 1,
        });
      }

      await insert("Label", {
        _id: shownLabelId,
        projectId: projectId,
        name: "Customer facing",
        slug: shownLabelId.toString(),
        color: "#000000",
        version: 1,
      });

      await addPerson({
        key: "monitorsOnly",
        permissions: [{ permission: Permission.ReadProjectMonitor }],
      });
      await addPerson({
        key: "incidentReader",
        permissions: [{ permission: Permission.ReadProjectIncident }],
      });
      await addPerson({
        key: "noteReader",
        permissions: [
          { permission: Permission.ReadProjectIncident },
          { permission: Permission.ReadIncidentInternalNote },
          { permission: Permission.ReadIncidentNoteTemplate },
        ],
      });
      await addPerson({
        key: "labelled",
        permissions: [
          {
            permission: Permission.ReadProjectIncident,
            labelIds: [shownLabelId],
          },
        ],
      });
      await addPerson({
        key: "admin",
        permissions: [{ permission: Permission.ProjectAdmin }],
      });
      // Uploads the images; reads only monitors, so never through a record.
      await addPerson({
        key: "uploader",
        permissions: [{ permission: Permission.ReadProjectMonitor }],
      });
      await addPerson({
        key: "outsider",
        projectId: otherProjectId,
        permissions: [{ permission: Permission.ProjectAdmin }],
      });

      await database.query(
        `INSERT INTO "${schema}"."IncidentCustomField" ("_id", "projectId", "name", "customFieldType", "version") VALUES ($1, $2, 'Customer impact', $3, 1), ($4, $2, 'Ticket link', $5, 1)`,
        [
          ObjectID.generate().toString(),
          projectId.toString(),
          CustomFieldType.Markdown,
          ObjectID.generate().toString(),
          CustomFieldType.Text,
        ],
      );

      let fill: number = 1;

      for (const key of [
        "beforeUpgrade",
        "pastedDuringRollout",
        "noteDuringRollout",
        "markdownField",
        "textField",
        "labelledIncident",
        "unlabelledIncident",
        "updatedDuringRollout",
        "editedOutDuringRollout",
        "templateDuringRollout",
        "templateUpdateDuringRollout",
        "hoursIntoRollout",
        "deletedDuringRollout",
        "neverSaved",
        "rollout18_1_0",
        "savedBeforeTheWindow",
      ]) {
        await insertImage({ key: key, fill: fill++ });
      }

      await insertImage({ key: "deletedFile", isDeleted: true, fill: fill++ });
      await insertImage({
        key: "theirs",
        projectId: otherProjectId,
        uploadedBy: people["outsider"]!,
        fill: fill++,
      });

      // Saved before the upgrade: the backfill reads it in.
      await insertIncident({
        key: "beforeUpgrade",
        description: `Saved on 18.0. ${markdownOf(images["beforeUpgrade"]!)}`,
        savedAt: new Date("2026-10-01T09:00:00.000Z"),
      });
      // Saved before the upgrade, shown again by a record updated during it.
      await insertIncident({
        key: "updatedDuringRollout",
        description: "Nothing pasted yet.",
        savedAt: new Date("2026-10-02T09:00:00.000Z"),
      });
      // Shows an image before the upgrade, which a server of 18.0 edits out during it.
      await insertIncident({
        key: "editedOutDuringRollout",
        description: markdownOf(images["editedOutDuringRollout"]!),
        savedAt: new Date("2026-10-03T09:00:00.000Z"),
      });

      // The upgrade's migration: the records already there, read in once.
      await database.query(BACKFILL_SHOWN_IMAGES_SQL);

      const app: express.Express = express();
      app.use(CookieParser());
      app.use(express.json());
      app.use(new FileAPI().getRouter());
      app.use(expressErrorHandler);

      server = http.createServer(app);

      await new Promise<void>((resolve: () => void) => {
        server.listen(0, "127.0.0.1", resolve);
      });

      port = (server.address() as AddressInfo).port;
    }, 180_000);

    beforeEach(() => {
      ShownImageAccess.forget();
    });

    afterAll(async () => {
      if (server) {
        await new Promise<void>((resolve: () => void) => {
          server.close(() => {
            resolve();
          });
        });
      }

      const measurementFile: string | undefined =
        process.env["SHOWN_IMAGES_MISSED_MEASUREMENT_FILE"];

      if (measurementFile) {
        fs.writeFileSync(
          measurementFile,
          JSON.stringify(measurements, null, 2) + "\n",
        );
      }

      jest.restoreAllMocks();

      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    describe("while the upgrade rolls out, servers of the release before save records as they always did", () => {
      test("the backfill read in what was saved before the upgrade", async () => {
        expect(await shownImageRows("beforeUpgrade")).toEqual([
          `Incident:${records["beforeUpgrade"]!.toString()}`,
        ]);
        expect(await whoGets("beforeUpgrade", EVERYONE)).toEqual([
          "incidentReader",
          "noteReader",
          "admin",
          "uploader",
        ]);
      });

      test("on the old code, a record saved after the backfill shows its new image to its uploader alone", async () => {
        // As a server of 18.0 writes them: rows, and no ShownImage.
        await insertIncident({
          key: "pastedDuringRollout",
          description: `Checkout answers 502. ${markdownOf(images["pastedDuringRollout"]!)}`,
          customFields: {
            "Customer impact": `Every checkout failed. ${markdownOf(images["markdownField"]!)}`,
            // A Text field holds an address too: it is not Markdown.
            "Ticket link": markdownOf(images["textField"]!),
          },
        });
        await insertNote({
          key: "noteDuringRollout",
          incidentKey: "pastedDuringRollout",
          note: `For us only. ${markdownOf(images["noteDuringRollout"]!)}`,
        });
        await insertIncident({
          key: "labelledIncident",
          description: markdownOf(images["labelledIncident"]!),
          labelIds: [shownLabelId],
        });
        await insertIncident({
          key: "unlabelledIncident",
          description: markdownOf(images["unlabelledIncident"]!),
        });
        // An image pasted into a record saved before the upgrade.
        await updateIncident("updatedDuringRollout", {
          description: `Now with a screenshot. ${markdownOf(images["updatedDuringRollout"]!)}`,
        });
        // An image a record showed, edited out of it: its row stays, and opens nothing.
        await updateIncident("editedOutDuringRollout", {
          description: "The screenshot was the wrong one.",
        });
        // Deleted during the rollout, with its image in it.
        await insertIncident({
          key: "deletedDuringRollout",
          description: markdownOf(images["deletedDuringRollout"]!),
          isDeleted: true,
        });
        // A deleted file's address, and another project's, copied in.
        await insertIncident({
          key: "deletedFile",
          description: markdownOf(images["deletedFile"]!),
        });
        await insertIncident({
          key: "copiedTheirs",
          description: markdownOf(images["theirs"]!),
        });

        for (const key of [
          "pastedDuringRollout",
          "markdownField",
          "textField",
          "noteDuringRollout",
          "labelledIncident",
          "unlabelledIncident",
          "updatedDuringRollout",
          "deletedDuringRollout",
        ]) {
          expect([key, await shownImageRows(key)]).toEqual([key, []]);
          expect([key, await whoGets(key, EVERYONE)]).toEqual([
            key,
            ["uploader"],
          ]);
        }
      });

      test("through DatabaseService as the release before has it, with nothing to record what a write shows", async () => {
        // The release before has no ShownImages: its writes record nothing.
        const afterCreate: SpyInstance<typeof ShownImages.afterCreate> = jest
          .spyOn(ShownImages, "afterCreate")
          .mockResolvedValue(undefined);
        const afterUpdate: SpyInstance<typeof ShownImages.afterUpdate> = jest
          .spyOn(ShownImages, "afterUpdate")
          .mockResolvedValue(undefined);

        try {
          const template: IncidentNoteTemplate = new IncidentNoteTemplate();
          template.projectId = projectId;
          template.templateName = "Customer update";
          template.templateDescription = "What we tell customers";
          template.note = `Here is the graph. ${markdownOf(images["templateDuringRollout"]!)}`;

          const created: IncidentNoteTemplate =
            await IncidentNoteTemplateService.create({
              data: template,
              props: { isRoot: true },
            });

          records["templateDuringRollout"] = created.id!;

          await IncidentNoteTemplateService.updateOneById({
            id: created.id!,
            data: {
              note: `Here is the graph, and the fix. ${markdownOf(images["templateDuringRollout"]!)} ${markdownOf(images["templateUpdateDuringRollout"]!)}`,
            },
            props: { isRoot: true },
          });

          // The writes went where this release records them, and recorded nothing.
          expect(afterCreate).toHaveBeenCalledTimes(1);
          expect(afterUpdate).toHaveBeenCalledTimes(1);
        } finally {
          afterCreate.mockRestore();
          afterUpdate.mockRestore();
        }

        for (const key of [
          "templateDuringRollout",
          "templateUpdateDuringRollout",
        ]) {
          expect([key, await shownImageRows(key)]).toEqual([key, []]);
          expect([key, await whoGets(key, ["noteReader", "uploader"])]).toEqual(
            [key, ["uploader"]],
          );
        }
      });
    });

    describe("the job: a day after its first run, every record saved since then is read again", () => {
      test("its first run records when it ran, and records no image", async () => {
        firstRunAt = new Date();

        counter.start();
        expect(await runJob(firstRunAt)).toBe(RecordMissedOutcome.Waiting);
        const statements: Array<string> = [...counter.statements];
        counter.stop();

        expect(tableStatements).toEqual([]);
        // One read of its markers, and the first run recorded.
        expect(
          statements.filter((statement: string): boolean => {
            return statement.includes('"ShownImage"');
          }),
        ).toEqual([]);

        const markers: Array<{ name: string }> = await database.query(
          `SELECT "name" FROM "${schema}"."DataMigrations" ORDER BY "name"`,
        );
        expect(
          markers.map((row: { name: string }): string => {
            return row.name;
          }),
        ).toEqual([FIRST_RUN_MARKER]);

        expect(
          await whoGets("pastedDuringRollout", ["incidentReader"]),
        ).toEqual([]);
      });

      test("hours into the rollout, a pod of the release before is still saving, and a run then records nothing", async () => {
        // As a Helm rollout that replaces a pod at a time saves on an old one.
        await insertIncident({
          key: "hoursIntoRollout",
          description: `Saved on a pod of 18.0, hours in. ${markdownOf(images["hoursIntoRollout"]!)}`,
        });

        for (const hours of [1, 6, 23]) {
          expect(
            await runJob(new Date(firstRunAt.getTime() + hours * HOUR_IN_MS)),
          ).toBe(RecordMissedOutcome.Waiting);
        }

        expect(tableStatements).toEqual([]);
        expect(await shownImageRows("hoursIntoRollout")).toEqual([]);
        expect(await whoGets("hoursIntoRollout", ["incidentReader"])).toEqual(
          [],
        );
      });

      test("a day after, it reads each table once and records each record's images", async () => {
        const rowsBefore: number = await countRows("ShownImage");

        expect(
          await runJob(new Date(firstRunAt.getTime() + DAY_IN_MS + 60 * 1000)),
        ).toBe(RecordMissedOutcome.Recorded);

        // One statement a table the backfill read, each read once.
        expect(tableStatements).toHaveLength(SHOWN_IMAGE_SOURCES.length);
        for (const source of SHOWN_IMAGE_SOURCES) {
          expect(
            tableStatements.filter((sql: string): boolean => {
              return sql.includes(`FROM "${source.table}" WHERE`);
            }),
          ).toHaveLength(1);
        }

        expect(await shownImageRows("pastedDuringRollout")).toEqual([
          `Incident:${records["pastedDuringRollout"]!.toString()}`,
        ]);
        expect(await shownImageRows("noteDuringRollout")).toEqual([
          `IncidentInternalNote:${records["noteDuringRollout"]!.toString()}`,
        ]);
        expect(await shownImageRows("updatedDuringRollout")).toEqual([
          `Incident:${records["updatedDuringRollout"]!.toString()}`,
        ]);
        expect(await shownImageRows("hoursIntoRollout")).toEqual([
          `Incident:${records["hoursIntoRollout"]!.toString()}`,
        ]);
        expect(await shownImageRows("templateDuringRollout")).toEqual([
          `IncidentNoteTemplate:${records["templateDuringRollout"]!.toString()}`,
        ]);
        expect(await shownImageRows("templateUpdateDuringRollout")).toEqual([
          `IncidentNoteTemplate:${records["templateDuringRollout"]!.toString()}`,
        ]);
        // Custom fields are read whole, as the backfill reads them: decided by what is Markdown.
        expect(await shownImageRows("markdownField")).toEqual([
          `Incident:${records["pastedDuringRollout"]!.toString()}`,
        ]);
        expect(await shownImageRows("textField")).toEqual([
          `Incident:${records["pastedDuringRollout"]!.toString()}`,
        ]);

        // The records it recorded, and the ones saved before them, each once.
        expect((await countRows("ShownImage")) - rowsBefore).toBe(10);
      });

      test("the image is served to the people who may read the record, and to them alone", async () => {
        expect(await whoGets("pastedDuringRollout", EVERYONE)).toEqual([
          "incidentReader",
          "noteReader",
          "admin",
          "uploader",
        ]);
        expect(await whoGets("hoursIntoRollout", EVERYONE)).toEqual([
          "incidentReader",
          "noteReader",
          "admin",
          "uploader",
        ]);
        expect(await whoGets("updatedDuringRollout", EVERYONE)).toEqual([
          "incidentReader",
          "noteReader",
          "admin",
          "uploader",
        ]);
        expect(await whoGets("markdownField", EVERYONE)).toEqual([
          "incidentReader",
          "noteReader",
          "admin",
          "uploader",
        ]);
      });

      test("a note's image to those who may read the note, a template's to those who may read templates", async () => {
        expect(await whoGets("noteDuringRollout", EVERYONE)).toEqual([
          "noteReader",
          "admin",
          "uploader",
        ]);
        expect(await whoGets("templateDuringRollout", EVERYONE)).toEqual([
          "noteReader",
          "admin",
          "uploader",
        ]);
        expect(await whoGets("templateUpdateDuringRollout", EVERYONE)).toEqual([
          "noteReader",
          "admin",
          "uploader",
        ]);
      });

      test("a member limited to a label gets an image of an incident carrying it, not of one without", async () => {
        expect(await whoGets("labelledIncident", ["labelled"])).toEqual([
          "labelled",
        ]);
        expect(await whoGets("unlabelledIncident", ["labelled"])).toEqual([]);
        expect(
          await whoGets("unlabelledIncident", ["incidentReader", "admin"]),
        ).toEqual(["incidentReader", "admin"]);
      });

      test("an image only a Text custom field names is recorded, and opens for nobody but its uploader", async () => {
        expect(await whoGets("textField", EVERYONE)).toEqual(["uploader"]);
      });

      test("an image a record no longer shows opens for nobody but its uploader, not even an admin", async () => {
        // The backfill's row stays; the job writes none for a record that no longer shows it.
        expect(await shownImageRows("editedOutDuringRollout")).toEqual([
          `Incident:${records["editedOutDuringRollout"]!.toString()}`,
        ]);
        expect(await whoGets("editedOutDuringRollout", EVERYONE)).toEqual([
          "uploader",
        ]);
      });

      test("nothing for a deleted record, a deleted file or another project's image, and they are refused still", async () => {
        expect(await shownImageRows("deletedDuringRollout")).toEqual([]);
        expect(await shownImageRows("deletedFile")).toEqual([]);
        expect(await shownImageRows("theirs")).toEqual([]);

        expect(await whoGets("deletedDuringRollout", EVERYONE)).toEqual([
          "uploader",
        ]);
        expect(await whoGets("deletedFile", EVERYONE)).toEqual([]);
        // Another project's image, to our members: none of them.
        expect(
          await whoGets("theirs", ["incidentReader", "admin", "uploader"]),
        ).toEqual([]);
      });

      test("an image no record shows opens for the person who added it, and nobody else", async () => {
        expect(await shownImageRows("neverSaved")).toEqual([]);
        expect(await whoGets("neverSaved", EVERYONE)).toEqual(["uploader"]);
      });

      test("every run after is one read of its markers, and records nothing", async () => {
        const rowsBefore: number = await countRows("ShownImage");
        tableStatements.length = 0;

        for (const days of [2, 3, 60]) {
          counter.start();
          expect(
            await runJob(new Date(firstRunAt.getTime() + days * DAY_IN_MS)),
          ).toBe(RecordMissedOutcome.AlreadyRecorded);
          expect(counter.stop()).toBe(1);
        }

        expect(tableStatements).toEqual([]);
        expect(await countRows("ShownImage")).toBe(rowsBefore);

        const markers: Array<{ name: string }> = await database.query(
          `SELECT "name" FROM "${schema}"."DataMigrations" WHERE "name" = ANY($1::text[])`,
          [[RECORDED_MARKER, getTableMarkerName("Incident")]],
        );
        expect(markers).toHaveLength(2);
      });
    });

    describe("an install that upgraded to 18.1.0 before the job existed", () => {
      test("has the records saved during that rollout read again a day after this upgrade, and none saved before the window", async () => {
        // Saved by a server of 18.0 during the rollout to 18.1.0: days before this upgrade.
        await insertIncident({
          key: "rollout18_1_0",
          description: markdownOf(images["rollout18_1_0"]!),
          savedAt: new Date(SAVED_SINCE.getTime() + 8 * DAY_IN_MS),
        });
        // A record saved before ShownImage was ever recorded is not read.
        await insertIncident({
          key: "savedBeforeTheWindow",
          description: markdownOf(images["savedBeforeTheWindow"]!),
          savedAt: new Date(SAVED_SINCE.getTime() - DAY_IN_MS),
        });

        // This upgrade: the job runs for the first time.
        await database.query(
          `DELETE FROM "${schema}"."DataMigrations" WHERE "name" LIKE 'ShownImages:%'`,
        );
        tableStatements.length = 0;
        const upgradedAt: Date = new Date();

        expect(await runJob(upgradedAt)).toBe(RecordMissedOutcome.Waiting);
        expect(await whoGets("rollout18_1_0", ["incidentReader"])).toEqual([]);

        expect(await runJob(new Date(upgradedAt.getTime() + DAY_IN_MS))).toBe(
          RecordMissedOutcome.Recorded,
        );

        expect(await shownImageRows("rollout18_1_0")).toEqual([
          `Incident:${records["rollout18_1_0"]!.toString()}`,
        ]);
        expect(await whoGets("rollout18_1_0", EVERYONE)).toEqual([
          "incidentReader",
          "noteReader",
          "admin",
          "uploader",
        ]);

        expect(await shownImageRows("savedBeforeTheWindow")).toEqual([]);
        expect(
          await whoGets("savedBeforeTheWindow", ["incidentReader"]),
        ).toEqual([]);
      });
    });

    describe("what it costs on a big install", () => {
      // The busy project's incidents and notes saved since the window that name one of its images.
      let expectedMissed: number = 0;

      beforeAll(async () => {
        // Its images: twenty, one deleted.
        await database.query(
          `INSERT INTO "${schema}"."File" ("_id", "projectId", "name", "slug", "fileType", "file", "imageAccessToken", "isPublic", "version", "deletedAt")
           SELECT gen_random_uuid(), $1, 'image.png', 'busy-file-' || f, 'image/png', '\\x89504e47'::bytea,
                  md5('busy-a-' || f) || md5('busy-b-' || f), false, 1,
                  CASE WHEN f = 20 THEN now() ELSE NULL END
           FROM generate_series(1, 20) AS f`,
          [busyProjectId.toString()],
        );

        /*
         * Texts that do not compress: a fifth of them some 2.6 KB, kept out
         * of line, as long descriptions and notes are.
         */
        // In the schema, not a session's: each statement may run on another connection.
        await database.query(
          `CREATE TABLE "${schema}"."busyTexts" AS
           SELECT i, (SELECT string_agg(md5('text-' || i || '-' || j), ' ') FROM generate_series(1, CASE WHEN i % 5 = 0 THEN 80 ELSE 12 END) AS j) AS "text"
           FROM generate_series(1, 1000) AS i`,
        );

        /*
         * A hundredth name one of the project's images; a thirty-third were
         * saved since the window, the rest before it, as an install that
         * upgrades within weeks of the release has them.
         */
        await database.query(
          `INSERT INTO "${schema}"."Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "description", "version", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), $1, 'Incident ' || g, 'busy-incident-' || g, gen_random_uuid(), gen_random_uuid(),
                  t."text" || CASE WHEN g % 100 = 0 THEN ' ![screenshot](${HOST}/file/image/access-token/' || md5('busy-a-' || (1 + g % 20)) || md5('busy-b-' || (1 + g % 20)) || ')' ELSE '' END,
                  1,
                  timestamptz '2026-01-01' + (g::double precision / $2::int) * interval '300 days',
                  CASE WHEN g % 33 = 0 THEN now() ELSE timestamptz '2026-01-01' + (g::double precision / $2::int) * interval '300 days' END
           FROM generate_series(1, $2::int) AS g
           JOIN "${schema}"."busyTexts" AS t ON t.i = 1 + (g % 1000)`,
          [busyProjectId.toString(), SCALE_INCIDENTS],
        );

        const someIncident: Array<{ _id: string }> = await database.query(
          `SELECT "_id" FROM "${schema}"."Incident" WHERE "projectId" = $1 LIMIT 1`,
          [busyProjectId.toString()],
        );

        await database.query(
          `INSERT INTO "${schema}"."IncidentInternalNote" ("_id", "projectId", "incidentId", "note", "version", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), $1, $3, t."text" || CASE WHEN g % 100 = 0 THEN ' ![graph](${HOST}/file/image/access-token/' || md5('busy-a-' || (1 + g % 20)) || md5('busy-b-' || (1 + g % 20)) || ')' ELSE '' END,
                  1,
                  timestamptz '2026-01-01' + (g::double precision / $2::int) * interval '300 days',
                  CASE WHEN g % 33 = 0 THEN now() ELSE timestamptz '2026-01-01' + (g::double precision / $2::int) * interval '300 days' END
           FROM generate_series(1, ($2::int / 2)) AS g
           JOIN "${schema}"."busyTexts" AS t ON t.i = 1 + (g % 1000)`,
          [busyProjectId.toString(), SCALE_INCIDENTS, someIncident[0]!._id],
        );

        await database.query(`ANALYZE "${schema}"."Incident"`);
        await database.query(`ANALYZE "${schema}"."IncidentInternalNote"`);
        await database.query(`ANALYZE "${schema}"."File"`);

        // What the old servers left unrecorded: saved since the window, an image of its project not deleted.
        const missed: Array<{ count: number }> = await database.query(
          `SELECT
             (SELECT count(*) FROM "${schema}"."Incident" i WHERE i."projectId" = $1 AND i."updatedAt" >= $2 AND (SELECT f."deletedAt" FROM "${schema}"."File" f WHERE i."description" LIKE '%' || f."imageAccessToken" || '%') IS NULL AND i."description" LIKE '%/file/image/access-token/%')
           + (SELECT count(*) FROM "${schema}"."IncidentInternalNote" n WHERE n."projectId" = $1 AND n."updatedAt" >= $2 AND (SELECT f."deletedAt" FROM "${schema}"."File" f WHERE n."note" LIKE '%' || f."imageAccessToken" || '%') IS NULL AND n."note" LIKE '%/file/image/access-token/%') AS "count"`,
          [busyProjectId.toString(), SAVED_SINCE.toISOString()],
        );
        expectedMissed = Number(missed[0]!.count);

        measurements["incidents"] = SCALE_INCIDENTS;
        measurements["notes"] = Math.floor(SCALE_INCIDENTS / 2);
        measurements["missedByOldServers"] = expectedMissed;
      }, 900_000);

      test("the job records exactly what the servers of the release before left out, one statement a table", async () => {
        expect(expectedMissed).toBeGreaterThan(0);

        await database.query(
          `DELETE FROM "${schema}"."DataMigrations" WHERE "name" LIKE 'ShownImages:%'`,
        );
        tableStatements.length = 0;

        const rowsBefore: number = await countRows("ShownImage");
        const upgradedAt: Date = new Date();

        expect(await runJob(upgradedAt)).toBe(RecordMissedOutcome.Waiting);

        const startedAt: number = Date.now();
        expect(await runJob(new Date(upgradedAt.getTime() + DAY_IN_MS))).toBe(
          RecordMissedOutcome.Recorded,
        );
        measurements["jobPassMilliseconds"] = Date.now() - startedAt;

        expect(tableStatements).toHaveLength(SHOWN_IMAGE_SOURCES.length);
        expect((await countRows("ShownImage")) - rowsBefore).toBe(
          expectedMissed,
        );
      }, 900_000);

      test("a table's read costs a fraction of the backfill's: the text of only the records saved since the window is read", async () => {
        const incident: ShownImageSource = SHOWN_IMAGE_SOURCES.find(
          (source: ShownImageSource): boolean => {
            return source.table === "Incident";
          },
        )!;

        // The backfill's statement, for the incidents alone.
        const backfillIncidents: string = BACKFILL_SHOWN_IMAGES_SQL.replace(
          SHOWN_IMAGE_SOURCES.map(getShownImageSourceSql).join(" UNION ALL "),
          getShownImageSourceSql(incident),
        );
        expect(backfillIncidents).not.toBe(BACKFILL_SHOWN_IMAGES_SQL);

        const explain: (
          sql: string,
          params: Array<unknown>,
        ) => Promise<PlanCost> = async (
          sql: string,
          params: Array<unknown>,
        ): Promise<PlanCost> => {
          const queryRunner: QueryRunner = database.createQueryRunner();
          await queryRunner.connect();

          try {
            // Run, and rolled back: what it writes is not kept.
            await queryRunner.startTransaction();

            // The table's pages warm, so both read the same cache.
            await queryRunner.query(
              `SELECT count(*) FROM "${schema}"."Incident"`,
            );

            const cost: PlanCost = readPlanCost(
              await queryRunner.query(
                `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) ${sql}`,
                params,
              ),
            );

            await queryRunner.rollbackTransaction();

            return cost;
          } finally {
            await queryRunner.release();
          }
        };

        const backfill: PlanCost = await explain(backfillIncidents, []);
        const catchUp: PlanCost = await explain(
          ShownImagesMissedDuringUpgrade.getRecordMissedSql(incident),
          [SAVED_SINCE.toISOString()],
        );

        measurements["backfillIncidentsBuffers"] = backfill.buffers;
        measurements["backfillIncidentsMilliseconds"] = backfill.milliseconds;
        measurements["jobIncidentsBuffers"] = catchUp.buffers;
        measurements["jobIncidentsMilliseconds"] = catchUp.milliseconds;

        /*
         * Every row's text, the long ones out of line, against each row once
         * and the text of a thirty-third: a third of the backfill's reads at
         * most, whatever the machine.
         */
        expect(catchUp.buffers).toBeGreaterThan(0);
        expect(catchUp.buffers * 3).toBeLessThan(backfill.buffers);
      }, 900_000);

      test("for comparison: the backfill's statement over every table, as the upgrade ran it", async () => {
        const queryRunner: QueryRunner = database.createQueryRunner();
        await queryRunner.connect();

        try {
          await queryRunner.startTransaction();

          const startedAt: number = Date.now();
          await queryRunner.query(BACKFILL_SHOWN_IMAGES_SQL);
          measurements["backfillAllTablesMilliseconds"] =
            Date.now() - startedAt;

          await queryRunner.rollbackTransaction();
        } finally {
          await queryRunner.release();
        }

        expect(measurements["backfillAllTablesMilliseconds"]).toBeDefined();
      }, 900_000);
    });
  },
);
