import Entities from "../../../../Models/DatabaseModels/Index";
import Incident from "../../../../Models/DatabaseModels/Incident";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import PagedFind, {
  FindBuilderAdjuster,
  ToManyReadApart,
} from "../../../../Server/Infrastructure/Postgres/PagedFind";
import TypeOrmPatchVersion from "../../../../Server/Infrastructure/Postgres/TypeOrmPatchVersion";
import QueryHelper from "../../../../Server/Types/Database/QueryHelper";
import {
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import {
  And,
  DataSource,
  EntityManager,
  EntitySchema,
  Equal,
  FindManyOptions,
  In,
  ObjectLiteral,
  Repository,
  SelectQueryBuilder,
} from "typeorm";
import { PostgresQueryRunner } from "typeorm/driver/postgres/PostgresQueryRunner";
import { EntityMetadata } from "typeorm/metadata/EntityMetadata";
import { RelationMetadata } from "typeorm/metadata/RelationMetadata";
import { JoinAttribute } from "typeorm/query-builder/JoinAttribute";

/*
 * A read that selects two or more to-many relations reads them apart from
 * its records (#12185, PagedFind): the records with their to-one relations
 * only - one query a page - then one statement saying which of the lists
 * have an entry on the page, then a read of each list that has, the
 * records' ids with that one relation joined. Joined in one statement, the
 * lists multiply each record's rows by their lengths; read apart, they add
 * up. PagedFindPostgres.test.ts holds the pages to TypeORM's own on a real
 * Postgres; these hold, on a data source built from every OneUptime model
 * with no database:
 *
 *  - which reads read their lists apart, and which keep them joined: one
 *    list, a filter or an order through a list, an option the id page does
 *    not read, a select without the primary key, paths given as lists;
 *  - every relation of many OneUptime has can be read apart, and the kinds
 *    it has none of - a one-to-many, the inverse side of a many-to-many -
 *    stay joined;
 *  - the records' read: the read less its lists, ordered by the primary key
 *    last, the read's own options never changed;
 *  - the statements: the records, which lists have entries (one statement,
 *    the page's ids its one parameter), a read of each list that has - at
 *    most 3 + the lists with entries, and none joins more than one list -
 *    and each record given each list, empty where it has no entry.
 */

let dataSource: DataSource;

beforeAll(async () => {
  dataSource = new DataSource({ type: "postgres", entities: Entities });
  await (
    dataSource as unknown as { buildMetadatas: () => Promise<void> }
  ).buildMetadatas();
});

function repositoryOf<T extends ObjectLiteral>(target: {
  new (): T;
}): Repository<T> {
  return dataSource.getRepository<T>(target);
}

// The lists the dashboard's Incidents list selects (IncidentsTable.tsx).
const INCIDENT_LISTS: Array<string> = [
  "monitors",
  "labels",
  "hosts",
  "networkDevices",
  "kubernetesClusters",
  "dockerHosts",
  "podmanHosts",
  "proxmoxClusters",
  "openStackClouds",
  "vmwareVCenters",
  "xcpNgPools",
  "cephClusters",
  "storageArrays",
  "dockerSwarmClusters",
  "iotFleets",
  "databaseServers",
  "cloudResources",
  "services",
  "serviceLevelObjectives",
];

const PROJECT_ID: string = "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d";
const LABEL_ID: string = "00000000-0000-4000-8000-000000000001";

// An Incidents list as the dashboard reads it: 19 lists, a state, a severity.
function incidentsList(
  overrides?: Record<string, unknown>,
  lists: Array<string> = INCIDENT_LISTS,
): FindManyOptions<Incident> {
  const select: Record<string, unknown> = {
    _id: true,
    createdAt: true,
    title: true,
    currentIncidentState: { _id: true, name: true, color: true },
    incidentSeverity: { _id: true, name: true },
  };
  const relations: Record<string, unknown> = {
    currentIncidentState: true,
    incidentSeverity: true,
  };

  for (const list of lists) {
    select[list] = { _id: true, name: true, projectId: true };
    relations[list] = true;
  }

  return {
    where: { projectId: PROJECT_ID },
    select: select,
    relations: relations,
    order: { createdAt: "DESC", _id: "ASC" },
    skip: 20,
    take: 10,
    ...overrides,
  } as never;
}

function planOf(
  options: FindManyOptions<Incident>,
): ToManyReadApart<Incident> | null {
  return PagedFind.planToManyReadApart(repositoryOf(Incident), options);
}

// The join tables of an entity's relations, by relation.
function joinTableOf(relationName: string): string {
  return dataSource
    .getMetadata(Incident)
    .findRelationWithPropertyPath(relationName)!.junctionEntityMetadata!
    .tableName;
}

// The lists' join tables a statement names.
function listsJoinedBy(sql: string): Array<string> {
  return INCIDENT_LISTS.filter((list: string): boolean => {
    return sql.includes(`"${joinTableOf(list)}"`);
  });
}

describe("which reads read their lists apart", () => {
  test("an Incidents list as the dashboard reads it: its 19 lists apart, its records with their state and severity", () => {
    const options: FindManyOptions<Incident> = incidentsList();
    const plan: ToManyReadApart<Incident> = planOf(options)!;

    expect(plan).not.toBeNull();
    expect(
      plan.relations.map(
        (apart: ToManyReadApart<Incident>["relations"][number]): string => {
          return apart.relation.propertyName;
        },
      ),
    ).toEqual(INCIDENT_LISTS);

    // Each list as the read selects and joins it.
    for (const apart of plan.relations) {
      expect(apart.selection).toEqual({
        _id: true,
        name: true,
        projectId: true,
      });
      expect(apart.relations).toBe(true);
    }

    // The records: every option but the lists, as the read set them.
    expect(plan.recordOptions.relations).toEqual({
      currentIncidentState: true,
      incidentSeverity: true,
    });
    expect(plan.recordOptions.select).toEqual({
      _id: true,
      createdAt: true,
      title: true,
      currentIncidentState: { _id: true, name: true, color: true },
      incidentSeverity: { _id: true, name: true },
    });
    expect(plan.recordOptions.where).toBe(options.where);
    expect(plan.recordOptions.order).toEqual({ createdAt: "DESC", _id: "ASC" });
    expect(plan.recordOptions.skip).toBe(20);
    expect(plan.recordOptions.take).toBe(10);
    expect(plan.withDeleted).toBeUndefined();

    // Its to-one joins alone: a page in one query, no join table in it.
    const records: SelectQueryBuilder<Incident> = PagedFind.createQueryBuilder(
      repositoryOf(Incident),
      plan.recordOptions,
    );

    expect(
      records.expressionMap.joinAttributes.every(
        (join: JoinAttribute): boolean => {
          return PagedFind.isOneRowPerRecordJoin(join);
        },
      ),
    ).toBe(true);
    expect(records.expressionMap.limit).toBe(10);
    expect(records.expressionMap.offset).toBe(20);
    expect(records.expressionMap.take).toBeUndefined();
    expect(listsJoinedBy(records.getQuery())).toEqual([]);
    expect(
      PagedFind.createIdPageQueryBuilder(
        repositoryOf(Incident),
        plan.recordOptions,
      ),
    ).toBeNull();
  });

  test("the read's own options are left as they were", () => {
    const options: FindManyOptions<Incident> = incidentsList({
      order: { createdAt: "DESC" },
    });
    const before: string = JSON.stringify(options);

    expect(planOf(options)).not.toBeNull();
    expect(JSON.stringify(options)).toBe(before);
  });

  test.each([
    [
      "an order without the primary key: it last",
      { createdAt: "DESC" },
      { createdAt: "DESC", _id: "ASC" },
    ],
    ["no order: the primary key's", undefined, { _id: "ASC" }],
    [
      "an order through a to-one relation: the primary key after it",
      { currentIncidentState: { order: "DESC" } },
      { currentIncidentState: { order: "DESC" }, _id: "ASC" },
    ],
    [
      "an order by the primary key already: as it is",
      { _id: "DESC", createdAt: "ASC" },
      { _id: "DESC", createdAt: "ASC" },
    ],
  ])(
    "the records' read is ordered by the primary key last, as TypeORM's page of a joined read is: %s",
    (_label: string, order: unknown, expected: Record<string, unknown>) => {
      const plan: ToManyReadApart<Incident> = planOf(
        incidentsList({ order: order }),
      )!;

      expect(plan.recordOptions.order).toEqual(expected);
      expect(Object.keys(plan.recordOptions.order!)).toEqual(
        Object.keys(expected),
      );
    },
  );

  test.each([
    [
      "a filter by labels on the record's own id (#8113)",
      {
        where: {
          projectId: PROJECT_ID,
          _id: QueryHelper.anyOfEntitiesInManyToMany({
            values: [LABEL_ID],
            joinTableName: "IncidentLabel",
            ownerColumnName: "incidentId",
            relationColumnName: "labelId",
            relatedTable: {
              tableName: "Label",
              columnName: "_id",
              deleteDateColumnName: "deletedAt",
            },
          }),
        },
      },
    ],
    [
      "a record read by its id",
      {
        where: { _id: "00000000-0000-4000-8000-000000000009" },
        skip: 0,
        take: 1,
      },
    ],
    ["every column of the record", { select: undefined }],
    [
      "a filter through a to-one relation",
      {
        where: {
          projectId: PROJECT_ID,
          currentIncidentState: { name: "Resolved" },
        },
      },
    ],
    ["deleted rows too", { withDeleted: true }],
    ["no page", { skip: undefined, take: undefined }],
  ])("read apart: %s", (_label: string, overrides: Record<string, unknown>) => {
    const plan: ToManyReadApart<Incident> | null = planOf(
      incidentsList(overrides),
    );

    expect(plan).not.toBeNull();
    expect(plan!.relations).toHaveLength(INCIDENT_LISTS.length);
  });

  const ONE_RECORD_ID: string = "00000000-0000-4000-8000-000000000009";

  test.each([
    ["two lists", { where: { _id: ONE_RECORD_ID } }, ["monitors", "labels"]],
    [
      "three lists",
      { where: { _id: ONE_RECORD_ID } },
      ["monitors", "labels", "services"],
    ],
    [
      "three lists, its id under conditions on it (a grant's, And)",
      {
        where: {
          _id: And(Equal(ONE_RECORD_ID), In([ONE_RECORD_ID, LABEL_ID])),
        },
      },
      ["monitors", "labels", "services"],
    ],
    [
      "three lists, no page asked",
      { where: { _id: ONE_RECORD_ID }, skip: undefined, take: undefined },
      ["monitors", "labels", "services"],
    ],
  ])(
    "one record by its primary key keeps up to three lists joined, one statement: %s",
    (
      _label: string,
      overrides: Record<string, unknown>,
      lists: Array<string>,
    ) => {
      expect(lists.length).toBeLessThanOrEqual(
        PagedFind.MOST_LISTS_JOINED_FOR_ONE_RECORD,
      );
      expect(
        planOf(incidentsList({ skip: 0, take: 1, ...overrides }, lists)),
      ).toBeNull();
    },
  );

  test.each([
    [
      "one record with four lists",
      { where: { _id: ONE_RECORD_ID }, skip: 0, take: 1 },
      INCIDENT_LISTS.slice(0, 4),
    ],
    [
      "one record past the first row",
      { where: { _id: ONE_RECORD_ID }, skip: 1, take: 1 },
      ["monitors", "labels"],
    ],
    [
      "one of several ids",
      { where: { _id: In([ONE_RECORD_ID, LABEL_ID]) }, skip: 0, take: 1 },
      ["monitors", "labels"],
    ],
    ["a page of a project's records", {}, ["monitors", "labels"]],
  ])(
    "two lists or more read apart, not one record by its primary key from the first row: %s",
    (
      _label: string,
      overrides: Record<string, unknown>,
      lists: Array<string>,
    ) => {
      const plan: ToManyReadApart<Incident> | null = planOf(
        incidentsList(overrides, lists),
      );

      expect(plan).not.toBeNull();
      expect(plan!.relations).toHaveLength(lists.length);
    },
  );

  test("a monitor's read for each of its results (MonitorResource): its three lists joined, one statement", () => {
    expect(
      PagedFind.planToManyReadApart(repositoryOf(Monitor), {
        where: { _id: ONE_RECORD_ID },
        select: {
          _id: true,
          name: true,
          projectId: true,
          labels: { _id: true, name: true },
          dependsOnMonitors: { _id: true },
          suppressAlertsWhenParentMonitorStatuses: { _id: true },
        },
        relations: {
          labels: true,
          dependsOnMonitors: true,
          suppressAlertsWhenParentMonitorStatuses: true,
        },
        skip: 0,
        take: 1,
      } as never),
    ).toBeNull();
  });

  test("a read of every column reads every column of each list, as its join does", () => {
    const plan: ToManyReadApart<Incident> = planOf(
      incidentsList({ select: undefined }),
    )!;

    expect(plan.recordOptions.select).toBeUndefined();

    for (const apart of plan.relations) {
      expect(apart.selection).toBeUndefined();
    }
  });

  test("a read with deleted rows reads its lists with them", () => {
    expect(planOf(incidentsList({ withDeleted: true }))!.withDeleted).toBe(
      true,
    );
  });

  test.each([
    ["one list: its join adds its rows up already", ["labels"], {}],
    ["no list", [], {}],
    [
      "a filter through a list it selects: the join keeps that list to the rows the filter matched",
      INCIDENT_LISTS,
      {
        where: { projectId: PROJECT_ID, labels: { _id: In([LABEL_ID]) } },
      },
    ],
    [
      "a filter through a list it does not select",
      INCIDENT_LISTS,
      {
        where: {
          projectId: PROJECT_ID,
          onCallDutyPolicies: { name: "Primary" },
        },
      },
    ],
    [
      "an order through a list",
      INCIDENT_LISTS,
      { order: { labels: { name: "ASC" }, _id: "ASC" } },
    ],
    [
      "alternatives, one of them through a list",
      INCIDENT_LISTS,
      {
        where: [{ projectId: PROJECT_ID }, { labels: { name: "Production" } }],
      },
    ],
    ["a lock", INCIDENT_LISTS, { lock: { mode: "pessimistic_read" } }],
    ["a cache", INCIDENT_LISTS, { cache: 1000 }],
    [
      "a relation load strategy",
      INCIDENT_LISTS,
      { relationLoadStrategy: "query" },
    ],
    ["relation ids", INCIDENT_LISTS, { loadRelationIds: true }],
    [
      "a select without the primary key: no list could find its record",
      INCIDENT_LISTS,
      {
        select: {
          title: true,
          labels: { _id: true },
          monitors: { _id: true },
        },
      },
    ],
    ["a select by paths", INCIDENT_LISTS, { select: ["_id", "title"] }],
    [
      "relations by paths",
      INCIDENT_LISTS,
      { relations: ["labels", "monitors"] },
    ],
  ])(
    "joined, as before: %s",
    (
      _label: string,
      lists: Array<string>,
      overrides: Record<string, unknown>,
    ) => {
      expect(planOf(incidentsList(overrides, lists))).toBeNull();
    },
  );

  test("a list left out of relations, or set to false, is not joined, and not counted", () => {
    const options: FindManyOptions<Incident> = incidentsList({}, [
      "labels",
      "monitors",
    ]);

    (options.relations as Record<string, unknown>)["monitors"] = false;
    expect(planOf(options)).toBeNull();

    (options.relations as Record<string, unknown>)["monitors"] = undefined;
    expect(planOf(options)).toBeNull();

    (options.relations as Record<string, unknown>)["monitors"] = true;
    expect(planOf(options)!.relations).toHaveLength(2);
  });

  test("a read not from Postgres keeps its lists joined", () => {
    const repository: Repository<Incident> = repositoryOf(Incident);
    const driverOptions: Record<string, unknown> = repository.manager.connection
      .driver.options as unknown as Record<string, unknown>;

    driverOptions["type"] = "mysql";

    try {
      expect(
        PagedFind.planToManyReadApart(repository, incidentsList()),
      ).toBeNull();
    } finally {
      driverOptions["type"] = "postgres";
    }

    expect(
      PagedFind.planToManyReadApart(repository, incidentsList()),
    ).not.toBeNull();
  });

  test("a primary key a transformer changes on its way to the database keeps its lists joined", () => {
    const repository: Repository<Incident> = repositoryOf(Incident);
    const primaryColumn: EntityMetadata["primaryColumns"][number] =
      repository.metadata.primaryColumns[0]!;
    const transformer: EntityMetadata["primaryColumns"][number]["transformer"] =
      primaryColumn.transformer;

    primaryColumn.transformer = {
      to: (value: unknown): unknown => {
        return value;
      },
      from: (value: unknown): unknown => {
        return value;
      },
    };

    try {
      expect(
        PagedFind.planToManyReadApart(repository, incidentsList()),
      ).toBeNull();
    } finally {
      if (transformer === undefined) {
        delete primaryColumn.transformer;
      } else {
        primaryColumn.transformer = transformer;
      }
    }

    expect(
      PagedFind.planToManyReadApart(repository, incidentsList()),
    ).not.toBeNull();
  });

  test("a read's eager relations: the lists' read loads them as the read does", () => {
    expect(planOf(incidentsList())!.loadEagerRelations).toBeUndefined();
    expect(
      planOf(incidentsList({ loadEagerRelations: false }))!.loadEagerRelations,
    ).toBe(false);
  });
});

describe("which relations can be read apart", () => {
  test("every relation of many OneUptime has, and no relation of one", () => {
    let toMany: number = 0;
    const cannot: Array<string> = [];

    for (const metadata of dataSource.entityMetadatas) {
      for (const relation of metadata.relations) {
        const isToMany: boolean = relation.isManyToMany || relation.isOneToMany;

        if (PagedFind.canReadApart(relation) !== isToMany) {
          cannot.push(`${metadata.name}.${relation.propertyName}`);
        }

        if (isToMany) {
          toMany++;
        }
      }
    }

    expect(cannot).toEqual([]);
    // OneUptime has hundreds.
    expect(toMany).toBeGreaterThan(400);
  });

  /*
   * The kinds of relation of many OneUptime's models do not use stay joined,
   * on entities of this test's own: a one-to-many, the inverse side of a
   * many-to-many - and the owning side beside them is read apart.
   */
  test("a one-to-many and the inverse side of a many-to-many stay joined", async () => {
    const kinds: DataSource = new DataSource({
      type: "postgres",
      entities: [
        new EntitySchema<Record<string, unknown>>({
          name: "ApartPost",
          columns: { id: { type: "uuid", primary: true } },
          relations: {
            comments: {
              type: "one-to-many",
              target: "ApartComment",
              inverseSide: "post",
            },
            tags: {
              type: "many-to-many",
              target: "ApartTag",
              joinTable: true,
              inverseSide: "posts",
            },
            topics: {
              type: "many-to-many",
              target: "ApartTopic",
              joinTable: true,
            },
          },
        }),
        new EntitySchema<Record<string, unknown>>({
          name: "ApartComment",
          columns: { id: { type: "uuid", primary: true } },
          relations: {
            post: {
              type: "many-to-one",
              target: "ApartPost",
              joinColumn: { name: "postId" },
              inverseSide: "comments",
            },
          },
        }),
        new EntitySchema<Record<string, unknown>>({
          name: "ApartTag",
          columns: { id: { type: "uuid", primary: true } },
          relations: {
            posts: {
              type: "many-to-many",
              target: "ApartPost",
              inverseSide: "tags",
            },
            topics: {
              type: "many-to-many",
              target: "ApartTopic",
              joinTable: true,
            },
          },
        }),
        new EntitySchema<Record<string, unknown>>({
          name: "ApartTopic",
          columns: { id: { type: "uuid", primary: true } },
        }),
      ],
    });

    await (
      kinds as unknown as { buildMetadatas: () => Promise<void> }
    ).buildMetadatas();

    const relationOf: (entity: string, name: string) => RelationMetadata = (
      entity: string,
      name: string,
    ): RelationMetadata => {
      return kinds.getMetadata(entity).findRelationWithPropertyPath(name)!;
    };

    expect(PagedFind.canReadApart(relationOf("ApartPost", "tags"))).toBe(true);
    expect(PagedFind.canReadApart(relationOf("ApartPost", "topics"))).toBe(
      true,
    );
    expect(PagedFind.canReadApart(relationOf("ApartPost", "comments"))).toBe(
      false,
    );
    expect(PagedFind.canReadApart(relationOf("ApartTag", "posts"))).toBe(false);
    expect(PagedFind.canReadApart(relationOf("ApartComment", "post"))).toBe(
      false,
    );

    // A post's comments stay joined beside its tags and topics read apart.
    const post: ToManyReadApart<ObjectLiteral> = PagedFind.planToManyReadApart(
      kinds.getRepository("ApartPost"),
      {
        relations: { comments: true, tags: true, topics: true },
        take: 10,
      },
    )!;

    expect(
      post.relations.map(
        (
          apart: ToManyReadApart<ObjectLiteral>["relations"][number],
        ): string => {
          return apart.relation.propertyName;
        },
      ),
    ).toEqual(["tags", "topics"]);
    expect(post.recordOptions.relations).toEqual({ comments: true });

    // A tag's posts are its only other list: one left to read apart.
    expect(
      PagedFind.planToManyReadApart(kinds.getRepository("ApartTag"), {
        relations: { posts: true, topics: true },
        take: 10,
      })!.recordOptions.relations,
    ).toEqual({ posts: true });

    // Two lists neither of which can be read apart: joined, as before.
    expect(
      PagedFind.planToManyReadApart(kinds.getRepository("ApartPost"), {
        relations: { comments: true },
        take: 10,
      }),
    ).toBeNull();
  });
});

describe("the statements of a read whose lists are read apart", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  interface Sent {
    sql: string;
    parameters: Array<unknown>;
  }

  const RECORD_IDS: Array<string> = [
    "00000000-0000-4000-8000-0000000000a1",
    "00000000-0000-4000-8000-0000000000a2",
    "00000000-0000-4000-8000-0000000000a3",
  ];

  /*
   * Stands in for the database: the records' read returns these records,
   * the probe the lists with an entry here, and each list's read each
   * record that has entries in it, with them - as TypeORM's would return
   * them, the records with no entry included, unless `missing` leaves a
   * record out (deleted between the statements).
   */
  function stubDatabase(data: {
    records: Array<string>;
    entries: Record<string, Record<string, Array<string>>>;
    lists?: Array<string>;
    missing?: Array<string>;
  }): Array<Sent> {
    const sent: Array<Sent> = [];
    const lists: Array<string> = data.lists || INCIDENT_LISTS;

    jest
      .spyOn(SelectQueryBuilder.prototype, "getMany")
      .mockImplementation(async function (
        this: SelectQueryBuilder<ObjectLiteral>,
      ): Promise<Array<ObjectLiteral>> {
        const [sql, parameters] = this.getQueryAndParameters();

        sent.push({ sql, parameters });

        const joinedLists: Array<string> = this.expressionMap.joinAttributes
          .filter((join: JoinAttribute): boolean => {
            return join.isMany;
          })
          .map((join: JoinAttribute): string => {
            return join.relation!.propertyName;
          });

        if (joinedLists.length === 0) {
          return data.records.map((id: string): Incident => {
            const incident: Incident = new Incident();
            incident._id = id;
            return incident;
          });
        }

        expect(joinedLists).toHaveLength(1);
        const list: string = joinedLists[0]!;

        return data.records
          .filter((id: string): boolean => {
            return !(data.missing || []).includes(id);
          })
          .map((id: string): Incident => {
            const incident: Incident = new Incident();
            incident._id = id;
            (incident as unknown as Record<string, unknown>)[list] = (
              data.entries[list]?.[id] || []
            ).map((relatedId: string): Record<string, unknown> => {
              return { _id: relatedId };
            });
            return incident;
          });
      });

    // The probe: sent to a query runner, as TypeORM sends a read (queryAsRead).
    jest
      .spyOn(PostgresQueryRunner.prototype, "query")
      .mockImplementation(
        async (
          sql: string,
          parameters?: Array<unknown>,
        ): Promise<Array<Record<string, unknown>>> => {
          sent.push({ sql, parameters: parameters || [] });

          const ids: Array<string> = (parameters![0] as Array<string>) || [];

          return lists
            .map((list: string, index: number) => {
              return { list, index };
            })
            .filter((item: { list: string; index: number }): boolean => {
              return ids.some((id: string): boolean => {
                return (data.entries[item.list]?.[id] || []).length > 0;
              });
            })
            .map(
              (item: {
                list: string;
                index: number;
              }): Record<string, unknown> => {
                return { relation: item.index };
              },
            );
        },
      );

    return sent;
  }

  test("the records, which lists have entries, then a read of each list that has: no statement joins two lists", async () => {
    const sent: Array<Sent> = stubDatabase({
      records: RECORD_IDS,
      entries: {
        monitors: {
          [RECORD_IDS[0]!]: ["m1", "m2"],
          [RECORD_IDS[2]!]: ["m3"],
        },
        labels: { [RECORD_IDS[0]!]: ["l1"] },
        services: { [RECORD_IDS[1]!]: ["s1", "s2", "s3"] },
      },
    });

    const records: Array<Incident> = await PagedFind.find(
      repositoryOf(Incident),
      incidentsList(),
    );

    // 1 + 1 + the 3 lists with entries: at most 3 + the lists with entries.
    expect(sent).toHaveLength(5);

    // The records: one page, by LIMIT and OFFSET, joining no list.
    expect(sent[0]!.sql).toContain("LIMIT 10 OFFSET 20");
    expect(sent[0]!.sql).not.toContain("DISTINCT");
    expect(listsJoinedBy(sent[0]!.sql)).toEqual([]);

    // Which lists have entries: one statement, each list's join table.
    expect(sent[1]!.sql.split(" UNION ALL ")).toHaveLength(
      INCIDENT_LISTS.length,
    );
    expect(listsJoinedBy(sent[1]!.sql)).toEqual(INCIDENT_LISTS);
    expect(sent[1]!.parameters).toEqual([RECORD_IDS]);

    // A read of each list that has, in the read's order: one list each.
    expect(
      sent.slice(2).map((statement: Sent): Array<string> => {
        return listsJoinedBy(statement.sql);
      }),
    ).toEqual([["monitors"], ["labels"], ["services"]]);

    for (const statement of sent.slice(2)) {
      expect(statement.sql).toContain('"Incident"."_id" = ANY($1)');
      expect(statement.parameters).toEqual([RECORD_IDS]);
      expect(statement.sql).not.toContain("LIMIT");
      expect(statement.sql).not.toContain('"IncidentState"');
    }

    // Each record its own lists; an empty one where it has no entry.
    expect(
      records.map((record: Incident): Record<string, unknown> => {
        return {
          _id: record._id,
          monitors: record.monitors,
          labels: record.labels,
          services: record.services,
          hosts: record.hosts,
        };
      }),
    ).toEqual([
      {
        _id: RECORD_IDS[0],
        monitors: [{ _id: "m1" }, { _id: "m2" }],
        labels: [{ _id: "l1" }],
        services: [],
        hosts: [],
      },
      {
        _id: RECORD_IDS[1],
        monitors: [],
        labels: [],
        services: [{ _id: "s1" }, { _id: "s2" }, { _id: "s3" }],
        hosts: [],
      },
      {
        _id: RECORD_IDS[2],
        monitors: [{ _id: "m3" }],
        labels: [],
        services: [],
        hosts: [],
      },
    ]);

    // Every list, on every record, a list of its own.
    for (const record of records) {
      for (const list of INCIDENT_LISTS) {
        expect(
          Array.isArray((record as unknown as Record<string, unknown>)[list]),
        ).toBe(true);
      }
    }

    expect(records[0]!.labels).not.toBe(records[1]!.labels);
  });

  test("lists with no entry on the page: two statements, and every list empty", async () => {
    const sent: Array<Sent> = stubDatabase({
      records: RECORD_IDS,
      entries: {},
    });

    const records: Array<Incident> = await PagedFind.find(
      repositoryOf(Incident),
      incidentsList(),
    );

    expect(sent).toHaveLength(2);

    for (const record of records) {
      for (const list of INCIDENT_LISTS) {
        expect((record as unknown as Record<string, unknown>)[list]).toEqual(
          [],
        );
      }
    }
  });

  test("no record on the page: the records' read alone", async () => {
    const sent: Array<Sent> = stubDatabase({ records: [], entries: {} });

    expect(
      await PagedFind.find(repositoryOf(Incident), incidentsList()),
    ).toEqual([]);
    expect(sent).toHaveLength(1);
  });

  test("a record its list's read does not return - deleted between the statements - gets an empty list", async () => {
    stubDatabase({
      records: RECORD_IDS,
      entries: {
        labels: {
          [RECORD_IDS[0]!]: ["l1"],
          [RECORD_IDS[1]!]: ["l2"],
        },
      },
      missing: [RECORD_IDS[1]!],
    });

    const records: Array<Incident> = await PagedFind.find(
      repositoryOf(Incident),
      incidentsList(),
    );

    expect(
      records.map((record: Incident): unknown => {
        return record.labels;
      }),
    ).toEqual([[{ _id: "l1" }], [], []]);
  });

  test("a list's read joins it as the read does: its columns, the relations under it, deleted rows as the read asks", async () => {
    const sent: Array<Sent> = stubDatabase({
      records: RECORD_IDS,
      entries: {
        labels: { [RECORD_IDS[0]!]: ["l1"] },
        monitors: { [RECORD_IDS[0]!]: ["m1"] },
      },
      lists: ["labels", "monitors"],
    });

    const options: FindManyOptions<Incident> = incidentsList({
      select: {
        _id: true,
        labels: { _id: true, name: true, color: true },
        monitors: {
          _id: true,
          name: true,
          currentMonitorStatus: { _id: true, name: true },
        },
      },
      relations: {
        labels: true,
        monitors: { currentMonitorStatus: true },
      },
      withDeleted: true,
    });

    await PagedFind.find(repositoryOf(Incident), options);

    expect(sent).toHaveLength(4);

    const labelsRead: string = sent[2]!.sql;
    const monitorsRead: string = sent[3]!.sql;

    expect(labelsRead).toContain('"Incident__Incident_labels"."color"');
    expect(labelsRead).not.toContain('"Incident__Incident_labels"."slug"');
    // Deleted rows asked for: no condition on the related rows' deletedAt.
    expect(labelsRead).not.toContain("deletedAt");

    // A relation under a list joins in that list's read, its name selected.
    expect(monitorsRead).toMatch(
      /LEFT JOIN "MonitorStatus" "(\w+)" ON "\1"\."_id"="Incident__Incident_monitors"\."currentMonitorStatusId"/,
    );
    expect(monitorsRead).toMatch(/"\w+"\."name" AS "\w+_name"/);
    expect(listsJoinedBy(monitorsRead)).toEqual(["monitors"]);
  });

  test("a list's read leaves deleted related records out unless the read reads deleted rows", async () => {
    const sent: Array<Sent> = stubDatabase({
      records: RECORD_IDS,
      entries: {
        labels: { [RECORD_IDS[0]!]: ["l1"] },
      },
      lists: ["labels", "monitors"],
    });

    await PagedFind.find(
      repositoryOf(Incident),
      incidentsList({}, ["labels", "monitors"]),
    );

    expect(sent).toHaveLength(3);
    expect(sent[2]!.sql).toContain(
      '"Incident__Incident_labels"."deletedAt" IS NULL',
    );
    expect(sent[2]!.sql).toContain('"Incident"."deletedAt" IS NULL');
  });

  test("the statement saying which lists have entries: a branch for each list, that stops at the first entry, the ids its one parameter", () => {
    const relations: Array<
      ToManyReadApart<Incident>["relations"][number]["relation"]
    > = ["labels", "monitors", "services"].map((name: string) => {
      return dataSource
        .getMetadata(Incident)
        .findRelationWithPropertyPath(name)!;
    });

    expect(
      PagedFind.buildLinkedRelationsQuery(dataSource.driver, relations),
    ).toBe(
      [
        'SELECT 0 AS "relation" WHERE EXISTS (SELECT 1 FROM "IncidentLabel" WHERE "incidentId" = ANY($1))',
        'SELECT 1 AS "relation" WHERE EXISTS (SELECT 1 FROM "IncidentMonitor" WHERE "incidentId" = ANY($1))',
        'SELECT 2 AS "relation" WHERE EXISTS (SELECT 1 FROM "IncidentService" WHERE "incidentId" = ANY($1))',
      ].join(" UNION ALL "),
    );
  });

  test("the probe goes where TypeORM sends a read: to the runner its manager is bound to, else to one in the data source's mode for reads, released after", async () => {
    type RunQuery = (
      sql: string,
      parameters: Array<unknown>,
    ) => Promise<Array<Record<string, unknown>>>;
    type Release = () => Promise<void>;
    type CreateQueryRunner = (mode: string) => unknown;

    interface FakeRunner {
      query: Mock<RunQuery>;
      release: Mock<Release>;
    }

    const rows: Array<Record<string, unknown>> = [{ relation: 0 }];
    const fakeRunner: () => FakeRunner = (): FakeRunner => {
      return {
        query: jest.fn<RunQuery>(async () => {
          return rows;
        }),
        release: jest.fn<Release>(async () => {
          return undefined;
        }),
      };
    };

    // A transaction's, or the read replica's runner DatabaseService reads through.
    const boundRunner: FakeRunner = fakeRunner();
    const createForBound: Mock<CreateQueryRunner> =
      jest.fn<CreateQueryRunner>();
    const bound: EntityManager = {
      queryRunner: boundRunner,
      connection: {
        createQueryRunner: createForBound,
        defaultReplicationModeForReads: (): string => {
          return "slave";
        },
      },
    } as unknown as EntityManager;

    expect(await PagedFind.queryAsRead(bound, "SELECT 1", [RECORD_IDS])).toBe(
      rows,
    );
    expect(boundRunner.query).toHaveBeenCalledWith("SELECT 1", [RECORD_IDS]);
    expect(boundRunner.release).not.toHaveBeenCalled();
    expect(createForBound).not.toHaveBeenCalled();

    // Else one of its own, in the mode the data source reads in.
    const ownRunner: FakeRunner = fakeRunner();
    const createOwn: Mock<CreateQueryRunner> = jest.fn<CreateQueryRunner>(
      () => {
        return ownRunner;
      },
    );
    const unbound: EntityManager = {
      queryRunner: undefined,
      connection: {
        createQueryRunner: createOwn,
        defaultReplicationModeForReads: (): string => {
          return "master";
        },
      },
    } as unknown as EntityManager;

    expect(await PagedFind.queryAsRead(unbound, "SELECT 1", [RECORD_IDS])).toBe(
      rows,
    );
    expect(createOwn).toHaveBeenCalledWith("master");
    expect(ownRunner.query).toHaveBeenCalledWith("SELECT 1", [RECORD_IDS]);
    expect(ownRunner.release).toHaveBeenCalledTimes(1);

    // Released when the statement fails, too.
    ownRunner.query.mockRejectedValueOnce(new Error("refused"));

    await expect(
      PagedFind.queryAsRead(unbound, "SELECT 1", [RECORD_IDS]),
    ).rejects.toThrow("refused");
    expect(ownRunner.release).toHaveBeenCalledTimes(2);
  });

  test("each list's read is given the read's adjuster, as every builder of the read is", async () => {
    stubDatabase({
      records: RECORD_IDS,
      entries: {
        labels: { [RECORD_IDS[0]!]: ["l1"] },
        monitors: { [RECORD_IDS[1]!]: ["m1"] },
      },
      lists: ["labels", "monitors"],
    });

    const adjusted: Array<Array<string>> = [];
    const adjust: FindBuilderAdjuster = <TEntity extends ObjectLiteral>(
      queryBuilder: SelectQueryBuilder<TEntity>,
    ): void => {
      adjusted.push(
        queryBuilder.expressionMap.joinAttributes
          .filter((join: JoinAttribute): boolean => {
            return join.isMany;
          })
          .map((join: JoinAttribute): string => {
            return join.relation!.propertyName;
          }),
      );
    };

    await PagedFind.find(
      repositoryOf(Incident),
      incidentsList({}, ["labels", "monitors"]),
      adjust,
    );

    // Whether its filter and order join a list, its records, each list.
    expect(adjusted).toEqual([[], [], ["labels"], ["monitors"]]);
  });

  test("a list's read joins its related records' eager relations as the read's join does, and none where the read loads none", async () => {
    const eager: DataSource = new DataSource({
      type: "postgres",
      entities: [
        new EntitySchema<Record<string, unknown>>({
          name: "EagerPost",
          columns: { id: { type: "uuid", primary: true } },
          relations: {
            tags: { type: "many-to-many", target: "EagerTag", joinTable: true },
            topics: {
              type: "many-to-many",
              target: "EagerTopic",
              joinTable: true,
            },
          },
        }),
        new EntitySchema<Record<string, unknown>>({
          name: "EagerTag",
          columns: { id: { type: "uuid", primary: true } },
          relations: {
            owner: {
              type: "many-to-one",
              target: "EagerOwner",
              joinColumn: { name: "ownerId" },
              eager: true,
            },
          },
        }),
        new EntitySchema<Record<string, unknown>>({
          name: "EagerTopic",
          columns: { id: { type: "uuid", primary: true } },
        }),
        new EntitySchema<Record<string, unknown>>({
          name: "EagerOwner",
          columns: { id: { type: "uuid", primary: true } },
        }),
      ],
    });

    await (
      eager as unknown as { buildMetadatas: () => Promise<void> }
    ).buildMetadatas();

    const repository: Repository<ObjectLiteral> =
      eager.getRepository("EagerPost");
    const sent: Array<string> = [];

    jest
      .spyOn(SelectQueryBuilder.prototype, "getMany")
      .mockImplementation(async function (
        this: SelectQueryBuilder<ObjectLiteral>,
      ): Promise<Array<ObjectLiteral>> {
        sent.push(this.getQuery());
        return [];
      });

    for (const loadEagerRelations of [undefined, false]) {
      const options: FindManyOptions<ObjectLiteral> = {
        relations: { tags: true, topics: true },
        take: 10,
      };

      if (loadEagerRelations !== undefined) {
        options.loadEagerRelations = loadEagerRelations;
      }

      const plan: ToManyReadApart<ObjectLiteral> =
        PagedFind.planToManyReadApart(repository, options)!;
      const joined: string = PagedFind.createQueryBuilder(
        repository,
        options,
      ).getQuery();

      sent.length = 0;

      await PagedFind.readRelation(
        repository,
        plan.relations[0]!,
        [RECORD_IDS[0]],
        plan,
      );

      expect(plan.relations[0]!.relation.propertyName).toBe("tags");
      expect(sent).toHaveLength(1);

      // The tags' owners (the schema's table, by TypeORM's naming): joined by both, or by neither.
      const ownerJoin: RegExp = /LEFT JOIN "eager_owner" /;

      expect(ownerJoin.test(sent[0]!)).toBe(ownerJoin.test(joined));
      expect(ownerJoin.test(sent[0]!)).toBe(loadEagerRelations === undefined);
    }
  });

  test("on a TypeORM other than the one PagedFind was written for, a read with lists is TypeORM's own", async () => {
    const repository: Repository<Incident> = repositoryOf(Incident);
    const find: ReturnType<typeof jest.spyOn> = jest
      .spyOn(repository, "find")
      .mockResolvedValue([] as never);
    const plan: ReturnType<typeof jest.spyOn> = jest.spyOn(
      PagedFind,
      "planToManyReadApart",
    );

    TypeOrmPatchVersion.setInstalledVersionForTests("0.3.32");

    try {
      const options: FindManyOptions<Incident> = incidentsList();

      expect(await PagedFind.find(repository, options)).toEqual([]);
      expect(find).toHaveBeenCalledWith(options);
      expect(plan).not.toHaveBeenCalled();
    } finally {
      TypeOrmPatchVersion.setInstalledVersionForTests(undefined);
    }
  });

  test("a read with one list keeps the plans it had: no statement but its own", async () => {
    const sent: Array<Sent> = stubDatabase({
      records: RECORD_IDS,
      entries: {},
      lists: ["labels"],
    });
    const getRawMany: ReturnType<typeof jest.spyOn> = jest
      .spyOn(SelectQueryBuilder.prototype, "getRawMany")
      .mockResolvedValue(
        RECORD_IDS.map((id: string): Record<string, unknown> => {
          return { Incident__id: id };
        }) as never,
      );

    await PagedFind.find(repositoryOf(Incident), incidentsList({}, ["labels"]));

    // Its page's ids from the table, then their rows with their labels.
    expect(getRawMany).toHaveBeenCalledTimes(1);
    expect(sent).toHaveLength(1);
    expect(listsJoinedBy(sent[0]!.sql)).toEqual(["labels"]);
  });
});
