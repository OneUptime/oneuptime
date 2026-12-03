import Alert from "../../../../Models/DatabaseModels/Alert";
import DatabaseBaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "../../../../Models/DatabaseModels/Incident";
import Entities from "../../../../Models/DatabaseModels/Index";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import ScheduledMaintenance from "../../../../Models/DatabaseModels/ScheduledMaintenance";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import AlertService from "../../../../Server/Services/AlertService";
import IncidentService from "../../../../Server/Services/IncidentService";
import MonitorService from "../../../../Server/Services/MonitorService";
import ScheduledMaintenanceService from "../../../../Server/Services/ScheduledMaintenanceService";
import Query from "../../../../Server/Types/Database/Query";
import QueryHelper from "../../../../Server/Types/Database/QueryHelper";
import Select from "../../../../Server/Types/Database/Select";
import LinkedAffectedResources, {
  LinkedAffectedResource,
  LinkedAffectedResourceReader,
  LinkedAffectedResourceRelation,
  LinkedAffectedResourceType,
} from "../../../../Server/Utils/AffectedResources/LinkedAffectedResources";
import logger from "../../../../Server/Utils/Logger";
import SharedReads from "../../../../Server/Utils/SharedReads";
import URL from "../../../../Types/API/URL";
import ObjectID from "../../../../Types/ObjectID";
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
import {
  DataSource,
  EntityMetadata,
  QueryRunner,
  Table,
  TableIndex,
} from "typeorm";
import { RelationMetadata } from "typeorm/metadata/RelationMetadata";

/*
 * WHAT AN INCIDENT OR ALERT AFFECTS, IN ONE READ, ON POSTGRES (#12332).
 *
 * The "Resources Affected" of every email, feed item and workspace summary
 * is read by LinkedAffectedResources. It read one relation at a time, all
 * at once: eighteen reads for an incident, each on a connection of its own.
 * It reads them all in one read now, which PagedFind takes apart (#12185):
 * the records, one statement asking which lists have entries, and one
 * statement for each list that has, one after the other.
 *
 * Only a database shows that the one read:
 *
 *   - names exactly what the reads per relation named - for an incident on
 *     every kind of resource, with a deleted one and another project's
 *     linked too; for an alert, its monitor and SLO; for an episode's
 *     incidents, merged; for a maintenance event's sites and a monitor's
 *     linked resources - so the emails and feed items say what they said;
 *   - sends two statements and one more for each list with entries, on one
 *     connection at a time - three for an incident on a monitor - where the
 *     reads per relation sent two each, 36 for any incident, on eighteen
 *     connections at once;
 *   - is read once by everybody inside a pass that shares its reads.
 *
 * The services' own reads run here: the app's data source is this suite's.
 *
 * Opt in with RUN_POSTGRES_LINKED_AFFECTED_RESOURCES_TESTS=true. Any
 * Postgres serves: the suite makes a schema of its own, builds the records'
 * tables, their resources' tables and the join tables between them as
 * their models make them (no foreign keys), and drops it. Credentials from
 * DATABASE_USERNAME / DATABASE_PASSWORD, database from DATABASE_NAME,
 * endpoint from LINKED_AFFECTED_RESOURCES_TEST_DATABASE_HOST / _PORT
 * (default localhost:5400).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_LINKED_AFFECTED_RESOURCES_TESTS"] === "true"
    ? describe
    : describe.skip;

const DASHBOARD: string = "https://oneuptime.example/dashboard";

type RecordModel = new () => DatabaseBaseModel;

// The record kinds whose resources are read, and their services.
const RECORD_MODELS: Array<RecordModel> = [
  Incident,
  Alert,
  ScheduledMaintenance,
  Monitor,
];

// One resource of each kind an incident carries, named as a person would.
const NAME_OF_KIND: Record<string, string> = {
  monitors: "checkout-web",
  monitor: "checkout-web",
  hosts: "web-01",
  networkDevices: "core-router",
  kubernetesClusters: "prod-eu",
  dockerHosts: "docker-01",
  podmanHosts: "podman-01",
  proxmoxClusters: "pve-cluster",
  openStackClouds: "openstack-prod",
  vmwareVCenters: "vcenter-01",
  xcpNgPools: "xcp-pool",
  cephClusters: "ceph-prod",
  storageArrays: "san-01",
  dockerSwarmClusters: "swarm-prod",
  iotFleets: "sensors",
  databaseServers: "orders-db",
  cloudResources: "prod · us-east-1",
  networkSites: "London DC",
  services: "checkout",
  serviceLevelObjectives: "Checkout availability",
};

interface ReadRecorded {
  statements: number;
  mostConnectionsAtOnce: number;
}

describePostgres("what a record affects, in one read, on Postgres", () => {
  const schema: string = `linked_affected_${ObjectID.generate()
    .toString()
    .replace(/-/g, "")}`;
  const projectId: ObjectID = ObjectID.generate();
  const otherProjectId: ObjectID = ObjectID.generate();
  let database: DataSource;

  // Every table the suite made, emptied before each test.
  const madeTables: Array<string> = [];

  // The statements sent, and the connections held, while recording.
  let isRecording: boolean = false;
  let statements: number = 0;
  let connectionsHeld: number = 0;
  let mostConnectionsAtOnce: number = 0;

  function metadataOf(model: RecordModel): EntityMetadata {
    return database.getMetadata(model);
  }

  function relationOf(model: RecordModel, column: string): RelationMetadata {
    const relation: RelationMetadata | undefined =
      metadataOf(model).findRelationWithPropertyPath(column);

    if (!relation) {
      throw new Error(`${metadataOf(model).name} has no relation ${column}`);
    }

    return relation;
  }

  function columnsOf(model: RecordModel): Array<string> {
    return LinkedAffectedResources.getRelations(new model()).map(
      (relation: LinkedAffectedResourceRelation): string => {
        return relation.column;
      },
    );
  }

  async function record<T>(read: () => Promise<T>): Promise<{
    answer: T;
    recorded: ReadRecorded;
  }> {
    statements = 0;
    mostConnectionsAtOnce = 0;
    isRecording = true;

    try {
      const answer: T = await read();

      return {
        answer: answer,
        recorded: {
          statements: statements,
          mostConnectionsAtOnce: mostConnectionsAtOnce,
        },
      };
    } finally {
      isRecording = false;
    }
  }

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host:
        process.env["LINKED_AFFECTED_RESOURCES_TEST_DATABASE_HOST"] ||
        "localhost",
      port: Number(
        process.env["LINKED_AFFECTED_RESOURCES_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database: process.env["DATABASE_NAME"] || "oneuptimedb",
      entities: Entities,
      schema,
      synchronize: false,
      extra: { options: `-c search_path=${schema},public` },
      logger: {
        logQuery: (): void => {
          if (isRecording) {
            statements++;
          }
        },
        logQueryError: (): void => {},
        logQuerySlow: (): void => {},
        logSchemaBuild: (): void => {},
        logMigration: (): void => {},
        log: (): void => {},
      },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);

    /*
     * The records' tables, each resource's table and the join tables
     * between them, as their models make them, without foreign keys.
     */
    const tables: Map<string, EntityMetadata> = new Map<
      string,
      EntityMetadata
    >();
    const entityTables: Set<string> = new Set<string>();

    for (const model of RECORD_MODELS) {
      tables.set(metadataOf(model).tableName, metadataOf(model));
      entityTables.add(metadataOf(model).tableName);

      for (const column of columnsOf(model)) {
        const relation: RelationMetadata = relationOf(model, column);

        tables.set(
          relation.inverseEntityMetadata.tableName,
          relation.inverseEntityMetadata,
        );
        entityTables.add(relation.inverseEntityMetadata.tableName);

        if (relation.junctionEntityMetadata) {
          tables.set(
            relation.junctionEntityMetadata.tableName,
            relation.junctionEntityMetadata,
          );
        }
      }
    }

    const runner: QueryRunner = database.createQueryRunner();

    try {
      for (const metadata of tables.values()) {
        const table: Table = Table.create(metadata, database.driver);

        // An index a model declares twice is made once, as the migrations make it.
        const indexNames: Set<string> = new Set<string>();

        table.indices = table.indices.filter((index: TableIndex): boolean => {
          if (!index.name) {
            return true;
          }

          if (indexNames.has(index.name)) {
            return false;
          }

          indexNames.add(index.name);
          return true;
        });

        await runner.createTable(table, false, false, true);
        madeTables.push(metadata.tableName);
      }
    } finally {
      await runner.release();
    }

    // A fixture names only what the reads touch.
    for (const table of entityTables) {
      const columns: Array<{ column_name: string }> = await database.query(
        `SELECT column_name FROM information_schema.columns
         WHERE table_schema = $1 AND table_name = $2 AND is_nullable = 'NO'
           AND column_name <> '_id'`,
        [schema, table],
      );

      for (const column of columns) {
        await database.query(
          `ALTER TABLE "${schema}"."${table}" ALTER COLUMN "${column.column_name}" DROP NOT NULL`,
        );
      }
    }

    /*
     * Every statement any read sends takes a connection from here and
     * gives it back: the most held at once is what a read asks of the pool.
     */
    const createQueryRunner: DataSource["createQueryRunner"] =
      database.createQueryRunner.bind(database);

    database.createQueryRunner = (
      ...args: Parameters<DataSource["createQueryRunner"]>
    ): QueryRunner => {
      const queryRunner: QueryRunner = createQueryRunner(...args);
      const release: QueryRunner["release"] =
        queryRunner.release.bind(queryRunner);
      let isHeld: boolean = true;

      connectionsHeld++;
      mostConnectionsAtOnce = Math.max(mostConnectionsAtOnce, connectionsHeld);

      queryRunner.release = async (): Promise<void> => {
        if (isHeld) {
          isHeld = false;
          connectionsHeld--;
        }

        return await release();
      };

      return queryRunner;
    };

    expect(
      (await database.query("SELECT current_schema()"))[0].current_schema,
    ).toBe(schema);
  }, 180_000);

  afterAll(async () => {
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  beforeEach(async () => {
    for (const level of ["debug", "info", "warn"] as const) {
      jest.spyOn(logger, level).mockImplementation((() => {
        return undefined;
      }) as never);
    }
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);

    // Row by row: a TRUNCATE of every table takes seconds, these few rows none.
    await database.query(
      madeTables
        .map((table: string): string => {
          return `DELETE FROM "${schema}"."${table}";`;
        })
        .join(" "),
    );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  // A record of `model`, in `project`, made `ageInMinutes` ago.
  async function insertRecord(
    model: RecordModel,
    data: { ageInMinutes: number; project?: ObjectID } = { ageInMinutes: 0 },
  ): Promise<ObjectID> {
    const id: ObjectID = ObjectID.generate();

    await database.query(
      `INSERT INTO "${metadataOf(model).tableName}" ("_id", "projectId", "createdAt", "updatedAt")
       VALUES ($1, $2, now() - make_interval(mins => $3), now())`,
      [
        id.toString(),
        (data.project || projectId).toString(),
        data.ageInMinutes,
      ],
    );

    return id;
  }

  // A resource of the kind `model`'s `column` lists.
  async function insertResource(
    model: RecordModel,
    column: string,
    data: {
      name: string;
      project?: ObjectID;
      isDeleted?: boolean;
      cloudResourceKind?: string;
    },
  ): Promise<string> {
    const table: string = relationOf(model, column).inverseEntityMetadata
      .tableName;
    const id: string = ObjectID.generate().toString();
    const columns: Array<string> = [
      '"_id"',
      '"projectId"',
      '"name"',
      '"createdAt"',
      '"updatedAt"',
      '"deletedAt"',
    ];
    const values: Array<unknown> = [
      id,
      (data.project || projectId).toString(),
      data.name,
      new Date(),
      new Date(),
      data.isDeleted ? new Date() : null,
    ];

    if (data.cloudResourceKind) {
      columns.push('"cloudResourceKind"');
      values.push(data.cloudResourceKind);
    }

    await database.query(
      `INSERT INTO "${table}" (${columns.join(", ")}) VALUES (${values
        .map((_value: unknown, index: number): string => {
          return `$${index + 1}`;
        })
        .join(", ")})`,
      values,
    );

    return id;
  }

  // Links the resource to the record, as the record's relation keeps it.
  async function link(
    model: RecordModel,
    column: string,
    recordId: ObjectID,
    resourceId: string,
  ): Promise<void> {
    const relation: RelationMetadata = relationOf(model, column);

    if (relation.junctionEntityMetadata) {
      await database.query(
        `INSERT INTO "${relation.junctionEntityMetadata.tableName}"
           ("${relation.joinColumns[0]!.databaseName}", "${relation.inverseJoinColumns[0]!.databaseName}")
         VALUES ($1, $2)`,
        [recordId.toString(), resourceId],
      );
      return;
    }

    // An alert's one monitor: a column of the alert.
    await database.query(
      `UPDATE "${metadataOf(model).tableName}" SET "${relation.joinColumns[0]!.databaseName}" = $1 WHERE "_id" = $2`,
      [resourceId, recordId.toString()],
    );
  }

  /*
   * A resource of `column`'s kind, linked to the record: one of the
   * project's, unless told otherwise.
   */
  async function linkNew(
    model: RecordModel,
    column: string,
    recordId: ObjectID,
    data?: {
      name?: string;
      project?: ObjectID;
      isDeleted?: boolean;
      cloudResourceKind?: string;
    },
  ): Promise<string> {
    const resourceId: string = await insertResource(model, column, {
      name: data?.name || NAME_OF_KIND[column] || column,
      ...(data?.project ? { project: data.project } : {}),
      ...(data?.isDeleted ? { isDeleted: true } : {}),
      ...(data?.cloudResourceKind
        ? { cloudResourceKind: data.cloudResourceKind }
        : {}),
    });

    await link(model, column, recordId, resourceId);

    return resourceId;
  }

  /*
   * The read this replaced, as it was: a read per relation, all at once,
   * each selecting its one relation.
   */
  async function readPerRelation<TBaseModel extends DatabaseBaseModel>(data: {
    service: LinkedAffectedResourceReader<TBaseModel>;
    model: TBaseModel;
    recordIds: Array<ObjectID>;
  }): Promise<Array<LinkedAffectedResource>> {
    const rowsPerRelation: Array<Array<TBaseModel>> = await Promise.all(
      LinkedAffectedResources.getRelations(data.model).map(
        (
          relation: LinkedAffectedResourceRelation,
        ): Promise<Array<TBaseModel>> => {
          return data.service.findAllBy({
            query: {
              _id: QueryHelper.any(data.recordIds),
              projectId: projectId,
            } as unknown as Query<TBaseModel>,
            select: {
              _id: true,
              projectId: true,
              [relation.column]: {
                _id: true,
                name: true,
                projectId: true,
                ...Object.fromEntries(
                  (relation.extraColumns || []).map(
                    (column: string): [string, boolean] => {
                      return [column, true];
                    },
                  ),
                ),
              },
            } as unknown as Select<TBaseModel>,
            props: {
              isRoot: true,
            },
          });
        },
      ),
    );

    return LinkedAffectedResources.collect({
      projectId: projectId,
      records: rowsPerRelation.flat() as unknown as Parameters<
        typeof LinkedAffectedResources.collect
      >[0]["records"],
    });
  }

  /*
   * Inside a list, the order is the order Postgres returns the joined rows
   * in - for the reads per relation as for the one read - so lists are
   * compared kind by kind, each kind's resources by id.
   */
  function byKindThenId(
    resources: Array<LinkedAffectedResource>,
  ): Array<LinkedAffectedResource> {
    const kindOrder: Array<string> = Object.values(LinkedAffectedResourceType);

    return [...resources].sort(
      (a: LinkedAffectedResource, b: LinkedAffectedResource): number => {
        const byKind: number =
          kindOrder.indexOf(a.type) - kindOrder.indexOf(b.type);

        return byKind !== 0 ? byKind : a.id.localeCompare(b.id);
      },
    );
  }

  function typesOf(resources: Array<LinkedAffectedResource>): Array<string> {
    return resources.map((resource: LinkedAffectedResource): string => {
      return resource.type;
    });
  }

  test("an incident on every kind of resource: each named, as the reads per relation named them, in one read on one connection", async () => {
    const incidentId: ObjectID = await insertRecord(Incident);

    for (const column of columnsOf(Incident)) {
      await linkNew(Incident, column, incidentId, {
        ...(column === "cloudResources"
          ? { cloudResourceKind: "environment" }
          : {}),
      });
    }

    // Left out: a deleted host, and a host of another project linked before the write guard.
    await linkNew(Incident, "hosts", incidentId, {
      name: "decommissioned",
      isDeleted: true,
    });
    await linkNew(Incident, "hosts", incidentId, {
      name: "db-of-another-project",
      project: otherProjectId,
    });

    const before: {
      answer: Array<LinkedAffectedResource>;
      recorded: ReadRecorded;
    } = await record(() => {
      return readPerRelation({
        service: IncidentService,
        model: new Incident(),
        recordIds: [incidentId],
      });
    });

    const after: {
      answer: Array<LinkedAffectedResource>;
      recorded: ReadRecorded;
    } = await record(() => {
      return LinkedAffectedResources.readForIncident({
        service: IncidentService,
        projectId: projectId,
        incidentId: incidentId,
      });
    });

    // The same resources, in the order the cards show them.
    expect(after.answer).toEqual(before.answer);
    expect(after.answer).toHaveLength(columnsOf(Incident).length);
    expect(typesOf(after.answer)).toEqual(
      LinkedAffectedResources.getRelations(new Incident()).map(
        (relation: LinkedAffectedResourceRelation): string => {
          return relation.type;
        },
      ),
    );

    // What the emails and the feed items say, word for word.
    const text: string = LinkedAffectedResources.getText({
      resources: after.answer,
      fallback: "No resources identified",
    });

    expect(text).toBe(
      [
        "checkout-web",
        "web-01",
        "core-router",
        "prod-eu",
        "docker-01",
        "podman-01",
        "pve-cluster",
        "openstack-prod",
        "vcenter-01",
        "xcp-pool",
        "ceph-prod",
        "san-01",
        "swarm-prod",
        "sensors",
        "orders-db",
        "prod · us-east-1",
        "checkout",
        "Checkout availability",
      ].join(", "),
    );
    expect(
      LinkedAffectedResources.getText({
        resources: before.answer,
        fallback: "No resources identified",
      }),
    ).toBe(text);
    expect(
      LinkedAffectedResources.getMarkdownLines({
        resources: after.answer,
        projectId: projectId,
        dashboardUrl: URL.fromString(DASHBOARD),
      }),
    ).toEqual(
      LinkedAffectedResources.getMarkdownLines({
        resources: before.answer,
        projectId: projectId,
        dashboardUrl: URL.fromString(DASHBOARD),
      }),
    );

    /*
     * The records, which lists have entries, and each of the eighteen: one
     * connection at a time, where the reads per relation held eighteen.
     */
    expect(after.recorded.statements).toBe(2 + columnsOf(Incident).length);
    expect(after.recorded.mostConnectionsAtOnce).toBe(1);
    expect(before.recorded.mostConnectionsAtOnce).toBeGreaterThan(1);
    expect(before.recorded.statements).toBeGreaterThanOrEqual(
      columnsOf(Incident).length,
    );
  });

  test("an incident on a monitor - as most are - is three statements on one connection, where it was a read per relation", async () => {
    const incidentId: ObjectID = await insertRecord(Incident);
    await linkNew(Incident, "monitors", incidentId);

    const before: {
      answer: Array<LinkedAffectedResource>;
      recorded: ReadRecorded;
    } = await record(() => {
      return readPerRelation({
        service: IncidentService,
        model: new Incident(),
        recordIds: [incidentId],
      });
    });

    const after: {
      answer: Array<LinkedAffectedResource>;
      recorded: ReadRecorded;
    } = await record(() => {
      return LinkedAffectedResources.readForIncident({
        service: IncidentService,
        projectId: projectId,
        incidentId: incidentId,
      });
    });

    expect(after.answer).toEqual(before.answer);
    expect(
      LinkedAffectedResources.getText({
        resources: after.answer,
        fallback: "No resources identified",
      }),
    ).toBe("checkout-web");

    // The incident, which lists have entries, and its monitors.
    expect(after.recorded).toEqual({ statements: 3, mostConnectionsAtOnce: 1 });

    // A statement or more for each of the eighteen, many at once.
    expect(before.recorded.statements).toBeGreaterThanOrEqual(
      columnsOf(Incident).length,
    );
    expect(before.recorded.mostConnectionsAtOnce).toBeGreaterThan(1);
  });

  test("an incident with nothing linked: two statements, and nothing named", async () => {
    const incidentId: ObjectID = await insertRecord(Incident);

    const after: {
      answer: Array<LinkedAffectedResource>;
      recorded: ReadRecorded;
    } = await record(() => {
      return LinkedAffectedResources.readForIncident({
        service: IncidentService,
        projectId: projectId,
        incidentId: incidentId,
      });
    });

    expect(after.answer).toEqual([]);
    expect(after.recorded).toEqual({ statements: 2, mostConnectionsAtOnce: 1 });
    expect(
      LinkedAffectedResources.getText({
        resources: after.answer,
        fallback: "No resources identified",
      }),
    ).toBe("No resources identified");
  });

  test("an incident of another project, read for this one, names nothing", async () => {
    const incidentId: ObjectID = await insertRecord(Incident, {
      ageInMinutes: 0,
      project: otherProjectId,
    });
    await linkNew(Incident, "monitors", incidentId, {
      project: otherProjectId,
    });

    expect(
      await LinkedAffectedResources.readForIncident({
        service: IncidentService,
        projectId: projectId,
        incidentId: incidentId,
      }),
    ).toEqual([]);
  });

  test("an alert on its monitor and an SLO, as the reads per relation named them", async () => {
    const alertId: ObjectID = await insertRecord(Alert);
    const monitorId: string = await linkNew(Alert, "monitor", alertId);
    const sloId: string = await linkNew(
      Alert,
      "serviceLevelObjectives",
      alertId,
    );

    const before: {
      answer: Array<LinkedAffectedResource>;
      recorded: ReadRecorded;
    } = await record(() => {
      return readPerRelation({
        service: AlertService,
        model: new Alert(),
        recordIds: [alertId],
      });
    });

    const after: {
      answer: Array<LinkedAffectedResource>;
      recorded: ReadRecorded;
    } = await record(() => {
      return LinkedAffectedResources.readForAlert({
        service: AlertService,
        projectId: projectId,
        alertId: alertId,
      });
    });

    expect(after.answer).toEqual(before.answer);
    expect(after.answer).toEqual([
      {
        type: LinkedAffectedResourceType.Monitor,
        id: monitorId,
        name: "checkout-web",
      },
      {
        type: LinkedAffectedResourceType.ServiceLevelObjective,
        id: sloId,
        name: "Checkout availability",
      },
    ]);

    // The alert with its monitor, which lists have entries, and the SLOs.
    expect(after.recorded).toEqual({ statements: 3, mostConnectionsAtOnce: 1 });

    // A statement or more for each of the eighteen, many at once.
    expect(before.recorded.statements).toBeGreaterThanOrEqual(
      columnsOf(Alert).length,
    );
    expect(before.recorded.mostConnectionsAtOnce).toBeGreaterThan(1);
  });

  test("an SLO burn-rate alert, with no monitor, names its SLO", async () => {
    const alertId: ObjectID = await insertRecord(Alert);
    await linkNew(Alert, "serviceLevelObjectives", alertId);

    expect(
      LinkedAffectedResources.getText({
        resources: await LinkedAffectedResources.readForAlert({
          service: AlertService,
          projectId: projectId,
          alertId: alertId,
        }),
        fallback: "No resources identified",
      }),
    ).toBe("Checkout availability");
  });

  test("an episode's incidents: merged newest first, each resource once, as the reads per relation merged them", async () => {
    const older: ObjectID = await insertRecord(Incident, { ageInMinutes: 30 });
    const newer: ObjectID = await insertRecord(Incident, { ageInMinutes: 5 });

    const sharedHost: string = await linkNew(Incident, "hosts", older, {
      name: "web-01",
    });
    await link(Incident, "hosts", newer, sharedHost);
    await linkNew(Incident, "hosts", newer, { name: "web-02" });
    await linkNew(Incident, "monitors", older, { name: "checkout-web" });
    await linkNew(Incident, "services", newer, { name: "checkout" });

    const before: Array<LinkedAffectedResource> = await readPerRelation({
      service: IncidentService,
      model: new Incident(),
      recordIds: [older, newer],
    });

    const after: {
      answer: Array<LinkedAffectedResource>;
      recorded: ReadRecorded;
    } = await record(() => {
      return LinkedAffectedResources.readForIncidents({
        service: IncidentService,
        projectId: projectId,
        incidentIds: [older, newer, older],
      });
    });

    expect(byKindThenId(after.answer)).toEqual(byKindThenId(before));
    expect(after.answer).toHaveLength(4);
    expect(typesOf(after.answer)).toEqual([
      LinkedAffectedResourceType.Monitor,
      LinkedAffectedResourceType.Host,
      LinkedAffectedResourceType.Host,
      LinkedAffectedResourceType.Service,
    ]);

    // Both incidents, which lists have entries, and the three that have.
    expect(after.recorded).toEqual({ statements: 5, mostConnectionsAtOnce: 1 });
  });

  test("a maintenance event's network sites and monitors, and a monitor's linked resources, as the reads per relation named them", async () => {
    const eventId: ObjectID = await insertRecord(ScheduledMaintenance);
    await linkNew(ScheduledMaintenance, "monitors", eventId);
    await linkNew(ScheduledMaintenance, "networkSites", eventId);

    const eventAfter: Array<LinkedAffectedResource> =
      await LinkedAffectedResources.readForScheduledMaintenance({
        service: ScheduledMaintenanceService,
        projectId: projectId,
        scheduledMaintenanceId: eventId,
      });

    expect(eventAfter).toEqual(
      await readPerRelation({
        service: ScheduledMaintenanceService,
        model: new ScheduledMaintenance(),
        recordIds: [eventId],
      }),
    );
    expect(typesOf(eventAfter)).toEqual([
      LinkedAffectedResourceType.Monitor,
      LinkedAffectedResourceType.NetworkSite,
    ]);

    const monitorId: ObjectID = await insertRecord(Monitor);
    await linkNew(Monitor, "hosts", monitorId);
    await linkNew(Monitor, "kubernetesClusters", monitorId);

    const monitorAfter: Array<LinkedAffectedResource> =
      await LinkedAffectedResources.readForMonitors({
        service: MonitorService,
        projectId: projectId,
        monitorIds: [monitorId],
      });

    expect(monitorAfter).toEqual(
      await readPerRelation({
        service: MonitorService,
        model: new Monitor(),
        recordIds: [monitorId],
      }),
    );
    expect(typesOf(monitorAfter)).toEqual([
      LinkedAffectedResourceType.Host,
      LinkedAffectedResourceType.KubernetesCluster,
    ]);
  });

  test("ten people's emails inside a pass that shares its reads: the statements of one read", async () => {
    const incidentId: ObjectID = await insertRecord(Incident);
    await linkNew(Incident, "monitors", incidentId);
    await linkNew(Incident, "databaseServers", incidentId);

    const shared: {
      answer: Array<string>;
      recorded: ReadRecorded;
    } = await record(() => {
      return SharedReads.share(async (): Promise<Array<string>> => {
        const texts: Array<string> = [];

        for (let person: number = 0; person < 10; person++) {
          texts.push(
            LinkedAffectedResources.getText({
              resources: await LinkedAffectedResources.readForIncident({
                service: IncidentService,
                projectId: projectId,
                incidentId: incidentId,
              }),
              fallback: "No resources identified",
            }),
          );
        }

        return texts;
      });
    });

    expect(shared.answer).toEqual(
      new Array<string>(10).fill("checkout-web, orders-db"),
    );
    // The incident, which lists have entries, monitors, databases.
    expect(shared.recorded).toEqual({
      statements: 4,
      mostConnectionsAtOnce: 1,
    });
  });
});
