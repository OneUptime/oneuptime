import Alert from "../../../Models/DatabaseModels/Alert";
import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentGroupingRule from "../../../Models/DatabaseModels/IncidentGroupingRule";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import Entities from "../../../Models/DatabaseModels/Index";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import Semaphore, {
  SemaphoreMutex,
} from "../../../Server/Infrastructure/Semaphore";
import AlertEpisodeLabelRuleEngineService from "../../../Server/Services/AlertEpisodeLabelRuleEngineService";
import AlertEpisodeOnCallRuleEngineService from "../../../Server/Services/AlertEpisodeOnCallRuleEngineService";
import AlertEpisodeOwnerRuleEngineService from "../../../Server/Services/AlertEpisodeOwnerRuleEngineService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertGroupingEngineService, {
  GroupingResult,
} from "../../../Server/Services/AlertGroupingEngineService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import IncidentEpisodeLabelRuleEngineService from "../../../Server/Services/IncidentEpisodeLabelRuleEngineService";
import IncidentEpisodeOnCallRuleEngineService from "../../../Server/Services/IncidentEpisodeOnCallRuleEngineService";
import IncidentEpisodeOwnerRuleEngineService from "../../../Server/Services/IncidentEpisodeOwnerRuleEngineService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentGroupingEngineService from "../../../Server/Services/IncidentGroupingEngineService";
import WorkspaceNotificationRuleService from "../../../Server/Services/WorkspaceNotificationRuleService";
import RuleSetCache from "../../../Server/Utils/Rules/RuleSetCache";
import WorkspaceCreatedMessageFirst from "../../../Server/Utils/Workspace/WorkspaceCreatedMessageFirst";
import { WorkspaceRecord } from "../../../Server/Utils/Workspace/WorkspaceRecordPeople";
import ColumnLength from "../../../Types/Database/ColumnLength";
import ObjectID from "../../../Types/ObjectID";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource } from "typeorm";

/*
 * A GROUPING RULE OPENS ITS EPISODE WHATEVER THE FIRST RECORD HOLDS, ON A
 * MIGRATED POSTGRES (#12125).
 *
 * A rule fills the episode it opens from the first incident (or alert) it
 * matches: its title and description go into the episode's title and
 * description, and into the templates the episode keeps to write them again
 * as more join, and its title can be part of the episode's grouping key. Each
 * of those was held to 500 characters, so a rule whose Episode Description
 * Template was {{alertDescription}} opened no episode for an alert whose
 * description was longer - a monitor's Markdown, with a link and a JSON code
 * block - and said so nowhere: the create was refused after the episode's
 * number was taken, the refusal was only logged, and the alert stayed in no
 * episode. Against the real columns, with the engine's own path from the
 * record to the episode:
 *
 *   - a description template of a long Markdown description opens the
 *     episode, with the description whole - with or without the rule's time
 *     window, reopen window and resolve delay - and takes one number;
 *   - a title template filled in with a title as long as a title holds opens
 *     the episode, the title cut to fit with "…", and it still fits once
 *     another record has joined and the count is written into it again;
 *   - a rule that groups by title opens one episode for records whose key is
 *     longer than the key's column, and the next record of the group joins
 *     it;
 *   - a rule that cannot open its episode all the same - in a project with
 *     no state an episode can start in - says so on the record's feed, with
 *     why, and uses no number.
 *
 * Opt in with RUN_POSTGRES_GROUPING_EPISODE_LONG_VALUES_TESTS=true against a
 * database the registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_GROUPING_EPISODE_LONG_VALUES_TESTS=true \
 *   GROUPING_EPISODE_LONG_VALUES_TEST_DATABASE_HOST=127.0.0.1 \
 *   GROUPING_EPISODE_LONG_VALUES_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Services/GroupingEpisodeLongValuesPostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml, right after that
 * job has applied every registered migration to an empty database. Each
 * test's rows are made under a project of their own, deleted afterwards.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_GROUPING_EPISODE_LONG_VALUES_TESTS"] === "true"
    ? describe
    : describe.skip;

type AnyFunction = (...args: Array<any>) => any;
type AnyService = Record<string, AnyFunction>;

type GroupedRecord = Incident | Alert;
type GroupingRule = IncidentGroupingRule | AlertGroupingRule;

/*
 * A monitor criteria's description as the reporter's read: some 870
 * characters of Markdown - bold text, a link written [text](<url>) whose
 * address has a long query string, and a fenced JSON block.
 */
const MARKDOWN_DESCRIPTION: string = [
  "**Checkout is failing:** 3 requests in a row answered **503** on **eu-west-1**.",
  "",
  "Open [the failing requests in Logs](<https://oneuptime.example.com/dashboard/logs?service=checkout-api&environment=production&region=eu-west-1&status=503&from=2026-12-02T21%3A00%3A00Z&to=2026-12-02T21%3A30%3A00Z&columns=time%2Cstatus%2Croute%2Clatency%2CtraceId&sort=time%3Adesc>) to see each one.",
  "",
  "**Last request:** `POST /api/v2/checkout/confirm` from the storefront, 30 s after it was sent.",
  "**Runbook:** restart the payments gateway pods if they are not ready.",
  "",
  "```json",
  "{",
  '  "status": 503,',
  '  "route": "/api/v2/checkout/confirm",',
  '  "latencyMs": 30012,',
  '  "upstream": "payments-gateway.internal:8443",',
  '  "error": "upstream connect error or disconnect/reset before headers. reset reason: connection timeout",',
  '  "traceId": "4bf92f3577b34da6a3ce929d0e0e4736",',
  '  "spanId": "00f067aa0ba902b7",',
  '  "retries": 3',
  "}",
  "```",
].join("\n");

// A title as long as a record's title holds.
const LONGEST_TITLE: string =
  `Checkout failing: ${"upstream connect error or disconnect/reset before headers - ".repeat(10)}`.substring(
    0,
    ColumnLength.LongText,
  );

const TITLE: string = "[Prod] Checkout is failing";

// What the rules' time settings are, when they are on.
interface TimeSettings {
  enableTimeWindow: boolean;
  enableReopenWindow: boolean;
  enableResolveDelay: boolean;
}

const TIME_SETTINGS_ON: TimeSettings = {
  enableTimeWindow: true,
  enableReopenWindow: true,
  enableResolveDelay: true,
};

const TIME_SETTINGS_OFF: TimeSettings = {
  enableTimeWindow: false,
  enableReopenWindow: false,
  enableResolveDelay: false,
};

interface RuleShape {
  titleTemplate?: string | undefined;
  descriptionTemplate?: string | undefined;
  groupByTitle?: boolean | undefined;
  groupBySeverity?: boolean | undefined;
  time: TimeSettings;
}

interface Kind {
  name: "Incident" | "Alert";
  // The rule's variables, written as its templates use them.
  titleVariable: string;
  descriptionVariable: string;
  countVariable: string;
  engine: AnyService;
  episodeService: AnyService;
  ownerEngine: AnyService;
  labelEngine: AnyService;
  onCallEngine: AnyService;
  counterColumn: "incidentEpisodeCounter" | "alertEpisodeCounter";
  countColumn: "incidentCount" | "alertCount";
  ruleIdColumn: "incidentGroupingRuleId" | "alertGroupingRuleId";
  episodeIdKey: "incidentEpisodeId" | "alertEpisodeId";
  process: (record: GroupedRecord) => Promise<GroupingResult>;
  newRule: (data: {
    id: ObjectID;
    projectId: ObjectID;
    shape: RuleShape;
  }) => GroupingRule;
  newRecord: (data: {
    id: ObjectID;
    projectId: ObjectID;
    stateId: ObjectID;
    severityId: ObjectID;
    title: string;
    description: string;
  }) => GroupedRecord;
}

const KINDS: Array<Kind> = [
  {
    name: "Incident",
    titleVariable: "{{incidentTitle}}",
    descriptionVariable: "{{incidentDescription}}",
    countVariable: "{{incidentCount}}",
    engine: IncidentGroupingEngineService as unknown as AnyService,
    episodeService: IncidentEpisodeService as unknown as AnyService,
    ownerEngine: IncidentEpisodeOwnerRuleEngineService as unknown as AnyService,
    labelEngine: IncidentEpisodeLabelRuleEngineService as unknown as AnyService,
    onCallEngine:
      IncidentEpisodeOnCallRuleEngineService as unknown as AnyService,
    counterColumn: "incidentEpisodeCounter",
    countColumn: "incidentCount",
    ruleIdColumn: "incidentGroupingRuleId",
    episodeIdKey: "incidentEpisodeId",
    process: (record: GroupedRecord): Promise<GroupingResult> => {
      return IncidentGroupingEngineService.processIncident(
        record as Incident,
      ) as Promise<GroupingResult>;
    },
    newRule: (data: {
      id: ObjectID;
      projectId: ObjectID;
      shape: RuleShape;
    }): IncidentGroupingRule => {
      const rule: IncidentGroupingRule = new IncidentGroupingRule();
      rule.id = data.id;
      rule.projectId = data.projectId;
      rule.name = "Checkout";
      if (data.shape.titleTemplate !== undefined) {
        rule.episodeTitleTemplate = data.shape.titleTemplate;
      }
      if (data.shape.descriptionTemplate !== undefined) {
        rule.episodeDescriptionTemplate = data.shape.descriptionTemplate;
      }
      rule.groupByIncidentTitle = Boolean(data.shape.groupByTitle);
      rule.groupBySeverity = Boolean(data.shape.groupBySeverity);
      rule.enableTimeWindow = data.shape.time.enableTimeWindow;
      rule.timeWindowMinutes = 60;
      rule.enableReopenWindow = data.shape.time.enableReopenWindow;
      rule.reopenWindowMinutes = 30;
      rule.enableResolveDelay = data.shape.time.enableResolveDelay;
      rule.resolveDelayMinutes = 5;
      return rule;
    },
    newRecord: (data: {
      id: ObjectID;
      projectId: ObjectID;
      stateId: ObjectID;
      severityId: ObjectID;
      title: string;
      description: string;
    }): Incident => {
      const severity: IncidentSeverity = new IncidentSeverity();
      severity.id = data.severityId;
      severity.name = "Critical";

      const incident: Incident = new Incident();
      incident.id = data.id;
      incident.projectId = data.projectId;
      incident.title = data.title;
      incident.description = data.description;
      incident.currentIncidentStateId = data.stateId;
      incident.incidentSeverityId = data.severityId;
      incident.incidentSeverity = severity;
      incident.isPrivate = false;
      incident.createdAt = new Date();
      return incident;
    },
  },
  {
    name: "Alert",
    titleVariable: "{{alertTitle}}",
    descriptionVariable: "{{alertDescription}}",
    countVariable: "{{alertCount}}",
    engine: AlertGroupingEngineService as unknown as AnyService,
    episodeService: AlertEpisodeService as unknown as AnyService,
    ownerEngine: AlertEpisodeOwnerRuleEngineService as unknown as AnyService,
    labelEngine: AlertEpisodeLabelRuleEngineService as unknown as AnyService,
    onCallEngine: AlertEpisodeOnCallRuleEngineService as unknown as AnyService,
    counterColumn: "alertEpisodeCounter",
    countColumn: "alertCount",
    ruleIdColumn: "alertGroupingRuleId",
    episodeIdKey: "alertEpisodeId",
    process: (record: GroupedRecord): Promise<GroupingResult> => {
      return AlertGroupingEngineService.processAlert(record as Alert);
    },
    newRule: (data: {
      id: ObjectID;
      projectId: ObjectID;
      shape: RuleShape;
    }): AlertGroupingRule => {
      const rule: AlertGroupingRule = new AlertGroupingRule();
      rule.id = data.id;
      rule.projectId = data.projectId;
      rule.name = "Checkout";
      if (data.shape.titleTemplate !== undefined) {
        rule.episodeTitleTemplate = data.shape.titleTemplate;
      }
      if (data.shape.descriptionTemplate !== undefined) {
        rule.episodeDescriptionTemplate = data.shape.descriptionTemplate;
      }
      rule.groupByAlertTitle = Boolean(data.shape.groupByTitle);
      rule.groupBySeverity = Boolean(data.shape.groupBySeverity);
      rule.enableTimeWindow = data.shape.time.enableTimeWindow;
      rule.timeWindowMinutes = 60;
      rule.enableReopenWindow = data.shape.time.enableReopenWindow;
      rule.reopenWindowMinutes = 30;
      rule.enableResolveDelay = data.shape.time.enableResolveDelay;
      rule.resolveDelayMinutes = 5;
      return rule;
    },
    newRecord: (data: {
      id: ObjectID;
      projectId: ObjectID;
      stateId: ObjectID;
      severityId: ObjectID;
      title: string;
      description: string;
    }): Alert => {
      const severity: AlertSeverity = new AlertSeverity();
      severity.id = data.severityId;
      severity.name = "Critical";

      const alert: Alert = new Alert();
      alert.id = data.id;
      alert.projectId = data.projectId;
      alert.title = data.title;
      alert.description = data.description;
      alert.currentAlertStateId = data.stateId;
      alert.alertSeverityId = data.severityId;
      alert.alertSeverity = severity;
      alert.isPrivate = false;
      alert.createdAt = new Date();
      return alert;
    },
  },
];

// A project of the kind's, with its rule: what each test groups records in.
interface Seeded {
  projectId: ObjectID;
  stateId: ObjectID;
  severityId: ObjectID;
  rule: GroupingRule;
}

// The episode a record was grouped into, as stored.
interface StoredEpisode {
  title: string;
  description: string | null;
  titleTemplate: string | null;
  descriptionTemplate: string | null;
  groupingKey: string | null;
  episodeNumber: number | null;
  count: number;
  ruleId: string | null;
}

describePostgres(
  "a grouping rule opens its episode whatever the first record holds, against a migrated Postgres",
  () => {
    let database: DataSource;
    const projects: Array<string> = [];

    // Each episode's create chain, by the episode, once it has ended.
    const chainsEnded: Map<string, () => void> = new Map();
    const chainEnds: Map<string, Promise<void>> = new Map();

    function chainEndOf(episodeId: string): Promise<void> {
      let end: Promise<void> | undefined = chainEnds.get(episodeId);

      if (!end) {
        end = new Promise<void>((resolve: () => void) => {
          chainsEnded.set(episodeId, resolve);
        });
        chainEnds.set(episodeId, end);
      }

      return end;
    }

    // The rules each project's records are matched against, as the cache holds them.
    const rulesByProject: Map<string, Array<GroupingRule>> = new Map();

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["GROUPING_EPISODE_LONG_VALUES_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["GROUPING_EPISODE_LONG_VALUES_TEST_DATABASE_PORT"] ||
            "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["GROUPING_EPISODE_LONG_VALUES_TEST_DATABASE_NAME"] ||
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

      // The grouping key's and the episode number's locks are Redis ones; one process needs none.
      jest
        .spyOn(Semaphore, "lock")
        .mockResolvedValue({ name: "lock" } as unknown as SemaphoreMutex);
      jest.spyOn(Semaphore, "release").mockResolvedValue(undefined);

      // The project's enabled rules, as the rule cache answers.
      jest
        .spyOn(RuleSetCache, "findEnabledRules")
        .mockImplementation((async (data: {
          projectId: ObjectID;
        }): Promise<Array<GroupingRule>> => {
          return rulesByProject.get(data.projectId.toString()) || [];
        }) as never);

      /*
       * Opening an episode notifies workflows and open dashboards, runs its
       * rules, opens its channels and pages its on-call policies; here only
       * what is stored matters. Its feed entries are written for real.
       */
      jest
        .spyOn(DatabaseService.prototype, "onTriggerWorkflow")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(DatabaseService.prototype, "onTriggerRealtime")
        .mockResolvedValue(undefined as never);
      for (const kind of KINDS) {
        jest
          .spyOn(kind.episodeService, "handleEpisodeWorkspaceOperationsAsync")
          .mockResolvedValue([] as never);
        jest
          .spyOn(kind.episodeService, "changeEpisodeState")
          .mockResolvedValue(undefined as never);
        jest
          .spyOn(kind.ownerEngine, "applyRulesToEpisode")
          .mockResolvedValue(undefined as never);
        jest
          .spyOn(kind.labelEngine, "applyRulesToEpisode")
          .mockResolvedValue(undefined as never);
        jest
          .spyOn(kind.onCallEngine, "applyRulesToEpisode")
          .mockResolvedValue(undefined as never);
        jest
          .spyOn(kind.episodeService, "executeEpisodeOnCallDutyPoliciesAsync")
          .mockResolvedValue(undefined as never);
      }
      jest
        .spyOn(
          WorkspaceNotificationRuleService,
          "sendWorkspaceMarkdownNotification",
        )
        .mockResolvedValue(undefined as never);

      // The chain's last step: what waited for "Episode Created" goes out.
      const postHeld: (record: WorkspaceRecord) => Promise<void> =
        WorkspaceCreatedMessageFirst.postHeld.bind(
          WorkspaceCreatedMessageFirst,
        );
      jest
        .spyOn(WorkspaceCreatedMessageFirst, "postHeld")
        .mockImplementation(async (record: WorkspaceRecord): Promise<void> => {
          await postHeld(record);

          const episodeId: string | undefined = (
            record.incidentEpisodeId || record.alertEpisodeId
          )?.toString();

          if (episodeId) {
            void chainEndOf(episodeId);
            chainsEnded.get(episodeId)!();
          }
        });
    });

    /*
     * Deleting a project checks every table that can name one - hundreds of
     * foreign keys - which takes most of a minute on a migrated database,
     * more than a hook is given by default.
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
     * A project of the kind's with one state, its created state - or, with
     * `hasCreatedState` false, a project whose one state is not: no episode
     * can start anywhere there.
     */
    async function seed(
      kind: Kind,
      shape: RuleShape,
      hasCreatedState: boolean = true,
    ): Promise<Seeded> {
      const k: string = kind.name;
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
        `INSERT INTO "${k}State" ("_id","projectId","name","color","order","isCreatedState","version"${stateSlugColumn}) VALUES ($1,$2,'Created','#fff',1,$3,1${stateSlugValue})`,
        [stateId, projectId, hasCreatedState],
      );

      const severityId: string = ObjectID.generate().toString();
      await database.query(
        `INSERT INTO "${k}Severity" ("_id","projectId","name","slug","color","order","version") VALUES ($1,$2,'Critical',$3,'#f00',1,1)`,
        [severityId, projectId, `s${severityId}`],
      );

      const ruleId: string = ObjectID.generate().toString();
      await database.query(
        `INSERT INTO "${k}GroupingRule" ("_id","projectId","name","version") VALUES ($1,$2,'Checkout',1)`,
        [ruleId, projectId],
      );

      const rule: GroupingRule = kind.newRule({
        id: new ObjectID(ruleId),
        projectId: new ObjectID(projectId),
        shape: shape,
      });
      rulesByProject.set(projectId, [rule]);

      return {
        projectId: new ObjectID(projectId),
        stateId: new ObjectID(stateId),
        severityId: new ObjectID(severityId),
        rule: rule,
      };
    }

    // Each record's number, as the project's counter would have given it.
    let nextNumber: number = 100;

    // A record of the project, stored and as its create hands it to grouping.
    async function insertRecord(
      kind: Kind,
      seeded: Seeded,
      data: { title: string; description: string },
    ): Promise<GroupedRecord> {
      const k: string = kind.name;
      const lower: string = k.toLowerCase();
      const recordId: string = ObjectID.generate().toString();
      const slugColumn: string = k === "Incident" ? `,"slug"` : "";
      const slugValue: string = k === "Incident" ? `,'s${recordId}'` : "";
      nextNumber++;
      await database.query(
        `INSERT INTO "${k}" ("_id","projectId","title","description","current${k}StateId","${lower}SeverityId","isPrivate","${lower}Number","${lower}NumberWithPrefix","version"${slugColumn}) VALUES ($1,$2,$3,$4,$5,$6,false,$7,$8,1${slugValue})`,
        [
          recordId,
          seeded.projectId.toString(),
          data.title,
          data.description,
          seeded.stateId.toString(),
          seeded.severityId.toString(),
          nextNumber,
          `#${nextNumber}`,
        ],
      );

      return kind.newRecord({
        id: new ObjectID(recordId),
        projectId: seeded.projectId,
        stateId: seeded.stateId,
        severityId: seeded.severityId,
        title: data.title,
        description: data.description,
      });
    }

    // Groups the record as its create does, and waits for a new episode's chain.
    async function group(
      kind: Kind,
      record: GroupedRecord,
    ): Promise<GroupingResult> {
      const result: GroupingResult = await kind.process(record);

      if (result.isNewEpisode && result.episodeId) {
        await chainEndOf(result.episodeId.toString());
      }

      return result;
    }

    async function episodeOf(
      kind: Kind,
      episodeId: ObjectID,
    ): Promise<StoredEpisode> {
      const rows: Array<StoredEpisode> = await database.query(
        `SELECT "title", "description", "titleTemplate", "descriptionTemplate", "groupingKey", "episodeNumber", "${kind.countColumn}" AS "count", "${kind.ruleIdColumn}" AS "ruleId" FROM "${kind.name}Episode" WHERE "_id" = $1`,
        [episodeId.toString()],
      );

      expect(rows).toHaveLength(1);
      return rows[0]!;
    }

    async function episodeIdOfRecord(
      kind: Kind,
      record: GroupedRecord,
    ): Promise<string | null> {
      const rows: Array<{ episodeId: string | null }> = await database.query(
        `SELECT "${kind.episodeIdKey}" AS "episodeId" FROM "${kind.name}" WHERE "_id" = $1`,
        [record.id!.toString()],
      );

      return rows[0]?.episodeId || null;
    }

    async function episodeNumbersTaken(
      kind: Kind,
      seeded: Seeded,
    ): Promise<number> {
      const rows: Array<{ counter: number }> = await database.query(
        `SELECT "${kind.counterColumn}" AS "counter" FROM "Project" WHERE "_id" = $1`,
        [seeded.projectId.toString()],
      );

      return Number(rows[0]?.counter || 0);
    }

    async function episodesOfProject(
      kind: Kind,
      seeded: Seeded,
    ): Promise<number> {
      const rows: Array<{ count: string }> = await database.query(
        `SELECT COUNT(*) AS "count" FROM "${kind.name}Episode" WHERE "projectId" = $1`,
        [seeded.projectId.toString()],
      );

      return Number(rows[0]?.count || 0);
    }

    // The record's feed entries of one type, as stored.
    async function feedEntriesOf(
      kind: Kind,
      record: GroupedRecord,
      eventType: string,
    ): Promise<Array<{ markdown: string; color: string | null }>> {
      const lower: string = kind.name.toLowerCase();

      return await database.query(
        `SELECT "feedInfoInMarkdown" AS "markdown", "displayColor" AS "color" FROM "${kind.name}Feed" WHERE "${lower}Id" = $1 AND "${lower}FeedEventType" = $2`,
        [record.id!.toString(), eventType],
      );
    }

    describe.each(KINDS)("$name grouping rules", (kind: Kind) => {
      test.each([
        { label: "set", time: TIME_SETTINGS_ON },
        { label: "not set", time: TIME_SETTINGS_OFF },
      ])(
        "REGRESSION (#12125): a description template of the description opens the episode for a long Markdown description, whole, with one number - time window, reopen window and resolve delay $label",
        async ({ time }: { time: TimeSettings }) => {
          expect(MARKDOWN_DESCRIPTION.length).toBeGreaterThan(
            ColumnLength.LongText,
          );

          const seeded: Seeded = await seed(kind, {
            descriptionTemplate: kind.descriptionVariable,
            time: time,
          });
          const record: GroupedRecord = await insertRecord(kind, seeded, {
            title: TITLE,
            description: MARKDOWN_DESCRIPTION,
          });

          const result: GroupingResult = await group(kind, record);

          expect(result.grouped).toBe(true);
          expect(result.isNewEpisode).toBe(true);
          expect(await episodeIdOfRecord(kind, record)).toBe(
            result.episodeId!.toString(),
          );

          const episode: StoredEpisode = await episodeOf(
            kind,
            result.episodeId!,
          );
          expect(episode.description).toBe(MARKDOWN_DESCRIPTION);
          expect(episode.descriptionTemplate).toBe(MARKDOWN_DESCRIPTION);
          expect(episode.count).toBe(1);
          expect(episode.ruleId).toBe(seeded.rule.id!.toString());

          // One number taken, and it is the episode's.
          expect(await episodeNumbersTaken(kind, seeded)).toBe(1);
          expect(episode.episodeNumber).toBe(1);
        },
      );

      test("the same rule without a description template opens its episode as it always did", async () => {
        const seeded: Seeded = await seed(kind, { time: TIME_SETTINGS_ON });
        const record: GroupedRecord = await insertRecord(kind, seeded, {
          title: TITLE,
          description: MARKDOWN_DESCRIPTION,
        });

        const result: GroupingResult = await group(kind, record);

        expect(result.grouped).toBe(true);
        expect(result.isNewEpisode).toBe(true);

        const episode: StoredEpisode = await episodeOf(kind, result.episodeId!);
        expect(episode.description).toBeNull();
        expect(episode.descriptionTemplate).toBeNull();
        expect(await episodeNumbersTaken(kind, seeded)).toBe(1);
      });

      test("a title template filled in with a title as long as a title holds opens the episode, its title cut to fit - and it still fits once another joins", async () => {
        const seeded: Seeded = await seed(kind, {
          titleTemplate: `${kind.titleVariable} (${kind.countVariable})`,
          time: TIME_SETTINGS_OFF,
        });
        const first: GroupedRecord = await insertRecord(kind, seeded, {
          title: LONGEST_TITLE,
          description: "First",
        });

        const opened: GroupingResult = await group(kind, first);

        expect(opened.grouped).toBe(true);
        expect(opened.isNewEpisode).toBe(true);

        const episode: StoredEpisode = await episodeOf(kind, opened.episodeId!);
        expect(episode.title.length).toBeLessThanOrEqual(ColumnLength.LongText);
        expect(episode.title.length).toBeGreaterThan(
          ColumnLength.LongText - 10,
        );
        expect(episode.title.endsWith("…")).toBe(true);
        expect(
          LONGEST_TITLE.startsWith(episode.title.slice(0, -1).trimEnd()),
        ).toBe(true);
        // The template is kept whole: only the title it writes is cut.
        expect(episode.titleTemplate).toBe(
          `${LONGEST_TITLE} (${kind.countVariable})`,
        );

        const second: GroupedRecord = await insertRecord(kind, seeded, {
          title: TITLE,
          description: "Second",
        });

        const joined: GroupingResult = await group(kind, second);

        expect(joined.grouped).toBe(true);
        expect(joined.isNewEpisode).toBe(false);
        expect(joined.episodeId!.toString()).toBe(opened.episodeId!.toString());

        const written: StoredEpisode = await episodeOf(kind, opened.episodeId!);
        expect(written.count).toBe(2);
        expect(written.title).toBe(episode.title);
        expect(await episodeNumbersTaken(kind, seeded)).toBe(1);
      });

      test("a rule that groups by a title longer than a key holds opens one episode, and the next record of the group joins it", async () => {
        const seeded: Seeded = await seed(kind, {
          groupByTitle: true,
          groupBySeverity: true,
          time: TIME_SETTINGS_ON,
        });
        const first: GroupedRecord = await insertRecord(kind, seeded, {
          title: LONGEST_TITLE,
          description: "First",
        });

        const opened: GroupingResult = await group(kind, first);

        expect(opened.grouped).toBe(true);
        expect(opened.isNewEpisode).toBe(true);

        const episode: StoredEpisode = await episodeOf(kind, opened.episodeId!);
        expect(episode.groupingKey).not.toBeNull();
        expect(episode.groupingKey!.length).toBeLessThanOrEqual(
          ColumnLength.LongText,
        );

        const second: GroupedRecord = await insertRecord(kind, seeded, {
          title: LONGEST_TITLE,
          description: "Second",
        });

        const joined: GroupingResult = await group(kind, second);

        expect(joined.grouped).toBe(true);
        expect(joined.isNewEpisode).toBe(false);
        expect(joined.episodeId!.toString()).toBe(opened.episodeId!.toString());
        expect(await episodesOfProject(kind, seeded)).toBe(1);
        expect(await episodeNumbersTaken(kind, seeded)).toBe(1);
      });

      /*
       * A rule that cannot open its episode all the same - here, in a project
       * with no state an episode can start in - says so on the record's
       * feed, with why, instead of only in the log.
       */
      test("an episode the rule cannot open all the same is said so on the record's feed, with why", async () => {
        const seeded: Seeded = await seed(
          kind,
          {
            descriptionTemplate: kind.descriptionVariable,
            time: TIME_SETTINGS_ON,
          },
          false,
        );
        const record: GroupedRecord = await insertRecord(kind, seeded, {
          title: TITLE,
          description: MARKDOWN_DESCRIPTION,
        });

        const result: GroupingResult = await group(kind, record);

        expect(result.grouped).toBe(false);
        expect(await episodeIdOfRecord(kind, record)).toBeNull();
        expect(await episodesOfProject(kind, seeded)).toBe(0);
        // Refused before its number was taken.
        expect(await episodeNumbersTaken(kind, seeded)).toBe(0);

        const entries: Array<{ markdown: string; color: string | null }> =
          await feedEntriesOf(kind, record, "EpisodeNotOpened");

        expect(entries).toHaveLength(1);

        const noun: string = kind.name.toLowerCase();
        expect(entries[0]!.markdown).toBe(
          `⚠️ The **Checkout** grouping rule matched this ${noun} but could not open an episode for it, so the ${noun} is in no episode. You can add it to one from the ${noun}s list.\n\nCreated ${noun} state not found for this project. Please add created ${noun} state from settings.`,
        );
      });
    });
  },
);
