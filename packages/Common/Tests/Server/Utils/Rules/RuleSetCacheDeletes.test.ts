jest.mock("isolated-vm", () => {
  return {};
});

import Entities from "../../../../Models/DatabaseModels/Index";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IncidentPrivacyRule from "../../../../Models/DatabaseModels/IncidentPrivacyRule";
import Label from "../../../../Models/DatabaseModels/Label";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import Redis from "../../../../Server/Infrastructure/Redis";
import DatabaseService from "../../../../Server/Services/DatabaseService";
import FindBy from "../../../../Server/Types/Database/FindBy";
import Select from "../../../../Server/Types/Database/Select";
import RuleSetCache, {
  NamingColumn,
  RULE_SET_MODELS,
  RuleSetQuery,
  RulesChangedByDelete,
} from "../../../../Server/Utils/Rules/RuleSetCache";
import logger from "../../../../Server/Utils/Logger";
import AppMetrics from "../../../../Server/Utils/Telemetry/AppMetrics";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import { DataSource, EntitySchema } from "typeorm";
import { RelationMetadata } from "typeorm/metadata/RelationMetadata";

/*
 * A RECORD THE RULES NAME, DELETED: WHOSE RULES ARE READ AGAIN (#12188).
 *
 * The database takes a deleted record out of every rule's list, or empties
 * a rule's column naming it. RuleSetCache.beforeDelete reads, before the
 * DELETE, the projects of the rules that name the records - in one
 * statement - and afterDelete starts a new generation of those projects and
 * of the records' own, not of every project's. Every project's still, for
 * what cannot be read so: a person, a project, a record of no project, a
 * failed read. Redis is a map here, and the schema is the entities' own
 * metadata. RuleSetCachePostgres.test.ts holds the same to a real database.
 */

type Row = Record<string, unknown>;

interface Statement {
  sql: string;
  parameters: Array<unknown>;
}

// The named tables whose deletes are read by what names their records.
const TABLES_READ: Array<string> = [
  "AlertSeverity",
  "CodeRepository",
  "ExternalMcpServer",
  // An on-call rule's working-hours holidays (#12639).
  "HolidayCalendar",
  "IncidentRole",
  "IncidentSeverity",
  "Label",
  "LlmProvider",
  "Monitor",
  "OnCallDutyPolicy",
  "Runbook",
  "Runner",
  "Service",
  "Team",
];

const SELECT: Select<IncidentPrivacyRule> = {
  _id: true,
  name: true,
  incidentLabels: { _id: true },
};

let redis: Map<string, string>;
let dataSource: DataSource;

beforeAll(async () => {
  dataSource = new DataSource({ type: "postgres", entities: Entities });

  // The entities' metadata, as a connected data source holds it.
  await (
    dataSource as unknown as { buildMetadatas: () => Promise<void> }
  ).buildMetadatas();
});

beforeEach(() => {
  redis = new Map<string, string>();

  RuleSetCache.clear();

  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(dataSource);

  for (const level of ["debug", "info", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation(() => {
      return undefined as never;
    });
  }

  jest
    .spyOn(GlobalCache, "getString")
    .mockImplementation(async (namespace: string, key: string) => {
      return redis.get(`${namespace}-${key}`) ?? null;
    });

  jest
    .spyOn(GlobalCache, "setString")
    .mockImplementation(
      async (namespace: string, key: string, value: string) => {
        redis.set(`${namespace}-${key}`, value);
      },
    );
});

afterEach(() => {
  jest.restoreAllMocks();
  RuleSetCache.clear();
});

// A query that answers the naming read with these rows, and keeps its statements.
function answering(answer: unknown | (() => Promise<unknown>)): {
  query: RuleSetQuery;
  statements: Array<Statement>;
} {
  const statements: Array<Statement> = [];

  return {
    statements,
    query: async (sql: string, parameters: Array<unknown>) => {
      statements.push({ sql, parameters });

      return typeof answer === "function"
        ? await (answer as () => Promise<unknown>)()
        : answer;
    },
  };
}

// Projects' rows, as the naming read answers.
function projectsAnswer(
  projectIds: Array<ObjectID | string | null>,
): Array<Row> {
  return projectIds.map((projectId: ObjectID | string | null): Row => {
    return { projectId: projectId === null ? null : projectId.toString() };
  });
}

// A record of a project, as a delete reads it: its id and project.
function recordOf<TModel extends BaseModel>(
  modelType: { new (): TModel },
  projectId: ObjectID | null,
): TModel {
  const record: TModel = new modelType();
  record._id = ObjectID.generate().toString();
  (record as unknown as Row)["projectId"] = projectId;
  return record;
}

/*
 * Reads projects' privacy rules through the cache, and says how many reads
 * of each project reached the database.
 */
function reader(): {
  read: (...projectIds: Array<ObjectID>) => Promise<void>;
  readsOf: (projectId: ObjectID) => number;
} {
  const model: IncidentPrivacyRule = new IncidentPrivacyRule();
  const findBy: Mock<
    (findBy: FindBy<IncidentPrivacyRule>) => Promise<Array<IncidentPrivacyRule>>
  > = jest.fn(
    async (
      _findBy: FindBy<IncidentPrivacyRule>,
    ): Promise<Array<IncidentPrivacyRule>> => {
      const rule: IncidentPrivacyRule = new IncidentPrivacyRule();
      rule._id = ObjectID.generate().toString();
      rule.name = "Payments";
      rule.incidentLabels = [];
      return [rule];
    },
  );
  const service: DatabaseService<IncidentPrivacyRule> = {
    getModel: (): IncidentPrivacyRule => {
      return model;
    },
    findBy: findBy,
  } as unknown as DatabaseService<IncidentPrivacyRule>;

  return {
    read: async (...projectIds: Array<ObjectID>): Promise<void> => {
      for (const projectId of projectIds) {
        await RuleSetCache.findEnabledRules<IncidentPrivacyRule>({
          service,
          projectId,
          select: SELECT,
        });
      }
    },
    readsOf: (projectId: ObjectID): number => {
      return findBy.mock.calls.filter(
        (call: [FindBy<IncidentPrivacyRule>]): boolean => {
          return (
            String((call[0].query as Row)["projectId"]) === projectId.toString()
          );
        },
      ).length;
    },
  };
}

function sortedColumns(columns: Array<NamingColumn>): Array<NamingColumn> {
  return [...columns].sort((a: NamingColumn, b: NamingColumn): number => {
    return JSON.stringify(a).localeCompare(JSON.stringify(b));
  });
}

describe("RuleSetCache: what names each record a rule can name", () => {
  test("every named table is read by what names its records, but a person's and a project's", () => {
    const tables: ReturnType<typeof RuleSetCache.buildTables> =
      RuleSetCache.buildTables(dataSource.entityMetadatas);

    expect(Array.from(tables.namingColumns.keys()).sort()).toEqual(TABLES_READ);

    /*
     * A person belongs to no one project; a project's records go with it.
     * Their deletes start a new generation of every project, as before.
     */
    expect(
      Array.from(tables.namedTables)
        .filter((table: string): boolean => {
          return !tables.namingColumns.has(table);
        })
        .sort(),
    ).toEqual(["Project", "User"]);

    /*
     * A delete reads its rows with their tenant column (DatabaseService):
     * for each of these, the project column beforeDelete takes - else each
     * of their deletes would read every project's rules again.
     */
    for (const table of TABLES_READ) {
      const modelType: { new (): BaseModel } | undefined = (
        Entities as Array<{ new (): BaseModel }>
      ).find((entity: { new (): BaseModel }): boolean => {
        return new entity().tableName === table;
      });

      expect({
        table,
        tenantColumn: new modelType!().getTenantColumn(),
      }).toEqual({ table, tenantColumn: "projectId" });
    }

    // A rule's table, a list's and what is deleted with a project: never read so.
    for (const table of [
      "IncidentPrivacyRule",
      "IncidentPrivacyRuleIncidentLabel",
      "Reseller",
      "ResellerPlan",
    ]) {
      expect(tables.deleteTables.has(table)).toBe(true);
      expect(tables.namingColumns.has(table)).toBe(false);
    }
  });

  test("every relation of every rule kept to such a table is read - a list by its join table, a column of the rule's own - and nothing else", () => {
    const tables: ReturnType<typeof RuleSetCache.buildTables> =
      RuleSetCache.buildTables(dataSource.entityMetadatas);
    const expected: Map<string, Array<NamingColumn>> = new Map<
      string,
      Array<NamingColumn>
    >();

    for (const modelType of RULE_SET_MODELS) {
      const metadata: ReturnType<DataSource["getMetadata"]> =
        dataSource.getMetadata(modelType);

      for (const relation of metadata.relations as Array<RelationMetadata>) {
        const table: string = relation.inverseEntityMetadata.tableName;

        if (!TABLES_READ.includes(table)) {
          continue;
        }

        const column: NamingColumn = relation.junctionEntityMetadata
          ? {
              ruleTable: metadata.tableName,
              joinTable: relation.junctionEntityMetadata.tableName,
              ruleColumn: relation.joinColumns[0]!.databaseName,
              recordColumn: relation.inverseJoinColumns[0]!.databaseName,
            }
          : {
              ruleTable: metadata.tableName,
              joinTable: null,
              ruleColumn: null,
              recordColumn: relation.joinColumns[0]!.databaseName,
            };

        expected.set(table, [...(expected.get(table) || []), column]);
      }
    }

    for (const table of TABLES_READ) {
      expect({
        table,
        columns: sortedColumns(tables.namingColumns.get(table)!),
      }).toEqual({ table, columns: sortedColumns(expected.get(table)!) });
    }

    // The issue's: a monitor's 13 lists, a label's 32, a team's 6 and 2 columns.
    expect(tables.namingColumns.get("Monitor")).toHaveLength(13);
    expect(tables.namingColumns.get("Label")).toHaveLength(32);
    expect(sortedColumns(tables.namingColumns.get("Team")!)).toEqual(
      sortedColumns([
        {
          ruleTable: "IncidentGroupingRule",
          joinTable: null,
          ruleColumn: null,
          recordColumn: "defaultAssignToTeamId",
        },
        {
          ruleTable: "IncidentGroupingRule",
          joinTable: "IncidentGroupingRuleEpisodeOwnerTeam",
          ruleColumn: "incidentGroupingRuleId",
          recordColumn: "teamId",
        },
        {
          ruleTable: "AlertGroupingRule",
          joinTable: null,
          ruleColumn: null,
          recordColumn: "defaultAssignToTeamId",
        },
        {
          ruleTable: "AlertGroupingRule",
          joinTable: "AlertGroupingRuleEpisodeOwnerTeam",
          ruleColumn: "alertGroupingRuleId",
          recordColumn: "teamId",
        },
        {
          ruleTable: "AlertOwnerRule",
          joinTable: "AlertOwnerRuleOwnerTeam",
          ruleColumn: "alertOwnerRuleId",
          recordColumn: "teamId",
        },
        {
          ruleTable: "AlertOwnerRule",
          joinTable: "AlertOwnerRuleCreatorTeam",
          ruleColumn: "alertOwnerRuleId",
          recordColumn: "teamId",
        },
        {
          ruleTable: "IncidentOwnerRule",
          joinTable: "IncidentOwnerRuleOwnerTeam",
          ruleColumn: "incidentOwnerRuleId",
          recordColumn: "teamId",
        },
        {
          ruleTable: "IncidentOwnerRule",
          joinTable: "IncidentOwnerRuleCreatorTeam",
          ruleColumn: "incidentOwnerRuleId",
          recordColumn: "teamId",
        },
      ]),
    );

    // Every rule kept has the project column the read takes.
    for (const modelType of RULE_SET_MODELS) {
      expect(
        dataSource
          .getMetadata(modelType)
          .findColumnWithPropertyName("projectId"),
      ).toBeTruthy();
    }
  });

  test("one statement: each list's join table joined to its rule, each column of a rule's own, by the records' ids", () => {
    const tables: ReturnType<typeof RuleSetCache.buildTables> =
      RuleSetCache.buildTables(dataSource.entityMetadatas);

    expect(
      RuleSetCache.buildNamingProjectsQuery(
        tables.namingColumns.get("LlmProvider")!,
      ),
    ).toBe(
      'SELECT "projectId"::text AS "projectId" FROM "AutoRemediationRule" WHERE "llmProviderId" = ANY($1::uuid[])',
    );

    expect(
      RuleSetCache.buildNamingProjectsQuery(
        tables.namingColumns.get("Runner")!,
      ),
    ).toBe(
      'SELECT r."projectId"::text AS "projectId" FROM "AutoRemediationRuleRunner" j JOIN "AutoRemediationRule" r ON r."_id" = j."autoRemediationRuleId" WHERE j."runnerId" = ANY($1::uuid[]) UNION SELECT "projectId"::text AS "projectId" FROM "AutoRemediationRule" WHERE "runnerId" = ANY($1::uuid[])',
    );

    // A label's: 32 lists, one branch each, one parameter for all.
    const label: string = RuleSetCache.buildNamingProjectsQuery(
      tables.namingColumns.get("Label")!,
    );
    const branches: Array<string> = label.split(" UNION ");

    expect(branches).toHaveLength(32);

    for (const branch of branches) {
      expect(branch).toMatch(
        /^SELECT r\."projectId"::text AS "projectId" FROM "[A-Za-z]+" j JOIN "[A-Za-z]+Rule" r ON r\."_id" = j\."[A-Za-z]+RuleId" WHERE j\."labelId" = ANY\(\$1::uuid\[\]\)$/,
      );
    }

    expect(
      label.match(/\$\d/g)!.every((parameter: string) => {
        return parameter === "$1";
      }),
    ).toBe(true);
  });

  test("a schema's own: read by what names it only while nothing else of its delete reaches the rules", async () => {
    // A rule kind by a kept rule's table, and what its relations name.
    const schema: DataSource = new DataSource({
      type: "postgres",
      entities: [
        new EntitySchema<Row>({
          name: "IncidentPrivacyRule",
          tableName: "IncidentPrivacyRule",
          columns: {
            _id: { type: "uuid", primary: true },
            projectId: { type: "uuid", nullable: true },
            spareDrawerId: { type: "uuid", nullable: true },
          },
          relations: {
            tags: {
              type: "many-to-many",
              target: "Tag",
              joinTable: {
                name: "RuleTag",
                joinColumn: { name: "ruleId", referencedColumnName: "_id" },
                inverseJoinColumn: {
                  name: "tagId",
                  referencedColumnName: "_id",
                },
              },
            },
            folder: {
              type: "many-to-one",
              target: "Folder",
              joinColumn: { name: "folderId" },
              onDelete: "SET NULL",
            },
            person: {
              type: "many-to-one",
              target: "Person",
              joinColumn: { name: "personId" },
              onDelete: "SET NULL",
            },
            steps: {
              type: "one-to-many",
              target: "Step",
              inverseSide: "rule",
            },
            shelf: {
              type: "many-to-one",
              target: "Shelf",
              joinColumn: { name: "shelfId" },
              onDelete: "SET NULL",
            },
            drawer: {
              type: "many-to-one",
              target: "Drawer",
              joinColumn: { name: "drawerId" },
              onDelete: "SET NULL",
            },
            runbook: {
              type: "many-to-one",
              target: "Runbook",
              joinColumn: { name: "runbookId" },
              onDelete: "SET NULL",
            },
          },
          // A column of the rule's own no relation reads.
          foreignKeys: [
            {
              target: "Drawer",
              columnNames: ["spareDrawerId"],
              referencedColumnNames: ["_id"],
              onDelete: "SET NULL",
            },
          ],
        }),
        // Named by a list.
        new EntitySchema<Row>({
          name: "Tag",
          tableName: "Tag",
          columns: {
            _id: { type: "uuid", primary: true },
            projectId: { type: "uuid", nullable: true },
          },
          relations: {
            // A folder's delete takes its tags with it.
            folder: {
              type: "many-to-one",
              target: "Folder",
              joinColumn: { name: "folderId" },
              onDelete: "CASCADE",
            },
          },
        }),
        new EntitySchema<Row>({
          name: "Folder",
          tableName: "Folder",
          columns: {
            _id: { type: "uuid", primary: true },
            projectId: { type: "uuid", nullable: true },
          },
        }),
        // No project of its own.
        new EntitySchema<Row>({
          name: "Person",
          tableName: "Person",
          columns: { _id: { type: "uuid", primary: true } },
        }),
        // Points at the rule: a list a join table does not hold.
        new EntitySchema<Row>({
          name: "Step",
          tableName: "Step",
          columns: {
            _id: { type: "uuid", primary: true },
            projectId: { type: "uuid", nullable: true },
          },
          relations: {
            rule: {
              type: "many-to-one",
              target: "IncidentPrivacyRule",
              joinColumn: { name: "ruleId" },
              inverseSide: "steps",
              onDelete: "CASCADE",
            },
          },
        }),
        new EntitySchema<Row>({
          name: "Shelf",
          tableName: "Shelf",
          columns: {
            _id: { type: "uuid", primary: true },
            projectId: { type: "uuid", nullable: true },
          },
        }),
        new EntitySchema<Row>({
          name: "Drawer",
          tableName: "Drawer",
          columns: {
            _id: { type: "uuid", primary: true },
            projectId: { type: "uuid", nullable: true },
          },
        }),
        /*
         * A runbook's name is a column a read takes (RELATED_COLUMNS_READ):
         * a shelf's delete empties it. Its drawer is not read.
         */
        new EntitySchema<Row>({
          name: "Runbook",
          tableName: "Runbook",
          columns: {
            _id: { type: "uuid", primary: true },
            projectId: { type: "uuid", nullable: true },
          },
          relations: {
            name: {
              type: "many-to-one",
              target: "Shelf",
              joinColumn: { name: "name" },
              onDelete: "SET NULL",
            },
            drawer: {
              type: "many-to-one",
              target: "Drawer",
              joinColumn: { name: "drawerId" },
              onDelete: "SET NULL",
            },
          },
        }),
      ],
    });

    await (
      schema as unknown as { buildMetadatas: () => Promise<void> }
    ).buildMetadatas();

    const tables: ReturnType<typeof RuleSetCache.buildTables> =
      RuleSetCache.buildTables(schema.entityMetadatas);

    expect(Array.from(tables.namedTables).sort()).toEqual([
      "Drawer",
      "Folder",
      "Person",
      "Runbook",
      "Shelf",
      "Step",
      "Tag",
    ]);

    expect(Array.from(tables.namingColumns.keys()).sort()).toEqual([
      "Drawer",
      "Runbook",
      "Tag",
    ]);

    // A tag, by its list.
    expect(tables.namingColumns.get("Tag")).toEqual([
      {
        ruleTable: "IncidentPrivacyRule",
        joinTable: "RuleTag",
        ruleColumn: "ruleId",
        recordColumn: "tagId",
      },
    ]);

    // A drawer, by the rule's relation and by its column no relation reads.
    expect(sortedColumns(tables.namingColumns.get("Drawer")!)).toEqual(
      sortedColumns([
        {
          ruleTable: "IncidentPrivacyRule",
          joinTable: null,
          ruleColumn: null,
          recordColumn: "drawerId",
        },
        {
          ruleTable: "IncidentPrivacyRule",
          joinTable: null,
          ruleColumn: null,
          recordColumn: "spareDrawerId",
        },
      ]),
    );

    /*
     * Not read: a folder (its tags go with it), a person (of no project), a
     * step (it points at the rule), a shelf (it empties a runbook's name).
     */
    for (const table of ["Folder", "Person", "Step", "Shelf"]) {
      expect(tables.deleteTables.has(table)).toBe(true);
      expect(tables.namingColumns.has(table)).toBe(false);
    }
  });
});

describe("RuleSetCache.beforeDelete: whose rules a delete changes", () => {
  const projectId: ObjectID = ObjectID.generate();
  const otherProjectId: ObjectID = ObjectID.generate();

  test("monitors named by a rule of their project: that project's, read in one statement by the monitors' ids", async () => {
    const monitors: Array<Monitor> = [
      recordOf(Monitor, projectId),
      recordOf(Monitor, projectId),
    ];
    const { query, statements } = answering(projectsAnswer([projectId]));

    const changed: RulesChangedByDelete | null =
      await RuleSetCache.beforeDelete({
        tableName: "Monitor",
        rows: [...monitors, monitors[0]!],
        query,
      });

    expect(changed).toEqual({
      everyProject: false,
      projectIds: [projectId.toString().toLowerCase()],
    });

    expect(statements).toHaveLength(1);
    expect(statements[0]!.sql).toBe(
      RuleSetCache.buildNamingProjectsQuery(
        RuleSetCache.getTables()!.namingColumns.get("Monitor")!,
      ),
    );
    // Each id once, as the database compares them.
    expect(statements[0]!.parameters).toEqual([
      monitors.map((monitor: Monitor): string => {
        return monitor._id!.toLowerCase();
      }),
    ]);
  });

  test("a monitor no rule names: its own project's alone", async () => {
    const { query } = answering([]);

    expect(
      await RuleSetCache.beforeDelete({
        tableName: "Monitor",
        rows: [recordOf(Monitor, projectId)],
        query,
      }),
    ).toEqual({
      everyProject: false,
      projectIds: [projectId.toString().toLowerCase()],
    });
  });

  test("a label another project's rule names (saved before rules were held to their project): that project's too", async () => {
    const { query } = answering(projectsAnswer([otherProjectId, projectId]));

    const changed: RulesChangedByDelete | null =
      await RuleSetCache.beforeDelete({
        tableName: "Label",
        rows: [recordOf(Label, projectId)],
        query,
      });

    expect(changed!.everyProject).toBe(false);
    expect([...changed!.projectIds].sort()).toEqual(
      [
        projectId.toString().toLowerCase(),
        otherProjectId.toString().toLowerCase(),
      ].sort(),
    );
  });

  test("records of two projects deleted together: both projects'", async () => {
    const { query } = answering([]);

    const changed: RulesChangedByDelete | null =
      await RuleSetCache.beforeDelete({
        tableName: "Team",
        rows: [
          { _id: ObjectID.generate().toString(), projectId: projectId },
          {
            _id: ObjectID.generate().toString(),
            projectId: otherProjectId.toString().toUpperCase(),
          },
        ],
        query,
      });

    expect([...changed!.projectIds].sort()).toEqual(
      [
        projectId.toString().toLowerCase(),
        otherProjectId.toString().toLowerCase(),
      ].sort(),
    );
  });

  test.each([
    // A person belongs to no one project.
    ["User"],
    // A project's records go with it.
    ["Project"],
    ["Reseller"],
    ["ResellerPlan"],
    // A list's join table: its rows hold no project.
    ["IncidentPrivacyRuleIncidentLabel"],
  ])("a %s: every project's, read nothing", async (tableName: string) => {
    const { query, statements } = answering([]);

    expect(
      await RuleSetCache.beforeDelete({
        tableName,
        rows: [{ _id: ObjectID.generate().toString(), projectId }],
        query,
      }),
    ).toEqual({ everyProject: true, projectIds: [] });

    expect(statements).toHaveLength(0);
  });

  test("a record of no project (a global LLM provider), or one whose id is not known: every project's, read nothing", async () => {
    const { query, statements } = answering([]);

    expect(
      await RuleSetCache.beforeDelete({
        tableName: "LlmProvider",
        rows: [{ _id: ObjectID.generate().toString(), projectId: null }],
        query,
      }),
    ).toEqual({ everyProject: true, projectIds: [] });

    expect(
      await RuleSetCache.beforeDelete({
        tableName: "Monitor",
        rows: [{ projectId }],
        query,
      }),
    ).toEqual({ everyProject: true, projectIds: [] });

    expect(statements).toHaveLength(0);
  });

  test("a rule of no project naming it: every project's", async () => {
    const { query } = answering(projectsAnswer([projectId, null]));

    expect(
      await RuleSetCache.beforeDelete({
        tableName: "Monitor",
        rows: [recordOf(Monitor, projectId)],
        query,
      }),
    ).toEqual({ everyProject: true, projectIds: [] });
  });

  test("a read that fails, or answers what it cannot read: every project's, and the delete goes on", async () => {
    const failing: { query: RuleSetQuery } = answering(async () => {
      throw new Error("canceling statement due to lock timeout");
    });

    await expect(
      RuleSetCache.beforeDelete({
        tableName: "Monitor",
        rows: [recordOf(Monitor, projectId)],
        query: failing.query,
      }),
    ).resolves.toEqual({ everyProject: true, projectIds: [] });

    expect(logger.error).toHaveBeenCalled();

    const { query } = answering({ rowCount: 0 });

    expect(
      await RuleSetCache.beforeDelete({
        tableName: "Monitor",
        rows: [recordOf(Monitor, projectId)],
        query,
      }),
    ).toEqual({ everyProject: true, projectIds: [] });
  });

  test.each([
    // A delete that changes no rule.
    ["Probe"],
    ["IncidentNote"],
    ["TelemetryException"],
    // A rule's own: afterDelete reads its rows' projects.
    ["IncidentPrivacyRule"],
    ["AutoRemediationRule"],
  ])("a %s: nothing, read nothing", async (tableName: string) => {
    const { query, statements } = answering([]);

    expect(
      await RuleSetCache.beforeDelete({
        tableName,
        rows: [{ _id: ObjectID.generate().toString(), projectId }],
        query,
      }),
    ).toBeNull();

    expect(statements).toHaveLength(0);
  });

  test("no rows, no table or no data source yet: nothing, read nothing", async () => {
    const { query, statements } = answering([]);

    expect(
      await RuleSetCache.beforeDelete({
        tableName: "Monitor",
        rows: [],
        query,
      }),
    ).toBeNull();
    expect(
      await RuleSetCache.beforeDelete({
        tableName: undefined,
        rows: [recordOf(Monitor, projectId)],
        query,
      }),
    ).toBeNull();

    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(null);

    expect(
      await RuleSetCache.beforeDelete({
        tableName: "Monitor",
        rows: [recordOf(Monitor, projectId)],
        query,
      }),
    ).toBeNull();

    expect(statements).toHaveLength(0);
  });
});

describe("RuleSetCache.afterDelete: the projects read alone are read again", () => {
  const projectId: ObjectID = ObjectID.generate();
  const otherProjectId: ObjectID = ObjectID.generate();
  const quietProjectId: ObjectID = ObjectID.generate();

  test("a monitor a rule of another project names: its project's and that project's rules are read again; a project whose rules name none of it keeps its own", async () => {
    const { read, readsOf } = reader();

    await read(projectId, otherProjectId, quietProjectId);

    const monitor: Monitor = recordOf(Monitor, projectId);
    const { query } = answering(projectsAnswer([otherProjectId]));

    const changed: RulesChangedByDelete | null =
      await RuleSetCache.beforeDelete({
        tableName: "Monitor",
        rows: [monitor],
        query,
      });

    await RuleSetCache.afterDelete({
      tableName: "Monitor",
      rows: [monitor],
      changed,
    });

    await read(projectId, otherProjectId, quietProjectId);

    expect(readsOf(projectId)).toBe(2);
    expect(readsOf(otherProjectId)).toBe(2);
    expect(readsOf(quietProjectId)).toBe(1);
  });

  test("a monitor no rule names: its own project's rules alone", async () => {
    const { read, readsOf } = reader();

    await read(projectId, otherProjectId);

    const monitor: Monitor = recordOf(Monitor, projectId);
    const { query } = answering([]);

    await RuleSetCache.afterDelete({
      tableName: "Monitor",
      rows: [monitor],
      changed: await RuleSetCache.beforeDelete({
        tableName: "Monitor",
        rows: [monitor],
        query,
      }),
    });

    await read(projectId, otherProjectId);

    expect(readsOf(projectId)).toBe(2);
    expect(readsOf(otherProjectId)).toBe(1);
  });

  test.each([
    ["every project's", { everyProject: true, projectIds: [] }],
    ["nothing read", null],
    ["nothing said", undefined],
    // Never "none": the records' own projects are always among them.
    ["no project", { everyProject: false, projectIds: [] }],
  ])(
    "a delete beforeDelete said changes %s: every project's rules are read again",
    async (_case: string, changed: RulesChangedByDelete | null | undefined) => {
      const { read, readsOf } = reader();

      await read(projectId, quietProjectId);

      await RuleSetCache.afterDelete({
        tableName: "Label",
        rows: [recordOf(Label, projectId)],
        changed,
      });

      await read(projectId, quietProjectId);

      expect(readsOf(projectId)).toBe(2);
      expect(readsOf(quietProjectId)).toBe(2);
    },
  );

  test("what beforeDelete read counts only for a table whose delete changes rules: a rule's rows say their own projects, a probe's change nothing", async () => {
    const { read, readsOf } = reader();

    await read(projectId, otherProjectId);

    // A rule of the project deleted: its project, whatever else is handed.
    await RuleSetCache.afterDelete({
      tableName: "IncidentPrivacyRule",
      rows: [{ _id: ObjectID.generate().toString(), projectId }],
      changed: { everyProject: true, projectIds: [] },
    });

    // A probe deleted: nothing.
    await RuleSetCache.afterDelete({
      tableName: "Probe",
      rows: [{ _id: ObjectID.generate().toString(), projectId }],
      changed: {
        everyProject: false,
        projectIds: [otherProjectId.toString()],
      },
    });

    await read(projectId, otherProjectId);

    expect(readsOf(projectId)).toBe(2);
    expect(readsOf(otherProjectId)).toBe(1);
  });
});

describe("RuleSetCache: every new generation is counted", () => {
  const projectId: ObjectID = ObjectID.generate();

  test("by scope and cause, so every-project generations can be watched to stay near none", async () => {
    const add: Mock<(value: number, attributes: Row) => void> = jest.fn();

    jest
      .spyOn(AppMetrics, "getRuleSetCacheGenerationCounter")
      .mockReturnValue({ add } as never);

    const attributes: () => Array<Row> = (): Array<Row> => {
      return add.mock.calls.map((call: [number, Row]): Row => {
        expect(call[0]).toBe(1);
        return call[1];
      });
    };

    // A rule written: its project.
    await RuleSetCache.afterCreate({
      tableName: "IncidentPrivacyRule",
      row: { projectId },
    });
    // A monitor deleted, read before: the projects read.
    await RuleSetCache.afterDelete({
      tableName: "Monitor",
      rows: [recordOf(Monitor, projectId)],
      changed: { everyProject: false, projectIds: [projectId.toString()] },
    });
    // A person deleted: every project.
    await RuleSetCache.afterDelete({
      tableName: "User",
      rows: [{ _id: ObjectID.generate().toString() }],
      changed: { everyProject: true, projectIds: [] },
    });
    // A label soft deleted: every project.
    await RuleSetCache.afterUpdate({
      tableName: "Label",
      rows: [recordOf(Label, projectId)],
      written: { deletedAt: new Date() },
    });
    // A rule written without hooks: every project, as a rule's.
    await RuleSetCache.afterWriteWithoutHooks({
      tableName: "IncidentPrivacyRule",
      written: { isEnabled: false },
    });
    // A runbook renamed without hooks.
    await RuleSetCache.afterWriteWithoutHooks({
      tableName: "Runbook",
      written: { name: "Restart" },
    });

    // A hook that could not tell what changed.
    jest.spyOn(RuleSetCache, "getTables").mockImplementation(() => {
      throw new Error("no schema");
    });
    await RuleSetCache.afterDelete({
      tableName: "Label",
      rows: [recordOf(Label, projectId)],
    });

    expect(attributes()).toEqual([
      { scope: "project", cause: "rule" },
      { scope: "project", cause: "named_record_deleted" },
      { scope: "every_project", cause: "named_record_deleted" },
      { scope: "every_project", cause: "named_record_written" },
      { scope: "every_project", cause: "rule" },
      { scope: "every_project", cause: "named_record_written" },
      { scope: "every_project", cause: "unknown" },
    ]);
  });

  test("a counter that throws fails nothing, and the generation still starts", async () => {
    jest
      .spyOn(AppMetrics, "getRuleSetCacheGenerationCounter")
      .mockImplementation(() => {
        throw new Error("no meter");
      });

    const { read, readsOf } = reader();

    await read(projectId);

    await expect(
      RuleSetCache.afterCreate({
        tableName: "IncidentPrivacyRule",
        row: { projectId },
      }),
    ).resolves.toBeUndefined();

    await read(projectId);

    expect(readsOf(projectId)).toBe(2);
  });
});
