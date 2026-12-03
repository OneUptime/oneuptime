import Entities from "../../../../Models/DatabaseModels/Index";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Label from "../../../../Models/DatabaseModels/Label";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../../Models/DatabaseModels/MonitorStatus";
import Project from "../../../../Models/DatabaseModels/Project";
import Service from "../../../../Models/DatabaseModels/Service";
import RelatedIdsRead, {
  RelatedIdsPlan,
  RelatedIdsPlanned,
  ToOneReadById,
} from "../../../../Server/Infrastructure/Postgres/RelatedIdsRead";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import DatabaseService from "../../../../Server/Services/DatabaseService";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource, EntityManager, EntitySchema } from "typeorm";
import { EntityMetadata } from "typeorm/metadata/EntityMetadata";
import { Driver } from "typeorm/driver/Driver";
import { RelationMetadata } from "typeorm/metadata/RelationMetadata";

/*
 * RelatedIdsRead (#12187): the rows an audited delete's records relate to,
 * read by their ids without a join - which relations it reads so, the two
 * statements it sends, and what it gives each record - and the read
 * DatabaseService's audited delete makes with it. On Postgres, against the
 * joins it replaces: RelatedIdsReadPostgres.test.ts.
 */

type Row = Record<string, unknown>;

// The table a branch of the statement of related records there reads.
const TABLE_OF_BRANCH: RegExp = /FROM "([^"]+)"/;

interface Statement {
  sql: string;
  parameters: Array<unknown>;
}

let dataSource: DataSource;
let driver: Driver;

beforeAll(async () => {
  dataSource = new DataSource({ type: "postgres", entities: Entities });
  await (
    dataSource as unknown as { buildMetadatas: () => Promise<void> }
  ).buildMetadatas();
  driver = dataSource.driver;
});

afterEach(() => {
  jest.restoreAllMocks();
});

type ModelType = { new (): BaseModel };

function relationsOf(model: BaseModel): Array<string> {
  return model.getTableColumns().columns.filter((column: string) => {
    return model.isEntityColumn(column);
  });
}

function planOf(Model: ModelType): RelatedIdsPlanned {
  const model: BaseModel = new Model();

  return RelatedIdsRead.plan({
    metadata: dataSource.getMetadata(Model),
    relations: relationsOf(model),
    isSelectable: (propertyName: string): boolean => {
      return (
        model.isTableColumn(propertyName) && !model.isEntityColumn(propertyName)
      );
    },
  });
}

function auditedModels(): Array<ModelType> {
  return (Entities as Array<ModelType>).filter((Model: ModelType) => {
    return Boolean(new Model().enableAuditLogOn?.delete);
  });
}

function relation(Model: ModelType, propertyName: string): RelationMetadata {
  return dataSource
    .getMetadata(Model)
    .findRelationWithPropertyPath(propertyName)!;
}

function monitorPlan(data: {
  toOne?: Array<string>;
  lists?: Array<string>;
}): RelatedIdsPlan {
  const planned: RelatedIdsPlanned = planOf(Monitor);

  return {
    toOne: planned.plan.toOne.filter((toOne: ToOneReadById) => {
      return (data.toOne || []).includes(toOne.relation.propertyName);
    }),
    lists: (data.lists || []).map((name: string) => {
      return relation(Monitor, name);
    }),
  };
}

/*
 * A manager whose statements go to a runner that answers them: `lists`
 * the join tables' entries (by list name), `present` the ids each table
 * has (by table name).
 */
function managerAnswering(data: {
  entries?: Array<{ list: number; ownerId: string; relatedId: string }>;
  present?: Record<string, Array<string>>;
}): { manager: EntityManager; statements: Array<Statement> } {
  const statements: Array<Statement> = [];
  const query: (
    sql: string,
    parameters: Array<unknown>,
  ) => Promise<Row[]> = async (
    sql: string,
    parameters: Array<unknown>,
  ): Promise<Array<Row>> => {
    statements.push({ sql, parameters });

    if (sql.includes(`AS "list"`)) {
      const owners: Array<string> = (parameters[0] as Array<string>).map(
        (id: string) => {
          return id.toLowerCase();
        },
      );

      return (data.entries || []).filter((entry: Row) => {
        return owners.includes(String(entry["ownerId"]).toLowerCase());
      });
    }

    // The related records there: each branch's table, by its parameter.
    const rows: Array<Row> = [];
    const branches: Array<string> = sql.split(" UNION ALL ");

    branches.forEach((branch: string, index: number) => {
      const table: string = TABLE_OF_BRANCH.exec(branch)![1]!;
      const asked: Array<string> = (parameters[index] as Array<string>).map(
        (id: string) => {
          return id.toLowerCase();
        },
      );

      for (const id of data.present?.[table] || []) {
        if (asked.includes(id.toLowerCase())) {
          rows.push({ target: index, id: id.toLowerCase() });
        }
      }
    });

    return rows;
  };

  return {
    manager: {
      queryRunner: { query },
      connection: dataSource,
    } as unknown as EntityManager,
    statements,
  };
}

function monitor(data: Row): Monitor {
  const record: Monitor = new Monitor();

  for (const [key, value] of Object.entries(data)) {
    (record as unknown as Row)[key] = value;
  }

  return record;
}

function idsOf(value: unknown): Array<string> {
  return ((value as Array<BaseModel>) || []).map((related: BaseModel) => {
    return String(related._id);
  });
}

const PROJECT: string = "0b6fb0ac-0d9b-4f4b-9ab0-5d8f6a1c0001";
const STATUS: string = "0b6fb0ac-0d9b-4f4b-9ab0-5d8f6a1c0002";
const DELETED_STATUS: string = "0b6fb0ac-0d9b-4f4b-9ab0-5d8f6a1c0003";
const MONITOR_A: string = "0b6fb0ac-0d9b-4f4b-9ab0-5d8f6a1c00a1";
const MONITOR_B: string = "0b6fb0ac-0d9b-4f4b-9ab0-5d8f6a1c00b2";
const LABEL_1: string = "0b6fb0ac-0d9b-4f4b-9ab0-5d8f6a1c0011";
const LABEL_2: string = "0b6fb0ac-0d9b-4f4b-9ab0-5d8f6a1c0012";
const DELETED_LABEL: string = "0b6fb0ac-0d9b-4f4b-9ab0-5d8f6a1c0013";
const SERVICE_1: string = "0b6fb0ac-0d9b-4f4b-9ab0-5d8f6a1c0021";

describe("RelatedIdsRead.plan", () => {
  test("reads every relation of every audited table by id: none is left to a join", () => {
    const models: Array<ModelType> = auditedModels();
    const joined: Array<string> = [];
    let lists: number = 0;
    let toOne: number = 0;

    for (const Model of models) {
      const planned: RelatedIdsPlanned = planOf(Model);

      lists += planned.plan.lists.length;
      toOne += planned.plan.toOne.length;

      for (const name of planned.notReadById) {
        joined.push(`${new Model().tableName}.${name}`);
      }

      expect(planned.readById.sort()).toEqual(relationsOf(new Model()).sort());
    }

    expect(joined).toEqual([]);
    // Some 500 audited tables, with some 500 lists and 2,000 to-one relations.
    expect(models.length).toBeGreaterThan(400);
    expect(lists).toBeGreaterThan(400);
    expect(toOne).toBeGreaterThan(1500);
  });

  test("a to-one relation is read by the model's own foreign key: the column it joins by, one the read selects, holding the related record's _id", () => {
    for (const Model of auditedModels()) {
      const model: BaseModel = new Model();
      const planned: RelatedIdsPlanned = planOf(Model);

      for (const { relation: toOne, foreignKey } of planned.plan.toOne) {
        expect(foreignKey.databaseName).toBe(
          toOne.joinColumns[0]!.databaseName,
        );
        expect(foreignKey.propertyName).not.toBe(toOne.propertyName);
        expect(foreignKey.isVirtual).toBe(false);
        expect(model.isTableColumn(foreignKey.propertyName)).toBe(true);
        expect(model.isEntityColumn(foreignKey.propertyName)).toBe(false);
        expect(toOne.joinColumns[0]!.referencedColumn!.propertyName).toBe(
          "_id",
        );
        expect(toOne.isManyToOne || toOne.isOneToOneOwner).toBe(true);
      }

      expect(planned.foreignKeys).toEqual(
        planned.plan.toOne.map((read: ToOneReadById) => {
          return read.foreignKey.propertyName;
        }),
      );
    }
  });

  test("a list is read from its join table: the owning side of a many-to-many relation on single-column keys", () => {
    for (const Model of auditedModels()) {
      for (const list of planOf(Model).plan.lists) {
        expect(list.isManyToManyOwner).toBe(true);
        expect(list.junctionEntityMetadata).toBeDefined();
        expect(list.joinColumns).toHaveLength(1);
        expect(list.inverseJoinColumns).toHaveLength(1);
        expect(list.inverseEntityMetadata.primaryColumns).toHaveLength(1);
      }
    }
  });

  test("a Monitor: its 18 lists from their join tables, its to-one relations by their foreign keys", () => {
    const planned: RelatedIdsPlanned = planOf(Monitor);
    const foreignKeys: Record<string, string> = {};

    for (const read of planned.plan.toOne) {
      foreignKeys[read.relation.propertyName] = read.foreignKey.propertyName;
    }

    expect(planned.plan.lists).toHaveLength(18);
    expect(
      planned.plan.lists.map((list: RelationMetadata) => {
        return list.propertyName;
      }),
    ).toEqual(
      expect.arrayContaining([
        "labels",
        "dependsOnMonitors",
        "services",
        "hosts",
        "kubernetesClusters",
        "cloudResources",
      ]),
    );
    expect(foreignKeys).toEqual(
      expect.objectContaining({
        project: "projectId",
        createdByUser: "createdByUserId",
        currentMonitorStatus: "currentMonitorStatusId",
      }),
    );
    expect(planned.notReadById).toEqual([]);
  });

  test("leaves to the read a relation it cannot read by id: a foreign key the read cannot select, a property that is no relation", () => {
    const planned: RelatedIdsPlanned = RelatedIdsRead.plan({
      metadata: dataSource.getMetadata(Monitor),
      relations: ["project", "labels", "notARelation"],
      isSelectable: (): boolean => {
        return false;
      },
    });

    expect(planned.readById).toEqual(["labels"]);
    expect(planned.notReadById).toEqual(["project", "notARelation"]);
    expect(planned.foreignKeys).toEqual([]);
  });

  /*
   * The kinds of relation none of OneUptime's models has stay joined, on
   * entities of this test's own: a one-to-many, the inverse sides of a
   * one-to-one and a many-to-many, a many-to-one with no column of its
   * own for its key, and a lazy one - the owning sides beside them read by
   * id.
   */
  test("the kinds of relation no model has stay joined: the other side of a relation, a key with no column of the record's own, a lazy relation", async () => {
    const kinds: DataSource = new DataSource({
      type: "postgres",
      entities: [
        new EntitySchema<Row>({
          name: "IdsPost",
          columns: {
            _id: { type: "uuid", primary: true },
            authorId: { type: "uuid", nullable: true },
          },
          relations: {
            author: {
              type: "many-to-one",
              target: "IdsAuthor",
              joinColumn: { name: "authorId" },
            },
            editor: {
              type: "many-to-one",
              target: "IdsAuthor",
              joinColumn: { name: "editorId" },
            },
            reviewer: {
              type: "many-to-one",
              target: "IdsAuthor",
              joinColumn: { name: "reviewerId" },
              lazy: true,
            },
            comments: {
              type: "one-to-many",
              target: "IdsComment",
              inverseSide: "post",
            },
            tags: {
              type: "many-to-many",
              target: "IdsTag",
              joinTable: true,
              inverseSide: "posts",
            },
          },
        }),
        new EntitySchema<Row>({
          name: "IdsAuthor",
          columns: { _id: { type: "uuid", primary: true } },
          relations: {
            profile: {
              type: "one-to-one",
              target: "IdsProfile",
              inverseSide: "author",
            },
          },
        }),
        new EntitySchema<Row>({
          name: "IdsProfile",
          columns: {
            _id: { type: "uuid", primary: true },
            authorId: { type: "uuid", nullable: true },
          },
          relations: {
            author: {
              type: "one-to-one",
              target: "IdsAuthor",
              joinColumn: { name: "authorId" },
              inverseSide: "profile",
            },
          },
        }),
        new EntitySchema<Row>({
          name: "IdsComment",
          columns: { _id: { type: "uuid", primary: true } },
          relations: {
            post: {
              type: "many-to-one",
              target: "IdsPost",
              joinColumn: { name: "postId" },
              inverseSide: "comments",
            },
          },
        }),
        new EntitySchema<Row>({
          name: "IdsTag",
          columns: { _id: { type: "uuid", primary: true } },
          relations: {
            posts: {
              type: "many-to-many",
              target: "IdsPost",
              inverseSide: "tags",
            },
          },
        }),
      ],
    });

    await (
      kinds as unknown as { buildMetadatas: () => Promise<void> }
    ).buildMetadatas();

    const planOfKind: (entity: string) => RelatedIdsPlanned = (
      entity: string,
    ): RelatedIdsPlanned => {
      const metadata: EntityMetadata = kinds.getMetadata(entity);

      return RelatedIdsRead.plan({
        metadata,
        relations: metadata.relations.map((each: RelationMetadata) => {
          return each.propertyName;
        }),
        isSelectable: (): boolean => {
          return true;
        },
      });
    };

    const post: RelatedIdsPlanned = planOfKind("IdsPost");

    expect(post.readById).toEqual(["author", "tags"]);
    expect(post.foreignKeys).toEqual(["authorId"]);
    expect(post.notReadById.sort()).toEqual(
      ["comments", "editor", "reviewer"].sort(),
    );

    // The owning side of a one-to-one by its key; the inverse side joined.
    expect(planOfKind("IdsProfile").readById).toEqual(["author"]);
    expect(planOfKind("IdsAuthor").notReadById).toEqual(["profile"]);
    expect(planOfKind("IdsTag").notReadById).toEqual(["posts"]);
    expect(planOfKind("IdsComment").readById).toEqual([]);
  });
});

describe("the statements, neither of them a join", () => {
  test("the lists' entries: each join table, by the records' ids", () => {
    expect(
      RelatedIdsRead.buildListEntriesQuery(driver, [
        relation(Monitor, "labels"),
        relation(Monitor, "services"),
      ]),
    ).toBe(
      `SELECT 0 AS "list", "monitorId"::text AS "ownerId", "labelId"::text AS "relatedId" FROM "MonitorLabel" WHERE "monitorId" = ANY($1)` +
        ` UNION ALL SELECT 1 AS "list", "monitorId"::text AS "ownerId", "serviceId"::text AS "relatedId" FROM "${relation(Monitor, "services").junctionEntityMetadata!.tableName}" WHERE "monitorId" = ANY($1)`,
    );
  });

  test("the related records there: each table by its own parameter, the deleted ones left out", () => {
    expect(
      RelatedIdsRead.buildPresentTargetsQuery(
        driver,
        [dataSource.getMetadata(Project), dataSource.getMetadata(Label)],
        false,
      ),
    ).toBe(
      `SELECT 0 AS "target", "_id"::text AS "id" FROM "Project" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL` +
        ` UNION ALL SELECT 1 AS "target", "_id"::text AS "id" FROM "Label" WHERE "_id" = ANY($2) AND "deletedAt" IS NULL`,
    );
  });

  test("a read that reads deleted rows reads deleted related records too", () => {
    expect(
      RelatedIdsRead.buildPresentTargetsQuery(
        driver,
        [dataSource.getMetadata(Project)],
        true,
      ),
    ).toBe(
      `SELECT 0 AS "target", "_id"::text AS "id" FROM "Project" WHERE "_id" = ANY($1)`,
    );
  });
});

describe("RelatedIdsRead.read", () => {
  test("a to-one relation: the related record by the foreign key, null where there is none, it is not there or it is deleted - as a LEFT JOIN gives it", async () => {
    const records: Array<Monitor> = [
      monitor({
        _id: MONITOR_A,
        projectId: new ObjectID(PROJECT),
        currentMonitorStatusId: new ObjectID(STATUS),
      }),
      monitor({
        _id: MONITOR_B,
        projectId: PROJECT.toUpperCase(),
        currentMonitorStatusId: new ObjectID(DELETED_STATUS),
        createdByUserId: null,
      }),
    ];
    const { manager, statements } = managerAnswering({
      present: { Project: [PROJECT], MonitorStatus: [STATUS] },
    });

    await RelatedIdsRead.read({
      manager,
      metadata: dataSource.getMetadata(Monitor),
      records,
      plan: monitorPlan({
        toOne: ["project", "currentMonitorStatus", "createdByUser"],
      }),
      withDeleted: false,
    });

    expect(records[0]!.project).toBeInstanceOf(Project);
    expect(records[0]!.project!._id).toBe(PROJECT);
    expect(records[0]!.currentMonitorStatus).toBeInstanceOf(MonitorStatus);
    expect(records[0]!.currentMonitorStatus!._id).toBe(STATUS);
    expect(records[0]!.createdByUser).toBeNull();

    // An id however it is written: the record's own, as the table holds it.
    expect(records[1]!.project!._id).toBe(PROJECT);
    expect(records[1]!.currentMonitorStatus).toBeNull();
    expect(records[1]!.createdByUser).toBeNull();

    // No list: one statement, of the related records there.
    expect(statements).toHaveLength(1);
    expect(statements[0]!.sql).toContain(`FROM "Project"`);
    expect(statements[0]!.sql).toContain(`FROM "MonitorStatus"`);
    expect(statements[0]!.sql).not.toContain("JOIN");
    expect(
      (statements[0]!.parameters as Array<Array<string>>).map(
        (ids: Array<string>) => {
          return ids.length;
        },
      ),
    ).toEqual([1, 2]);
  });

  test("a list: the related records of its join table that are there, [] for a record with none", async () => {
    const records: Array<Monitor> = [
      monitor({ _id: MONITOR_A, projectId: new ObjectID(PROJECT) }),
      monitor({ _id: MONITOR_B, projectId: new ObjectID(PROJECT) }),
    ];
    const { manager, statements } = managerAnswering({
      entries: [
        { list: 0, ownerId: MONITOR_A, relatedId: LABEL_1 },
        { list: 0, ownerId: MONITOR_A.toUpperCase(), relatedId: LABEL_2 },
        { list: 0, ownerId: MONITOR_A, relatedId: DELETED_LABEL },
        { list: 1, ownerId: MONITOR_A, relatedId: SERVICE_1 },
      ],
      present: { Label: [LABEL_1, LABEL_2], Service: [SERVICE_1] },
    });

    await RelatedIdsRead.read({
      manager,
      metadata: dataSource.getMetadata(Monitor),
      records,
      plan: monitorPlan({ lists: ["labels", "services"] }),
      withDeleted: false,
    });

    expect(idsOf(records[0]!.labels)).toEqual([LABEL_1, LABEL_2]);
    for (const label of records[0]!.labels!) {
      expect(label).toBeInstanceOf(Label);
    }
    expect(idsOf(records[0]!.services)).toEqual([SERVICE_1]);
    expect(records[0]!.services![0]).toBeInstanceOf(Service);

    expect(records[1]!.labels).toEqual([]);
    expect(records[1]!.services).toEqual([]);

    // The entries, then the related records named there: two statements.
    expect(statements).toHaveLength(2);
    expect(statements[0]!.parameters).toEqual([[MONITOR_A, MONITOR_B]]);
    expect(statements[1]!.parameters).toEqual([
      [LABEL_1, LABEL_2, DELETED_LABEL],
      [SERVICE_1],
    ]);
  });

  test("each record gets its own related records, never one shared with another record", async () => {
    const records: Array<Monitor> = [
      monitor({ _id: MONITOR_A }),
      monitor({ _id: MONITOR_B }),
    ];
    const { manager } = managerAnswering({
      entries: [
        { list: 0, ownerId: MONITOR_A, relatedId: LABEL_1 },
        { list: 0, ownerId: MONITOR_B, relatedId: LABEL_1 },
      ],
      present: { Label: [LABEL_1] },
    });

    await RelatedIdsRead.read({
      manager,
      metadata: dataSource.getMetadata(Monitor),
      records,
      plan: monitorPlan({ lists: ["labels"] }),
      withDeleted: false,
    });

    expect(idsOf(records[0]!.labels)).toEqual([LABEL_1]);
    expect(idsOf(records[1]!.labels)).toEqual([LABEL_1]);
    expect(records[0]!.labels![0]).not.toBe(records[1]!.labels![0]);
  });

  test("the same record twice is asked after once", async () => {
    const records: Array<Monitor> = [
      monitor({ _id: MONITOR_A, projectId: new ObjectID(PROJECT) }),
      monitor({ _id: MONITOR_A, projectId: new ObjectID(PROJECT) }),
    ];
    const { manager, statements } = managerAnswering({
      entries: [{ list: 0, ownerId: MONITOR_A, relatedId: LABEL_1 }],
      present: { Label: [LABEL_1], Project: [PROJECT] },
    });

    await RelatedIdsRead.read({
      manager,
      metadata: dataSource.getMetadata(Monitor),
      records,
      plan: monitorPlan({ toOne: ["project"], lists: ["labels"] }),
      withDeleted: false,
    });

    expect(statements[0]!.parameters).toEqual([[MONITOR_A]]);
    expect(statements[1]!.parameters).toEqual([[PROJECT], [LABEL_1]]);
    expect(idsOf(records[1]!.labels)).toEqual([LABEL_1]);
    expect(records[1]!.project!._id).toBe(PROJECT);
  });

  test("asks nothing it need not: no records, nothing planned, no foreign key and no entry", async () => {
    const none: ReturnType<typeof managerAnswering> = managerAnswering({});

    await RelatedIdsRead.read({
      manager: none.manager,
      metadata: dataSource.getMetadata(Monitor),
      records: [],
      plan: monitorPlan({ toOne: ["project"], lists: ["labels"] }),
      withDeleted: false,
    });
    await RelatedIdsRead.read({
      manager: none.manager,
      metadata: dataSource.getMetadata(Monitor),
      records: [monitor({ _id: MONITOR_A })],
      plan: { toOne: [], lists: [] },
      withDeleted: false,
    });

    expect(none.statements).toHaveLength(0);

    const empty: ReturnType<typeof managerAnswering> = managerAnswering({});
    const records: Array<Monitor> = [
      monitor({ _id: MONITOR_A, projectId: null }),
    ];

    await RelatedIdsRead.read({
      manager: empty.manager,
      metadata: dataSource.getMetadata(Monitor),
      records,
      plan: monitorPlan({ toOne: ["project"], lists: ["labels"] }),
      withDeleted: false,
    });

    // The join tables are asked; with no entry and no key, nothing else is.
    expect(empty.statements).toHaveLength(1);
    expect(empty.statements[0]!.sql).toContain(`AS "list"`);
    expect(records[0]!.project).toBeNull();
    expect(records[0]!.labels).toEqual([]);
  });

  test("a read that reads deleted rows asks after the deleted related records too", async () => {
    const { manager, statements } = managerAnswering({
      present: { Project: [PROJECT] },
    });

    await RelatedIdsRead.read({
      manager,
      metadata: dataSource.getMetadata(Monitor),
      records: [monitor({ _id: MONITOR_A, projectId: new ObjectID(PROJECT) })],
      plan: monitorPlan({ toOne: ["project"] }),
      withDeleted: true,
    });

    expect(statements[0]!.sql).not.toContain("deletedAt");
  });
});

describe("an audited delete's read of its rows (DatabaseService)", () => {
  function snapshotSelectOf(
    service: DatabaseService<Monitor>,
    select: Row,
  ): RelatedIdsPlan | null {
    return (
      service as unknown as {
        addAuditSnapshotColumnsToDeleteSelect: (
          select: Row,
        ) => RelatedIdsPlan | null;
      }
    ).addAuditSnapshotColumnsToDeleteSelect(select);
  }

  test("selects every column of the rows' own, their foreign keys among them, and joins no relation: the relations are read by id after it", () => {
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue(dataSource);

    const service: DatabaseService<Monitor> = new DatabaseService<Monitor>(
      Monitor,
    );
    const model: Monitor = new Monitor();
    // Another reason to read the rows had named a relation already.
    const select: Row = { projectId: true, project: true };
    const plan: RelatedIdsPlan | null = snapshotSelectOf(service, select);

    for (const column of model.getTableColumns().columns) {
      if (model.isEntityColumn(column)) {
        expect(select[column]).toBeUndefined();
      } else {
        expect(select[column]).toBe(true);
      }
    }

    expect(select["projectId"]).toBe(true);
    expect(select["currentMonitorStatusId"]).toBe(true);
    expect(plan!.lists).toHaveLength(18);
    expect(
      plan!.toOne.map((read: ToOneReadById) => {
        return read.relation.propertyName;
      }),
    ).toEqual(expect.arrayContaining(["project", "currentMonitorStatus"]));
  });

  test("a repository without TypeORM's metadata (a test's): every column selected and every relation joined, as before", () => {
    const service: DatabaseService<Monitor> = new DatabaseService<Monitor>(
      Monitor,
    );
    jest
      .spyOn(service, "getRepository")
      .mockReturnValue({ find: jest.fn() } as never);

    const model: Monitor = new Monitor();
    const select: Row = {};

    expect(snapshotSelectOf(service, select)).toBeNull();

    for (const column of model.getTableColumns().columns) {
      expect(select[column]).toBe(true);
    }
  });

  test("no database: every column selected, as before", () => {
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(false);

    const service: DatabaseService<Monitor> = new DatabaseService<Monitor>(
      Monitor,
    );
    const select: Row = {};

    expect(snapshotSelectOf(service, select)).toBeNull();
    expect(select["labels"]).toBe(true);
    expect(select["project"]).toBe(true);
  });
});
