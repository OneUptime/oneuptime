import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertMeasurementValueService from "../../../Server/Services/AlertMeasurementValueService";
import AlertService from "../../../Server/Services/AlertService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import WorkspaceNotificationRuleService from "../../../Server/Services/WorkspaceNotificationRuleService";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import Semaphore, {
  SemaphoreMutex,
} from "../../../Server/Infrastructure/Semaphore";
import { RESOLVED_FEED_EMOJI } from "../../../Server/Utils/StateChangeFeedEmoji";
import WorkflowListeners from "../../../Server/Utils/Workflow/WorkflowListeners";
import Entities from "../../../Models/DatabaseModels/Index";
import ObjectID from "../../../Types/ObjectID";
import FeedMarkdown, { mdText } from "../../../Utils/Markdown/FeedMarkdown";
import { STATE_CHANGED_BY_EPISODE } from "../../../Utils/Monitor/StatusChangeNotes";
import { DataSource } from "typeorm";
import { PostgresQueryRunner } from "typeorm/driver/postgres/PostgresQueryRunner";

/*
 * AN EPISODE'S STATE CARRIED OVER TO ITS ALERTS, AGAINST A MIGRATED POSTGRES
 * (#12329).
 *
 * Episodes collect storms. Resolving an episode of 1,000 alerts moved each
 * alert on its own, as a person's change moves one: dozens of statements, a
 * lock and a Slack and Microsoft Teams post each - some 40,000 statements
 * and 1,000 posts, in the request that resolved it. Now its alerts are moved
 * together, a few hundred at a time:
 *
 *   - what the alerts cost - the statements of resolving the episode of
 *     1,000 alerts, less those of resolving an episode with none - is under
 *     50, whatever follows once the request is answered included;
 *   - the channels hear of it once: the episode's own state change. Each
 *     alert's move is kept in its own feed, posted nowhere;
 *   - each alert's timeline, current state, feed and metrics end up as they
 *     did: its open row ends where its new one, in Resolved, starts; an
 *     alert resolved already, or past it, is left as it is;
 *   - the on-call policies that page again after an acknowledgement
 *     (OnCallAcknowledgementTimeout): a resolved alert's clock stops, and an
 *     acknowledged one's starts, on its policy's run - in one statement for
 *     each chunk's alerts.
 *
 * No workflow of the project listens to these writes, as Valkey tells it
 * (WorkflowListeners) - most projects' case. One that listens adds a read or
 * two of each chunk's rows, not of each row (getWorkflowEventsOfRows). No
 * Valkey keeps the project's list of states here (ProjectStateListCache), so
 * each read of it is counted.
 *
 * Opt in with RUN_POSTGRES_EPISODE_STATE_CASCADE_TESTS=true against a
 * database the registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_EPISODE_STATE_CASCADE_TESTS=true \
 *   EPISODE_STATE_CASCADE_TEST_DATABASE_HOST=127.0.0.1 \
 *   EPISODE_STATE_CASCADE_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Services/EpisodeStateCascadePostgres.test.ts
 *
 * The rows are real ones, under a project of their own, which is deleted
 * afterwards.
 */
const describePostgres: typeof describe =
  process.env["RUN_POSTGRES_EPISODE_STATE_CASCADE_TESTS"] === "true"
    ? describe
    : describe.skip;

// The storm: the episode's alerts.
const ALERTS: number = 1000;

// Of them, every RESOLVED_EVERY-th is resolved on its own already.
const RESOLVED_EVERY: number = 100;

// Of the others, every ACKNOWLEDGED_EVERY-th is acknowledged already.
const ACKNOWLEDGED_EVERY: number = 7;

// Of the others, every QUIET_EVERY-th was paged by a policy that does not page again.
const QUIET_EVERY: number = 5;

interface Project {
  projectId: string;
  createdStateId: string;
  acknowledgedStateId: string;
  resolvedStateId: string;
  severityId: string;
  // A policy that pages again 30 minutes after an acknowledgement.
  pagingAgainPolicyId: string;
  // A policy that does not page again.
  quietPolicyId: string;
}

interface Episode {
  episodeId: string;
  // Each alert, by its number: 1 to the episode's count.
  alertIds: Array<string>;
}

interface TimelineRow {
  alertId: string;
  alertStateId: string;
  startsAt: Date;
  endsAt: Date | null;
  rootCause: string | null;
  isOwnerNotified: boolean;
  createdByUserId: string | null;
}

// A policy's run about an alert, and its acknowledgement timeout clock.
interface RunClock {
  alertId: string;
  clockStartedAt: Date | null;
}

function startStateOf(project: Project, alertNumber: number): string {
  if (alertNumber % RESOLVED_EVERY === 0) {
    return project.resolvedStateId;
  }

  if (alertNumber % ACKNOWLEDGED_EVERY === 0) {
    return project.acknowledgedStateId;
  }

  return project.createdStateId;
}

// The policy that paged about an alert: the quiet one for every QUIET_EVERY-th.
function policyOf(project: Project, alertNumber: number): string {
  return alertNumber % QUIET_EVERY === 0
    ? project.quietPolicyId
    : project.pagingAgainPolicyId;
}

describePostgres(
  "an episode's state carried over to its alerts, against a migrated Postgres",
  () => {
    let database: DataSource;
    let statements: jest.SpyInstance;
    let posts: jest.SpyInstance;
    let metricsRefreshed: jest.SpyInstance;
    let measurementsRecomputed: jest.SpyInstance;
    const projects: Array<string> = [];

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["EPISODE_STATE_CASCADE_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["EPISODE_STATE_CASCADE_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["EPISODE_STATE_CASCADE_TEST_DATABASE_NAME"] ||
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

      // Each change's lock is a Valkey one; one process needs none.
      jest
        .spyOn(Semaphore, "lock")
        .mockResolvedValue({ name: "lock" } as unknown as SemaphoreMutex);
      jest.spyOn(Semaphore, "release").mockResolvedValue(undefined);

      // No workflow of the project listens, as Valkey would tell it.
      jest.spyOn(WorkflowListeners, "isAnyListening").mockResolvedValue(false);

      /*
       * Workflows and open dashboards hear of each write, and channels are
       * posted to and archived: here what is posted is kept to be counted.
       */
      jest
        .spyOn(DatabaseService.prototype, "onTriggerWorkflow")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(DatabaseService.prototype, "onTriggerRealtime")
        .mockResolvedValue(undefined as never);
      posts = jest
        .spyOn(
          WorkspaceNotificationRuleService,
          "sendWorkspaceMarkdownNotification",
        )
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(WorkspaceNotificationRuleService, "archiveWorkspaceChannels")
        .mockResolvedValue(undefined as never);

      /*
       * Each alert's metrics and measurements are worked out again from its
       * whole timeline, alert by alert, as they always were: counted here,
       * not run.
       */
      metricsRefreshed = jest
        .spyOn(AlertService, "refreshAlertMetrics")
        .mockResolvedValue(undefined as never);
      measurementsRecomputed = jest
        .spyOn(AlertMeasurementValueService, "recomputeForAlert")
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

    async function insertProject(): Promise<Project> {
      const projectId: string = ObjectID.generate().toString();
      projects.push(projectId);
      await database.query(
        `INSERT INTO "Project" ("_id","name","slug","version") VALUES ($1,'t',$2,1)`,
        [projectId, `s${projectId}`],
      );

      const state: (
        name: string,
        order: number,
        flag: "isCreatedState" | "isAcknowledgedState" | "isResolvedState",
        color: string,
      ) => Promise<string> = async (
        name: string,
        order: number,
        flag: "isCreatedState" | "isAcknowledgedState" | "isResolvedState",
        color: string,
      ): Promise<string> => {
        const stateId: string = ObjectID.generate().toString();
        await database.query(
          `INSERT INTO "AlertState" ("_id","projectId","name","color","order","${flag}","version") VALUES ($1,$2,$3,$4,$5,true,1)`,
          [stateId, projectId, name, color, order],
        );
        return stateId;
      };

      const createdStateId: string = await state(
        "Created",
        1,
        "isCreatedState",
        "#ef4444",
      );
      const acknowledgedStateId: string = await state(
        "Acknowledged",
        2,
        "isAcknowledgedState",
        "#eab308",
      );
      const resolvedStateId: string = await state(
        "Resolved",
        3,
        "isResolvedState",
        "#22c55e",
      );

      const severityId: string = ObjectID.generate().toString();
      await database.query(
        `INSERT INTO "AlertSeverity" ("_id","projectId","name","slug","color","order","version") VALUES ($1,$2,'Critical',$3,'#f00',1,1)`,
        [severityId, projectId, `s${severityId}`],
      );

      const policy: (minutes: number | null) => Promise<string> = async (
        minutes: number | null,
      ): Promise<string> => {
        const policyId: string = ObjectID.generate().toString();
        await database.query(
          `INSERT INTO "OnCallDutyPolicy" ("_id","projectId","name","slug","acknowledgementTimeoutInMinutes","version") VALUES ($1,$2,$3,$3,$4,1)`,
          [policyId, projectId, `p${policyId}`, minutes],
        );
        return policyId;
      };

      return {
        projectId,
        createdStateId,
        acknowledgedStateId,
        resolvedStateId,
        severityId,
        pagingAgainPolicyId: await policy(30),
        quietPolicyId: await policy(null),
      };
    }

    /*
     * An episode in its created state holding `count` alerts, each with the
     * timeline its state gives it - one open row, an hour old - and the run
     * of the policy that paged about it: an acknowledged alert's clock
     * running these five minutes, a created one's not started. An alert
     * resolved already was paged about by none.
     */
    async function insertEpisode(
      project: Project,
      count: number,
    ): Promise<Episode> {
      const episodeId: string = ObjectID.generate().toString();
      await database.query(
        `INSERT INTO "AlertEpisode" ("_id","projectId","title","currentAlertStateId","alertSeverityId","alertCount","version") VALUES ($1,$2,'Checkout degradation',$3,$4,$5,1)`,
        [
          episodeId,
          project.projectId,
          project.createdStateId,
          project.severityId,
          count,
        ],
      );
      await database.query(
        `INSERT INTO "AlertEpisodeStateTimeline" ("_id","projectId","alertEpisodeId","alertStateId","startsAt","isOwnerNotified","version") VALUES ($1,$2,$3,$4,now() - interval '1 hour',true,1)`,
        [
          ObjectID.generate().toString(),
          project.projectId,
          episodeId,
          project.createdStateId,
        ],
      );

      const alertIds: Array<string> = [];

      for (let alertNumber: number = 1; alertNumber <= count; alertNumber++) {
        alertIds.push(ObjectID.generate().toString());
      }

      if (count > 0) {
        const startStates: Array<string> = alertIds.map(
          (_alertId: string, index: number): string => {
            return startStateOf(project, index + 1);
          },
        );

        await database.query(
          `INSERT INTO "Alert" ("_id","projectId","title","currentAlertStateId","alertSeverityId","alertNumber","alertNumberWithPrefix","version")
           SELECT alert."id"::uuid, $1, 'Checkout p95 above 2 s', alert."stateId"::uuid, $2, alert."number", 'AL-' || alert."number", 1
           FROM unnest($3::text[], $4::text[]) WITH ORDINALITY AS alert("id", "stateId", "number")`,
          [project.projectId, project.severityId, alertIds, startStates],
        );
        await database.query(
          `INSERT INTO "AlertStateTimeline" ("_id","projectId","alertId","alertStateId","startsAt","isOwnerNotified","version")
           SELECT uuid_generate_v4(), "projectId", "_id", "currentAlertStateId", now() - interval '1 hour', true, 1
           FROM "Alert" WHERE "_id" = ANY($1::uuid[])`,
          [alertIds],
        );
        await database.query(
          `INSERT INTO "AlertEpisodeMember" ("_id","projectId","alertEpisodeId","alertId","version")
           SELECT uuid_generate_v4(), $1, $2, "_id", 1 FROM "Alert" WHERE "_id" = ANY($3::uuid[])`,
          [project.projectId, episodeId, alertIds],
        );

        const paged: Array<number> = alertIds
          .map((_alertId: string, index: number): number => {
            return index;
          })
          .filter((index: number): boolean => {
            return startStates[index] !== project.resolvedStateId;
          });

        // A clock is started from the server's clock, to the millisecond.
        await database.query(
          `INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id","projectId","onCallDutyPolicyId","triggeredByAlertId","status","statusMessage","userNotificationEventType","acknowledgementTimeoutStartedAt","createdAt","version")
           SELECT uuid_generate_v4(), $1, run."policyId"::uuid, run."alertId"::uuid, 'Execution Completed', 'Paged', 'Alert Created',
                  CASE WHEN run."isAcknowledged" THEN date_trunc('milliseconds', now() - interval '5 minutes') ELSE NULL END,
                  now() - interval '1 hour', 1
           FROM unnest($2::text[], $3::text[], $4::boolean[]) AS run("alertId", "policyId", "isAcknowledged")`,
          [
            project.projectId,
            paged.map((index: number): string => {
              return alertIds[index]!;
            }),
            paged.map((index: number): string => {
              return policyOf(project, index + 1);
            }),
            paged.map((index: number): boolean => {
              return startStates[index] === project.acknowledgedStateId;
            }),
          ],
        );
      }

      return { episodeId, alertIds };
    }

    async function timelineOf(
      alertIds: Array<string>,
    ): Promise<Map<string, Array<TimelineRow>>> {
      const rows: Array<TimelineRow> = await database.query(
        `SELECT "alertId", "alertStateId", "startsAt", "endsAt", "rootCause", "isOwnerNotified", "createdByUserId"
         FROM "AlertStateTimeline" WHERE "alertId" = ANY($1::uuid[]) ORDER BY "startsAt" ASC`,
        [alertIds],
      );
      const byAlert: Map<string, Array<TimelineRow>> = new Map<
        string,
        Array<TimelineRow>
      >();

      for (const row of rows) {
        byAlert.set(row.alertId, [...(byAlert.get(row.alertId) || []), row]);
      }

      return byAlert;
    }

    // Each alert's run, and where its clock stands.
    async function clocksOf(
      alertIds: Array<string>,
    ): Promise<Map<string, RunClock>> {
      const rows: Array<{
        alertId: string;
        clockStartedAt: Date | null;
      }> = await database.query(
        `SELECT "triggeredByAlertId" AS "alertId", "acknowledgementTimeoutStartedAt" AS "clockStartedAt"
         FROM "OnCallDutyPolicyExecutionLog" WHERE "triggeredByAlertId" = ANY($1::uuid[])`,
        [alertIds],
      );

      return new Map<string, RunClock>(
        rows.map(
          (row: {
            alertId: string;
            clockStartedAt: Date | null;
          }): [string, RunClock] => {
            return [row.alertId, row];
          },
        ),
      );
    }

    // Waits until nothing more is sent to Postgres: what follows the request is done too.
    async function settle(): Promise<void> {
      let sent: number = -1;
      let quietFor: number = 0;

      while (quietFor < 5) {
        await new Promise((resolve: (value: unknown) => void) => {
          setTimeout(resolve, 100);
        });
        const now: number = statements.mock.calls.length;
        quietFor = now === sent ? quietFor + 1 : 0;
        sent = now;
      }
    }

    // The statements of `act`, and of what follows it once it returns.
    async function statementsOf(act: () => Promise<void>): Promise<number> {
      await settle();
      statements.mockClear();
      await act();
      await settle();
      return statements.mock.calls.length;
    }

    test("resolving an episode of 1,000 alerts moves each one in fewer than 50 statements, and posts once", async () => {
      const project: Project = await insertProject();
      const empty: Episode = await insertEpisode(project, 0);
      const storm: Episode = await insertEpisode(project, ALERTS);

      const clocksBefore: Map<string, RunClock> = await clocksOf(
        storm.alertIds,
      );
      const runningBefore: number = Array.from(clocksBefore.values()).filter(
        (clock: RunClock): boolean => {
          return clock.clockStartedAt !== null;
        },
      ).length;

      // Every acknowledged alert's clock runs, so their stop is counted.
      expect(runningBefore).toBe(
        storm.alertIds.filter((_alertId: string, index: number): boolean => {
          return (
            startStateOf(project, index + 1) === project.acknowledgedStateId
          );
        }).length,
      );
      expect(runningBefore).toBeGreaterThan(100);

      // The same resolve, of an episode with no alerts: what the episode costs.
      const episodeAlone: number = await statementsOf(async () => {
        await AlertEpisodeService.resolveEpisode(new ObjectID(empty.episodeId));
      });

      posts.mockClear();
      metricsRefreshed.mockClear();
      measurementsRecomputed.mockClear();

      const resolvedAt: Date = new Date();
      const withAlerts: number = await statementsOf(async () => {
        await AlertEpisodeService.resolveEpisode(new ObjectID(storm.episodeId));
      });

      // What the 1,000 alerts cost: a few statements a few hundred alerts.
      expect(withAlerts - episodeAlone).toBeLessThan(50);

      // Posted once: the episode's own change. No alert's move is posted.
      expect(posts).toHaveBeenCalledTimes(1);

      const timelines: Map<string, Array<TimelineRow>> = await timelineOf(
        storm.alertIds,
      );
      const moved: Array<string> = [];

      for (const [index, alertId] of storm.alertIds.entries()) {
        const startStateId: string = startStateOf(project, index + 1);
        const rows: Array<TimelineRow> = timelines.get(alertId) || [];

        if (startStateId === project.resolvedStateId) {
          // Resolved on its own already: left as it was.
          expect(rows).toHaveLength(1);
          expect(rows[0]!.endsAt).toBeNull();
          continue;
        }

        moved.push(alertId);

        // Its open row ends where its new one starts: now, in Resolved.
        expect(rows).toHaveLength(2);
        const [before, after] = rows as [TimelineRow, TimelineRow];
        expect(before.alertStateId).toBe(startStateId);
        expect(before.endsAt).toEqual(after.startsAt);
        expect(after.alertStateId).toBe(project.resolvedStateId);
        expect(after.endsAt).toBeNull();
        expect(after.startsAt.getTime()).toBeGreaterThanOrEqual(
          resolvedAt.getTime() - 1000,
        );
        // As OneUptime, telling nobody, with the episode as its cause.
        expect(after.rootCause).toBe(STATE_CHANGED_BY_EPISODE);
        expect(after.isOwnerNotified).toBe(true);
        expect(after.createdByUserId).toBeNull();
      }

      expect(moved).toHaveLength(ALERTS - Math.floor(ALERTS / RESOLVED_EVERY));

      // Every alert is in Resolved now.
      const states: Array<{ count: string }> = await database.query(
        `SELECT count(*) AS "count" FROM "Alert" WHERE "_id" = ANY($1::uuid[]) AND "currentAlertStateId" = $2`,
        [storm.alertIds, project.resolvedStateId],
      );
      expect(Number(states[0]!.count)).toBe(ALERTS);

      // Each moved alert's feed says so, as its own change always said it.
      const feed: Array<{
        alertId: string;
        feedInfoInMarkdown: string;
        moreInformationInMarkdown: string | null;
        displayColor: string;
        userId: string | null;
      }> = await database.query(
        `SELECT "alertId", "feedInfoInMarkdown", "moreInformationInMarkdown", "displayColor", "userId"
           FROM "AlertFeed" WHERE "alertId" = ANY($1::uuid[]) AND "alertFeedEventType" = 'AlertStateChanged'`,
        [storm.alertIds],
      );
      expect(feed).toHaveLength(moved.length);

      const alertNumbers: Map<string, number> = new Map<string, number>(
        storm.alertIds.map((alertId: string, index: number) => {
          return [alertId, index + 1];
        }),
      );

      for (const entry of feed) {
        const link: string = (
          await AlertService.getAlertLinkInDashboard(
            new ObjectID(project.projectId),
            new ObjectID(entry.alertId),
          )
        ).toString();

        expect(entry.feedInfoInMarkdown).toBe(
          mdText`${RESOLVED_FEED_EMOJI} Changed **[Alert ${`AL-${alertNumbers.get(entry.alertId)}`}](${link}) State** to **${"Resolved"}**`.toString(),
        );
        expect(entry.moreInformationInMarkdown).toBe(
          mdText`**Cause:**
${FeedMarkdown.asMarkdown(STATE_CHANGED_BY_EPISODE)}`.toString(),
        );
        expect(entry.displayColor).toBe("#22c55e");
        expect(entry.userId).toBeNull();
      }

      // Each moved alert's metrics and measurements, worked out again once.
      const refreshed: Array<string> = metricsRefreshed.mock.calls.map(
        (call: Array<{ alertId: ObjectID }>): string => {
          return call[0]!.alertId.toString();
        },
      );
      expect([...refreshed].sort()).toEqual([...moved].sort());
      expect(measurementsRecomputed).toHaveBeenCalledTimes(moved.length);

      // Resolved: no clock of theirs runs any more.
      for (const clock of (await clocksOf(storm.alertIds)).values()) {
        expect(clock.clockStartedAt).toBeNull();
      }
    }, 600_000);

    test("acknowledging an episode acknowledges its open alerts, and starts the clocks of the policies that page again", async () => {
      const project: Project = await insertProject();
      const episode: Episode = await insertEpisode(project, 30);
      const clocksBefore: Map<string, RunClock> = await clocksOf(
        episode.alertIds,
      );

      posts.mockClear();

      const acknowledgedAt: Date = new Date();
      await statementsOf(async () => {
        await AlertEpisodeService.acknowledgeEpisode(
          new ObjectID(episode.episodeId),
        );
      });

      // Posted once: the episode's own change.
      expect(posts).toHaveBeenCalledTimes(1);

      const timelines: Map<string, Array<TimelineRow>> = await timelineOf(
        episode.alertIds,
      );
      const clocksAfter: Map<string, RunClock> = await clocksOf(
        episode.alertIds,
      );
      let started: number = 0;

      for (const [index, alertId] of episode.alertIds.entries()) {
        const alertNumber: number = index + 1;
        const startStateId: string = startStateOf(project, alertNumber);
        const rows: Array<TimelineRow> = timelines.get(alertId) || [];

        if (startStateId !== project.createdStateId) {
          // Acknowledged or resolved already: left as it was, clock and all.
          expect(rows).toHaveLength(1);
          expect(clocksAfter.get(alertId)?.clockStartedAt ?? null).toEqual(
            clocksBefore.get(alertId)?.clockStartedAt ?? null,
          );
          continue;
        }

        expect(rows).toHaveLength(2);
        const [before, after] = rows as [TimelineRow, TimelineRow];
        expect(before.endsAt).toEqual(after.startsAt);
        expect(after.alertStateId).toBe(project.acknowledgedStateId);
        expect(after.endsAt).toBeNull();
        expect(after.rootCause).toBe(STATE_CHANGED_BY_EPISODE);
        expect(after.createdByUserId).toBeNull();

        const clockStartedAt: Date | null =
          clocksAfter.get(alertId)?.clockStartedAt ?? null;

        if (policyOf(project, alertNumber) === project.quietPolicyId) {
          // Its policy does not page again: no clock.
          expect(clockStartedAt).toBeNull();
          continue;
        }

        // Its policy pages again 30 minutes from now, unless somebody resolves it.
        expect(clockStartedAt).not.toBeNull();
        expect(clockStartedAt!.getTime()).toBeGreaterThanOrEqual(
          acknowledgedAt.getTime() - 1000,
        );
        started++;
      }

      expect(started).toBeGreaterThan(10);
    }, 600_000);
  },
);
