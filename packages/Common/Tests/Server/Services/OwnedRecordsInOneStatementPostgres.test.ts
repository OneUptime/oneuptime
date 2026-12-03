import Entities from "../../../Models/DatabaseModels/Index";
import AIInsight from "../../../Models/DatabaseModels/AIInsight";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Host from "../../../Models/DatabaseModels/Host";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentInternalNote from "../../../Models/DatabaseModels/IncidentInternalNote";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorOwnerUser from "../../../Models/DatabaseModels/MonitorOwnerUser";
import Service from "../../../Models/DatabaseModels/Service";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import StatusPageAnnouncement from "../../../Models/DatabaseModels/StatusPageAnnouncement";
import TelemetryException from "../../../Models/DatabaseModels/TelemetryException";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import DatabaseService from "../../../Server/Services/DatabaseService";
import OwnedByFilter, {
  OwnerTablesOfKind,
} from "../../../Server/Types/Database/OwnedByFilter";
import CreateScopePermission from "../../../Server/Types/Database/Permissions/CreateScopePermission";
import OwnedScopePermission from "../../../Server/Types/Database/Permissions/OwnedScopePermission";
import QueryHelper from "../../../Server/Types/Database/QueryHelper";
import logger from "../../../Server/Utils/Logger";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import Dictionary from "../../../Types/Dictionary";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";
import UserType from "../../../Types/UserType";
import readOwnedRecordsAsLists from "../TestingUtils/OwnedRecordsAsLists";
import { getJestSpyOn } from "../../Spy";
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
 * THE OWNED SCOPE READS WHO OWNS WHAT IN THE NARROWED QUERY'S OWN STATEMENT
 * (#12191), on Postgres.
 *
 * A read by a member whose grants reach only the records they or their
 * teams own used to read the owner tables first - two reads (the member's
 * rows, the teams' rows) of every kind, for every query narrowed, up to
 * 10,000 rows each - and send the ids back as one bound parameter apiece.
 * Past 10,000 owned records the rest were left out: a member owning 12,000
 * monitors through a team saw 10,000 of them. The narrowing is now a
 * subquery over the owner tables in the read's own statement
 * (QueryHelper.getOwnedRecordIdsSelect), which Postgres answers through
 * their indexes. That is only a fix if it changes nothing about WHICH
 * records a member gets.
 *
 * So every read here runs twice through the real services, permission
 * pipeline and TypeORM - once as the code was, the owner tables read first
 * into lists of ids (Tests/Server/TestingUtils/OwnedRecordsAsLists, over
 * the real owner-table reads), and once as it is - for members who own
 * through their own rows, one team, two teams, a key of a team, and nothing
 * at all; over records owned by the member, by each team, by a team they
 * are not on, by a colleague, by nobody, by owner rows marked deleted or
 * kept in another project; on a kind with owners of its own (monitors,
 * incidents), a record owned through its parent (an incident's notes),
 * one whose rows may name no parent (AI insights), one whose key names a
 * record of several kinds or the project itself (exceptions), and one read
 * through parents it is linked to by a join table (announcements). Each
 * list, page, count, read by id and filtered list reaches the same records
 * as before, and those the fixture says it should. Updates and deletes,
 * whose statements name the column bare, keep to the same records.
 *
 * And then:
 *
 *   - a list read issues no statement of its own on an owner table: as many
 *     statements as a read over the whole project, where it was two more;
 *   - a member owning 12,000 monitors through a team counts, pages to and
 *     reads every one of them - before, 10,000.
 *
 * Opt in with RUN_POSTGRES_RECORD_SCOPE_TESTS=true against a database the
 * registered migrations have been applied to (RECORD_SCOPE_TEST_DATABASE_HOST,
 * _PORT, _NAME; DATABASE_USERNAME / DATABASE_PASSWORD). The tables it writes
 * are copied from public into a schema of its own, every row is synthetic,
 * and the schema is dropped afterwards. CI runs it in
 * .github/workflows/postgres-schema-drift.yaml.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_RECORD_SCOPE_TESTS"] === "true"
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

// The audit trail of an update or a delete is written elsewhere.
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

// Seeding 12,000 monitors and copying the tables takes a while on CI.
jest.setTimeout(10 * 60 * 1000);

// Statements that open, close or name a transaction, not counted.
const TRANSACTION_CONTROL: RegExp =
  /^\s*(START TRANSACTION|BEGIN|COMMIT|ROLLBACK|SAVEPOINT|RELEASE SAVEPOINT|SET )/i;

// Every statement the DataSource runs while counting is on.
class StatementLog implements Logger {
  public statements: Array<string> = [];
  public isCounting: boolean = false;

  public logQuery(
    query: string,
    _parameters?: Array<unknown>,
    _queryRunner?: QueryRunner,
  ): void {
    if (this.isCounting && !TRANSACTION_CONTROL.test(query)) {
      this.statements.push(query);
    }
  }

  public logQueryError(): void {}
  public logQuerySlow(): void {}
  public logSchemaBuild(): void {}
  public logMigration(): void {}
  public log(): void {}
}

// The table a statement reads first: its own FROM, not a subquery's.
function firstTableOf(statement: string): string | null {
  const match: RegExpMatchArray | null = statement.match(/\bFROM\s+"(\w+)"/);

  return match ? match[1]! : null;
}

const OWNER_TABLE: RegExp = /Owner(User|Team)$/;

// Who owns a record of the fixture.
type Owner =
  | "member"
  | "teamA"
  | "teamB"
  | "outsideTeam"
  | "colleague"
  | "nobody"
  | "memberRowDeleted"
  | "teamARowDeleted"
  | "memberRowInOtherProject"
  | "otherProjectsRecord";

const OWNERS: Array<Owner> = [
  "member",
  "teamA",
  "teamB",
  "outsideTeam",
  "colleague",
  "nobody",
  "memberRowDeleted",
  "teamARowDeleted",
  "memberRowInOtherProject",
  "otherProjectsRecord",
];

// A kind with owner tables of its own, and how a record of it is made.
interface Kind {
  modelType: { new (): BaseModel };
  table: string;
  row: (id: string, index: number) => Dictionary<unknown>;
}

const KINDS: Array<Kind> = [
  {
    modelType: Monitor,
    table: "Monitor",
    row: (id: string, index: number): Dictionary<unknown> => {
      return {
        name: `Monitor ${index}`,
        slug: `monitor-${id}`,
        monitorType: "Manual",
        currentMonitorStatusId: ObjectID.generate().toString(),
      };
    },
  },
  {
    modelType: Incident,
    table: "Incident",
    row: (id: string, index: number): Dictionary<unknown> => {
      return {
        title: `Incident ${index}`,
        slug: `incident-${id}`,
        currentIncidentStateId: ObjectID.generate().toString(),
        incidentSeverityId: ObjectID.generate().toString(),
      };
    },
  },
  {
    modelType: Service,
    table: "Service",
    row: (id: string, index: number): Dictionary<unknown> => {
      return { name: `Service ${index}`, slug: `service-${id}` };
    },
  },
  {
    modelType: Host,
    table: "Host",
    row: (id: string, index: number): Dictionary<unknown> => {
      return {
        name: `Host ${index}`,
        slug: `host-${id}`,
        hostIdentifier: `host-${id}`,
      };
    },
  },
  {
    modelType: StatusPage,
    table: "StatusPage",
    row: (id: string, index: number): Dictionary<unknown> => {
      return { name: `Status page ${index}`, slug: `status-page-${id}` };
    },
  },
];

// The owner tables of a kind, as the scope reads them.
function ownerTablesOf(modelType: { new (): BaseModel }): OwnerTablesOfKind {
  const tables: OwnerTablesOfKind | null =
    OwnedByFilter.getOwnerTables(modelType);

  if (!tables) {
    throw new Error(`${modelType.name} has no owner tables.`);
  }

  return tables;
}

// Every kind an exception's key may name, with owner tables.
const EXCEPTION_KINDS: Array<{ new (): BaseModel }> = (
  OwnedScopePermission.getOwnedThrough(TelemetryException)?.parentModels || []
).map((kind: unknown): { new (): BaseModel } => {
  return kind as { new (): BaseModel };
});

// The tables this suite writes or the scope reads; the rest are read from public.
const TABLES: Array<string> = Array.from(
  new Set<string>([
    "Monitor",
    "Incident",
    "IncidentInternalNote",
    "Service",
    "Host",
    "StatusPage",
    "StatusPageAnnouncement",
    "AnnouncementStatusPage",
    "AIInsight",
    "TelemetryException",
    ...[
      ...KINDS.map((kind: Kind) => {
        return kind.modelType;
      }),
      ...EXCEPTION_KINDS,
    ]
      .map((modelType: { new (): BaseModel }): Array<string> => {
        const tables: OwnerTablesOfKind = ownerTablesOf(modelType);
        return [tables.userTable.tableName, tables.teamTable.tableName];
      })
      .flat(),
  ]),
);

// A member's (or a key's) grants, and the owners whose records they reach.
interface Caller {
  name: string;
  props: () => DatabaseCommonInteractionProps;
  reaches: Array<Owner>;
}

// A read of a list, and the records the fixture says each caller gets.
interface Listed {
  name: string;
  modelType: { new (): BaseModel };
  table: string;
  // The fixture's records of the project, each with the owners reaching it.
  records: () => Array<{
    id: string;
    reachedBy: (owners: Set<Owner>) => boolean;
  }>;
}

describePostgres(
  "the Owned scope reads who owns what in the narrowed query's own statement, on Postgres",
  () => {
    const schema: string = `owned_one_statement_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;

    let database: DataSource;
    const statementLog: StatementLog = new StatementLog();

    const projectId: ObjectID = ObjectID.generate();
    const otherProjectId: ObjectID = ObjectID.generate();

    const memberId: ObjectID = ObjectID.generate();
    const colleagueId: ObjectID = ObjectID.generate();
    const ownsNothingId: ObjectID = ObjectID.generate();

    // The member's two teams, and a team they are not on.
    const teamA: ObjectID = ObjectID.generate();
    const teamB: ObjectID = ObjectID.generate();
    const outsideTeam: ObjectID = ObjectID.generate();

    const services: Map<string, DatabaseService<BaseModel>> = new Map();

    const serviceOf: (modelType: {
      new (): BaseModel;
    }) => DatabaseService<BaseModel> = (modelType: {
      new (): BaseModel;
    }): DatabaseService<BaseModel> => {
      const name: string = modelType.name;

      if (!services.has(name)) {
        services.set(name, new DatabaseService(modelType));
      }

      return services.get(name)!;
    };

    let sequence: number = 0;

    // An id that sorts after every id made before it.
    const nextId: () => string = (): string => {
      sequence++;
      return `00000000-0000-4000-8000-${sequence.toString(16).padStart(12, "0")}`;
    };

    // Each kind's records, by who owns them.
    const recordOf: Map<string, Map<Owner, string>> = new Map();

    const idOf: (kind: string, owner: Owner) => string = (
      kind: string,
      owner: Owner,
    ): string => {
      return recordOf.get(kind)!.get(owner)!;
    };

    // Notes, insights, exceptions and announcements, as the fixture made them.
    const notes: Array<{ id: string; owner: Owner }> = [];
    const insights: Array<{ id: string; owner: Owner | null }> = [];
    const exceptions: Array<{
      id: string;
      owner: Owner | "project" | "namesNothing";
    }> = [];
    const announcements: Array<{ id: string; owners: Array<Owner> }> = [];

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
          return value instanceof ObjectID ? value.toString() : value;
        }),
      );
    };

    // The grants of a caller: rows scoped to Owned, of `teams` or their own.
    const propsOf: (data: {
      userId: ObjectID | null;
      teams: Array<ObjectID | null>;
      scope?: PermissionScope;
    }) => DatabaseCommonInteractionProps = (data: {
      userId: ObjectID | null;
      teams: Array<ObjectID | null>;
      scope?: PermissionScope;
    }): DatabaseCommonInteractionProps => {
      const rows: Array<UserPermission> = data.teams.map(
        (teamId: ObjectID | null): UserPermission => {
          return {
            _type: "UserPermission",
            permission: Permission.ProjectMember,
            labelIds: [],
            isBlockPermission: false,
            scope: data.scope || PermissionScope.Owned,
            ...(teamId ? { teamId: teamId } : {}),
          } as UserPermission;
        },
      );

      return {
        ...(data.userId ? { userId: data.userId } : { userType: UserType.API }),
        tenantId: projectId,
        userGlobalAccessPermission: {
          projectIds: [projectId],
          globalPermissions: [
            Permission.Public,
            Permission.User,
            Permission.CurrentUser,
          ],
          _type: "UserGlobalAccessPermission",
        },
        userTenantAccessPermission: {
          [projectId.toString()]: {
            projectId: projectId,
            permissions: [
              ...rows,
              ...(data.userId
                ? [
                    {
                      permission: Permission.ProjectUser,
                      labelIds: [],
                      isBlockPermission: false,
                      _type: "UserPermission",
                    } as UserPermission,
                  ]
                : []),
            ],
            _type: "UserTenantAccessPermission",
          },
        },
      } as DatabaseCommonInteractionProps;
    };

    const CALLERS: Array<Caller> = [
      {
        name: "a member by their own grant",
        props: () => {
          return propsOf({ userId: memberId, teams: [null] });
        },
        reaches: ["member"],
      },
      {
        name: "a member through team A",
        props: () => {
          return propsOf({ userId: memberId, teams: [teamA] });
        },
        reaches: ["member", "teamA"],
      },
      {
        name: "a member through teams A and B",
        props: () => {
          return propsOf({ userId: memberId, teams: [teamA, teamB] });
        },
        reaches: ["member", "teamA", "teamB"],
      },
      {
        name: "an API key of team A",
        props: () => {
          return propsOf({ userId: null, teams: [teamA] });
        },
        reaches: ["teamA"],
      },
      {
        name: "a member who owns nothing",
        props: () => {
          return propsOf({ userId: ownsNothingId, teams: [null] });
        },
        reaches: [],
      },
    ];

    // A record of the project's own kind, reached by its owner alone.
    const ownedRecords: (kind: string) => Array<{
      id: string;
      reachedBy: (owners: Set<Owner>) => boolean;
    }> = (kind: string) => {
      return OWNERS.filter((owner: Owner): boolean => {
        return owner !== "otherProjectsRecord";
      }).map((owner: Owner) => {
        return {
          id: idOf(kind, owner),
          reachedBy: (owners: Set<Owner>): boolean => {
            return owners.has(owner);
          },
        };
      });
    };

    const LISTED: Array<Listed> = [
      {
        name: "Monitors (owners of their own)",
        modelType: Monitor,
        table: "Monitor",
        records: () => {
          return ownedRecords("Monitor");
        },
      },
      {
        name: "Incidents (owners of their own)",
        modelType: Incident,
        table: "Incident",
        records: () => {
          return ownedRecords("Incident");
        },
      },
      {
        name: "Incident notes (owned through the incident)",
        modelType: IncidentInternalNote,
        table: "IncidentInternalNote",
        records: () => {
          return notes
            .filter((note: { id: string; owner: Owner }): boolean => {
              return note.owner !== "otherProjectsRecord";
            })
            .map((note: { id: string; owner: Owner }) => {
              return {
                id: note.id,
                reachedBy: (owners: Set<Owner>): boolean => {
                  return owners.has(note.owner);
                },
              };
            });
        },
      },
      {
        name: "AI insights (owned through a service, or of no service)",
        modelType: AIInsight,
        table: "AIInsight",
        records: () => {
          return insights.map(
            (insight: { id: string; owner: Owner | null }) => {
              return {
                id: insight.id,
                reachedBy: (owners: Set<Owner>): boolean => {
                  return insight.owner === null || owners.has(insight.owner);
                },
              };
            },
          );
        },
      },
      {
        name: "Exceptions (owned through a service or a host, or the project's)",
        modelType: TelemetryException,
        table: "TelemetryException",
        records: () => {
          return exceptions.map(
            (exception: {
              id: string;
              owner: Owner | "project" | "namesNothing";
            }) => {
              return {
                id: exception.id,
                reachedBy: (owners: Set<Owner>): boolean => {
                  if (exception.owner === "project") {
                    return true;
                  }

                  if (exception.owner === "namesNothing") {
                    return false;
                  }

                  return owners.has(exception.owner);
                },
              };
            },
          );
        },
      },
      {
        name: "Announcements (read through the status pages they are on)",
        modelType: StatusPageAnnouncement,
        table: "StatusPageAnnouncement",
        records: () => {
          return announcements.map(
            (announcement: { id: string; owners: Array<Owner> }) => {
              return {
                id: announcement.id,
                reachedBy: (owners: Set<Owner>): boolean => {
                  return announcement.owners.some((owner: Owner): boolean => {
                    return owners.has(owner);
                  });
                },
              };
            },
          );
        },
      },
    ];

    // The records `caller` reaches of `listed`, by id, as the fixture says.
    const expectedOf: (listed: Listed, caller: Caller) => Array<string> = (
      listed: Listed,
      caller: Caller,
    ): Array<string> => {
      const owners: Set<Owner> = new Set<Owner>(caller.reaches);

      return listed
        .records()
        .filter(
          (record: {
            id: string;
            reachedBy: (owners: Set<Owner>) => boolean;
          }): boolean => {
            return record.reachedBy(owners);
          },
        )
        .map((record: { id: string }): string => {
          return record.id;
        })
        .sort();
    };

    const idsIn: (models: Array<BaseModel>) => Array<string> = (
      models: Array<BaseModel>,
    ): Array<string> => {
      return models.map((model: BaseModel): string => {
        return model.id!.toString();
      });
    };

    const list: (data: {
      listed: Listed;
      caller: Caller;
      query?: Dictionary<unknown>;
      skip?: number;
      limit?: number;
    }) => Promise<Array<string>> = async (data: {
      listed: Listed;
      caller: Caller;
      query?: Dictionary<unknown>;
      skip?: number;
      limit?: number;
    }): Promise<Array<string>> => {
      return idsIn(
        await serviceOf(data.listed.modelType).findBy({
          query: { ...(data.query || {}) } as never,
          select: { _id: true } as never,
          sort: { _id: SortOrder.Ascending } as never,
          skip: data.skip || 0,
          limit: data.limit || 100,
          props: data.caller.props(),
        }),
      );
    };

    const count: (data: {
      listed: Listed;
      caller: Caller;
    }) => Promise<number> = async (data: {
      listed: Listed;
      caller: Caller;
    }): Promise<number> => {
      return (
        await serviceOf(data.listed.modelType).countBy({
          query: {} as never,
          props: data.caller.props(),
        })
      ).toNumber();
    };

    const isFound: (data: {
      listed: Listed;
      caller: Caller;
      id: string;
    }) => Promise<boolean> = async (data: {
      listed: Listed;
      caller: Caller;
      id: string;
    }): Promise<boolean> => {
      const found: BaseModel | null = await serviceOf(
        data.listed.modelType,
      ).findOneById({
        id: new ObjectID(data.id),
        select: { _id: true } as never,
        props: data.caller.props(),
      });

      return Boolean(found);
    };

    // Runs `read` as the code was: the owner tables read first, into lists.
    const asBefore: <T>(read: () => Promise<T>) => Promise<T> = async <T>(
      read: () => Promise<T>,
    ): Promise<T> => {
      const spy: { mockRestore: () => void } = readOwnedRecordsAsLists();

      try {
        return await read();
      } finally {
        spy.mockRestore();
      }
    };

    // The statements `read` runs.
    const statementsOf: (
      read: () => Promise<unknown>,
    ) => Promise<Array<string>> = async (
      read: () => Promise<unknown>,
    ): Promise<Array<string>> => {
      statementLog.statements = [];
      statementLog.isCounting = true;

      try {
        await read();
      } finally {
        statementLog.isCounting = false;
      }

      return [...statementLog.statements];
    };

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host: process.env["RECORD_SCOPE_TEST_DATABASE_HOST"] || "localhost",
        port: Number(process.env["RECORD_SCOPE_TEST_DATABASE_PORT"] || "5400"),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["RECORD_SCOPE_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        /*
         * No schema of its own: table names stay unqualified, so the tables
         * copied into the test schema are found first and every other table
         * a read joins is found, empty, in public.
         */
        synchronize: false,
        logging: ["query"],
        logger: statementLog,
        extra: { options: `-c search_path=${schema},public` },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      for (const table of TABLES) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      // Each kind's records, one per owner, with their owner rows.
      for (const kind of KINDS) {
        const tables: OwnerTablesOfKind = ownerTablesOf(kind.modelType);
        const key: string = tables.userTable.resourceColumnName;
        const records: Map<Owner, string> = new Map();

        recordOf.set(kind.table, records);

        for (const [index, owner] of OWNERS.entries()) {
          const id: string = nextId();
          const inProject: ObjectID =
            owner === "otherProjectsRecord" ? otherProjectId : projectId;

          records.set(owner, id);

          await insert(kind.table, {
            _id: id,
            projectId: inProject,
            version: 1,
            ...kind.row(id, index),
          });

          const ownerRow: (data: {
            table: string;
            column: "userId" | "teamId";
            ownerId: ObjectID;
            rowProjectId?: ObjectID;
            isDeleted?: boolean;
          }) => Promise<void> = async (data: {
            table: string;
            column: "userId" | "teamId";
            ownerId: ObjectID;
            rowProjectId?: ObjectID;
            isDeleted?: boolean;
          }): Promise<void> => {
            await insert(data.table, {
              _id: nextId(),
              projectId: data.rowProjectId || inProject,
              [key]: id,
              [data.column]: data.ownerId,
              version: 1,
              ...(data.isDeleted ? { deletedAt: new Date() } : {}),
            });
          };

          const users: string = tables.userTable.tableName;
          const teams: string = tables.teamTable.tableName;

          switch (owner) {
            case "member":
            case "otherProjectsRecord":
              await ownerRow({
                table: users,
                column: "userId",
                ownerId: memberId,
              });
              break;
            case "teamA":
              await ownerRow({
                table: teams,
                column: "teamId",
                ownerId: teamA,
              });
              break;
            case "teamB":
              await ownerRow({
                table: teams,
                column: "teamId",
                ownerId: teamB,
              });
              break;
            case "outsideTeam":
              await ownerRow({
                table: teams,
                column: "teamId",
                ownerId: outsideTeam,
              });
              break;
            case "colleague":
              await ownerRow({
                table: users,
                column: "userId",
                ownerId: colleagueId,
              });
              break;
            case "memberRowDeleted":
              await ownerRow({
                table: users,
                column: "userId",
                ownerId: memberId,
                isDeleted: true,
              });
              break;
            case "teamARowDeleted":
              await ownerRow({
                table: teams,
                column: "teamId",
                ownerId: teamA,
                isDeleted: true,
              });
              break;
            case "memberRowInOtherProject":
              await ownerRow({
                table: users,
                column: "userId",
                ownerId: memberId,
                rowProjectId: otherProjectId,
              });
              break;
            case "nobody":
              break;
          }
        }
      }

      // A note on every incident.
      for (const owner of OWNERS) {
        const id: string = nextId();
        notes.push({ id: id, owner: owner });

        await insert("IncidentInternalNote", {
          _id: id,
          projectId:
            owner === "otherProjectsRecord" ? otherProjectId : projectId,
          incidentId: idOf("Incident", owner),
          note: `A note on the incident of ${owner}`,
          version: 1,
        });
      }

      // An insight about every service of the project, and one about none.
      for (const owner of [
        ...OWNERS.filter((each: Owner): boolean => {
          return each !== "otherProjectsRecord";
        }),
        null,
      ] as Array<Owner | null>) {
        const id: string = nextId();
        insights.push({ id: id, owner: owner });

        await insert("AIInsight", {
          _id: id,
          projectId: projectId,
          telemetryServiceId: owner ? idOf("Service", owner) : null,
          title: `An insight about ${owner || "no service"}`,
          detailMarkdown: "Synthetic.",
          fingerprint: id,
          insightType: "Synthetic",
          severity: "Low",
          status: "Open",
          firstSeenAt: new Date(),
          lastSeenAt: new Date(),
          version: 1,
        });
      }

      // An exception of every service and host, the project's, and one of nothing.
      for (const kind of ["Service", "Host"]) {
        for (const owner of OWNERS.filter((each: Owner): boolean => {
          return each !== "otherProjectsRecord";
        })) {
          const id: string = nextId();
          exceptions.push({ id: id, owner: owner });

          await insert("TelemetryException", {
            _id: id,
            projectId: projectId,
            primaryEntityId: idOf(kind, owner),
            version: 1,
          });
        }
      }

      for (const owner of ["project", "namesNothing"] as const) {
        const id: string = nextId();
        exceptions.push({ id: id, owner: owner });

        await insert("TelemetryException", {
          _id: id,
          projectId: projectId,
          primaryEntityId:
            owner === "project" ? projectId : ObjectID.generate(),
          version: 1,
        });
      }

      // An announcement on every status page, one on two, one on none.
      const announcementOn: (owners: Array<Owner>) => Promise<void> = async (
        owners: Array<Owner>,
      ): Promise<void> => {
        const id: string = nextId();
        announcements.push({ id: id, owners: owners });

        await insert("StatusPageAnnouncement", {
          _id: id,
          projectId: projectId,
          title: `On the pages of ${owners.join(", ") || "nobody"}`,
          description: "Synthetic.",
          showAnnouncementAt: new Date(),
          version: 1,
        });

        for (const owner of owners) {
          await insert("AnnouncementStatusPage", {
            announcementId: id,
            statusPageId: idOf("StatusPage", owner),
          });
        }
      };

      for (const owner of OWNERS.filter((each: Owner): boolean => {
        return each !== "otherProjectsRecord";
      })) {
        await announcementOn([owner]);
      }

      await announcementOn(["nobody", "teamA"]);
      await announcementOn([]);

      for (const table of TABLES) {
        await database.query(`ANALYZE "${schema}"."${table}"`);
      }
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

      // Workflows run elsewhere.
      getJestSpyOn(
        DatabaseService.prototype,
        "onTriggerWorkflow",
      ).mockResolvedValue(undefined as never);

      for (const level of ["debug", "info", "warn"] as const) {
        jest.spyOn(logger, level).mockImplementation((() => {
          return undefined;
        }) as never);
      }
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    test("the fixture holds what the reads are checked on", () => {
      for (const listed of LISTED) {
        const records: Array<{ id: string }> = listed.records();

        expect(records.length).toBeGreaterThanOrEqual(3);

        // Some reached by one caller and not another, some by every caller.
        for (const caller of CALLERS.slice(0, 3)) {
          expect(expectedOf(listed, caller).length).toBeLessThan(
            records.length,
          );
        }
      }

      expect(
        EXCEPTION_KINDS.map((kind: { name: string }) => {
          return kind.name;
        }),
      ).toEqual(expect.arrayContaining(["Service", "Host"]));
    });

    describe.each(LISTED)("$name", (listed: Listed) => {
      test.each(
        CALLERS.map((caller: Caller): [string, Caller] => {
          return [caller.name, caller];
        }),
      )(
        "%s: lists, pages, counts and reads by id the records it did before, and those it owns",
        async (_name: string, caller: Caller) => {
          const expected: Array<string> = expectedOf(listed, caller);

          const before: Array<string> = await asBefore(() => {
            return list({ listed, caller });
          });
          const after: Array<string> = await list({ listed, caller });

          expect(after).toEqual(before);
          expect(after).toEqual(expected);

          // A page in the middle.
          const pageBefore: Array<string> = await asBefore(() => {
            return list({ listed, caller, skip: 1, limit: 2 });
          });
          const pageAfter: Array<string> = await list({
            listed,
            caller,
            skip: 1,
            limit: 2,
          });

          expect(pageAfter).toEqual(pageBefore);
          expect(pageAfter).toEqual(expected.slice(1, 3));

          const countBefore: number = await asBefore(() => {
            return count({ listed, caller });
          });
          const countAfter: number = await count({ listed, caller });

          expect(countAfter).toBe(countBefore);
          expect(countAfter).toBe(expected.length);

          // Each record by id: found where reached, and only there.
          for (const record of listed.records()) {
            const foundBefore: boolean = await asBefore(() => {
              return isFound({ listed, caller, id: record.id });
            });
            const foundAfter: boolean = await isFound({
              listed,
              caller,
              id: record.id,
            });

            expect({ id: record.id, found: foundAfter }).toEqual({
              id: record.id,
              found: foundBefore,
            });
            expect({ id: record.id, found: foundAfter }).toEqual({
              id: record.id,
              found: expected.includes(record.id),
            });
          }

          // The caller's own filter is kept beside the owners'.
          const asked: Array<string> = listed
            .records()
            .slice(0, 4)
            .map((record: { id: string }): string => {
              return record.id;
            });

          const filteredBefore: Array<string> = await asBefore(() => {
            return list({
              listed,
              caller,
              query: { _id: QueryHelper.any(asked) },
            });
          });
          const filteredAfter: Array<string> = await list({
            listed,
            caller,
            query: { _id: QueryHelper.any(asked) },
          });

          expect(filteredAfter).toEqual(filteredBefore);
          expect(filteredAfter).toEqual(
            expected.filter((id: string): boolean => {
              return asked.includes(id);
            }),
          );
        },
      );
    });

    test("a note's own incident filter is kept beside the incidents the member owns", async () => {
      const notesListed: Listed = LISTED.find((listed: Listed): boolean => {
        return listed.table === "IncidentInternalNote";
      })!;
      const caller: Caller = CALLERS[1]!;

      for (const owner of [
        "member",
        "teamA",
        "teamB",
        "nobody",
      ] as Array<Owner>) {
        const query: Dictionary<unknown> = {
          incidentId: new ObjectID(idOf("Incident", owner)),
        };

        const before: Array<string> = await asBefore(() => {
          return list({ listed: notesListed, caller, query });
        });
        const after: Array<string> = await list({
          listed: notesListed,
          caller,
          query,
        });

        expect(after).toEqual(before);
        expect(after).toEqual(
          caller.reaches.includes(owner)
            ? [
                notes.find((note: { owner: Owner }): boolean => {
                  return note.owner === owner;
                })!.id,
              ]
            : [],
        );
      }
    });

    test.each(
      CALLERS.map((caller: Caller): [string, Caller] => {
        return [caller.name, caller];
      }),
    )(
      "%s: an update of every monitor changes the ones it owns, and no other",
      async (_name: string, caller: Caller) => {
        const marker: string = `Changed by ${caller.name}`;
        const monitors: Listed = LISTED[0]!;

        try {
          await serviceOf(Monitor).updateBy({
            query: {} as never,
            data: { description: marker } as never,
            props: caller.props(),
            skip: 0,
            limit: 1000,
          });

          const rows: Array<{ _id: string }> = await database.query(
            `SELECT "_id" FROM "${schema}"."Monitor" WHERE "description" = $1 ORDER BY "_id"`,
            [marker],
          );

          expect(
            rows.map((row: { _id: string }): string => {
              return row._id;
            }),
          ).toEqual(expectedOf(monitors, caller));
        } finally {
          await database.query(
            `UPDATE "${schema}"."Monitor" SET "description" = NULL WHERE "description" = $1`,
            [marker],
          );
        }
      },
    );

    test("a delete of every note removes the notes of the incidents the member owns, and no other", async () => {
      const notesListed: Listed = LISTED.find((listed: Listed): boolean => {
        return listed.table === "IncidentInternalNote";
      })!;
      const caller: Caller = CALLERS[2]!;

      try {
        await serviceOf(IncidentInternalNote).deleteBy({
          query: {} as never,
          props: caller.props(),
          skip: 0,
          limit: 1000,
        });

        const kept: Array<{ _id: string }> = await database.query(
          `SELECT "_id" FROM "${schema}"."IncidentInternalNote" WHERE "deletedAt" IS NULL AND "projectId" = $1 ORDER BY "_id"`,
          [projectId.toString()],
        );

        const expected: Array<string> = expectedOf(notesListed, caller);

        expect(
          kept.map((row: { _id: string }): string => {
            return row._id;
          }),
        ).toEqual(
          notesListed
            .records()
            .map((record: { id: string }): string => {
              return record.id;
            })
            .filter((id: string): boolean => {
              return !expected.includes(id);
            })
            .sort(),
        );
      } finally {
        await database.query(
          `UPDATE "${schema}"."IncidentInternalNote" SET "deletedAt" = NULL`,
        );
      }
    });

    test("a list read issues no statement of its own on an owner table: as many as a read over the whole project", async () => {
      const caller: Caller = CALLERS[2]!;
      const wholeProject: Caller = {
        name: "a member over the whole project",
        props: () => {
          return propsOf({
            userId: memberId,
            teams: [null],
            scope: PermissionScope.All,
          });
        },
        reaches: [],
      };

      for (const listed of LISTED) {
        const read: (who: Caller) => () => Promise<unknown> = (
          who: Caller,
        ): (() => Promise<unknown>) => {
          return async (): Promise<unknown> => {
            await list({ listed, caller: who });
            return await count({ listed, caller: who });
          };
        };

        const after: Array<string> = await statementsOf(read(caller));
        const before: Array<string> = await asBefore(() => {
          return statementsOf(read(caller));
        });
        const overTheProject: Array<string> = await statementsOf(
          read(wholeProject),
        );

        const ownerTablesRead: (statements: Array<string>) => Array<string> = (
          statements: Array<string>,
        ): Array<string> => {
          return statements
            .map(firstTableOf)
            .filter((table: string | null): table is string => {
              return Boolean(table && OWNER_TABLE.test(table));
            });
        };

        // Now: the owner tables are read inside the list's and the count's own statements.
        expect({ listed: listed.name, read: ownerTablesRead(after) }).toEqual({
          listed: listed.name,
          read: [],
        });
        expect({ listed: listed.name, statements: after.length }).toEqual({
          listed: listed.name,
          statements: overTheProject.length,
        });
        expect(
          after.every((statement: string): boolean => {
            return firstTableOf(statement) === listed.table;
          }),
        ).toBe(true);

        // Before: each read was preceded by its own reads of the owner tables.
        expect(ownerTablesRead(before).length).toBeGreaterThan(0);
        expect(before.length).toBe(
          after.length + ownerTablesRead(before).length,
        );
      }
    });

    describe("a member owning 12,000 monitors through a team", () => {
      const BULK: number = 12000;
      const caller: () => Caller = (): Caller => {
        return CALLERS[1]!;
      };
      let bulkIds: Array<string> = [];

      beforeAll(async () => {
        const rows: Array<{ _id: string }> = await database.query(
          `INSERT INTO "${schema}"."Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "version")
           SELECT ('10000000-0000-4000-8000-' || lpad(to_hex(g), 12, '0'))::uuid, $1, 'Bulk ' || g, 'bulk-' || g, 'Manual', $2, 1
           FROM generate_series(1, ${BULK}) AS g
           RETURNING "_id"`,
          [projectId.toString(), ObjectID.generate().toString()],
        );

        bulkIds = rows
          .map((row: { _id: string }): string => {
            return row._id;
          })
          .sort();

        const teams: string = ownerTablesOf(Monitor).teamTable.tableName;

        await database.query(
          `INSERT INTO "${schema}"."${teams}" ("_id", "projectId", "monitorId", "teamId", "version")
           SELECT ('20000000-0000-4000-8000-' || lpad(to_hex(g), 12, '0'))::uuid, $1, ('10000000-0000-4000-8000-' || lpad(to_hex(g), 12, '0'))::uuid, $2, 1
           FROM generate_series(1, ${BULK}) AS g`,
          [projectId.toString(), teamA.toString()],
        );

        await database.query(`ANALYZE "${schema}"."Monitor"`);
        await database.query(`ANALYZE "${schema}"."${teams}"`);
      }, 600000);

      afterAll(async () => {
        if (database?.isInitialized) {
          const teams: string = ownerTablesOf(Monitor).teamTable.tableName;

          await database.query(
            `DELETE FROM "${schema}"."${teams}" WHERE "_id"::text LIKE '20000000-%'`,
          );
          await database.query(
            `DELETE FROM "${schema}"."Monitor" WHERE "_id"::text LIKE '10000000-%'`,
          );
        }
      }, 120000);

      test("counts, pages to and reads every one of them - where 10,000 were seen before", async () => {
        const monitors: Listed = LISTED[0]!;
        const expected: Array<string> = [
          ...expectedOf(monitors, caller()),
          ...bulkIds,
        ].sort();

        expect(bulkIds).toHaveLength(BULK);

        const counted: number = await count({
          listed: monitors,
          caller: caller(),
        });

        expect(counted).toBe(expected.length);

        // Before: the team's owner rows were read up to 10,000.
        const countedBefore: number = await asBefore(() => {
          return count({ listed: monitors, caller: caller() });
        });

        expect(countedBefore).toBeLessThan(expected.length);
        expect(countedBefore).toBeLessThanOrEqual(LIMIT_MAX + 1);

        // The last page.
        const lastPage: Array<string> = await list({
          listed: monitors,
          caller: caller(),
          skip: expected.length - 5,
          limit: 10,
        });

        expect(lastPage).toEqual(expected.slice(-5));

        // Every 1,000th, and the last, by id.
        for (let index: number = 999; index < BULK; index += 1000) {
          expect(
            await isFound({
              listed: monitors,
              caller: caller(),
              id: bulkIds[index]!,
            }),
          ).toBe(true);
        }

        // A member through team B alone owns none of them.
        expect(
          await isFound({
            listed: monitors,
            caller: {
              name: "a member through team B",
              props: () => {
                return propsOf({ userId: memberId, teams: [teamB] });
              },
              reaches: ["member", "teamB"],
            },
            id: bulkIds[BULK - 1]!,
          }),
        ).toBe(false);
      });

      /*
       * A check that needs who owns a record in memory - a create's parent,
       * an update's rows, the columns kept to owners - reads the owner rows
       * of the records it asks about alone: never every record the member
       * owns, which was read 10,000 a table at most, the rest left out.
       */
      test("a check that needs who owns one in memory finds the last of them, by its owner rows alone", async () => {
        const last: string = bulkIds[BULK - 1]!;
        const ownedByNobody: string = idOf("Monitor", "nobody");
        const props: DatabaseCommonInteractionProps = caller().props();

        // Adding an owner to it on team A's grant (CreateScopePermission).
        for (const [parentId, isOwned] of [
          [last, true],
          [bulkIds[0]!, true],
          [ownedByNobody, false],
        ] as Array<[string, boolean]>) {
          expect({
            parentId: parentId,
            isOwned: await CreateScopePermission.isOwnedParent({
              modelType: MonitorOwnerUser,
              parentId: parentId,
              props: props,
              ownedParentIds: [],
              teamIds: [teamA],
            }),
          }).toEqual({ parentId: parentId, isOwned: isOwned });
        }

        let owned: Array<ObjectID> = [];

        const statements: Array<string> = await statementsOf(async () => {
          owned = await OwnedScopePermission.getOwnedIds(
            Monitor,
            props,
            [teamA],
            [last, ownedByNobody],
          );
        });

        expect(
          owned.map((id: ObjectID): string => {
            return id.toString().toLowerCase();
          }),
        ).toEqual([last]);

        // One read of each owner table, of the two monitors asked about.
        expect(statements.map(firstTableOf).sort()).toEqual(
          [
            ownerTablesOf(Monitor).teamTable.tableName,
            ownerTablesOf(Monitor).userTable.tableName,
          ].sort(),
        );

        // Before: every monitor the member owned, read 10,000 a table at most.
        const everyOwned: Array<string> = (
          await (
            OwnedScopePermission as unknown as {
              getAllowedResourceIds: (
                modelType: typeof Monitor,
                props: DatabaseCommonInteractionProps,
                teamIds: Array<ObjectID>,
              ) => Promise<Array<ObjectID>>;
            }
          ).getAllowedResourceIds(Monitor, props, [teamA])
        ).map((id: ObjectID): string => {
          return id.toString().toLowerCase();
        });

        expect(everyOwned.length).toBeLessThanOrEqual(2 * LIMIT_MAX);
        expect(everyOwned).not.toContain(last);
      });

      test("an update reaches the last of them", async () => {
        const last: string = bulkIds[BULK - 1]!;

        try {
          await serviceOf(Monitor).updateOneById({
            id: new ObjectID(last),
            data: { description: "The last of 12,000" } as never,
            props: caller().props(),
          });

          const rows: Array<{ description: string | null }> =
            await database.query(
              `SELECT "description" FROM "${schema}"."Monitor" WHERE "_id" = $1`,
              [last],
            );

          expect(rows[0]?.description).toBe("The last of 12,000");
        } finally {
          await database.query(
            `UPDATE "${schema}"."Monitor" SET "description" = NULL WHERE "_id" = $1`,
            [last],
          );
        }
      });
    });
  },
);
