import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AuditLogService from "../../../Server/Services/AuditLogService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import Semaphore, {
  SemaphoreMutex,
} from "../../../Server/Infrastructure/Semaphore";
import WaitingRunsOnRecordChange from "../../../Server/Utils/OnCall/WaitingRunsOnRecordChange";
import WorkflowListeners from "../../../Server/Utils/Workflow/WorkflowListeners";
import Entities from "../../../Models/DatabaseModels/Index";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { DataSource } from "typeorm";

/*
 * TWO ALERTS OR INCIDENTS JOINING AN EPISODE AT THE SAME MOMENT LEAVE ITS
 * SEVERITY AT THE MORE SEVERE OF THEM, AGAINST A MIGRATED POSTGRES (#13647).
 *
 * A raise of an episode's severity (updateEpisodeSeverity, onlyIfHigher)
 * read the episode's severity, compared it with the new one and wrote the
 * new one over whatever the episode held by then: a Critical and a Major
 * raise of a Minor episode at the same moment could both read Minor, and
 * the episode ended at Major if Major was written last. Now the write is
 * held to the version of the episode the comparison read - the database
 * checks it in the UPDATE itself - and a raise whose write finds the
 * episode written since reads it again (EpisodeSeverityRaise). With every
 * hook and the database real:
 *
 *   - Critical and Major read the Minor episode before either writes, then
 *     Critical is written, then Major: the episode ends at Critical, written
 *     once - its version moved on once, its waiting on-call runs started
 *     once, its open pages and workflows told once - and an incident
 *     episode's feed says "Episode severity changed to **Critical**", once;
 *   - Major written first, then Critical: Critical raises over it, each
 *     written once, each with its entry;
 *   - a dozen raises at once, as they come: the episode ends at the most
 *     severe of them, and each severity written - one entry each - is more
 *     severe than the one before it.
 *
 * Opt in with RUN_POSTGRES_EPISODE_SEVERITY_RAISE_TESTS=true against a
 * database the registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_EPISODE_SEVERITY_RAISE_TESTS=true \
 *   EPISODE_SEVERITY_RAISE_TEST_DATABASE_HOST=127.0.0.1 \
 *   EPISODE_SEVERITY_RAISE_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Services/EpisodeSeverityRaisePostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml, right after that
 * job has applied every registered migration to an empty database.
 *
 * The rows are real ones, under a project of their own for each kind, which
 * is deleted afterwards.
 */
const describePostgres: typeof describe =
  process.env["RUN_POSTGRES_EPISODE_SEVERITY_RAISE_TESTS"] === "true"
    ? describe
    : describe.skip;

type AnyFunction = (...args: Array<any>) => any;
type AnyService = Record<string, AnyFunction>;

// The severities each project has: the lower the order, the more severe.
const SEVERITY_ORDERS: Record<string, number> = {
  Critical: 1,
  Major: 2,
  Minor: 3,
  Warning: 4,
};

interface Kind {
  name: "Alert" | "Incident";
  episodeService: AnyService;
  severityIdColumn: "alertSeverityId" | "incidentSeverityId";
  countColumn: "alertCount" | "incidentCount";
  episodeIdColumn: "alertEpisodeId" | "incidentEpisodeId";
  feedEventTypeColumn:
    | "alertEpisodeFeedEventType"
    | "incidentEpisodeFeedEventType";
  startWaitingRuns: "startForAlertEpisode" | "startForIncidentEpisode";
  // A raise of the episode to a severity, only if higher, as every join asks it.
  raise: (episodeId: string, severityId: string) => Promise<void>;
  // Counts members added to the episode (keeps updatedAt monotonic, #13666).
  countAdded: (episodeId: string, added: number) => Promise<void>;
}

const KINDS: Array<Kind> = [
  {
    name: "Alert",
    episodeService: AlertEpisodeService as unknown as AnyService,
    severityIdColumn: "alertSeverityId",
    countColumn: "alertCount",
    episodeIdColumn: "alertEpisodeId",
    feedEventTypeColumn: "alertEpisodeFeedEventType",
    startWaitingRuns: "startForAlertEpisode",
    raise: async (episodeId: string, severityId: string): Promise<void> => {
      await AlertEpisodeService.updateEpisodeSeverity({
        episodeId: new ObjectID(episodeId),
        severityId: new ObjectID(severityId),
        onlyIfHigher: true,
      });
    },
    countAdded: async (episodeId: string, added: number): Promise<void> => {
      await AlertEpisodeService.countAlertsAdded({
        episodeId: new ObjectID(episodeId),
        added: added,
      });
    },
  },
  {
    name: "Incident",
    episodeService: IncidentEpisodeService as unknown as AnyService,
    severityIdColumn: "incidentSeverityId",
    countColumn: "incidentCount",
    episodeIdColumn: "incidentEpisodeId",
    feedEventTypeColumn: "incidentEpisodeFeedEventType",
    startWaitingRuns: "startForIncidentEpisode",
    raise: async (episodeId: string, severityId: string): Promise<void> => {
      await IncidentEpisodeService.updateEpisodeSeverity(
        new ObjectID(episodeId),
        new ObjectID(severityId),
        true,
      );
    },
    countAdded: async (episodeId: string, added: number): Promise<void> => {
      await IncidentEpisodeService.countIncidentsAdded({
        episodeId: new ObjectID(episodeId),
        added: added,
      });
    },
  },
];

// A kind's project: its created state, and its severities by name.
interface Project {
  projectId: string;
  stateId: string;
  severityIds: Record<string, string>;
}

interface EpisodeRow {
  severityId: string | null;
  version: number;
}

describePostgres(
  "two raises of an episode's severity at the same moment, against a migrated Postgres",
  () => {
    let database: DataSource;
    let waitingRuns: jest.SpyInstance;
    let realtime: jest.SpyInstance;
    let auditedUpdates: jest.SpyInstance;
    const projects: Record<string, Project> = {};

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["EPISODE_SEVERITY_RAISE_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["EPISODE_SEVERITY_RAISE_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["EPISODE_SEVERITY_RAISE_TEST_DATABASE_NAME"] ||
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

      /*
       * What a write of the episode tells others, kept to be counted: its
       * open pages (and, beside them, its workflows, of which none of the
       * project listens), its audit log entry, and its runs waiting for
       * working hours.
       */
      jest.spyOn(WorkflowListeners, "isAnyListening").mockResolvedValue(false);
      jest
        .spyOn(DatabaseService.prototype, "onTriggerWorkflow")
        .mockResolvedValue(undefined as never);
      realtime = jest
        .spyOn(DatabaseService.prototype, "onTriggerRealtime")
        .mockResolvedValue(undefined as never);
      auditedUpdates = jest
        .spyOn(AuditLogService, "recordUpdate")
        .mockResolvedValue(undefined as never);
      waitingRuns = jest.fn().mockResolvedValue(0 as never);
      for (const kind of KINDS) {
        jest
          .spyOn(WaitingRunsOnRecordChange, kind.startWaitingRuns)
          .mockImplementation(waitingRuns as never);
      }

      for (const kind of KINDS) {
        projects[kind.name] = await seedProject(kind);
      }
    });

    /*
     * Deleting a project checks every table that can name one - hundreds of
     * foreign keys - which takes most of a minute on a migrated database.
     */
    afterAll(async () => {
      jest.restoreAllMocks();
      if (database?.isInitialized) {
        const projectIds: Array<string> = Object.values(projects).map(
          (project: Project): string => {
            return project.projectId;
          },
        );
        if (projectIds.length > 0) {
          await database.query(`DELETE FROM "Project" WHERE "_id" = ANY($1)`, [
            projectIds,
          ]);
        }
        await database.destroy();
      }
    }, 300_000);

    beforeEach(() => {
      waitingRuns.mockClear();
      realtime.mockClear();
      auditedUpdates.mockClear();
    });

    // A project with a created state and the four severities, for a kind.
    async function seedProject(kind: Kind): Promise<Project> {
      const k: string = kind.name;
      const projectId: string = ObjectID.generate().toString();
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

      const severityIds: Record<string, string> = {};
      for (const [name, order] of Object.entries(SEVERITY_ORDERS)) {
        const severityId: string = ObjectID.generate().toString();
        await database.query(
          `INSERT INTO "${k}Severity" ("_id","projectId","name","slug","color","order","version") VALUES ($1,$2,$3,$4,'#f00',$5,1)`,
          [severityId, projectId, name, `s${severityId}`, order],
        );
        severityIds[name] = severityId;
      }

      return { projectId, stateId, severityIds };
    }

    // An episode of the kind's project, at a severity, at version 1.
    async function seedEpisode(kind: Kind, severity: string): Promise<string> {
      const k: string = kind.name;
      const project: Project = projects[k]!;
      const episodeId: string = ObjectID.generate().toString();
      await database.query(
        `INSERT INTO "${k}Episode" ("_id","projectId","title","current${k}StateId","${kind.severityIdColumn}","isPrivate","${kind.countColumn}","version") VALUES ($1,$2,'Checkout degradation',$3,$4,false,0,1)`,
        [
          episodeId,
          project.projectId,
          project.stateId,
          project.severityIds[severity]!,
        ],
      );
      return episodeId;
    }

    function severityIdOf(kind: Kind, severity: string): string {
      return projects[kind.name]!.severityIds[severity]!;
    }

    async function episodeRow(
      kind: Kind,
      episodeId: string,
    ): Promise<EpisodeRow> {
      const rows: Array<{ severityId: string | null; version: number }> =
        await database.query(
          `SELECT "${kind.severityIdColumn}" AS "severityId", "version" FROM "${kind.name}Episode" WHERE "_id" = $1`,
          [episodeId],
        );
      return {
        severityId: rows[0]!.severityId,
        version: Number(rows[0]!.version),
      };
    }

    // An episode's "severity changed" entries, in the order filed (#13648).
    async function severityChangedEntries(
      kind: Kind,
      episodeId: string,
    ): Promise<Array<string>> {
      const rows: Array<{ markdown: string }> = await database.query(
        `SELECT "feedInfoInMarkdown" AS "markdown" FROM "${kind.name}EpisodeFeed" WHERE "${kind.episodeIdColumn}" = $1 AND "${kind.feedEventTypeColumn}" = 'SeverityChanged' ORDER BY "postedAt", "createdAt"`,
        [episodeId],
      );
      return rows.map((row: { markdown: string }): string => {
        return row.markdown;
      });
    }

    function severityChanged(_kind: Kind, names: Array<string>): Array<string> {
      return names.map((name: string): string => {
        return `Episode severity changed to **${name}**`;
      });
    }

    // What told others of the episode's writes: its open pages, its audit log.
    function toldOf(episodeId: string): { realtime: number; audit: number } {
      return {
        realtime: realtime.mock.calls.filter((call: Array<unknown>) => {
          return String(call[0]).toLowerCase() === episodeId.toLowerCase();
        }).length,
        audit: auditedUpdates.mock.calls.filter((call: Array<unknown>) => {
          return (
            String((call[0] as { itemId: unknown }).itemId).toLowerCase() ===
            episodeId.toLowerCase()
          );
        }).length,
      };
    }

    /*
     * Raises of the episode to each severity named, started in that order -
     * so read in that order - at once. Each raise's first write waits until
     * every raise has read the episode, and for the raise named before it in
     * `writeOrder` to have written; its later writes go as they come.
     */
    async function raiseAtOnce(
      kind: Kind,
      episodeId: string,
      severities: Array<string>,
      writeOrder: Array<string>,
    ): Promise<void> {
      let reads: number = 0;
      const firstWritesDone: Set<string> = new Set<string>();
      const nameOfSeverityId: Record<string, string> = {};

      for (const name of severities) {
        nameOfSeverityId[severityIdOf(kind, name).toLowerCase()] = name;
      }

      const findOneById: AnyFunction = kind.episodeService["findOneById"]!.bind(
        kind.episodeService,
      );
      const updateOneBy: AnyFunction = kind.episodeService["updateOneBy"]!.bind(
        kind.episodeService,
      );
      const updateOneById: AnyFunction = kind.episodeService[
        "updateOneById"
      ]!.bind(kind.episodeService);

      const inTurn: (
        data: JSONObject,
        write: () => Promise<number>,
      ) => Promise<number> = async (
        data: JSONObject,
        write: () => Promise<number>,
      ): Promise<number> => {
        const name: string | undefined =
          nameOfSeverityId[String(data[kind.severityIdColumn]).toLowerCase()];
        const index: number = name ? writeOrder.indexOf(name) : -1;

        if (index === -1 || firstWritesDone.has(name!)) {
          return await write();
        }

        while (
          reads < severities.length ||
          !writeOrder.slice(0, index).every((before: string): boolean => {
            return firstWritesDone.has(before);
          })
        ) {
          await new Promise<void>((resolve: () => void): void => {
            setTimeout(resolve, 5);
          });
        }

        try {
          return await write();
        } finally {
          firstWritesDone.add(name!);
        }
      };

      const reading: jest.SpyInstance = jest
        .spyOn(kind.episodeService, "findOneById")
        .mockImplementation(async (...args: Array<unknown>) => {
          reads++;
          return await findOneById(...args);
        });
      const writingBy: jest.SpyInstance = jest
        .spyOn(kind.episodeService, "updateOneBy")
        .mockImplementation(async (update: { data: JSONObject }) => {
          return await inTurn(update.data, () => {
            return updateOneBy(update);
          });
        });
      const writingById: jest.SpyInstance = jest
        .spyOn(kind.episodeService, "updateOneById")
        .mockImplementation(async (update: { data: JSONObject }) => {
          return await inTurn(update.data, () => {
            return updateOneById(update);
          });
        });

      try {
        await Promise.all(
          severities.map((name: string): Promise<void> => {
            return kind.raise(episodeId, severityIdOf(kind, name));
          }),
        );
      } finally {
        reading.mockRestore();
        writingBy.mockRestore();
        writingById.mockRestore();
      }
    }

    describe.each(KINDS)("$name episodes", (kind: Kind) => {
      test("REGRESSION: Critical and Major read the Minor episode before either writes, Critical is written first and Major last: the episode ends at Critical, written once", async () => {
        const episodeId: string = await seedEpisode(kind, "Minor");

        await raiseAtOnce(
          kind,
          episodeId,
          ["Critical", "Major"],
          ["Critical", "Major"],
        );

        expect(await episodeRow(kind, episodeId)).toEqual({
          severityId: severityIdOf(kind, "Critical"),
          version: 2,
        });

        // What a raise starts, once: for the one written.
        expect(waitingRuns).toHaveBeenCalledTimes(1);
        expect(toldOf(episodeId)).toEqual({ realtime: 1, audit: 1 });
        expect(await severityChangedEntries(kind, episodeId)).toEqual(
          severityChanged(kind, ["Critical"]),
        );
      }, 120_000);

      test("Major is written first, then Critical: Critical raises the episode over Major, each written once, each with its entry", async () => {
        const episodeId: string = await seedEpisode(kind, "Minor");

        await raiseAtOnce(
          kind,
          episodeId,
          ["Critical", "Major"],
          ["Major", "Critical"],
        );

        expect(await episodeRow(kind, episodeId)).toEqual({
          severityId: severityIdOf(kind, "Critical"),
          version: 3,
        });
        expect(waitingRuns).toHaveBeenCalledTimes(2);
        expect(toldOf(episodeId)).toEqual({ realtime: 2, audit: 2 });
        expect(await severityChangedEntries(kind, episodeId)).toEqual(
          severityChanged(kind, ["Major", "Critical"]),
        );
      }, 120_000);

      test("a dozen raises at once, as they come: the episode ends at the most severe, and each severity written is more severe than the one before it", async () => {
        const episodeId: string = await seedEpisode(kind, "Warning");
        const severities: Array<string> = [
          "Minor",
          "Major",
          "Warning",
          "Critical",
          "Minor",
          "Major",
          "Critical",
          "Minor",
          "Major",
          "Warning",
          "Critical",
          "Major",
        ];

        await Promise.all(
          severities.map((name: string): Promise<void> => {
            return kind.raise(episodeId, severityIdOf(kind, name));
          }),
        );

        const row: EpisodeRow = await episodeRow(kind, episodeId);
        expect(row.severityId).toBe(severityIdOf(kind, "Critical"));

        // Each write a raise: as many as the version moved on, at most three.
        const written: number = row.version - 1;
        expect(written).toBeGreaterThanOrEqual(1);
        expect(written).toBeLessThanOrEqual(3);
        expect(waitingRuns).toHaveBeenCalledTimes(written);
        expect(toldOf(episodeId)).toEqual({
          realtime: written,
          audit: written,
        });

        const entries: Array<string> = await severityChangedEntries(
          kind,
          episodeId,
        );
        expect(entries).toHaveLength(written);
        expect(entries[entries.length - 1]).toBe(
          "Episode severity changed to **Critical**",
        );

        const orders: Array<number> = entries.map((entry: string): number => {
          return SEVERITY_ORDERS[entry.split("**")[1]!]!;
        });
        for (let index: number = 1; index < orders.length; index++) {
          expect(orders[index]!).toBeLessThan(orders[index - 1]!);
        }
      }, 120_000);
    });

    describe.each(KINDS)(
      "$name episode severity feed order when hooks finish out of order (#13666, #13648)",
      (kind: Kind) => {
        test("REGRESSION: first raise's update hooks are held until the second raise writes its feed entry — Postgres feed still reads Major, then Critical", async () => {
          const episodeId: string = await seedEpisode(kind, "Minor");

          let signalMajorCommitted!: () => void;
          let releaseMajorHooks!: () => void;
          const majorCommitted: Promise<void> = new Promise<void>(
            (resolve: () => void): void => {
              signalMajorCommitted = resolve;
            },
          );
          const majorHooksHold: Promise<void> = new Promise<void>(
            (resolve: () => void): void => {
              releaseMajorHooks = resolve;
            },
          );

          let waitingRunCalls: number = 0;
          waitingRuns.mockImplementation(async (): Promise<number> => {
            waitingRunCalls++;
            // First raise (Major): Postgres has committed its UPDATE; stall its hooks.
            if (waitingRunCalls === 1) {
              signalMajorCommitted();
              await majorHooksHold;
            }
            return 0;
          });

          try {
            const majorRaise: Promise<void> = kind.raise(
              episodeId,
              severityIdOf(kind, "Major"),
            );

            await majorCommitted;

            // Critical commits its UPDATE and writes its feed entry while Major's hooks are still held.
            await kind.raise(episodeId, severityIdOf(kind, "Critical"));

            // Now let Major's hooks finish so Major inserts its feed entry LAST.
            releaseMajorHooks();
            await majorRaise;
          } finally {
            waitingRuns.mockImplementation(async (): Promise<number> => {
              return 0;
            });
          }

          expect(await episodeRow(kind, episodeId)).toEqual({
            severityId: severityIdOf(kind, "Critical"),
            version: 3,
          });

          // Prove the interleaving really happened: Major's row was inserted AFTER Critical's.
          const byInsertion: Array<{
            markdown: string;
            postedAt: Date;
            createdAt: Date;
          }> = await database.query(
            `SELECT "feedInfoInMarkdown" AS "markdown", "postedAt", "createdAt" FROM "${kind.name}EpisodeFeed" WHERE "${kind.episodeIdColumn}" = $1 AND "${kind.feedEventTypeColumn}" = 'SeverityChanged' ORDER BY "createdAt" ASC`,
            [episodeId],
          );
          expect(
            byInsertion.map((row: { markdown: string }): string => {
              return row.markdown;
            }),
          ).toEqual([
            "Episode severity changed to **Critical**",
            "Episode severity changed to **Major**",
          ]);

          // Ordered by postedAt alone (Dashboard UI query): Major, then Critical.
          const byPostedAtOnly: Array<{ markdown: string; postedAt: Date }> =
            await database.query(
              `SELECT "feedInfoInMarkdown" AS "markdown", "postedAt" FROM "${kind.name}EpisodeFeed" WHERE "${kind.episodeIdColumn}" = $1 AND "${kind.feedEventTypeColumn}" = 'SeverityChanged' ORDER BY "postedAt" ASC`,
              [episodeId],
            );
          expect(
            byPostedAtOnly.map((row: { markdown: string }): string => {
              return row.markdown;
            }),
          ).toEqual([
            "Episode severity changed to **Major**",
            "Episode severity changed to **Critical**",
          ]);
          expect(new Date(byPostedAtOnly[0]!.postedAt).getTime()).toBeLessThan(
            new Date(byPostedAtOnly[1]!.postedAt).getTime(),
          );

          // Ordered by postedAt, createdAt: Major, then Critical.
          expect(await severityChangedEntries(kind, episodeId)).toEqual([
            "Episode severity changed to **Major**",
            "Episode severity changed to **Critical**",
          ]);
        }, 120_000);

        test("REGRESSION: three raises in rapid succession with interleaved count increment and reversed hook completion still read Minor, Major, Critical", async () => {
          const episodeId: string = await seedEpisode(kind, "Warning");

          let signalMinorCommitted!: () => void;
          let signalMajorCommitted!: () => void;
          let releaseMinorHooks!: () => void;
          let releaseMajorHooks!: () => void;
          const minorCommitted: Promise<void> = new Promise<void>(
            (resolve: () => void): void => {
              signalMinorCommitted = resolve;
            },
          );
          const majorCommitted: Promise<void> = new Promise<void>(
            (resolve: () => void): void => {
              signalMajorCommitted = resolve;
            },
          );
          const minorHooksHold: Promise<void> = new Promise<void>(
            (resolve: () => void): void => {
              releaseMinorHooks = resolve;
            },
          );
          const majorHooksHold: Promise<void> = new Promise<void>(
            (resolve: () => void): void => {
              releaseMajorHooks = resolve;
            },
          );

          let waitingRunCalls: number = 0;
          waitingRuns.mockImplementation(async (): Promise<number> => {
            waitingRunCalls++;
            const callNumber: number = waitingRunCalls;
            if (callNumber === 1) {
              signalMinorCommitted();
              await minorHooksHold;
            } else if (callNumber === 2) {
              signalMajorCommitted();
              await majorHooksHold;
            }
            return 0;
          });

          try {
            const minorRaise: Promise<void> = kind.raise(
              episodeId,
              severityIdOf(kind, "Minor"),
            );
            await minorCommitted;

            // Another member's count increment lands in the same millisecond between raises.
            await kind.countAdded(episodeId, 1);

            const majorRaise: Promise<void> = kind.raise(
              episodeId,
              severityIdOf(kind, "Major"),
            );
            await majorCommitted;

            await kind.countAdded(episodeId, 1);

            // Critical finishes and inserts its feed entry first.
            await kind.raise(episodeId, severityIdOf(kind, "Critical"));

            // Then Major finishes and inserts its entry second.
            releaseMajorHooks();
            await majorRaise;

            // Finally Minor finishes and inserts its entry last.
            releaseMinorHooks();
            await minorRaise;
          } finally {
            waitingRuns.mockImplementation(async (): Promise<number> => {
              return 0;
            });
          }

          // Inserted in exact reverse order: Critical, Major, Minor.
          const byInsertion: Array<{ markdown: string }> = await database.query(
            `SELECT "feedInfoInMarkdown" AS "markdown" FROM "${kind.name}EpisodeFeed" WHERE "${kind.episodeIdColumn}" = $1 AND "${kind.feedEventTypeColumn}" = 'SeverityChanged' ORDER BY "createdAt" ASC`,
            [episodeId],
          );
          expect(
            byInsertion.map((row: { markdown: string }): string => {
              return row.markdown;
            }),
          ).toEqual([
            "Episode severity changed to **Critical**",
            "Episode severity changed to **Major**",
            "Episode severity changed to **Minor**",
          ]);

          // Ordered by postedAt (both alone and with createdAt tie-breaker): Minor, Major, Critical.
          const byPostedAt: Array<{ markdown: string; postedAt: Date }> =
            await database.query(
              `SELECT "feedInfoInMarkdown" AS "markdown", "postedAt" FROM "${kind.name}EpisodeFeed" WHERE "${kind.episodeIdColumn}" = $1 AND "${kind.feedEventTypeColumn}" = 'SeverityChanged' ORDER BY "postedAt" ASC`,
              [episodeId],
            );
          expect(
            byPostedAt.map((row: { markdown: string }): string => {
              return row.markdown;
            }),
          ).toEqual([
            "Episode severity changed to **Minor**",
            "Episode severity changed to **Major**",
            "Episode severity changed to **Critical**",
          ]);
          expect(new Date(byPostedAt[0]!.postedAt).getTime()).toBeLessThan(
            new Date(byPostedAt[1]!.postedAt).getTime(),
          );
          expect(new Date(byPostedAt[1]!.postedAt).getTime()).toBeLessThan(
            new Date(byPostedAt[2]!.postedAt).getTime(),
          );
          expect(await severityChangedEntries(kind, episodeId)).toEqual([
            "Episode severity changed to **Minor**",
            "Episode severity changed to **Major**",
            "Episode severity changed to **Critical**",
          ]);
        }, 120_000);
      },
    );
  },
);
