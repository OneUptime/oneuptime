import { mockRouter } from "./Helpers";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource, Logger, QueryRunner } from "typeorm";

/*
 * A LIST AND ITS COUNT, READ AT ONCE, AGAINST A MIGRATED POSTGRES (#12193).
 *
 * A private incident's timeline, a private alert's notes, the texts sent
 * about either, a person's own AI chats: each list is a page of rows and how
 * many there are (POST /<path>/get-list), narrowed alike by the service's
 * read hook and its countBy, so BaseAPI reads the two at the same time.
 * Through BaseAPI, the production services, the permission layer, the query
 * serializer and TypeORM:
 *
 *   - with the table locked, the page and the count both wait on the lock
 *     at the same time - two statements on two connections - where a
 *     service that does not say so sends its count only once its page is
 *     read;
 *   - each reader's page and count agree, and hold what the reader may see:
 *     a member sees no private record they do not own, an owner (directly
 *     or through a team) sees theirs, an admin sees all; a person's chats
 *     are their own;
 *   - the count carries the privacy filter once.
 *
 * Opt in with RUN_POSTGRES_PARALLEL_LIST_COUNT_TESTS=true against a database
 * the registered migrations have been applied to
 * (PARALLEL_LIST_COUNT_TEST_DATABASE_HOST, _PORT, _NAME; DATABASE_USERNAME /
 * DATABASE_PASSWORD). The tables it reads are copied from public into a
 * schema of its own, every row is synthetic, and the schema is dropped
 * afterwards. CI runs it in .github/workflows/postgres-schema-drift.yaml.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_PARALLEL_LIST_COUNT_TESTS"] === "true"
    ? describe
    : describe.skip;

jest.mock("../../../Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    IsBillingEnabled: false,
  };
});

jest.mock("../../../Server/Utils/Express", () => {
  return {
    __esModule: true,
    default: {
      getRouter: () => {
        return mockRouter;
      },
    },
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendEmptySuccessResponse: jest.fn(),
      sendJsonObjectResponse: jest.fn(),
      sendEntityResponse: jest.fn(),
      sendEntityArrayResponse: jest.fn(),
      sendErrorResponse: jest.fn(),
    },
  };
});

// The data source below is built here; the app's own needs no migrations.
jest.mock("../../../Server/Infrastructure/Postgres/DataSourceOptions", () => {
  return {};
});

jest.mock("../../../Server/Utils/Logger");

import BaseAPI from "../../../Server/API/BaseAPI";
import CommonAPI from "../../../Server/API/CommonAPI";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import AIConversationService from "../../../Server/Services/AIConversationService";
import AlertInternalNoteService from "../../../Server/Services/AlertInternalNoteService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import IncidentStateTimelineService from "../../../Server/Services/IncidentStateTimelineService";
import SmsLogService from "../../../Server/Services/SmsLogService";
import { ExpressRequest, ExpressResponse } from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import Entities from "../../../Models/DatabaseModels/Index";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import JSONFunctions from "../../../Types/JSONFunctions";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";
import PositiveNumber from "../../../Types/PositiveNumber";
import UserType from "../../../Types/UserType";

// Copying the tables and waiting on locks takes a while on a busy database.
jest.setTimeout(10 * 60 * 1000);

// The tables the lists here read; every other table is read from public.
const TABLES: Array<string> = [
  "Incident",
  "IncidentOwnerUser",
  "IncidentOwnerTeam",
  "IncidentStateTimeline",
  "Alert",
  "AlertOwnerUser",
  "AlertOwnerTeam",
  "AlertInternalNote",
  "TeamMember",
  "SmsLog",
  "AIConversation",
];

// The longest a read is waited for at a lock.
const LOCK_WAIT_MS: number = 30_000;

// How long a count that is not coming is waited for.
const NO_COUNT_WAIT_MS: number = 1_500;

const COUNT_STATEMENT: RegExp = /^\s*SELECT\s+COUNT\(/i;

// Statements that open, close or name a transaction, not kept.
const TRANSACTION_CONTROL: RegExp =
  /^\s*(START TRANSACTION|BEGIN|COMMIT|ROLLBACK|SAVEPOINT|RELEASE SAVEPOINT|SET )/i;

// Every statement the DataSource runs while keeping is on.
class StatementLog implements Logger {
  public statements: Array<string> = [];
  public isKeeping: boolean = false;

  public logQuery(
    query: string,
    _parameters?: Array<unknown>,
    _queryRunner?: QueryRunner,
  ): void {
    if (this.isKeeping && !TRANSACTION_CONTROL.test(query)) {
      this.statements.push(query);
    }
  }

  public logQueryError(): void {}
  public logQuerySlow(): void {}
  public logSchemaBuild(): void {}
  public logMigration(): void {}
  public log(): void {}
}

type AnyService = DatabaseService<BaseModel>;

function asService(service: unknown): AnyService {
  return service as AnyService;
}

function readerProps(data: {
  projectId: ObjectID;
  userId: ObjectID;
  permission: Permission;
}): DatabaseCommonInteractionProps {
  return {
    userId: data.userId,
    userType: UserType.User,
    tenantId: data.projectId,
    userTenantAccessPermission: {
      [data.projectId.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: data.projectId,
        permissions: [
          {
            _type: "UserPermission",
            permission: data.permission,
            labelIds: [],
            isBlockPermission: false,
          } as UserPermission,
        ],
      },
    },
  };
}

function sleep(milliseconds: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, milliseconds);
  });
}

// What a list answered: its rows' ids, sorted, and its count.
interface Listed {
  ids: Array<string>;
  count: number;
}

// The readers of the fixture below.
type Reader = "member" | "owner" | "teamOwner" | "admin";

interface Family {
  name: string;
  table: string;
  service: AnyService;
  // The ids each reader's list holds.
  expected: (reader: Reader) => Array<string>;
}

describePostgres(
  "a list and its count, read at once, against a migrated Postgres (#12193)",
  () => {
    const schema: string = `parallel_list_count_${Date.now()}`;
    const applicationName: string = `${schema}_reads`;
    const statementLog: StatementLog = new StatementLog();
    let database: DataSource;

    const projectId: ObjectID = ObjectID.generate();
    const teamId: ObjectID = ObjectID.generate();

    // A member who owns nothing; an owner of the private incident; a member of the team owning the private alert; an admin.
    const people: Record<Reader, ObjectID> = {
      member: ObjectID.generate(),
      owner: ObjectID.generate(),
      teamOwner: ObjectID.generate(),
      admin: ObjectID.generate(),
    };

    const publicIncidentId: ObjectID = ObjectID.generate();
    const privateIncidentId: ObjectID = ObjectID.generate();
    const publicAlertId: ObjectID = ObjectID.generate();
    const privateAlertId: ObjectID = ObjectID.generate();

    // Each table's rows, by what they name.
    const rows: Record<string, Record<string, Array<string>>> = {};

    let caller: DatabaseCommonInteractionProps;

    const propsOf: (reader: Reader) => DatabaseCommonInteractionProps = (
      reader: Reader,
    ): DatabaseCommonInteractionProps => {
      return readerProps({
        projectId,
        userId: people[reader],
        permission:
          reader === "admin"
            ? Permission.ProjectAdmin
            : Permission.ProjectMember,
      });
    };

    const insert: (
      table: string,
      row: Record<string, unknown>,
    ) => Promise<string> = async (
      table: string,
      row: Record<string, unknown>,
    ): Promise<string> => {
      const id: string = ObjectID.generate().toString();
      const record: Record<string, unknown> = {
        _id: id,
        projectId: projectId.toString(),
        version: 1,
        ...row,
      };
      const columns: Array<string> = Object.keys(record);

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
          const value: unknown = record[column];
          return value instanceof ObjectID ? value.toString() : value;
        }),
      );

      return id;
    };

    const seed: (
      table: string,
      named: string,
      count: number,
      row: Record<string, unknown>,
    ) => Promise<void> = async (
      table: string,
      named: string,
      count: number,
      row: Record<string, unknown>,
    ): Promise<void> => {
      rows[table] = rows[table] || {};
      rows[table]![named] = rows[table]![named] || [];

      for (let index: number = 0; index < count; index++) {
        rows[table]![named]!.push(await insert(table, row));
      }
    };

    const rowsOf: (table: string, ...named: Array<string>) => Array<string> = (
      table: string,
      ...named: Array<string>
    ): Array<string> => {
      return named
        .flatMap((each: string): Array<string> => {
          return rows[table]?.[each] || [];
        })
        .sort();
    };

    const FAMILIES: Array<Family> = [
      {
        name: "a private incident's timeline",
        table: "IncidentStateTimeline",
        service: asService(IncidentStateTimelineService),
        expected: (reader: Reader): Array<string> => {
          return reader === "owner" || reader === "admin"
            ? rowsOf("IncidentStateTimeline", "public", "private")
            : rowsOf("IncidentStateTimeline", "public");
        },
      },
      {
        name: "a private alert's notes",
        table: "AlertInternalNote",
        service: asService(AlertInternalNoteService),
        expected: (reader: Reader): Array<string> => {
          return reader === "teamOwner" || reader === "admin"
            ? rowsOf("AlertInternalNote", "public", "private")
            : rowsOf("AlertInternalNote", "public");
        },
      },
      {
        name: "the texts sent about an incident or an alert",
        table: "SmsLog",
        service: asService(SmsLogService),
        expected: (reader: Reader): Array<string> => {
          const seen: Array<string> = ["publicIncident", "nothing"];

          if (reader === "owner" || reader === "admin") {
            seen.push("privateIncident");
          }

          if (reader === "teamOwner" || reader === "admin") {
            seen.push("privateAlert");
          }

          return rowsOf("SmsLog", ...seen);
        },
      },
      {
        name: "a person's own AI chats",
        table: "AIConversation",
        service: asService(AIConversationService),
        expected: (reader: Reader): Array<string> => {
          return rowsOf("AIConversation", reader);
        },
      },
    ];

    // The family's list, read as `reader` through BaseAPI.
    const list: (family: Family, reader: Reader) => Promise<Listed> = async (
      family: Family,
      reader: Reader,
    ): Promise<Listed> => {
      caller = propsOf(reader);

      const sent: jest.Mock = jest.mocked(
        Response.sendEntityArrayResponse,
      ) as unknown as jest.Mock;
      const before: number = sent.mock.calls.length;

      await new BaseAPI<BaseModel, AnyService>(
        family.service.modelType,
        family.service,
      ).getList(
        {
          params: {},
          query: {},
          body: {
            query: JSONFunctions.serialize({} as JSONObject),
            select: JSONFunctions.serialize({ _id: true } as JSONObject),
            limit: 50,
            skip: 0,
          },
          headers: {},
        } as unknown as ExpressRequest,
        {
          status: jest.fn().mockReturnThis(),
          json: jest.fn().mockReturnThis(),
          send: jest.fn().mockReturnThis(),
        } as unknown as ExpressResponse,
      );

      const call: Array<unknown> | undefined = sent.mock.calls[before] as
        | Array<unknown>
        | undefined;

      if (!call) {
        throw new Error(`The ${family.table} list answered nothing.`);
      }

      return {
        ids: (call[2] as Array<BaseModel>)
          .map((model: BaseModel): string => {
            return model.id!.toString();
          })
          .sort(),
        count: (call[3] as PositiveNumber).toNumber(),
      };
    };

    // The statements of this suite's connections waiting on a lock on `table`.
    const waitingOn: (table: string) => Promise<Array<string>> = async (
      table: string,
    ): Promise<Array<string>> => {
      const waiting: Array<{ query: string }> = await database.query(
        `SELECT query FROM pg_stat_activity
          WHERE application_name = $1
            AND wait_event_type = 'Lock'
            AND query LIKE $2`,
        [applicationName, `%"${table}"%`],
      );

      return waiting.map((row: { query: string }): string => {
        return row.query;
      });
    };

    // Polls `waitingOn` until `isDone` says so, or `milliseconds` pass.
    const waitFor: (
      table: string,
      isDone: (waiting: Array<string>) => boolean,
      milliseconds: number,
    ) => Promise<Array<string>> = async (
      table: string,
      isDone: (waiting: Array<string>) => boolean,
      milliseconds: number,
    ): Promise<Array<string>> => {
      const until: number = Date.now() + milliseconds;
      let waiting: Array<string> = await waitingOn(table);

      while (!isDone(waiting) && Date.now() < until) {
        await sleep(50);
        waiting = await waitingOn(table);
      }

      return waiting;
    };

    /*
     * Reads the family's list as `reader` with its table locked, calls
     * `whileLocked` with the list's reads waiting on the lock, then lets
     * them go.
     */
    const listWhileLocked: (
      family: Family,
      reader: Reader,
      whileLocked: () => Promise<void>,
    ) => Promise<Listed> = async (
      family: Family,
      reader: Reader,
      whileLocked: () => Promise<void>,
    ): Promise<Listed> => {
      const locker: QueryRunner = database.createQueryRunner();
      await locker.connect();
      await locker.startTransaction();

      let listing: Promise<Listed> | null = null;

      try {
        await locker.query(
          `LOCK TABLE "${schema}"."${family.table}" IN ACCESS EXCLUSIVE MODE`,
        );

        listing = list(family, reader);
        // Its failure is read below, once the lock is let go.
        listing.catch((): void => {});

        await whileLocked();
      } finally {
        await locker.rollbackTransaction();
        await locker.release();
      }

      return await listing;
    };

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["PARALLEL_LIST_COUNT_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["PARALLEL_LIST_COUNT_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["PARALLEL_LIST_COUNT_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        /*
         * No schema of its own: table names stay unqualified, so the tables
         * copied into the test schema are found first.
         */
        synchronize: false,
        applicationName: applicationName,
        logging: ["query"],
        logger: statementLog,
        extra: { options: `-c search_path=${schema},public`, max: 10 },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      for (const table of TABLES) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      // A public and a private incident; the owner owns the private one.
      await insert("Incident", {
        _id: publicIncidentId.toString(),
        title: "Checkout is slow",
        slug: `checkout-${publicIncidentId.toString()}`,
        currentIncidentStateId: ObjectID.generate().toString(),
        incidentSeverityId: ObjectID.generate().toString(),
        isPrivate: false,
      });
      await insert("Incident", {
        _id: privateIncidentId.toString(),
        title: "Payroll export is leaking salaries",
        slug: `payroll-${privateIncidentId.toString()}`,
        currentIncidentStateId: ObjectID.generate().toString(),
        incidentSeverityId: ObjectID.generate().toString(),
        isPrivate: true,
      });
      await insert("IncidentOwnerUser", {
        userId: people.owner.toString(),
        incidentId: privateIncidentId.toString(),
      });

      // A public and a private alert; the team owning the private one.
      await insert("Alert", {
        _id: publicAlertId.toString(),
        title: "Disk is filling up",
        currentAlertStateId: ObjectID.generate().toString(),
        alertSeverityId: ObjectID.generate().toString(),
        isPrivate: false,
      });
      await insert("Alert", {
        _id: privateAlertId.toString(),
        title: "Unusual access to the HR share",
        currentAlertStateId: ObjectID.generate().toString(),
        alertSeverityId: ObjectID.generate().toString(),
        isPrivate: true,
      });
      await insert("AlertOwnerTeam", {
        teamId: teamId.toString(),
        alertId: privateAlertId.toString(),
      });
      await insert("TeamMember", {
        teamId: teamId.toString(),
        userId: people.teamOwner.toString(),
        hasAcceptedInvitation: true,
      });

      await seed("IncidentStateTimeline", "public", 3, {
        incidentId: publicIncidentId.toString(),
        incidentStateId: ObjectID.generate().toString(),
      });
      await seed("IncidentStateTimeline", "private", 2, {
        incidentId: privateIncidentId.toString(),
        incidentStateId: ObjectID.generate().toString(),
      });

      await seed("AlertInternalNote", "public", 2, {
        alertId: publicAlertId.toString(),
        note: "Rotated the logs.",
      });
      await seed("AlertInternalNote", "private", 2, {
        alertId: privateAlertId.toString(),
        note: "The access came from a contractor's laptop.",
      });

      const sms: Record<string, unknown> = {
        toNumber: "+15550100",
        status: "Success",
      };
      await seed("SmsLog", "publicIncident", 2, {
        ...sms,
        incidentId: publicIncidentId.toString(),
      });
      await seed("SmsLog", "privateIncident", 2, {
        ...sms,
        incidentId: privateIncidentId.toString(),
      });
      await seed("SmsLog", "privateAlert", 1, {
        ...sms,
        alertId: privateAlertId.toString(),
      });
      await seed("SmsLog", "nothing", 1, sms);

      await seed("AIConversation", "member", 2, {
        createdByUserId: people.member.toString(),
      });
      await seed("AIConversation", "owner", 3, {
        createdByUserId: people.owner.toString(),
      });
    }, 600000);

    afterAll(async () => {
      jest.restoreAllMocks();

      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    }, 120000);

    beforeEach(() => {
      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockImplementation(
          (async (): Promise<DatabaseCommonInteractionProps> => {
            return { ...caller };
          }) as never,
        );
    });

    afterEach(() => {
      jest.restoreAllMocks();
      statementLog.isKeeping = false;
    });

    test("every service here reads a list and its count at once", () => {
      for (const family of FAMILIES) {
        expect(family.service.supportsParallelListCount).toBe(true);
      }
    });

    test.each(
      FAMILIES.map((family: Family): [string, Family] => {
        return [family.name, family];
      }),
    )(
      "%s: each reader's page and count agree, and hold what the reader may see",
      async (_name: string, family: Family) => {
        for (const reader of [
          "member",
          "owner",
          "teamOwner",
          "admin",
        ] as const) {
          const listed: Listed = await list(family, reader);
          const expected: Array<string> = family.expected(reader);

          expect({ reader, ...listed }).toEqual({
            reader,
            ids: expected,
            count: expected.length,
          });
        }
      },
    );

    test.each(
      FAMILIES.map((family: Family): [string, Family] => {
        return [family.name, family];
      }),
    )(
      "%s: with the table locked, the page and the count wait on it at once",
      async (_name: string, family: Family) => {
        let waiting: Array<string> = [];

        const listed: Listed = await listWhileLocked(
          family,
          "member",
          async (): Promise<void> => {
            waiting = await waitFor(
              family.table,
              (statements: Array<string>): boolean => {
                return statements.length >= 2;
              },
              LOCK_WAIT_MS,
            );
          },
        );

        // One page, one count: two connections at once.
        expect(waiting.length).toBe(2);
        expect(
          waiting.filter((statement: string): boolean => {
            return COUNT_STATEMENT.test(statement);
          }).length,
        ).toBe(1);

        const expected: Array<string> = family.expected("member");
        expect(listed).toEqual({ ids: expected, count: expected.length });
      },
    );

    test("a service that does not say so sends its count once its page is read", async () => {
      const family: Family = FAMILIES[0]!;
      const before: boolean = family.service.supportsParallelListCount;
      let waitingFirst: Array<string> = [];
      let waitingAfter: Array<string> = [];

      family.service.supportsParallelListCount = false;

      try {
        const listed: Listed = await listWhileLocked(
          family,
          "member",
          async (): Promise<void> => {
            waitingFirst = await waitFor(
              family.table,
              (statements: Array<string>): boolean => {
                return statements.length >= 1;
              },
              LOCK_WAIT_MS,
            );

            // However long the page waits, no count is sent beside it.
            waitingAfter = await waitFor(
              family.table,
              (statements: Array<string>): boolean => {
                return statements.length >= 2;
              },
              NO_COUNT_WAIT_MS,
            );
          },
        );

        expect(waitingFirst.length).toBe(1);
        expect(COUNT_STATEMENT.test(waitingFirst[0]!)).toBe(false);
        expect(waitingAfter.length).toBe(1);

        const expected: Array<string> = family.expected("member");
        expect(listed).toEqual({ ids: expected, count: expected.length });
      } finally {
        family.service.supportsParallelListCount = before;
      }
    });

    test("the count carries a private incident's privacy filter once", async () => {
      const family: Family = FAMILIES[0]!;

      statementLog.statements = [];
      statementLog.isKeeping = true;

      await list(family, "member");

      statementLog.isKeeping = false;

      const counts: Array<string> = statementLog.statements.filter(
        (statement: string): boolean => {
          return (
            COUNT_STATEMENT.test(statement) &&
            statement.includes(`"${family.table}"`)
          );
        },
      );

      expect(counts.length).toBe(1);
      expect(counts[0]!.split(`"IncidentOwnerUser" iou`).length - 1).toBe(1);
    });
  },
);
