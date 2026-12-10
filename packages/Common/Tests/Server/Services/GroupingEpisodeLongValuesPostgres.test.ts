import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisodeMember from "../../../Models/DatabaseModels/AlertEpisodeMember";
import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import DatabaseBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisodeMember from "../../../Models/DatabaseModels/IncidentEpisodeMember";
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
import AlertEpisodeMemberService from "../../../Server/Services/AlertEpisodeMemberService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertGroupingEngineService, {
  GroupingResult,
} from "../../../Server/Services/AlertGroupingEngineService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import IncidentEpisodeLabelRuleEngineService from "../../../Server/Services/IncidentEpisodeLabelRuleEngineService";
import IncidentEpisodeOnCallRuleEngineService from "../../../Server/Services/IncidentEpisodeOnCallRuleEngineService";
import IncidentEpisodeOwnerRuleEngineService from "../../../Server/Services/IncidentEpisodeOwnerRuleEngineService";
import IncidentEpisodeMemberService from "../../../Server/Services/IncidentEpisodeMemberService";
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
 *     why, and uses no number;
 *   - a rule that waits for more records, whose oldest waiting record went
 *     into another episode before the rule added it - in a project that
 *     allows a record in only one - names the episode it opens after the
 *     records that joined it, makes it as severe as theirs, and keeps that
 *     name as the next one joins (#13624);
 *   - and a record put in that episode on its own, once the rename has read
 *     the records it holds, keeps the episode at its own severity (#13647)
 *     and at its real count in its title and description (#13665).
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
  // How many matching records it waits for before it opens an episode.
  waitFor?: number | undefined;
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
  // A record put in an episode on its own: the member's own create (#13647).
  memberService: AnyService;
  memberModel: { new (): DatabaseBaseModel };
  recordIdKey: "incidentId" | "alertId";
  ownerEngine: AnyService;
  labelEngine: AnyService;
  onCallEngine: AnyService;
  counterColumn: "incidentEpisodeCounter" | "alertEpisodeCounter";
  countColumn: "incidentCount" | "alertCount";
  ruleIdColumn: "incidentGroupingRuleId" | "alertGroupingRuleId";
  episodeIdKey: "incidentEpisodeId" | "alertEpisodeId";
  // The engine's read of the records waiting for their rule to open one.
  waitingMethod:
    | "findIncidentsWaitingForEpisode"
    | "findAlertsWaitingForEpisode";
  // The project's switch that allows a record in only one episode.
  oneEpisodeColumn: "limitIncidentsToOneEpisode" | "limitAlertsToOneEpisode";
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
    memberService: IncidentEpisodeMemberService as unknown as AnyService,
    memberModel: IncidentEpisodeMember,
    recordIdKey: "incidentId",
    ownerEngine: IncidentEpisodeOwnerRuleEngineService as unknown as AnyService,
    labelEngine: IncidentEpisodeLabelRuleEngineService as unknown as AnyService,
    onCallEngine:
      IncidentEpisodeOnCallRuleEngineService as unknown as AnyService,
    counterColumn: "incidentEpisodeCounter",
    countColumn: "incidentCount",
    ruleIdColumn: "incidentGroupingRuleId",
    episodeIdKey: "incidentEpisodeId",
    waitingMethod: "findIncidentsWaitingForEpisode",
    oneEpisodeColumn: "limitIncidentsToOneEpisode",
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
      if (data.shape.waitFor !== undefined) {
        rule.enableMinimumIncidentCount = true;
        rule.minimumIncidentCount = data.shape.waitFor;
      }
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
    memberService: AlertEpisodeMemberService as unknown as AnyService,
    memberModel: AlertEpisodeMember,
    recordIdKey: "alertId",
    ownerEngine: AlertEpisodeOwnerRuleEngineService as unknown as AnyService,
    labelEngine: AlertEpisodeLabelRuleEngineService as unknown as AnyService,
    onCallEngine: AlertEpisodeOnCallRuleEngineService as unknown as AnyService,
    counterColumn: "alertEpisodeCounter",
    countColumn: "alertCount",
    ruleIdColumn: "alertGroupingRuleId",
    episodeIdKey: "alertEpisodeId",
    waitingMethod: "findAlertsWaitingForEpisode",
    oneEpisodeColumn: "limitAlertsToOneEpisode",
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
      if (data.shape.waitFor !== undefined) {
        rule.enableMinimumAlertCount = true;
        rule.minimumAlertCount = data.shape.waitFor;
      }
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

    /*
     * A record of the project, stored and as its create hands it to
     * grouping: of the project's Critical severity unless another is given.
     */
    async function insertRecord(
      kind: Kind,
      seeded: Seeded,
      data: { title: string; description: string; severityId?: ObjectID },
    ): Promise<GroupedRecord> {
      const k: string = kind.name;
      const lower: string = k.toLowerCase();
      const recordId: string = ObjectID.generate().toString();
      const severityId: ObjectID = data.severityId || seeded.severityId;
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
          severityId.toString(),
          nextNumber,
          `#${nextNumber}`,
        ],
      );

      return kind.newRecord({
        id: new ObjectID(recordId),
        projectId: seeded.projectId,
        stateId: seeded.stateId,
        severityId: severityId,
        title: data.title,
        description: data.description,
      });
    }

    // A severity of the project's, less severe than Critical.
    async function insertSeverity(
      kind: Kind,
      seeded: Seeded,
      data: { name: string; order: number },
    ): Promise<ObjectID> {
      const severityId: string = ObjectID.generate().toString();

      await database.query(
        `INSERT INTO "${kind.name}Severity" ("_id","projectId","name","slug","color","order","version") VALUES ($1,$2,$3,$4,'#ff0',$5,1)`,
        [
          severityId,
          seeded.projectId.toString(),
          data.name,
          `s${severityId}`,
          data.order,
        ],
      );

      return new ObjectID(severityId);
    }

    /*
     * The record put in an episode of the project's other than the rule's,
     * by a person: the episode, and the record's first membership in it, as
     * the member's create writes it in a project that allows a record in
     * only one episode.
     */
    async function putInAnotherEpisode(
      kind: Kind,
      seeded: Seeded,
      record: GroupedRecord,
    ): Promise<string> {
      const k: string = kind.name;
      const lower: string = k.toLowerCase();
      const episodeId: string = ObjectID.generate().toString();

      await database.query(
        `INSERT INTO "${k}Episode" ("_id","projectId","title","current${k}StateId","isManuallyCreated","version") VALUES ($1,$2,'Picked by hand',$3,true,1)`,
        [episodeId, seeded.projectId.toString(), seeded.stateId.toString()],
      );
      await database.query(
        `INSERT INTO "${k}EpisodeMember" ("_id","projectId","${lower}EpisodeId","${lower}Id","addedBy","isFirstMembership","version") VALUES ($1,$2,$3,$4,'manual',true,1)`,
        [
          ObjectID.generate().toString(),
          seeded.projectId.toString(),
          episodeId,
          record.id!.toString(),
        ],
      );

      return episodeId;
    }

    // The records in an episode, as its member rows hold them.
    async function recordIdsInEpisode(
      kind: Kind,
      episodeId: ObjectID,
    ): Promise<Array<string>> {
      const lower: string = kind.name.toLowerCase();
      const rows: Array<{ recordId: string }> = await database.query(
        `SELECT "${lower}Id" AS "recordId" FROM "${kind.name}EpisodeMember" WHERE "${lower}EpisodeId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt"`,
        [episodeId.toString()],
      );

      return rows.map((row: { recordId: string }): string => {
        return row.recordId;
      });
    }

    async function severityIdOfEpisode(
      kind: Kind,
      episodeId: ObjectID,
    ): Promise<string | null> {
      const lower: string = kind.name.toLowerCase();
      const rows: Array<{ severityId: string | null }> = await database.query(
        `SELECT "${lower}SeverityId" AS "severityId" FROM "${kind.name}Episode" WHERE "_id" = $1`,
        [episodeId.toString()],
      );

      return rows[0]?.severityId || null;
    }

    /*
     * The record put in an episode on its own, as a person puts one in
     * through the API: the member's own create, every hook real - it counts
     * the record, and raises the episode's severity to its own when that is
     * the more severe (#13623).
     */
    async function addOnItsOwn(
      kind: Kind,
      seeded: Seeded,
      episodeId: ObjectID,
      record: GroupedRecord,
    ): Promise<void> {
      const member: DatabaseBaseModel = new kind.memberModel();
      member.setColumnValue("projectId", seeded.projectId);
      member.setColumnValue(kind.episodeIdKey, episodeId);
      member.setColumnValue(kind.recordIdKey, record.id!);

      await kind.memberService["create"]!({
        data: member,
        props: {
          isRoot: true,
        },
      });
    }

    // An incident episode's "severity changed" entries, as stored.
    async function severityChangedEntriesOf(
      kind: Kind,
      episodeId: ObjectID,
    ): Promise<Array<string>> {
      if (kind.name !== "Incident") {
        return [];
      }

      const rows: Array<{ markdown: string }> = await database.query(
        `SELECT "feedInfoInMarkdown" AS "markdown" FROM "IncidentEpisodeFeed" WHERE "incidentEpisodeId" = $1 AND "incidentEpisodeFeedEventType" = 'SeverityChanged' ORDER BY "createdAt"`,
        [episodeId.toString()],
      );

      return rows.map((row: { markdown: string }): string => {
        return row.markdown;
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

      /*
       * A RULE THAT WAITS, WHOSE OLDEST WAITING RECORD ANOTHER EPISODE TOOK
       * MEANWHILE (#13624). In a project that allows a record in only one
       * episode, a person puts the oldest record that waited in an episode
       * of their own once the rule has read the records that waited, and the
       * rule's add of it is refused. The episode it opens is named after,
       * and as severe as, the records that did join it - written to the real
       * columns through the episode's own update - and keeps that name as the
       * next record joins it.
       */
      test("REGRESSION (#13624): a rule that waits, whose oldest waiting record went into another episode meanwhile, names the episode after the records that joined it, makes it as severe as theirs, and keeps that name as the next joins", async () => {
        const seeded: Seeded = await seed(kind, {
          titleTemplate: `${kind.titleVariable} (${kind.countVariable})`,
          descriptionTemplate: kind.descriptionVariable,
          waitFor: 3,
          time: TIME_SETTINGS_OFF,
        });
        const minorSeverityId: ObjectID = await insertSeverity(kind, seeded, {
          name: "Minor",
          order: 3,
        });

        await database.query(
          `UPDATE "Project" SET "${kind.oneEpisodeColumn}" = true WHERE "_id" = $1`,
          [seeded.projectId.toString()],
        );

        // The oldest waits, Critical; the next waits too, Minor.
        const oldest: GroupedRecord = await insertRecord(kind, seeded, {
          title: "Checkout is down",
          description: "First",
        });
        expect((await group(kind, oldest)).isWaitingForMore).toBe(true);

        const older: GroupedRecord = await insertRecord(kind, seeded, {
          title: "Checkout is slow",
          description: "Second",
          severityId: minorSeverityId,
        });
        expect((await group(kind, older)).isWaitingForMore).toBe(true);

        // A person takes the oldest once the rule has read the ones that waited.
        const readWaiting: AnyFunction = kind.engine[kind.waitingMethod]!.bind(
          kind.engine,
        );
        let otherEpisodeId: string | null = null;
        const waitingRead: jest.Spied<AnyFunction> = jest
          .spyOn(kind.engine, kind.waitingMethod)
          .mockImplementation(
            async (...args: Array<any>): Promise<Array<GroupedRecord>> => {
              const waiting: Array<GroupedRecord> = await readWaiting(...args);

              otherEpisodeId = await putInAnotherEpisode(kind, seeded, oldest);

              return waiting;
            },
          );

        try {
          const newest: GroupedRecord = await insertRecord(kind, seeded, {
            title: "Checkout is flaky",
            description: "Third",
            severityId: minorSeverityId,
          });

          const opened: GroupingResult = await group(kind, newest);

          expect(opened.grouped).toBe(true);
          expect(opened.isNewEpisode).toBe(true);
          expect(otherEpisodeId).not.toBeNull();

          expect(await recordIdsInEpisode(kind, opened.episodeId!)).toEqual([
            older.id!.toString(),
            newest.id!.toString(),
          ]);
          // The oldest stays where the person put it.
          expect(
            await recordIdsInEpisode(kind, new ObjectID(otherEpisodeId!)),
          ).toEqual([oldest.id!.toString()]);

          // Named after the oldest that joined, not "Checkout is down", nor Critical.
          const episode: StoredEpisode = await episodeOf(
            kind,
            opened.episodeId!,
          );
          expect(episode.title).toBe("Checkout is slow (2)");
          expect(episode.titleTemplate).toBe(
            `Checkout is slow (${kind.countVariable})`,
          );
          expect(episode.description).toBe("Second");
          expect(episode.descriptionTemplate).toBe("Second");
          expect(episode.count).toBe(2);
          expect(await severityIdOfEpisode(kind, opened.episodeId!)).toBe(
            minorSeverityId.toString(),
          );

          waitingRead.mockRestore();

          // The next record of the group joins it, and its name follows the count.
          const later: GroupedRecord = await insertRecord(kind, seeded, {
            title: "Checkout is still flaky",
            description: "Fourth",
            severityId: minorSeverityId,
          });

          const joined: GroupingResult = await group(kind, later);

          expect(joined.grouped).toBe(true);
          expect(joined.isNewEpisode).toBe(false);
          expect(joined.episodeId!.toString()).toBe(
            opened.episodeId!.toString(),
          );

          const written: StoredEpisode = await episodeOf(
            kind,
            opened.episodeId!,
          );
          expect(written.title).toBe("Checkout is slow (3)");
          expect(written.count).toBe(3);
          expect(await severityIdOfEpisode(kind, opened.episodeId!)).toBe(
            minorSeverityId.toString(),
          );
        } finally {
          waitingRead.mockRestore();
        }
      });

      /*
       * A RECORD PUT IN THE NEW EPISODE ON ITS OWN AS THE RULE NAMES IT KEEPS
       * THE EPISODE AT ITS SEVERITY (#13647). As above, the rule opens the
       * episode with the oldest record that waited - Critical - which a
       * person then put in another episode, so the rule names it after the
       * Minor ones that joined and writes it Minor. Once that rename has read
       * the records the episode holds, and before its write, a person puts a
       * Critical record in the episode through the member's own create: it
       * counts it, and compares its severity with the episode's - Critical,
       * as it was opened - and raises nothing. The rename's write then left
       * the episode Minor, holding a Critical record. Once it is in, the
       * episode is raised again to the records it holds: Critical.
       */
      test("REGRESSION (#13647): a record put in the new episode on its own once the rule's rename read the records it holds keeps the episode at its severity", async () => {
        const seeded: Seeded = await seed(kind, {
          titleTemplate: `${kind.titleVariable} (${kind.countVariable})`,
          descriptionTemplate: kind.descriptionVariable,
          waitFor: 3,
          time: TIME_SETTINGS_OFF,
        });
        const minorSeverityId: ObjectID = await insertSeverity(kind, seeded, {
          name: "Minor",
          order: 3,
        });

        await database.query(
          `UPDATE "Project" SET "${kind.oneEpisodeColumn}" = true WHERE "_id" = $1`,
          [seeded.projectId.toString()],
        );

        // The oldest waits, Critical; the next waits too, Minor.
        const oldest: GroupedRecord = await insertRecord(kind, seeded, {
          title: "Checkout is down",
          description: "First",
        });
        expect((await group(kind, oldest)).isWaitingForMore).toBe(true);

        const older: GroupedRecord = await insertRecord(kind, seeded, {
          title: "Checkout is slow",
          description: "Second",
          severityId: minorSeverityId,
        });
        expect((await group(kind, older)).isWaitingForMore).toBe(true);

        // Critical, in no episode: the one a person puts in the new episode.
        const byHand: GroupedRecord = await insertRecord(kind, seeded, {
          title: "Orders are not saved",
          description: "By hand",
        });

        // A person takes the oldest once the rule has read the ones that waited.
        const readWaiting: AnyFunction = kind.engine[kind.waitingMethod]!.bind(
          kind.engine,
        );
        const waitingRead: jest.Spied<AnyFunction> = jest
          .spyOn(kind.engine, kind.waitingMethod)
          .mockImplementation(
            async (...args: Array<any>): Promise<Array<GroupedRecord>> => {
              const waiting: Array<GroupedRecord> = await readWaiting(...args);

              await putInAnotherEpisode(kind, seeded, oldest);

              return waiting;
            },
          );

        // And puts byHand in the new episode as the rename's write lands.
        const writeById: AnyFunction = kind.episodeService[
          "updateOneById"
        ]!.bind(kind.episodeService);
        let isPutInByHand: boolean = false;
        const renameWrite: jest.Spied<AnyFunction> = jest
          .spyOn(kind.episodeService, "updateOneById")
          .mockImplementation(
            async (update: {
              id: ObjectID;
              data: Record<string, unknown>;
            }): Promise<number> => {
              if (
                !isPutInByHand &&
                Object.prototype.hasOwnProperty.call(update.data, "title")
              ) {
                isPutInByHand = true;
                await addOnItsOwn(kind, seeded, update.id, byHand);
              }

              return await writeById(update);
            },
          );

        try {
          const newest: GroupedRecord = await insertRecord(kind, seeded, {
            title: "Checkout is flaky",
            description: "Third",
            severityId: minorSeverityId,
          });

          const opened: GroupingResult = await group(kind, newest);

          expect(opened.grouped).toBe(true);
          expect(opened.isNewEpisode).toBe(true);
          expect(isPutInByHand).toBe(true);

          expect(await recordIdsInEpisode(kind, opened.episodeId!)).toEqual([
            older.id!.toString(),
            newest.id!.toString(),
            byHand.id!.toString(),
          ]);

          // Critical, for the record put in by hand: not Minor, as the rename read them.
          expect(await severityIdOfEpisode(kind, opened.episodeId!)).toBe(
            seeded.severityId.toString(),
          );
          expect(
            await severityChangedEntriesOf(kind, opened.episodeId!),
          ).toEqual(
            kind.name === "Incident"
              ? ["Episode severity changed to **Critical**"]
              : [],
          );

          // Title reflects all 3 records in the episode, not the stale 2 read before rename (#13665).
          const episode: StoredEpisode = await episodeOf(
            kind,
            opened.episodeId!,
          );
          expect(episode.count).toBe(3);
          expect(episode.title).toBe("Checkout is slow (3)");
          expect(episode.titleTemplate).toBe(
            `Checkout is slow (${kind.countVariable})`,
          );
          expect(episode.description).toBe("Second");
        } finally {
          waitingRead.mockRestore();
          renameWrite.mockRestore();
        }
      });

      /*
       * MULTIPLE STANDALONE JOINS MID-RENAME AND MID-REFRESH (#13665). One
       * record joins on its own just before the rename's updateOneById, and
       * a second joins on its own right before the post-rename refresh's
       * compare-and-set lands: Postgres rejects the first CAS at count 3
       * because the count moved to 4, the refresh retries, and both title
       * and description settle accurately at (4).
       */
      test("REGRESSION (#13665): concurrent standalone joins mid-rename and mid-refresh retry CAS on Postgres and leave title and description at the real count", async () => {
        const seeded: Seeded = await seed(kind, {
          titleTemplate: `${kind.titleVariable} (${kind.countVariable})`,
          descriptionTemplate: `${kind.descriptionVariable} (${kind.countVariable})`,
          waitFor: 3,
          time: TIME_SETTINGS_OFF,
        });
        const minorSeverityId: ObjectID = await insertSeverity(kind, seeded, {
          name: "Minor",
          order: 3,
        });

        await database.query(
          `UPDATE "Project" SET "${kind.oneEpisodeColumn}" = true WHERE "_id" = $1`,
          [seeded.projectId.toString()],
        );

        const oldest: GroupedRecord = await insertRecord(kind, seeded, {
          title: "Checkout is down",
          description: "First",
        });
        expect((await group(kind, oldest)).isWaitingForMore).toBe(true);

        const older: GroupedRecord = await insertRecord(kind, seeded, {
          title: "Checkout is slow",
          description: "Second",
          severityId: minorSeverityId,
        });
        expect((await group(kind, older)).isWaitingForMore).toBe(true);

        const byHandFirst: GroupedRecord = await insertRecord(kind, seeded, {
          title: "Orders lag",
          description: "By hand 1",
          severityId: minorSeverityId,
        });
        const byHandSecond: GroupedRecord = await insertRecord(kind, seeded, {
          title: "Orders lag more",
          description: "By hand 2",
          severityId: minorSeverityId,
        });

        const readWaiting: AnyFunction = kind.engine[kind.waitingMethod]!.bind(
          kind.engine,
        );
        const waitingRead: jest.Spied<AnyFunction> = jest
          .spyOn(kind.engine, kind.waitingMethod)
          .mockImplementation(
            async (...args: Array<any>): Promise<Array<GroupedRecord>> => {
              const waiting: Array<GroupedRecord> = await readWaiting(...args);

              await putInAnotherEpisode(kind, seeded, oldest);

              return waiting;
            },
          );

        const writeById: AnyFunction = kind.episodeService[
          "updateOneById"
        ]!.bind(kind.episodeService);
        let isFirstPutIn: boolean = false;
        const renameWrite: jest.Spied<AnyFunction> = jest
          .spyOn(kind.episodeService, "updateOneById")
          .mockImplementation(
            async (update: {
              id: ObjectID;
              data: Record<string, unknown>;
            }): Promise<number> => {
              if (
                !isFirstPutIn &&
                Object.prototype.hasOwnProperty.call(update.data, "title")
              ) {
                isFirstPutIn = true;
                await addOnItsOwn(kind, seeded, update.id, byHandFirst);
              }

              return await writeById(update);
            },
          );

        const realCas: AnyFunction = kind.episodeService[
          "compareAndSetColumnsByIdWithoutHooks"
        ]!.bind(kind.episodeService);
        let isSecondPutIn: boolean = false;
        const secondAdd: { promise?: Promise<void>; release?: () => void } = {};
        let resolveSecondAddCasReached: (() => void) | null = null;
        const secondAddCasReached: Promise<void> = new Promise<void>(
          (resolve: () => void) => {
            resolveSecondAddCasReached = resolve;
          },
        );
        let isHoldingSecondAddCas: boolean = false;
        let staleCount3CasLanded: boolean | undefined = undefined;
        let retryCount4CasLanded: boolean | undefined = undefined;

        const casSpy: jest.Spied<AnyFunction> = jest
          .spyOn(kind.episodeService, "compareAndSetColumnsByIdWithoutHooks")
          .mockImplementation(
            async (input: {
              id: ObjectID;
              data: Record<string, unknown>;
              expectedData: Record<string, unknown>;
            }): Promise<boolean> => {
              const isNewTemplate: boolean =
                typeof input.expectedData["titleTemplate"] === "string" &&
                input.expectedData["titleTemplate"].startsWith(
                  "Checkout is slow",
                );

              if (
                isFirstPutIn &&
                isNewTemplate &&
                input.expectedData[kind.countColumn] === 3 &&
                !isSecondPutIn
              ) {
                isSecondPutIn = true;
                /*
                 * Start byHandSecond's real member create so its count
                 * increment advances the row from 3 to 4 while its own text
                 * CAS pauses - forcing attempt 1's CAS at count 3 to miss on
                 * Postgres and attempt 2's CAS at count 4 to land.
                 */
                secondAdd.promise = addOnItsOwn(
                  kind,
                  seeded,
                  input.id,
                  byHandSecond,
                );
                await secondAddCasReached;

                const landed: boolean = await realCas(input);
                staleCount3CasLanded = landed;
                return landed;
              }

              if (
                isSecondPutIn &&
                isNewTemplate &&
                input.expectedData[kind.countColumn] === 4 &&
                !isHoldingSecondAddCas
              ) {
                isHoldingSecondAddCas = true;
                resolveSecondAddCasReached!();
                await new Promise<void>((resume: () => void) => {
                  secondAdd.release = resume;
                });

                return await realCas(input);
              }

              const landed: boolean = await realCas(input);

              if (
                isHoldingSecondAddCas &&
                isNewTemplate &&
                input.expectedData[kind.countColumn] === 4 &&
                retryCount4CasLanded === undefined
              ) {
                retryCount4CasLanded = landed;
              }

              return landed;
            },
          );

        try {
          const newest: GroupedRecord = await insertRecord(kind, seeded, {
            title: "Checkout is flaky",
            description: "Third",
            severityId: minorSeverityId,
          });

          const opened: GroupingResult = await group(kind, newest);

          expect(opened.grouped).toBe(true);
          expect(opened.isNewEpisode).toBe(true);
          expect(isFirstPutIn).toBe(true);
          expect(isSecondPutIn).toBe(true);
          // Postgres rejected attempt 1 at count 3 and landed attempt 2 at count 4.
          expect(staleCount3CasLanded).toBe(false);
          expect(retryCount4CasLanded).toBe(true);

          // Release byHandSecond's paused CAS and confirm the final row stays at (4).
          expect(secondAdd.release).toBeDefined();
          secondAdd.release!();
          expect(secondAdd.promise).toBeDefined();
          await secondAdd.promise!;

          expect(await recordIdsInEpisode(kind, opened.episodeId!)).toEqual([
            older.id!.toString(),
            newest.id!.toString(),
            byHandFirst.id!.toString(),
            byHandSecond.id!.toString(),
          ]);

          const episode: StoredEpisode = await episodeOf(
            kind,
            opened.episodeId!,
          );
          expect(episode.count).toBe(4);
          expect(episode.title).toBe("Checkout is slow (4)");
          expect(episode.description).toBe("Second (4)");
          expect(episode.titleTemplate).toBe(
            `Checkout is slow (${kind.countVariable})`,
          );
          expect(episode.descriptionTemplate).toBe(
            `Second (${kind.countVariable})`,
          );
        } finally {
          if (secondAdd.release) {
            secondAdd.release();
          }
          waitingRead.mockRestore();
          renameWrite.mockRestore();
          casSpy.mockRestore();
        }
      });

      /*
       * IN-FLIGHT OLD-TEMPLATE ADD CANNOT OVERWRITE RENAMED EPISODE (#13665).
       * A standalone add increments the count and reads the opening record's
       * template before the rename's updateOneById, then tries to land its
       * compare-and-set after the rename and refresh have finished: Postgres
       * rejects the stale write because titleTemplate changed.
       */
      test("REGRESSION (#13665): an in-flight standalone add holding the opening template cannot overwrite the renamed title on Postgres", async () => {
        const seeded: Seeded = await seed(kind, {
          titleTemplate: `${kind.titleVariable} (${kind.countVariable})`,
          descriptionTemplate: kind.descriptionVariable,
          waitFor: 3,
          time: TIME_SETTINGS_OFF,
        });
        const minorSeverityId: ObjectID = await insertSeverity(kind, seeded, {
          name: "Minor",
          order: 3,
        });

        await database.query(
          `UPDATE "Project" SET "${kind.oneEpisodeColumn}" = true WHERE "_id" = $1`,
          [seeded.projectId.toString()],
        );

        const oldest: GroupedRecord = await insertRecord(kind, seeded, {
          title: "Checkout is down",
          description: "First",
        });
        expect((await group(kind, oldest)).isWaitingForMore).toBe(true);

        const older: GroupedRecord = await insertRecord(kind, seeded, {
          title: "Checkout is slow",
          description: "Second",
          severityId: minorSeverityId,
        });
        expect((await group(kind, older)).isWaitingForMore).toBe(true);

        const byHand: GroupedRecord = await insertRecord(kind, seeded, {
          title: "Orders lag",
          description: "By hand",
          severityId: minorSeverityId,
        });

        const readWaiting: AnyFunction = kind.engine[kind.waitingMethod]!.bind(
          kind.engine,
        );
        const waitingRead: jest.Spied<AnyFunction> = jest
          .spyOn(kind.engine, kind.waitingMethod)
          .mockImplementation(
            async (...args: Array<any>): Promise<Array<GroupedRecord>> => {
              const waiting: Array<GroupedRecord> = await readWaiting(...args);

              await putInAnotherEpisode(kind, seeded, oldest);

              return waiting;
            },
          );

        const realCas: AnyFunction = kind.episodeService[
          "compareAndSetColumnsByIdWithoutHooks"
        ]!.bind(kind.episodeService);
        const staleAdd: { promise?: Promise<void>; release?: () => void } = {};
        let resolveStaleCasReached: (() => void) | null = null;
        const staleCasReached: Promise<void> = new Promise<void>(
          (resolve: () => void) => {
            resolveStaleCasReached = resolve;
          },
        );
        let isHoldingStale: boolean = false;
        let staleCasResult: boolean | undefined = undefined;

        const casSpy: jest.Spied<AnyFunction> = jest
          .spyOn(kind.episodeService, "compareAndSetColumnsByIdWithoutHooks")
          .mockImplementation(
            async (input: {
              id: ObjectID;
              data: Record<string, unknown>;
              expectedData: Record<string, unknown>;
            }): Promise<boolean> => {
              if (
                !isHoldingStale &&
                input.expectedData[kind.countColumn] === 3 &&
                typeof input.expectedData["titleTemplate"] === "string" &&
                input.expectedData["titleTemplate"].startsWith(
                  "Checkout is down",
                )
              ) {
                isHoldingStale = true;
                resolveStaleCasReached!();
                await new Promise<void>((resume: () => void) => {
                  staleAdd.release = resume;
                });
                const landed: boolean = await realCas(input);
                staleCasResult = landed;
                return landed;
              }

              return await realCas(input);
            },
          );

        const writeById: AnyFunction = kind.episodeService[
          "updateOneById"
        ]!.bind(kind.episodeService);
        const renameWrite: jest.Spied<AnyFunction> = jest
          .spyOn(kind.episodeService, "updateOneById")
          .mockImplementation(
            async (update: {
              id: ObjectID;
              data: Record<string, unknown>;
            }): Promise<number> => {
              if (
                !staleAdd.promise &&
                Object.prototype.hasOwnProperty.call(update.data, "title")
              ) {
                staleAdd.promise = addOnItsOwn(kind, seeded, update.id, byHand);
                await staleCasReached;
              }

              return await writeById(update);
            },
          );

        try {
          const newest: GroupedRecord = await insertRecord(kind, seeded, {
            title: "Checkout is flaky",
            description: "Third",
            severityId: minorSeverityId,
          });

          const opened: GroupingResult = await group(kind, newest);

          expect(opened.grouped).toBe(true);
          expect(opened.isNewEpisode).toBe(true);
          expect(staleAdd.release).toBeDefined();

          staleAdd.release!();
          expect(staleAdd.promise).toBeDefined();
          await staleAdd.promise!;

          // Postgres itself rejected the old-template CAS write.
          expect(staleCasResult).toBe(false);

          const episode: StoredEpisode = await episodeOf(
            kind,
            opened.episodeId!,
          );
          expect(episode.count).toBe(3);
          expect(episode.title).toBe("Checkout is slow (3)");
          expect(episode.titleTemplate).toBe(
            `Checkout is slow (${kind.countVariable})`,
          );
        } finally {
          if (staleAdd.release) {
            staleAdd.release();
          }
          waitingRead.mockRestore();
          renameWrite.mockRestore();
          casSpy.mockRestore();
        }
      });
    });
  },
);
