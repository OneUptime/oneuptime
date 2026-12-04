import AlertEpisodeMemberService from "../../../Server/Services/AlertEpisodeMemberService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertService from "../../../Server/Services/AlertService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import IncidentEpisodeMemberService from "../../../Server/Services/IncidentEpisodeMemberService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentService from "../../../Server/Services/IncidentService";
import MutableMetricService from "../../../Server/Services/MutableMetricService";
import WorkspaceNotificationRuleService from "../../../Server/Services/WorkspaceNotificationRuleService";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import Semaphore, {
  SemaphoreMutex,
} from "../../../Server/Infrastructure/Semaphore";
import MeasurementMetricWriter from "../../../Server/Utils/Measurement/MeasurementMetricWriter";
import WorkflowListeners from "../../../Server/Utils/Workflow/WorkflowListeners";
import AlertEpisodeMember from "../../../Models/DatabaseModels/AlertEpisodeMember";
import DatabaseBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Entities from "../../../Models/DatabaseModels/Index";
import IncidentEpisodeMember from "../../../Models/DatabaseModels/IncidentEpisodeMember";
import ObjectID from "../../../Types/ObjectID";
import { DataSource } from "typeorm";
import { PostgresQueryRunner } from "typeorm/driver/postgres/PostgresQueryRunner";

/*
 * AN EPISODE'S COUNT, BY INCREMENT, AGAINST A MIGRATED POSTGRES (#12325).
 *
 * Every alert (incident) added to an episode recounted the episode's
 * members - a COUNT of them - and wrote the count back, then wrote the
 * last-added time in a second update. In a storm that is a count of every
 * member for each one added, and adds made at the same moment could each
 * count before the other's member was in and write back a count one short:
 * the last write stood.
 *
 * Now an add counts up by as many as it added, in one statement that also
 * writes the last-added time, and a title written from a template follows
 * the count only while the count is still the one that add left. Members
 * going - one removed, a record deleted - recount the episode.
 *
 *   - adds made at the same moment, through the grouping engine's path and
 *     through a member's create, each count once: the count ends at the
 *     members there are, and the title says so;
 *   - no statement of an add counts the episode's members;
 *   - a member removed, and a record deleted (its member goes with it),
 *     count the episode again.
 *
 * Opt in with RUN_POSTGRES_EPISODE_COUNT_TESTS=true against a database the
 * registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_EPISODE_COUNT_TESTS=true \
 *   EPISODE_COUNT_TEST_DATABASE_HOST=127.0.0.1 \
 *   EPISODE_COUNT_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Services/EpisodeCountByIncrementPostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml, right after that
 * job has applied every registered migration to an empty database.
 *
 * The rows are real ones, under a project of their own, which is deleted
 * afterwards.
 */
const describePostgres: typeof describe =
  process.env["RUN_POSTGRES_EPISODE_COUNT_TESTS"] === "true"
    ? describe
    : describe.skip;

// Added at the same moment: more than the connection pool holds.
const ADDED_AT_ONCE: number = 60;

// A statement that counts rows.
const COUNTS_ROWS: RegExp = /count\s*\(/i;

type AnyFunction = (...args: Array<any>) => any;
type AnyService = Record<string, AnyFunction>;

interface Kind {
  name: "Alert" | "Incident";
  plural: "alerts" | "incidents";
  memberService: AnyService;
  episodeService: AnyService;
  recordService: AnyService;
  memberModel: { new (): DatabaseBaseModel };
  recordIdColumn: "alertId" | "incidentId";
  episodeIdColumn: "alertEpisodeId" | "incidentEpisodeId";
  addedIdsKey: "addedAlertIds" | "addedIncidentIds";
  countColumn: "alertCount" | "incidentCount";
  lastAddedColumn: "lastAlertAddedAt" | "lastIncidentAddedAt";
  placeholder: "{{alertCount}}" | "{{incidentCount}}";
}

const KINDS: Array<Kind> = [
  {
    name: "Alert",
    plural: "alerts",
    memberService: AlertEpisodeMemberService as unknown as AnyService,
    episodeService: AlertEpisodeService as unknown as AnyService,
    recordService: AlertService as unknown as AnyService,
    memberModel: AlertEpisodeMember,
    recordIdColumn: "alertId",
    episodeIdColumn: "alertEpisodeId",
    addedIdsKey: "addedAlertIds",
    countColumn: "alertCount",
    lastAddedColumn: "lastAlertAddedAt",
    placeholder: "{{alertCount}}",
  },
  {
    name: "Incident",
    plural: "incidents",
    memberService: IncidentEpisodeMemberService as unknown as AnyService,
    episodeService: IncidentEpisodeService as unknown as AnyService,
    recordService: IncidentService as unknown as AnyService,
    memberModel: IncidentEpisodeMember,
    recordIdColumn: "incidentId",
    episodeIdColumn: "incidentEpisodeId",
    addedIdsKey: "addedIncidentIds",
    countColumn: "incidentCount",
    lastAddedColumn: "lastIncidentAddedAt",
    placeholder: "{{incidentCount}}",
  },
];

interface Seeded {
  projectId: string;
  episodeId: string;
  recordIds: Array<string>;
}

interface EpisodeRow {
  count: number;
  title: string;
  description: string;
  lastAddedAt: Date | null;
}

describePostgres(
  "an episode's count, by increment, against a migrated Postgres",
  () => {
    let database: DataSource;
    let statements: jest.SpyInstance;
    const projects: Array<string> = [];

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host: process.env["EPISODE_COUNT_TEST_DATABASE_HOST"] || "localhost",
        port: Number(process.env["EPISODE_COUNT_TEST_DATABASE_PORT"] || "5400"),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["EPISODE_COUNT_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        synchronize: false,
      });
      await database.initialize();

      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);

      // Locks are Valkey ones; one process needs none.
      jest
        .spyOn(Semaphore, "lock")
        .mockResolvedValue({ name: "lock" } as unknown as SemaphoreMutex);
      jest.spyOn(Semaphore, "release").mockResolvedValue(undefined);

      // No workflow of the project listens, as Valkey would tell it.
      jest.spyOn(WorkflowListeners, "isAnyListening").mockResolvedValue(false);
      jest
        .spyOn(DatabaseService.prototype, "onTriggerWorkflow")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(DatabaseService.prototype, "onTriggerRealtime")
        .mockResolvedValue(undefined as never);

      // What a member's create would post to Slack and Microsoft Teams.
      jest
        .spyOn(
          WorkspaceNotificationRuleService,
          "sendWorkspaceMarkdownNotification",
        )
        .mockResolvedValue(undefined as never);

      // A deleted record's metrics, in ClickHouse.
      jest
        .spyOn(MutableMetricService, "tombstoneEntityMetrics")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(MeasurementMetricWriter, "tombstoneAll")
        .mockResolvedValue(undefined as never);

      // Every statement sent to Postgres, the fixtures' own included.
      statements = jest.spyOn(PostgresQueryRunner.prototype, "query");
    });

    /*
     * Deleting a project checks every table that can name one - hundreds of
     * foreign keys - which takes most of a minute on a migrated database.
     */
    afterAll(async () => {
      jest.restoreAllMocks();
      if (database?.isInitialized) {
        if (projects.length > 0) {
          await database.query(`DELETE FROM "Project" WHERE "_id" = ANY($1)`, [
            projects,
          ]);
        }
        await database.destroy();
      }
    }, 300_000);

    /*
     * A project with an episode written from a title and description
     * template, holding none yet, and `count` records of the kind in none.
     */
    async function seed(kind: Kind, count: number): Promise<Seeded> {
      const k: string = kind.name;
      const lower: string = k.toLowerCase();
      const projectId: string = ObjectID.generate().toString();
      projects.push(projectId);
      await database.query(
        `INSERT INTO "Project" ("_id","name","slug","version") VALUES ($1,'t',$2,1)`,
        [projectId, `s${projectId}`],
      );

      const stateId: string = ObjectID.generate().toString();
      const stateSlugColumn: string = k === "Incident" ? `,"slug"` : "";
      const stateSlugValue: string = k === "Incident" ? `,'s${stateId}'` : "";
      await database.query(
        `INSERT INTO "${k}State" ("_id","projectId","name","color","order","isCreatedState","version"${stateSlugColumn}) VALUES ($1,$2,'Created','#fff',1,true,1${stateSlugValue})`,
        [stateId, projectId],
      );

      const severityId: string = ObjectID.generate().toString();
      await database.query(
        `INSERT INTO "${k}Severity" ("_id","projectId","name","slug","color","order","version") VALUES ($1,$2,'Critical',$3,'#f00',1,1)`,
        [severityId, projectId, `s${severityId}`],
      );

      const episodeId: string = ObjectID.generate().toString();
      await database.query(
        `INSERT INTO "${k}Episode" ("_id","projectId","title","description","titleTemplate","descriptionTemplate","current${k}StateId","${lower}SeverityId","${kind.countColumn}","version") VALUES ($1,$2,$3,$4,$5,$6,$7,$8,0,1)`,
        [
          episodeId,
          projectId,
          `0 ${kind.plural} on Checkout`,
          `Checkout has 0 ${kind.plural}.`,
          `${kind.placeholder} ${kind.plural} on Checkout`,
          `Checkout has ${kind.placeholder} ${kind.plural}.`,
          stateId,
          severityId,
        ],
      );

      const recordIds: Array<string> = [];

      for (let index: number = 0; index < count; index++) {
        recordIds.push(ObjectID.generate().toString());
      }

      const slugColumn: string = k === "Incident" ? `,"slug"` : "";
      const slugValue: string = k === "Incident" ? `,'s' || record."id"` : "";
      await database.query(
        `INSERT INTO "${k}" ("_id","projectId","title","current${k}StateId","${lower}SeverityId","${lower}Number","${lower}NumberWithPrefix","version"${slugColumn})
         SELECT record."id"::uuid, $1, 'Checkout p95 above 2 s', $2, $3, record."number", '#' || record."number", 1${slugValue}
         FROM unnest($4::text[]) WITH ORDINALITY AS record("id", "number")`,
        [projectId, stateId, severityId, recordIds],
      );

      return { projectId, episodeId, recordIds };
    }

    async function episodeRow(
      kind: Kind,
      episodeId: string,
    ): Promise<EpisodeRow> {
      const rows: Array<EpisodeRow> = await database.query(
        `SELECT "${kind.countColumn}" AS "count", "title", "description", "${kind.lastAddedColumn}" AS "lastAddedAt" FROM "${kind.name}Episode" WHERE "_id" = $1`,
        [episodeId],
      );
      return rows[0]!;
    }

    async function membersOf(kind: Kind, episodeId: string): Promise<number> {
      const rows: Array<{ count: string }> = await database.query(
        `SELECT COUNT(*) AS "count" FROM "${kind.name}EpisodeMember" WHERE "${kind.episodeIdColumn}" = $1 AND "deletedAt" IS NULL`,
        [episodeId],
      );
      return Number(rows[0]!.count);
    }

    // The statements sent while `act` ran that count the episode's members.
    async function countsOfMembersDuring(
      kind: Kind,
      act: () => Promise<void>,
    ): Promise<Array<string>> {
      statements.mockClear();
      await act();

      return statements.mock.calls
        .map((call: Array<unknown>): string => {
          return String(call[0]);
        })
        .filter((sql: string): boolean => {
          return (
            COUNTS_ROWS.test(sql) && sql.includes(`"${kind.name}EpisodeMember"`)
          );
        });
    }

    function expectCountedTo(kind: Kind, row: EpisodeRow, count: number): void {
      expect(Number(row.count)).toBe(count);
      expect(row.title).toBe(`${count} ${kind.plural} on Checkout`);
      expect(row.description).toBe(`Checkout has ${count} ${kind.plural}.`);
    }

    describe.each(KINDS)("$name episodes", (kind: Kind) => {
      test(`REGRESSION: ${ADDED_AT_ONCE} ${kind.plural} a grouping rule adds at the same moment each count once - and none counts the episode's members`, async () => {
        const seeded: Seeded = await seed(kind, ADDED_AT_ONCE);

        const counts: Array<string> = await countsOfMembersDuring(
          kind,
          async (): Promise<void> => {
            await Promise.all(
              seeded.recordIds.map(async (recordId: string): Promise<void> => {
                // The member as the engine writes it, then the episode's side.
                await database.query(
                  `INSERT INTO "${kind.name}EpisodeMember" ("_id","projectId","${kind.episodeIdColumn}","${kind.recordIdColumn}","addedBy","version") VALUES ($1,$2,$3,$4,'rule',1)`,
                  [
                    ObjectID.generate().toString(),
                    seeded.projectId,
                    seeded.episodeId,
                    recordId,
                  ],
                );

                await kind.memberService["updateEpisodeAfterAddingTogether"]!({
                  projectId: new ObjectID(seeded.projectId),
                  [kind.episodeIdColumn]: new ObjectID(seeded.episodeId),
                  [kind.addedIdsKey]: [new ObjectID(recordId)],
                  addedByUserId: undefined,
                  raiseSeverity: false,
                  writeFeedItem: false,
                });
              }),
            );
          },
        );

        expect(await membersOf(kind, seeded.episodeId)).toBe(ADDED_AT_ONCE);

        const row: EpisodeRow = await episodeRow(kind, seeded.episodeId);
        expectCountedTo(kind, row, ADDED_AT_ONCE);
        expect(row.lastAddedAt).not.toBeNull();

        expect(counts).toEqual([]);
      }, 120_000);

      test(`REGRESSION: ${kind.plural} added one by one through a member's create, at the same moment, each count once`, async () => {
        const seeded: Seeded = await seed(kind, ADDED_AT_ONCE);

        const counts: Array<string> = await countsOfMembersDuring(
          kind,
          async (): Promise<void> => {
            await Promise.all(
              seeded.recordIds.map(async (recordId: string): Promise<void> => {
                const member: DatabaseBaseModel = new kind.memberModel();
                const values: Record<string, unknown> =
                  member as unknown as Record<string, unknown>;
                values["projectId"] = new ObjectID(seeded.projectId);
                values[kind.episodeIdColumn] = new ObjectID(seeded.episodeId);
                values[kind.recordIdColumn] = new ObjectID(recordId);

                await kind.memberService["create"]!({
                  data: member,
                  props: {
                    isRoot: true,
                  },
                });
              }),
            );
          },
        );

        expect(await membersOf(kind, seeded.episodeId)).toBe(ADDED_AT_ONCE);
        expectCountedTo(
          kind,
          await episodeRow(kind, seeded.episodeId),
          ADDED_AT_ONCE,
        );
        expect(counts).toEqual([]);
      }, 120_000);

      test(`a member removed, and an ${kind.name.toLowerCase()} deleted with its member, count the episode again`, async () => {
        const seeded: Seeded = await seed(kind, 3);

        for (const recordId of seeded.recordIds) {
          const member: DatabaseBaseModel = new kind.memberModel();
          const values: Record<string, unknown> = member as unknown as Record<
            string,
            unknown
          >;
          values["projectId"] = new ObjectID(seeded.projectId);
          values[kind.episodeIdColumn] = new ObjectID(seeded.episodeId);
          values[kind.recordIdColumn] = new ObjectID(recordId);

          await kind.memberService["create"]!({
            data: member,
            props: {
              isRoot: true,
            },
          });
        }

        expectCountedTo(kind, await episodeRow(kind, seeded.episodeId), 3);

        // Taken out of the episode.
        await kind.memberService["deleteBy"]!({
          query: {
            [kind.episodeIdColumn]: new ObjectID(seeded.episodeId),
            [kind.recordIdColumn]: new ObjectID(seeded.recordIds[0]!),
          },
          limit: 1,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

        expectCountedTo(kind, await episodeRow(kind, seeded.episodeId), 2);

        // Deleted: the database takes its member with it.
        await kind.recordService["deleteOneById"]!({
          id: new ObjectID(seeded.recordIds[1]!),
          props: {
            isRoot: true,
          },
        });

        expect(await membersOf(kind, seeded.episodeId)).toBe(1);
        expectCountedTo(kind, await episodeRow(kind, seeded.episodeId), 1);
      }, 120_000);
    });
  },
);
