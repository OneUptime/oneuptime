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
import fs from "fs";
import path from "path";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import CephCluster from "../../../../Models/DatabaseModels/CephCluster";
import CustomNotificationChannel from "../../../../Models/DatabaseModels/CustomNotificationChannel";
import CustomRole from "../../../../Models/DatabaseModels/CustomRole";
import DataProduct from "../../../../Models/DatabaseModels/DataProduct";
import Entities from "../../../../Models/DatabaseModels/Index";
import IncidentCustomField from "../../../../Models/DatabaseModels/IncidentCustomField";
import IncidentSeverity from "../../../../Models/DatabaseModels/IncidentSeverity";
import KubernetesCluster from "../../../../Models/DatabaseModels/KubernetesCluster";
import Label from "../../../../Models/DatabaseModels/Label";
import MonitorGroup from "../../../../Models/DatabaseModels/MonitorGroup";
import Project from "../../../../Models/DatabaseModels/Project";
import RunbookVariable from "../../../../Models/DatabaseModels/RunbookVariable";
import SecurityWatchlist from "../../../../Models/DatabaseModels/SecurityWatchlist";
import Team from "../../../../Models/DatabaseModels/Team";
import User from "../../../../Models/DatabaseModels/User";
import WorkflowVariable from "../../../../Models/DatabaseModels/WorkflowVariable";
import DatabaseConfig from "../../../../Server/DatabaseConfig";
import EnterpriseEdition from "../../../../Server/Enterprise/EnterpriseEdition";
import {
  getAllEnvVars,
  IsBillingEnabled,
} from "../../../../Server/EnvironmentConfig";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import CephClusterService from "../../../../Server/Services/CephClusterService";
import CustomNotificationChannelService from "../../../../Server/Services/CustomNotificationChannelService";
import CustomRoleService from "../../../../Server/Services/CustomRoleService";
import DataProductService from "../../../../Server/Services/DataProductService";
import DatabaseService from "../../../../Server/Services/DatabaseService";
import IncidentCustomFieldService from "../../../../Server/Services/IncidentCustomFieldService";
import IncidentSeverityService from "../../../../Server/Services/IncidentSeverityService";
import KubernetesClusterService from "../../../../Server/Services/KubernetesClusterService";
import LabelService from "../../../../Server/Services/LabelService";
import MonitorGroupService from "../../../../Server/Services/MonitorGroupService";
import ProjectService from "../../../../Server/Services/ProjectService";
import RunbookVariableService from "../../../../Server/Services/RunbookVariableService";
import SecurityWatchlistService from "../../../../Server/Services/SecurityWatchlistService";
import TeamService from "../../../../Server/Services/TeamService";
import WorkflowVariableService from "../../../../Server/Services/WorkflowVariableService";
import logger from "../../../../Server/Utils/Logger";
import API from "../../../../Utils/API";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import URL from "../../../../Types/API/URL";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SubscriptionPlan from "../../../../Types/Billing/SubscriptionPlan";
import Color from "../../../../Types/Color";
import { getErrorDetails } from "../../../../Types/Exception/BadDataExceptionWithDetails";
import NameTakenException, {
  NAME_TAKEN_BY_ARCHIVED_REFUSAL_CODE,
  NAME_TAKEN_REFUSAL_CODE,
  REFUSAL_CODE_FIELD,
  TAKEN_BY_ID_FIELD,
} from "../../../../Types/Exception/NameTakenException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import Permission from "../../../../Types/Permission";
import { customDomainCaller } from "../../API/CustomDomainCallers";
import InMemoryLocks from "../../TestingUtils/InMemoryLocks";
import { ON_HIGHEST_PLAN } from "../../TestingUtils/RequestPlan";
import { getJestSpyOn } from "../../../Spy";
import { DataSource, EntityMetadata } from "typeorm";
import { ColumnMetadata } from "typeorm/metadata/ColumnMetadata";

/*
 * EVERY REFUSAL OF A TAKEN NAME NAMES THE RECORD THAT HAS IT, ON POSTGRES
 * (#11397).
 *
 * Since #11019 the Terraform provider names the record that holds a taken
 * name, with the exact `terraform import` line, when the refusal carries
 * its id (takenById). Every check that refuses a taken name now sends it,
 * through NameTakenBy: here each one is run through its kind's own service,
 * on real rows, twice -
 *
 *   - by a member who may read the record that has the name: the refusal
 *     carries its id;
 *   - by one who may make the write but may not read that record: the
 *     refusal says that the name is taken, and nothing of the record - no
 *     id, and no word of it they could not have read. On a create that is
 *     the kind's create permission without its read. A rename reads the
 *     row it changes with the caller's read permission, so only a kind
 *     whose records are read one by one - by their labels - has a member
 *     who may rename one and not read its namesake: read and edit scoped
 *     to a label the renamed record has and the other has not. Of every
 *     other kind, whoever may rename one may read them all;
 *
 * and nothing is written either way. Each refusal is answered as the API
 * answers it ({ error, refusalCode, takenById }), and that answer is the one
 * the Terraform provider's tests are held to (Scripts/TerraformProvider/
 * StaticFiles/client_name_taken_recorded_test.go): the provider's error for
 * each is checked against it there, so the recording can never drift from
 * what the server says.
 *
 * Every model's table is made from its own column metadata, without foreign
 * keys or indexes, in a schema of its own dropped afterwards - but the one
 * unique index a data product's name has, which is what refuses it. The
 * lock Require Unique Names takes is held in memory (InMemoryLocks). CI's
 * Common test job sets the flag. Locally, against a throwaway container:
 *
 *   docker run -d --name name-taken-by-pg -e POSTGRES_PASSWORD=password \
 *     -e POSTGRES_DB=oneuptimedb -p 127.0.0.1:55437:5432 postgres:15
 *   RUN_POSTGRES_NAME_TAKEN_BY_TESTS=true \
 *   NAME_TAKEN_BY_TEST_DATABASE_HOST=127.0.0.1 \
 *   NAME_TAKEN_BY_TEST_DATABASE_PORT=55437 \
 *   DATABASE_PASSWORD=password \
 *     npx jest Tests/Server/Infrastructure/Postgres/NameTakenByPostgres.test.ts
 *   docker rm -f name-taken-by-pg
 */

const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_NAME_TAKEN_BY_TESTS"] === "true"
    ? describe
    : describe.skip;

const SCHEMA: string = `name_taken_by_${process.pid}_${Date.now()}`;

/*
 * The ids are fixed, so the answers are the ones the provider's tests
 * hold: the record that has the name, the one renamed onto it, the
 * projects and the person.
 */
const HOLDER_ID: string = "7f0b1d7e-0000-4000-8000-000000011397";
const RENAMED_ID: string = "7f0b1d7e-0000-4000-8000-0000000113a0";
// A project that lets names repeat: only a kind's own rule holds them.
const PROJECT_ID: ObjectID = new ObjectID(
  "7f0b1d7e-0000-4000-8000-0000000113b0",
);
// A project that requires unique names (#10761).
const REQUIRING_PROJECT_ID: ObjectID = new ObjectID(
  "7f0b1d7e-0000-4000-8000-0000000113b1",
);
const USER_ID: ObjectID = new ObjectID("7f0b1d7e-0000-4000-8000-0000000113c0");
// The label a member's read and edit of a kind are scoped to.
const LABEL_ID: string = "7f0b1d7e-0000-4000-8000-0000000113d0";

// The provider's tests, which hold each answer recorded here.
const RECORDED_REFUSALS_FILE: string = path.resolve(
  __dirname,
  "../../../../../../Scripts/TerraformProvider/StaticFiles/client_name_taken_recorded_test.go",
);

// Who is refused: one who may read the record that has the name, or one who may not.
enum Reader {
  MayRead = "may read it",
  MayNotRead = "may not read it",
}

type ModelType = { new (): BaseModel };

interface NameTakenCase {
  // The check that refuses it, as the provider's tests name it.
  thrower: string;
  // The record that has the name, and any other row the write needs.
  rows: () => Promise<void>;
  // The write, made with `props`.
  write: (props: DatabaseCommonInteractionProps) => Promise<unknown>;
  // The props of a caller who may read the record that has the name.
  mayRead: () => DatabaseCommonInteractionProps;
  /*
   * The props of one who may make the write and may not read it. Null
   * where nobody who may make it is kept from reading the record: a rename
   * of a kind read all or none (no labels to read it by), a kind whose
   * every create permission reads it too (custom roles), the custom
   * channels only a master admin makes and reads, and a person's own
   * projects, which are theirs to read.
   */
  mayNotRead: (() => DatabaseCommonInteractionProps) | null;
  code: string;
  // The table that must hold no new row.
  model: ModelType;
}

/*
 * A member's props: exactly `permissions` in `projectId`, on the plan that
 * has every feature, run through the server's own permission checks.
 */
function member(
  permissions: Array<Permission>,
  projectId: ObjectID = PROJECT_ID,
): DatabaseCommonInteractionProps {
  return {
    ...customDomainCaller({
      permissions: permissions,
      projectId: projectId,
    }),
    userId: USER_ID,
    ...ON_HIGHEST_PLAN,
  };
}

// The project's owner: they read every record of it.
function owner(projectId?: ObjectID): DatabaseCommonInteractionProps {
  return member([Permission.ProjectOwner], projectId);
}

/*
 * A member who may create (or edit) the kind and may not read it: the
 * kind's own permission for the write that no read of it lists.
 */
function writerOnly(
  model: ModelType,
  write: "create" | "update",
  projectId?: ObjectID,
): () => DatabaseCommonInteractionProps {
  return (): DatabaseCommonInteractionProps => {
    const instance: BaseModel = new model();
    const reads: Set<Permission> = new Set<Permission>(
      instance.getReadPermissions(),
    );
    const writes: Array<Permission> =
      write === "create"
        ? instance.getCreatePermissions()
        : instance.getUpdatePermissions();

    const permission: Permission | undefined = writes.find(
      (candidate: Permission): boolean => {
        return !reads.has(candidate);
      },
    );

    if (!permission) {
      throw new Error(
        `${instance.tableName} has no ${write} permission without its read.`,
      );
    }

    return member([permission], projectId);
  };
}

/*
 * A member who may read and edit the kind's records with LABEL_ID only:
 * the renamed record has it, the one that has the name has not.
 */
function scopedToLabel(
  model: ModelType,
  projectId?: ObjectID,
): () => DatabaseCommonInteractionProps {
  return (): DatabaseCommonInteractionProps => {
    const instance: BaseModel = new model();
    const roles: Set<Permission> = new Set<Permission>([
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.ProjectUser,
      Permission.Viewer,
    ]);
    const ownOf: (permissions: Array<Permission>) => Permission = (
      permissions: Array<Permission>,
    ): Permission => {
      const own: Permission | undefined = permissions.find(
        (permission: Permission): boolean => {
          return !roles.has(permission);
        },
      );

      if (!own) {
        throw new Error(`${instance.tableName} has no permission of its own.`);
      }

      return own;
    };

    return {
      ...customDomainCaller({
        permissions: [
          ownOf(instance.getReadPermissions()),
          ownOf(instance.getUpdatePermissions()),
        ],
        projectId: projectId || PROJECT_ID,
        labelIds: [new ObjectID(LABEL_ID)],
      }),
      userId: USER_ID,
      ...ON_HIGHEST_PLAN,
    };
  };
}

// What a refused write threw, as a test reads it when it is not what was asked.
function describeRefusal(refusal: unknown): {
  kind: string;
  message: string;
} {
  return {
    kind:
      (refusal as { constructor?: { name?: string } })?.constructor?.name ||
      typeof refusal,
    message: (refusal as Error)?.message || String(refusal),
  };
}

// What a refusal answers over the API: its words, its code, and its id where it carries one.
function answerOf(error: unknown): JSONObject {
  return {
    ...getErrorDetails(error),
    error: (error as Error).message,
  };
}

/*
 * The answers the provider's tests hold, by thrower and by who was refused:
 * `case_` and `reader` name it, `body` is the answer, as the server sends it.
 */
function readRecordedRefusals(): Map<string, JSONObject> {
  const text: string = fs.readFileSync(RECORDED_REFUSALS_FILE, "utf-8");
  const recorded: Map<string, JSONObject> = new Map<string, JSONObject>();
  const entry: RegExp =
    /thrower:\s*"([^"]+)",\s*reader:\s*"([^"]+)",[\s\S]*?body:\s*`([^`]+)`/g;

  for (const match of text.matchAll(entry)) {
    recorded.set(
      `${match[1]}|${match[2]}`,
      JSON.parse(match[3]!) as JSONObject,
    );
  }

  return recorded;
}

describePostgres("every refusal of a taken name, on Postgres", () => {
  let database: DataSource;
  // Every table the cases write to, emptied before each test.
  const touchedTables: Set<string> = new Set<string>();

  const tableOf: (model: ModelType) => string = (model: ModelType): string => {
    return `"${SCHEMA}"."${database.getMetadata(model).tableName}"`;
  };

  // Every model's own columns and join tables, without foreign keys: rows stand alone.
  async function createTables(): Promise<void> {
    const made: Set<string> = new Set<string>();

    for (const metadata of database.entityMetadatas as Array<EntityMetadata>) {
      if (made.has(metadata.tableName) || metadata.tableType === "view") {
        continue;
      }

      made.add(metadata.tableName);

      const columns: Map<string, string> = new Map<string, string>();

      for (const column of metadata.columns as Array<ColumnMetadata>) {
        if (columns.has(column.databaseName)) {
          continue;
        }

        let definition: string = database.driver.normalizeType(column);

        if (column.isArray) {
          definition += "[]";
        }

        if (column.isPrimary && metadata.primaryColumns.length === 1) {
          definition += " PRIMARY KEY DEFAULT gen_random_uuid()";
        } else if (column.isCreateDate || column.isUpdateDate) {
          definition += " NOT NULL DEFAULT now()";
        } else if (column.isVersion) {
          definition += " NOT NULL DEFAULT 1";
        } else if (
          typeof column.default === "boolean" ||
          typeof column.default === "number"
        ) {
          definition += ` DEFAULT ${column.default}`;
        }

        columns.set(column.databaseName, definition);
      }

      await database.query(
        `CREATE TABLE "${SCHEMA}"."${metadata.tableName}" (${Array.from(
          columns.entries(),
        )
          .map(([name, definition]: [string, string]): string => {
            return `"${name}" ${definition}`;
          })
          .join(", ")})`,
      );
    }
  }

  async function insert(
    model: ModelType,
    row: Record<string, unknown>,
  ): Promise<void> {
    touchedTables.add(tableOf(model));

    const columns: Array<string> = Object.keys(row);

    await database.query(
      `INSERT INTO ${tableOf(model)} (${columns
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
  }

  // Gives a record LABEL_ID, as its labels' join table holds it.
  async function label(model: ModelType, recordId: string): Promise<void> {
    const relation: EntityMetadata["manyToManyRelations"][number] | undefined =
      database
        .getMetadata(model)
        .manyToManyRelations.find(
          (each: EntityMetadata["manyToManyRelations"][number]): boolean => {
            return each.propertyName === "labels";
          },
        );

    if (!relation || !relation.junctionEntityMetadata) {
      throw new Error(`${model.name} has no labels.`);
    }

    const junction: EntityMetadata = relation.junctionEntityMetadata;
    const ownColumn: string = junction.ownerColumns[0]!.databaseName;
    const labelColumn: string = junction.inverseColumns[0]!.databaseName;
    const table: string = `"${SCHEMA}"."${junction.tableName}"`;

    // The label, in the record's project.
    const projects: Array<{ projectId: string }> = await database.query(
      `SELECT "projectId" FROM ${tableOf(model)} WHERE "_id" = $1`,
      [recordId],
    );

    touchedTables.add(tableOf(Label));
    await database.query(
      `INSERT INTO ${tableOf(Label)} ("_id", "projectId", "name", "slug", "color", "isArchived") VALUES ($1, $2, $3, $4, $5, false) ON CONFLICT DO NOTHING`,
      [LABEL_ID, projects[0]!.projectId, "Team A", "team-a", "#123456"],
    );

    touchedTables.add(table);
    await database.query(
      `INSERT INTO ${table} ("${ownColumn}", "${labelColumn}") VALUES ($1, $2)`,
      [recordId, LABEL_ID],
    );
  }

  async function rowCount(model: ModelType): Promise<number> {
    const rows: Array<{ count: string }> = await database.query(
      `SELECT COUNT(*) AS "count" FROM ${tableOf(model)} WHERE "deletedAt" IS NULL`,
    );

    return Number(rows[0]!.count);
  }

  async function refusalOf(write: Promise<unknown>): Promise<unknown> {
    try {
      await write;
    } catch (error) {
      return error;
    }

    throw new Error("Expected the write to be refused.");
  }

  // A row of a project's record, with the columns every one has.
  function inProject(
    projectId: ObjectID,
    row: Record<string, unknown>,
  ): Record<string, unknown> {
    return { projectId: projectId.toString(), ...row };
  }

  function updateOf(
    service: DatabaseService<BaseModel>,
    data: Record<string, unknown>,
  ): (props: DatabaseCommonInteractionProps) => Promise<unknown> {
    return (props: DatabaseCommonInteractionProps): Promise<unknown> => {
      return service.updateOneById({
        id: new ObjectID(RENAMED_ID),
        data: data as never,
        props: props,
      });
    };
  }

  function createOf(
    service: DatabaseService<BaseModel>,
    model: ModelType,
    data: Record<string, unknown>,
  ): (props: DatabaseCommonInteractionProps) => Promise<unknown> {
    return (props: DatabaseCommonInteractionProps): Promise<unknown> => {
      const record: BaseModel = new model();
      Object.assign(record, data);

      return service.create({ data: record, props: props });
    };
  }

  const CASES: Array<NameTakenCase> = [
    {
      thrower: "UniqueColumnBy, a create",
      model: IncidentSeverity,
      rows: async (): Promise<void> => {
        await insert(
          IncidentSeverity,
          inProject(PROJECT_ID, {
            _id: HOLDER_ID,
            name: "Sev 1",
            slug: "sev-1",
            color: "#ff0000",
            isArchived: false,
          }),
        );
      },
      write: createOf(
        IncidentSeverityService as unknown as DatabaseService<BaseModel>,
        IncidentSeverity,
        {
          projectId: PROJECT_ID,
          name: "sev 1",
          color: new Color("#00ff00"),
        },
      ),
      mayRead: (): DatabaseCommonInteractionProps => {
        return owner();
      },
      mayNotRead: writerOnly(IncidentSeverity, "create"),
      code: NAME_TAKEN_REFUSAL_CODE,
    },
    {
      thrower: "UniqueColumnBy, a rename",
      model: IncidentSeverity,
      rows: async (): Promise<void> => {
        for (const [id, name] of [
          [HOLDER_ID, "Sev 1"],
          [RENAMED_ID, "Sev 2"],
        ]) {
          await insert(
            IncidentSeverity,
            inProject(PROJECT_ID, {
              _id: id,
              name: name,
              slug: name!.toLowerCase().replace(" ", "-"),
              color: "#ff0000",
              isArchived: false,
            }),
          );
        }
      },
      write: updateOf(
        IncidentSeverityService as unknown as DatabaseService<BaseModel>,
        { name: "Sev 1" },
      ),
      mayRead: (): DatabaseCommonInteractionProps => {
        return owner();
      },
      // Severities are read all or none: whoever may rename one reads them all.
      mayNotRead: null,
      code: NAME_TAKEN_REFUSAL_CODE,
    },
    {
      thrower: "ArchivableValueGuard, a create",
      model: IncidentSeverity,
      rows: async (): Promise<void> => {
        await insert(
          IncidentSeverity,
          inProject(PROJECT_ID, {
            _id: HOLDER_ID,
            name: "Sev 1",
            slug: "sev-1",
            color: "#ff0000",
            isArchived: true,
          }),
        );
      },
      write: createOf(
        IncidentSeverityService as unknown as DatabaseService<BaseModel>,
        IncidentSeverity,
        {
          projectId: PROJECT_ID,
          name: "Sev 1",
          color: new Color("#00ff00"),
        },
      ),
      mayRead: (): DatabaseCommonInteractionProps => {
        return owner();
      },
      mayNotRead: writerOnly(IncidentSeverity, "create"),
      code: NAME_TAKEN_BY_ARCHIVED_REFUSAL_CODE,
    },
    {
      thrower: "UniqueNameInProject, a create",
      model: Team,
      rows: async (): Promise<void> => {
        await insert(
          Team,
          inProject(PROJECT_ID, {
            _id: HOLDER_ID,
            name: "Platform",
            slug: "platform",
          }),
        );
      },
      write: createOf(
        TeamService as unknown as DatabaseService<BaseModel>,
        Team,
        { projectId: PROJECT_ID, name: "platform" },
      ),
      mayRead: (): DatabaseCommonInteractionProps => {
        return owner();
      },
      mayNotRead: writerOnly(Team, "create"),
      code: NAME_TAKEN_REFUSAL_CODE,
    },
    {
      thrower: "UniqueNameInProject, a rename",
      model: Team,
      rows: async (): Promise<void> => {
        for (const [id, name] of [
          [HOLDER_ID, "Platform"],
          [RENAMED_ID, "Payments"],
        ]) {
          await insert(
            Team,
            inProject(PROJECT_ID, {
              _id: id,
              name: name,
              slug: name!.toLowerCase(),
              isTeamEditable: true,
            }),
          );
        }
      },
      write: updateOf(TeamService as unknown as DatabaseService<BaseModel>, {
        name: "Platform",
      }),
      mayRead: (): DatabaseCommonInteractionProps => {
        return owner();
      },
      mayNotRead: null,
      code: NAME_TAKEN_REFUSAL_CODE,
    },
    {
      thrower: "LabelService, a create",
      model: Label,
      rows: async (): Promise<void> => {
        await insert(
          Label,
          inProject(PROJECT_ID, {
            _id: HOLDER_ID,
            name: "Production",
            slug: "production",
            color: "#0000ff",
            isArchived: false,
          }),
        );
      },
      write: createOf(
        LabelService as unknown as DatabaseService<BaseModel>,
        Label,
        {
          projectId: PROJECT_ID,
          name: "production",
          color: new Color("#00ff00"),
        },
      ),
      mayRead: (): DatabaseCommonInteractionProps => {
        return owner();
      },
      mayNotRead: writerOnly(Label, "create"),
      code: NAME_TAKEN_REFUSAL_CODE,
    },
    {
      thrower: "CustomRoleService, a create",
      model: CustomRole,
      rows: async (): Promise<void> => {
        await insert(
          CustomRole,
          inProject(PROJECT_ID, {
            _id: HOLDER_ID,
            name: "Responder",
            slug: "responder",
            permissionCount: 0,
          }),
        );
      },
      write: createOf(
        CustomRoleService as unknown as DatabaseService<BaseModel>,
        CustomRole,
        { projectId: PROJECT_ID, name: "Responder" },
      ),
      mayRead: (): DatabaseCommonInteractionProps => {
        return owner();
      },
      // Every permission that creates a role reads roles too.
      mayNotRead: null,
      code: NAME_TAKEN_REFUSAL_CODE,
    },
    {
      thrower: "CustomRoleService, a rename",
      model: CustomRole,
      rows: async (): Promise<void> => {
        for (const [id, name] of [
          [HOLDER_ID, "Responder"],
          [RENAMED_ID, "Auditor"],
        ]) {
          await insert(
            CustomRole,
            inProject(PROJECT_ID, {
              _id: id,
              name: name,
              slug: name!.toLowerCase(),
              permissionCount: 0,
            }),
          );
        }
      },
      write: updateOf(
        CustomRoleService as unknown as DatabaseService<BaseModel>,
        { name: "responder" },
      ),
      mayRead: (): DatabaseCommonInteractionProps => {
        return owner();
      },
      mayNotRead: null,
      code: NAME_TAKEN_REFUSAL_CODE,
    },
    {
      thrower: "RunbookVariableService, a rename",
      model: RunbookVariable,
      rows: async (): Promise<void> => {
        for (const [id, name] of [
          [HOLDER_ID, "API_TOKEN"],
          [RENAMED_ID, "REGION"],
        ]) {
          await insert(
            RunbookVariable,
            inProject(PROJECT_ID, {
              _id: id,
              name: name,
              value: "eu-west-1",
              isSecret: false,
            }),
          );
        }
      },
      write: updateOf(
        RunbookVariableService as unknown as DatabaseService<BaseModel>,
        { name: "API_TOKEN" },
      ),
      mayRead: (): DatabaseCommonInteractionProps => {
        return owner();
      },
      mayNotRead: null,
      code: NAME_TAKEN_REFUSAL_CODE,
    },
    {
      thrower: "WorkflowVariableService, a rename",
      model: WorkflowVariable,
      rows: async (): Promise<void> => {
        for (const [id, name] of [
          [HOLDER_ID, "API_TOKEN"],
          [RENAMED_ID, "REGION"],
        ]) {
          await insert(
            WorkflowVariable,
            inProject(PROJECT_ID, {
              _id: id,
              name: name,
              content: "eu-west-1",
              isSecret: false,
              variableType: "Static",
            }),
          );
        }
      },
      write: updateOf(
        WorkflowVariableService as unknown as DatabaseService<BaseModel>,
        { name: "API_TOKEN" },
      ),
      mayRead: (): DatabaseCommonInteractionProps => {
        return owner();
      },
      mayNotRead: null,
      code: NAME_TAKEN_REFUSAL_CODE,
    },
    {
      thrower: "IncidentCustomFieldService, a rename",
      model: IncidentCustomField,
      rows: async (): Promise<void> => {
        for (const [id, name] of [
          [HOLDER_ID, "Customer"],
          [RENAMED_ID, "Region"],
        ]) {
          await insert(
            IncidentCustomField,
            inProject(PROJECT_ID, {
              _id: id,
              name: name,
              customFieldType: "Text",
            }),
          );
        }
      },
      write: updateOf(
        IncidentCustomFieldService as unknown as DatabaseService<BaseModel>,
        { name: "customer" },
      ),
      mayRead: (): DatabaseCommonInteractionProps => {
        return owner();
      },
      mayNotRead: null,
      code: NAME_TAKEN_REFUSAL_CODE,
    },
    {
      thrower: "CustomNotificationChannelService, a create",
      model: CustomNotificationChannel,
      rows: async (): Promise<void> => {
        await insert(CustomNotificationChannel, {
          _id: HOLDER_ID,
          name: "Ops pager",
          webhookUrl: "https://pager.example.com/hook",
          secret: "a".repeat(64),
        });
      },
      write: createOf(
        CustomNotificationChannelService as unknown as DatabaseService<BaseModel>,
        CustomNotificationChannel,
        {
          name: "ops pager",
          webhookUrl: URL.fromString("https://pager.example.com/other"),
        },
      ),
      // The installation's channels are its master admin's to read.
      mayRead: (): DatabaseCommonInteractionProps => {
        return { ...owner(), isMasterAdmin: true };
      },
      // Only a master admin makes one, and a master admin reads them all.
      mayNotRead: null,
      code: NAME_TAKEN_REFUSAL_CODE,
    },
    {
      thrower: "SecurityWatchlistService, a rename",
      model: SecurityWatchlist,
      rows: async (): Promise<void> => {
        for (const [id, name] of [
          [HOLDER_ID, "vip_users"],
          [RENAMED_ID, "admins"],
        ]) {
          await insert(
            SecurityWatchlist,
            inProject(PROJECT_ID, {
              _id: id,
              name: name,
              entityType: "User",
              source: "Values",
              valueCount: 0,
            }),
          );
        }
      },
      write: updateOf(
        SecurityWatchlistService as unknown as DatabaseService<BaseModel>,
        { name: "VIP_users" },
      ),
      mayRead: (): DatabaseCommonInteractionProps => {
        return owner();
      },
      mayNotRead: null,
      code: NAME_TAKEN_REFUSAL_CODE,
    },
    {
      thrower: "ProjectService, a create",
      model: Project,
      rows: async (): Promise<void> => {
        await insert(Project, {
          _id: HOLDER_ID,
          name: "Acme",
          slug: "acme",
        });
        await insert(User, {
          _id: USER_ID.toString(),
          email: "person@example.com",
          slug: "person",
          name: "A Person",
        });
      },
      write: createOf(
        ProjectService as unknown as DatabaseService<BaseModel>,
        Project,
        {
          name: "acme",
          ...(IsBillingEnabled
            ? {
                paymentProviderPlanId:
                  SubscriptionPlan.getSubscriptionPlans(
                    getAllEnvVars(),
                  )[0]?.getMonthlyPlanId(),
              }
            : {}),
        },
      ),
      // A person's projects are theirs to read: every member reads their project.
      mayRead: (): DatabaseCommonInteractionProps => {
        return {
          userId: USER_ID,
          userGlobalAccessPermission: {
            _type: "UserGlobalAccessPermission",
            globalPermissions: [Permission.Public, Permission.User],
            projectIds: [new ObjectID(HOLDER_ID)],
          },
        } as DatabaseCommonInteractionProps;
      },
      mayNotRead: null,
      code: NAME_TAKEN_REFUSAL_CODE,
    },
    {
      thrower: "DiscoveredResourceCreate, a create",
      model: KubernetesCluster,
      rows: async (): Promise<void> => {
        await insert(
          KubernetesCluster,
          inProject(PROJECT_ID, {
            _id: HOLDER_ID,
            name: "prod-cluster",
            slug: "prod-cluster",
            clusterIdentifier: "prod-cluster-id",
            isArchived: false,
          }),
        );
      },
      write: createOf(
        KubernetesClusterService as unknown as DatabaseService<BaseModel>,
        KubernetesCluster,
        {
          projectId: PROJECT_ID,
          name: "Prod-Cluster",
          clusterIdentifier: "another-cluster-id",
        },
      ),
      mayRead: (): DatabaseCommonInteractionProps => {
        return owner();
      },
      mayNotRead: writerOnly(KubernetesCluster, "create"),
      code: NAME_TAKEN_REFUSAL_CODE,
    },
    {
      thrower: "DiscoveredResourceUpdate, a rename",
      model: CephCluster,
      rows: async (): Promise<void> => {
        for (const [id, name] of [
          [HOLDER_ID, "ceph-prod"],
          [RENAMED_ID, "ceph-staging"],
        ]) {
          await insert(
            CephCluster,
            inProject(PROJECT_ID, {
              _id: id,
              name: name,
              slug: name,
              isArchived: false,
            }),
          );
        }

        await label(CephCluster, RENAMED_ID);
      },
      write: updateOf(
        CephClusterService as unknown as DatabaseService<BaseModel>,
        { name: "CEPH-PROD" },
      ),
      mayRead: (): DatabaseCommonInteractionProps => {
        return owner();
      },
      mayNotRead: scopedToLabel(CephCluster),
      code: NAME_TAKEN_REFUSAL_CODE,
    },
    {
      thrower: "a unique index, a create",
      model: DataProduct,
      rows: async (): Promise<void> => {
        await insert(
          DataProduct,
          inProject(PROJECT_ID, {
            _id: HOLDER_ID,
            name: "Orders",
            maxDataAgeInMinutes: 60,
          }),
        );
      },
      write: createOf(
        DataProductService as unknown as DatabaseService<BaseModel>,
        DataProduct,
        { projectId: PROJECT_ID, name: "Orders", maxDataAgeInMinutes: 60 },
      ),
      mayRead: (): DatabaseCommonInteractionProps => {
        return owner();
      },
      mayNotRead: writerOnly(DataProduct, "create"),
      code: NAME_TAKEN_REFUSAL_CODE,
    },
    {
      thrower: "a unique index, a rename",
      model: DataProduct,
      rows: async (): Promise<void> => {
        for (const [id, name] of [
          [HOLDER_ID, "Orders"],
          [RENAMED_ID, "Refunds"],
        ]) {
          await insert(
            DataProduct,
            inProject(PROJECT_ID, {
              _id: id,
              name: name,
              maxDataAgeInMinutes: 60,
            }),
          );
        }
      },
      write: updateOf(
        DataProductService as unknown as DatabaseService<BaseModel>,
        { name: "Orders" },
      ),
      mayRead: (): DatabaseCommonInteractionProps => {
        return owner();
      },
      mayNotRead: null,
      code: NAME_TAKEN_REFUSAL_CODE,
    },
    {
      thrower: "RequiredUniqueNames, a create",
      model: MonitorGroup,
      rows: async (): Promise<void> => {
        await insert(
          MonitorGroup,
          inProject(REQUIRING_PROJECT_ID, {
            _id: HOLDER_ID,
            name: "Edge",
            slug: "edge",
          }),
        );
      },
      write: createOf(
        MonitorGroupService as unknown as DatabaseService<BaseModel>,
        MonitorGroup,
        { projectId: REQUIRING_PROJECT_ID, name: "edge" },
      ),
      mayRead: (): DatabaseCommonInteractionProps => {
        return owner(REQUIRING_PROJECT_ID);
      },
      mayNotRead: writerOnly(MonitorGroup, "create", REQUIRING_PROJECT_ID),
      code: NAME_TAKEN_REFUSAL_CODE,
    },
    {
      thrower: "RequiredUniqueNames, a rename",
      model: MonitorGroup,
      rows: async (): Promise<void> => {
        for (const [id, name] of [
          [HOLDER_ID, "Edge"],
          [RENAMED_ID, "Core"],
        ]) {
          await insert(
            MonitorGroup,
            inProject(REQUIRING_PROJECT_ID, {
              _id: id,
              name: name,
              slug: name!.toLowerCase(),
            }),
          );
        }

        await label(MonitorGroup, RENAMED_ID);
      },
      write: (props: DatabaseCommonInteractionProps): Promise<unknown> => {
        return MonitorGroupService.updateOneById({
          id: new ObjectID(RENAMED_ID),
          data: { name: "EDGE" } as never,
          props: props,
        });
      },
      mayRead: (): DatabaseCommonInteractionProps => {
        return owner(REQUIRING_PROJECT_ID);
      },
      mayNotRead: scopedToLabel(MonitorGroup, REQUIRING_PROJECT_ID),
      code: NAME_TAKEN_REFUSAL_CODE,
    },
  ];

  // The cases a caller who may not read the record can make.
  const UNREADABLE_CASES: Array<NameTakenCase> = CASES.filter(
    (each: NameTakenCase): boolean => {
      return each.mayNotRead !== null;
    },
  );

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host: process.env["NAME_TAKEN_BY_TEST_DATABASE_HOST"] || "localhost",
      port: Number(process.env["NAME_TAKEN_BY_TEST_DATABASE_PORT"] || "5400"),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["NAME_TAKEN_BY_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema: SCHEMA,
      synchronize: false,
      extra: {
        options: `-c search_path=${SCHEMA}`,
      },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${SCHEMA}"`);

    await createTables();

    // The index that refuses a data product's taken name, as its model declares it.
    await database.query(
      `CREATE UNIQUE INDEX "UQ_DataProduct_projectId_name" ON ${tableOf(DataProduct)} ("projectId", "name")`,
    );
  }, 600_000);

  afterAll(async () => {
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${SCHEMA}" CASCADE`);
      await database.destroy();
    }
  });

  beforeEach(async () => {
    for (const table of touchedTables) {
      await database.query(`TRUNCATE ${table}`);
    }

    // The two projects: one lets names repeat, one requires them unique.
    touchedTables.add(tableOf(Project));
    await database.query(`TRUNCATE ${tableOf(Project)}`);
    await insert(Project, {
      _id: PROJECT_ID.toString(),
      name: "Letting",
      slug: "letting",
      requireUniqueNames: false,
    });
    await insert(Project, {
      _id: REQUIRING_PROJECT_ID.toString(),
      name: "Requiring",
      slug: "requiring",
      requireUniqueNames: true,
    });

    for (const silenced of ["debug", "info", "warn", "error"]) {
      getJestSpyOn(logger, silenced).mockImplementation((): void => {
        return undefined;
      });
    }

    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);

    // Workflows a create would tell: no workflow server here.
    getJestSpyOn(API, "post").mockResolvedValue(
      new HTTPResponse<JSONObject>(200, {}, {}),
    );

    getJestSpyOn(
      DatabaseConfig,
      "shouldDisableUserProjectCreation",
    ).mockResolvedValue(false as never);

    // The Enterprise Edition, as a license makes it: custom roles and channels are its.
    jest
      .spyOn(EnterpriseEdition, "isFeatureAvailableSync")
      .mockReturnValue(true);
    jest.spyOn(EnterpriseEdition, "isFeatureActive").mockReturnValue(true);

    new InMemoryLocks().install();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test.each(CASES)(
    "$thrower: names the record that has the name, by its id, to a caller who may read it",
    async (each: NameTakenCase) => {
      await each.rows();
      const before: number = await rowCount(each.model);

      const refusal: unknown = await refusalOf(each.write(each.mayRead()));

      // A refusal of another kind shows its words.
      expect(describeRefusal(refusal)).toEqual({
        kind: NameTakenException.name,
        message: describeRefusal(refusal).message,
      });
      expect(getErrorDetails(refusal)).toEqual({
        [REFUSAL_CODE_FIELD]: each.code,
        [TAKEN_BY_ID_FIELD]: HOLDER_ID,
      });

      // Nothing was written.
      expect(await rowCount(each.model)).toBe(before);
    },
  );

  test.each(UNREADABLE_CASES)(
    "$thrower: to a caller who may make the write but not read that record, says only that the name is taken",
    async (each: NameTakenCase) => {
      await each.rows();
      const before: number = await rowCount(each.model);

      const refusal: unknown = await refusalOf(each.write(each.mayNotRead!()));

      // A refusal of another kind shows its words.
      expect(describeRefusal(refusal)).toEqual({
        kind: NameTakenException.name,
        message: describeRefusal(refusal).message,
      });
      expect(getErrorDetails(refusal)).toEqual({
        [REFUSAL_CODE_FIELD]: each.code,
      });
      expect(JSON.stringify(answerOf(refusal))).not.toContain(HOLDER_ID);

      expect(await rowCount(each.model)).toBe(before);
    },
  );

  describe("as the Terraform provider's tests hold it", () => {
    const recorded: Map<string, JSONObject> = readRecordedRefusals();

    const answers: Array<[string, NameTakenCase, Reader]> = [
      ...CASES.map((each: NameTakenCase): [string, NameTakenCase, Reader] => {
        return [`${each.thrower}, ${Reader.MayRead}`, each, Reader.MayRead];
      }),
      ...UNREADABLE_CASES.map(
        (each: NameTakenCase): [string, NameTakenCase, Reader] => {
          return [
            `${each.thrower}, ${Reader.MayNotRead}`,
            each,
            Reader.MayNotRead,
          ];
        },
      ),
    ];

    test("every answer is recorded there, and nothing else is", () => {
      expect(Array.from(recorded.keys()).sort()).toEqual(
        answers
          .map(([, each, reader]: [string, NameTakenCase, Reader]): string => {
            return `${each.thrower}|${reader}`;
          })
          .sort(),
      );
    });

    test.each(answers)(
      "%s: the answer the server sends is the one recorded",
      async (_label: string, each: NameTakenCase, reader: Reader) => {
        await each.rows();

        const refusal: unknown = await refusalOf(
          each.write(
            reader === Reader.MayRead ? each.mayRead() : each.mayNotRead!(),
          ),
        );

        expect({
          thrower: each.thrower,
          reader: reader,
          body: answerOf(refusal),
        }).toEqual({
          thrower: each.thrower,
          reader: reader,
          body: recorded.get(`${each.thrower}|${reader}`),
        });
      },
    );
  });
});
