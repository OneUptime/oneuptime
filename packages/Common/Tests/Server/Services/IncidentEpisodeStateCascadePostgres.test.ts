import IncidentAlertService from "../../../Server/Services/IncidentAlertService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentMeasurementValueService from "../../../Server/Services/IncidentMeasurementValueService";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentStateTimelineService, {
  INCIDENT_STATE_CHANGE_SUBSCRIBERS_SKIPPED_MESSAGE,
} from "../../../Server/Services/IncidentStateTimelineService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import WorkspaceNotificationRuleService from "../../../Server/Services/WorkspaceNotificationRuleService";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import Semaphore, {
  SemaphoreMutex,
} from "../../../Server/Infrastructure/Semaphore";
import AIIncidentPostmortemRunner from "../../../Server/Utils/AI/SRE/IncidentPostmortemRunner";
import { RESOLVED_FEED_EMOJI } from "../../../Server/Utils/StateChangeFeedEmoji";
import WorkflowListeners from "../../../Server/Utils/Workflow/WorkflowListeners";
import Entities from "../../../Models/DatabaseModels/Index";
import ObjectID from "../../../Types/ObjectID";
import StatusPageSubscriberNotificationStatus from "../../../Types/StatusPage/StatusPageSubscriberNotificationStatus";
import FeedMarkdown, { mdText } from "../../../Utils/Markdown/FeedMarkdown";
import { STATE_CHANGED_BY_EPISODE } from "../../../Utils/Monitor/StatusChangeNotes";
import { DataSource } from "typeorm";
import { PostgresQueryRunner } from "typeorm/driver/postgres/PostgresQueryRunner";

/*
 * AN INCIDENT EPISODE'S STATE CARRIED OVER TO ITS INCIDENTS, AGAINST A
 * MIGRATED POSTGRES (#12683).
 *
 * Resolving an incident episode moved each of its incidents on its own, as
 * a person's change moves one: dozens of statements, a lock and a Slack
 * and Microsoft Teams post each - 18,692 statements for an episode of 500
 * incidents, in the request that resolved it, holding the episode's own
 * lock the while. Now its incidents are moved together, a few hundred at a
 * time (IncidentStatesChange), as an alert episode's alerts are
 * (EpisodeStateCascadePostgres, #12329):
 *
 *   - what the incidents cost - the statements of resolving the episode of
 *     500 incidents, less those of resolving an episode with none - is under
 *     60, whatever follows once the request is answered included. What is
 *     worked out again for each incident from its own records - its metrics
 *     and measurements - is counted here, not run, as the alert test counts
 *     an alert's metrics. Which incidents have alerts linked or an SLA open,
 *     and whether the project drafts postmortems, is read once for them
 *     all, and only those concerned are asked: here the incidents with an
 *     SLA open, whose SLA is marked - counted, not run;
 *   - the channels hear of it once: the episode's own state change, which
 *     says how many incidents moved. No incident's move is posted to the
 *     channels the incidents share;
 *   - each incident's timeline, current state, feed and the monitors it
 *     holds end up as they did: its open row ends where its new one, in
 *     Resolved, starts, telling neither its owners nor the status page's
 *     subscribers; it holds no monitor any more; an incident resolved
 *     already, or past it, is left as it is;
 *   - the on-call policies that page again after an acknowledgement
 *     (OnCallAcknowledgementTimeout): a resolved incident's clock stops, and
 *     an acknowledged one's starts, on its policy's run.
 *
 * No workflow of the project listens to these writes, as Valkey tells it
 * (WorkflowListeners). No Valkey keeps the project's list of states here
 * (ProjectStateListCache), so each read of it is counted.
 *
 * Opt in with RUN_POSTGRES_EPISODE_STATE_CASCADE_TESTS=true against a
 * database the registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_EPISODE_STATE_CASCADE_TESTS=true \
 *   EPISODE_STATE_CASCADE_TEST_DATABASE_HOST=127.0.0.1 \
 *   EPISODE_STATE_CASCADE_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Services/IncidentEpisodeStateCascadePostgres.test.ts
 *
 * The rows are real ones, under a project of their own, which is deleted
 * afterwards.
 */
const describePostgres: typeof describe =
  process.env["RUN_POSTGRES_EPISODE_STATE_CASCADE_TESTS"] === "true"
    ? describe
    : describe.skip;

// The episode's incidents.
const INCIDENTS: number = 500;

// Of them, every RESOLVED_EVERY-th is resolved on its own already.
const RESOLVED_EVERY: number = 50;

// Of the others, every ACKNOWLEDGED_EVERY-th is acknowledged already.
const ACKNOWLEDGED_EVERY: number = 7;

// Of the others, every QUIET_EVERY-th was paged by a policy that does not page again.
const QUIET_EVERY: number = 5;

// Every SLA_EVERY-th incident has an SLA still open; the others have none.
const SLA_EVERY: number = 10;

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
  // The SLA rule the incidents with an SLA started under.
  slaRuleId: string;
}

interface Episode {
  episodeId: string;
  // Each incident, by its number: 1 to the episode's count.
  incidentIds: Array<string>;
}

interface TimelineRow {
  incidentId: string;
  incidentStateId: string;
  startsAt: Date;
  endsAt: Date | null;
  rootCause: string | null;
  isOwnerNotified: boolean;
  createdByUserId: string | null;
  shouldStatusPageSubscribersBeNotified: boolean;
  subscriberNotificationStatus: string | null;
  subscriberNotificationStatusMessage: string | null;
}

// A policy's run about an incident, and its acknowledgement timeout clock.
interface RunClock {
  incidentId: string;
  clockStartedAt: Date | null;
}

function startStateOf(project: Project, incidentNumber: number): string {
  if (incidentNumber % RESOLVED_EVERY === 0) {
    return project.resolvedStateId;
  }

  if (incidentNumber % ACKNOWLEDGED_EVERY === 0) {
    return project.acknowledgedStateId;
  }

  return project.createdStateId;
}

// The policy that paged about an incident: the quiet one for every QUIET_EVERY-th.
function policyOf(project: Project, incidentNumber: number): string {
  return incidentNumber % QUIET_EVERY === 0
    ? project.quietPolicyId
    : project.pagingAgainPolicyId;
}

describePostgres(
  "an incident episode's state carried over to its incidents, against a migrated Postgres",
  () => {
    let database: DataSource;
    let statements: jest.SpyInstance;
    let posts: jest.SpyInstance;
    let metricsRefreshed: jest.SpyInstance;
    let measurementsRecomputed: jest.SpyInstance;
    let slaTracked: jest.SpyInstance;
    let linkedAlertsMoved: jest.SpyInstance;
    let postmortemsDrafted: jest.SpyInstance;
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
       * What is worked out again for each incident from its own records,
       * incident by incident, as it always was, and what follows for the
       * incidents it concerns: counted here, not run.
       */
      metricsRefreshed = jest
        .spyOn(IncidentService, "refreshIncidentMetrics")
        .mockResolvedValue(undefined as never);
      measurementsRecomputed = jest
        .spyOn(IncidentMeasurementValueService, "recomputeForIncident")
        .mockResolvedValue(undefined as never);
      slaTracked = jest
        .spyOn(IncidentStateTimelineService, "trackSlaStateChange")
        .mockResolvedValue(undefined as never);
      linkedAlertsMoved = jest
        .spyOn(IncidentAlertService, "cascadeIncidentStateToLinkedAlerts")
        .mockResolvedValue(undefined as never);
      postmortemsDrafted = jest
        .spyOn(AIIncidentPostmortemRunner, "draftPostmortemOnResolve")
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
          `INSERT INTO "IncidentState" ("_id","projectId","name","slug","color","order","${flag}","version") VALUES ($1,$2,$3,$4,$5,$6,true,1)`,
          [stateId, projectId, name, `s${stateId}`, color, order],
        );
        return stateId;
      };

      const createdStateId: string = await state(
        "Identified",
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
        `INSERT INTO "IncidentSeverity" ("_id","projectId","name","slug","color","order","version") VALUES ($1,$2,'Critical',$3,'#f00',1,1)`,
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

      const slaRuleId: string = ObjectID.generate().toString();
      await database.query(
        `INSERT INTO "IncidentSlaRule" ("_id","projectId","name","version") VALUES ($1,$2,'Respond in 15 minutes',1)`,
        [slaRuleId, projectId],
      );

      return {
        projectId,
        createdStateId,
        acknowledgedStateId,
        resolvedStateId,
        severityId,
        pagingAgainPolicyId: await policy(30),
        quietPolicyId: await policy(null),
        slaRuleId,
      };
    }

    /*
     * An episode in its created state holding `count` incidents, each with
     * the timeline its state gives it - one open row, an hour old - and the
     * run of the policy that paged about it: an acknowledged incident's
     * clock running these five minutes, a created one's not started. An
     * incident resolved already was paged about by none. Each one holds its
     * monitors, of which it has none here.
     */
    async function insertEpisode(
      project: Project,
      count: number,
    ): Promise<Episode> {
      const episodeId: string = ObjectID.generate().toString();
      await database.query(
        `INSERT INTO "IncidentEpisode" ("_id","projectId","title","currentIncidentStateId","incidentSeverityId","incidentCount","version") VALUES ($1,$2,'Checkout outage',$3,$4,$5,1)`,
        [
          episodeId,
          project.projectId,
          project.createdStateId,
          project.severityId,
          count,
        ],
      );
      await database.query(
        `INSERT INTO "IncidentEpisodeStateTimeline" ("_id","projectId","incidentEpisodeId","incidentStateId","startsAt","isOwnerNotified","version") VALUES ($1,$2,$3,$4,now() - interval '1 hour',true,1)`,
        [
          ObjectID.generate().toString(),
          project.projectId,
          episodeId,
          project.createdStateId,
        ],
      );

      const incidentIds: Array<string> = [];

      for (
        let incidentNumber: number = 1;
        incidentNumber <= count;
        incidentNumber++
      ) {
        incidentIds.push(ObjectID.generate().toString());
      }

      if (count > 0) {
        const startStates: Array<string> = incidentIds.map(
          (_incidentId: string, index: number): string => {
            return startStateOf(project, index + 1);
          },
        );

        await database.query(
          `INSERT INTO "Incident" ("_id","projectId","title","slug","currentIncidentStateId","incidentSeverityId","incidentNumber","incidentNumberWithPrefix","holdsMonitors","version")
           SELECT incident."id"::uuid, $1, 'Checkout is down', 'checkout-is-down-' || incident."id", incident."stateId"::uuid, $2, incident."number", 'INC-' || incident."number", true, 1
           FROM unnest($3::text[], $4::text[]) WITH ORDINALITY AS incident("id", "stateId", "number")`,
          [project.projectId, project.severityId, incidentIds, startStates],
        );
        await database.query(
          `INSERT INTO "IncidentStateTimeline" ("_id","projectId","incidentId","incidentStateId","startsAt","isOwnerNotified","version")
           SELECT uuid_generate_v4(), "projectId", "_id", "currentIncidentStateId", now() - interval '1 hour', true, 1
           FROM "Incident" WHERE "_id" = ANY($1::uuid[])`,
          [incidentIds],
        );
        await database.query(
          `INSERT INTO "IncidentEpisodeMember" ("_id","projectId","incidentEpisodeId","incidentId","version")
           SELECT uuid_generate_v4(), $1, $2, "_id", 1 FROM "Incident" WHERE "_id" = ANY($3::uuid[])`,
          [project.projectId, episodeId, incidentIds],
        );

        // Every SLA_EVERY-th incident's SLA, started an hour ago and still open.
        await database.query(
          `INSERT INTO "IncidentSla" ("_id","projectId","incidentId","incidentSlaRuleId","slaStartedAt","version")
           SELECT uuid_generate_v4(), $1, sla."incidentId"::uuid, $2, now() - interval '1 hour', 1
           FROM unnest($3::text[]) AS sla("incidentId")`,
          [
            project.projectId,
            project.slaRuleId,
            incidentIds.filter(
              (_incidentId: string, index: number): boolean => {
                return (index + 1) % SLA_EVERY === 0;
              },
            ),
          ],
        );

        const paged: Array<number> = incidentIds
          .map((_incidentId: string, index: number): number => {
            return index;
          })
          .filter((index: number): boolean => {
            return startStates[index] !== project.resolvedStateId;
          });

        // A clock is started from the server's clock, to the millisecond.
        await database.query(
          `INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id","projectId","onCallDutyPolicyId","triggeredByIncidentId","status","statusMessage","userNotificationEventType","acknowledgementTimeoutStartedAt","createdAt","version")
           SELECT uuid_generate_v4(), $1, run."policyId"::uuid, run."incidentId"::uuid, 'Execution Completed', 'Paged', 'Incident Created',
                  CASE WHEN run."isAcknowledged" THEN date_trunc('milliseconds', now() - interval '5 minutes') ELSE NULL END,
                  now() - interval '1 hour', 1
           FROM unnest($2::text[], $3::text[], $4::boolean[]) AS run("incidentId", "policyId", "isAcknowledged")`,
          [
            project.projectId,
            paged.map((index: number): string => {
              return incidentIds[index]!;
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

      return { episodeId, incidentIds };
    }

    async function timelineOf(
      incidentIds: Array<string>,
    ): Promise<Map<string, Array<TimelineRow>>> {
      const rows: Array<TimelineRow> = await database.query(
        `SELECT "incidentId", "incidentStateId", "startsAt", "endsAt", "rootCause", "isOwnerNotified", "createdByUserId",
                "shouldStatusPageSubscribersBeNotified", "subscriberNotificationStatus", "subscriberNotificationStatusMessage"
         FROM "IncidentStateTimeline" WHERE "incidentId" = ANY($1::uuid[]) ORDER BY "startsAt" ASC`,
        [incidentIds],
      );
      const byIncident: Map<string, Array<TimelineRow>> = new Map<
        string,
        Array<TimelineRow>
      >();

      for (const row of rows) {
        byIncident.set(row.incidentId, [
          ...(byIncident.get(row.incidentId) || []),
          row,
        ]);
      }

      return byIncident;
    }

    // Each incident's run, and where its clock stands.
    async function clocksOf(
      incidentIds: Array<string>,
    ): Promise<Map<string, RunClock>> {
      const rows: Array<{
        incidentId: string;
        clockStartedAt: Date | null;
      }> = await database.query(
        `SELECT "triggeredByIncidentId" AS "incidentId", "acknowledgementTimeoutStartedAt" AS "clockStartedAt"
         FROM "OnCallDutyPolicyExecutionLog" WHERE "triggeredByIncidentId" = ANY($1::uuid[])`,
        [incidentIds],
      );

      return new Map<string, RunClock>(
        rows.map(
          (row: {
            incidentId: string;
            clockStartedAt: Date | null;
          }): [string, RunClock] => {
            return [row.incidentId, row];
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

    test("resolving an episode of 500 incidents moves them in fewer than 60 statements, and posts once", async () => {
      const project: Project = await insertProject();
      const empty: Episode = await insertEpisode(project, 0);
      const outage: Episode = await insertEpisode(project, INCIDENTS);

      const runningBefore: number = Array.from(
        (await clocksOf(outage.incidentIds)).values(),
      ).filter((clock: RunClock): boolean => {
        return clock.clockStartedAt !== null;
      }).length;

      // Every acknowledged incident's clock runs, so their stop is counted.
      expect(runningBefore).toBeGreaterThan(30);

      // The same resolve, of an episode with no incidents: what the episode costs.
      const episodeAlone: number = await statementsOf(async () => {
        await IncidentEpisodeService.resolveEpisode(
          new ObjectID(empty.episodeId),
        );
      });

      posts.mockClear();
      metricsRefreshed.mockClear();
      measurementsRecomputed.mockClear();
      slaTracked.mockClear();
      linkedAlertsMoved.mockClear();
      postmortemsDrafted.mockClear();

      const resolvedAt: Date = new Date();
      const withIncidents: number = await statementsOf(async () => {
        await IncidentEpisodeService.resolveEpisode(
          new ObjectID(outage.episodeId),
        );
      });

      /*
       * What the 500 incidents cost: a few statements a few hundred
       * incidents. 31 here (63 against the episode's own 32); 18,692 when
       * each moved on its own.
       */
      expect(withIncidents - episodeAlone).toBeLessThan(60);

      /*
       * Posted once: the episode's own change, which counts them. No
       * incident's move is posted - none has a channel of its own here.
       */
      expect(posts).toHaveBeenCalledTimes(1);

      const moved: Array<string> = [];
      const timelines: Map<string, Array<TimelineRow>> = await timelineOf(
        outage.incidentIds,
      );

      for (const [index, incidentId] of outage.incidentIds.entries()) {
        const startStateId: string = startStateOf(project, index + 1);
        const rows: Array<TimelineRow> = timelines.get(incidentId) || [];

        if (startStateId === project.resolvedStateId) {
          // Resolved on its own already: left as it was.
          expect(rows).toHaveLength(1);
          expect(rows[0]!.endsAt).toBeNull();
          continue;
        }

        moved.push(incidentId);

        // Its open row ends where its new one starts: now, in Resolved.
        expect(rows).toHaveLength(2);
        const [before, after] = rows as [TimelineRow, TimelineRow];
        expect(before.incidentStateId).toBe(startStateId);
        expect(before.endsAt).toEqual(after.startsAt);
        expect(after.incidentStateId).toBe(project.resolvedStateId);
        expect(after.endsAt).toBeNull();
        expect(after.startsAt.getTime()).toBeGreaterThanOrEqual(
          resolvedAt.getTime() - 1000,
        );
        // As OneUptime, telling nobody, with the episode as its cause.
        expect(after.rootCause).toBe(STATE_CHANGED_BY_EPISODE);
        expect(after.isOwnerNotified).toBe(true);
        expect(after.createdByUserId).toBeNull();
        // Nor the status page's subscribers, as the row says.
        expect(after.shouldStatusPageSubscribersBeNotified).toBe(false);
        expect(after.subscriberNotificationStatus).toBe(
          StatusPageSubscriberNotificationStatus.Skipped,
        );
        expect(after.subscriberNotificationStatusMessage).toBe(
          INCIDENT_STATE_CHANGE_SUBSCRIBERS_SKIPPED_MESSAGE,
        );
      }

      expect(moved).toHaveLength(
        INCIDENTS - Math.floor(INCIDENTS / RESOLVED_EVERY),
      );

      // Every incident is in Resolved now, and those it resolved hold no monitor.
      const states: Array<{ count: string }> = await database.query(
        `SELECT count(*) AS "count" FROM "Incident" WHERE "_id" = ANY($1::uuid[]) AND "currentIncidentStateId" = $2`,
        [outage.incidentIds, project.resolvedStateId],
      );
      expect(Number(states[0]!.count)).toBe(INCIDENTS);

      const holding: Array<{ count: string }> = await database.query(
        `SELECT count(*) AS "count" FROM "Incident" WHERE "_id" = ANY($1::uuid[]) AND "holdsMonitors" = true`,
        [moved],
      );
      expect(Number(holding[0]!.count)).toBe(0);

      // Each moved incident's feed says so, as its own change always said it.
      const feed: Array<{
        incidentId: string;
        feedInfoInMarkdown: string;
        moreInformationInMarkdown: string | null;
        displayColor: string;
        userId: string | null;
      }> = await database.query(
        `SELECT "incidentId", "feedInfoInMarkdown", "moreInformationInMarkdown", "displayColor", "userId"
           FROM "IncidentFeed" WHERE "incidentId" = ANY($1::uuid[]) AND "incidentFeedEventType" = 'IncidentStateChanged'`,
        [outage.incidentIds],
      );
      expect(feed).toHaveLength(moved.length);

      const incidentNumbers: Map<string, number> = new Map<string, number>(
        outage.incidentIds.map((incidentId: string, index: number) => {
          return [incidentId, index + 1];
        }),
      );

      for (const entry of feed) {
        const link: string = (
          await IncidentService.getIncidentLinkInDashboard(
            new ObjectID(project.projectId),
            new ObjectID(entry.incidentId),
          )
        ).toString();

        expect(entry.feedInfoInMarkdown).toBe(
          mdText`${RESOLVED_FEED_EMOJI} Changed **[Incident ${`INC-${incidentNumbers.get(entry.incidentId)}`}](${link}) State** to **${"Resolved"}**`.toString(),
        );
        expect(entry.moreInformationInMarkdown).toBe(
          mdText`**Cause:**
${FeedMarkdown.asMarkdown(STATE_CHANGED_BY_EPISODE)}`.toString(),
        );
        expect(entry.displayColor).toBe("#22c55e");
        expect(entry.userId).toBeNull();
      }

      // The episode's feed says how many moved, in the one line it posts.
      const episodeFeed: Array<{ feedInfoInMarkdown: string }> =
        await database.query(
          `SELECT "feedInfoInMarkdown" FROM "IncidentEpisodeFeed" WHERE "incidentEpisodeId" = $1 AND "incidentEpisodeFeedEventType" = 'EpisodeStateChanged'`,
          [outage.episodeId],
        );
      expect(
        episodeFeed.some((entry: { feedInfoInMarkdown: string }): boolean => {
          return entry.feedInfoInMarkdown.includes(
            `**${moved.length} incidents** in it moved to **Resolved** too.`,
          );
        }),
      ).toBe(true);

      // Each moved incident's metrics and measurements, worked out again once.
      for (const spy of [metricsRefreshed, measurementsRecomputed]) {
        expect(spy).toHaveBeenCalledTimes(moved.length);
      }

      /*
       * Its SLA marked, for each moved incident with an SLA open: the
       * others have none to mark, and are not asked.
       */
      const withSla: Array<string> = moved.filter(
        (incidentId: string): boolean => {
          return incidentNumbers.get(incidentId)! % SLA_EVERY === 0;
        },
      );
      expect(withSla.length).toBeGreaterThan(10);
      expect(
        slaTracked.mock.calls
          .map((call: Array<{ incidentId: ObjectID }>): string => {
            return call[0]!.incidentId.toString();
          })
          .sort(),
      ).toEqual([...withSla].sort());

      // The project drafts no postmortem: no incident's draft is asked for.
      expect(postmortemsDrafted).not.toHaveBeenCalled();

      // None has an alert linked to it: none is asked to move its alerts.
      expect(linkedAlertsMoved).not.toHaveBeenCalled();

      // Resolved: no clock of theirs runs any more.
      for (const clock of (await clocksOf(outage.incidentIds)).values()) {
        expect(clock.clockStartedAt).toBeNull();
      }
    }, 600_000);

    test("acknowledging an episode acknowledges its open incidents, and starts the clocks of the policies that page again", async () => {
      const project: Project = await insertProject();
      const episode: Episode = await insertEpisode(project, 30);
      const clocksBefore: Map<string, RunClock> = await clocksOf(
        episode.incidentIds,
      );

      posts.mockClear();

      const acknowledgedAt: Date = new Date();
      await statementsOf(async () => {
        await IncidentEpisodeService.acknowledgeEpisode(
          new ObjectID(episode.episodeId),
        );
      });

      // Posted once: the episode's own change.
      expect(posts).toHaveBeenCalledTimes(1);

      const timelines: Map<string, Array<TimelineRow>> = await timelineOf(
        episode.incidentIds,
      );
      const clocksAfter: Map<string, RunClock> = await clocksOf(
        episode.incidentIds,
      );
      let started: number = 0;

      for (const [index, incidentId] of episode.incidentIds.entries()) {
        const incidentNumber: number = index + 1;
        const startStateId: string = startStateOf(project, incidentNumber);
        const rows: Array<TimelineRow> = timelines.get(incidentId) || [];

        if (startStateId !== project.createdStateId) {
          // Acknowledged or resolved already: left as it was, clock and all.
          expect(rows).toHaveLength(1);
          expect(clocksAfter.get(incidentId)?.clockStartedAt ?? null).toEqual(
            clocksBefore.get(incidentId)?.clockStartedAt ?? null,
          );
          continue;
        }

        expect(rows).toHaveLength(2);
        const [before, after] = rows as [TimelineRow, TimelineRow];
        expect(before.endsAt).toEqual(after.startsAt);
        expect(after.incidentStateId).toBe(project.acknowledgedStateId);
        expect(after.endsAt).toBeNull();
        expect(after.rootCause).toBe(STATE_CHANGED_BY_EPISODE);
        expect(after.createdByUserId).toBeNull();

        const clockStartedAt: Date | null =
          clocksAfter.get(incidentId)?.clockStartedAt ?? null;

        if (policyOf(project, incidentNumber) === project.quietPolicyId) {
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
