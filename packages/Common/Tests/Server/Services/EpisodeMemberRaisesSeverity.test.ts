import Semaphore from "../../../Server/Infrastructure/Semaphore";
import AlertEpisodeFeedService from "../../../Server/Services/AlertEpisodeFeedService";
import AlertEpisodeMemberService from "../../../Server/Services/AlertEpisodeMemberService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertFeedService from "../../../Server/Services/AlertFeedService";
import AlertGroupingEngineService, {
  GroupingResult,
} from "../../../Server/Services/AlertGroupingEngineService";
import AlertService from "../../../Server/Services/AlertService";
import AlertSeverityService from "../../../Server/Services/AlertSeverityService";
import IncidentEpisodeFeedService from "../../../Server/Services/IncidentEpisodeFeedService";
import IncidentEpisodeMemberService from "../../../Server/Services/IncidentEpisodeMemberService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentFeedService from "../../../Server/Services/IncidentFeedService";
import IncidentGroupingEngineService from "../../../Server/Services/IncidentGroupingEngineService";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentSeverityService from "../../../Server/Services/IncidentSeverityService";
import EpisodeMembersAddedPost from "../../../Server/Utils/Episode/EpisodeMembersAddedPost";
import EpisodeMembersBatch from "../../../Server/Utils/Episode/EpisodeMembersBatch";
import logger from "../../../Server/Utils/Logger";
import WaitingRunsOnRecordChange from "../../../Server/Utils/OnCall/WaitingRunsOnRecordChange";
import { CreatedRecordType } from "../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import RuleSetCache from "../../../Server/Utils/Rules/RuleSetCache";
import WorkflowPrincipal from "../../../Server/Utils/Workflow/WorkflowPrincipal";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import { AlertEpisodeFeedEventType } from "../../../Models/DatabaseModels/AlertEpisodeFeed";
import AlertEpisodeMember from "../../../Models/DatabaseModels/AlertEpisodeMember";
import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import DatabaseBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import { IncidentEpisodeFeedEventType } from "../../../Models/DatabaseModels/IncidentEpisodeFeed";
import IncidentEpisodeMember from "../../../Models/DatabaseModels/IncidentEpisodeMember";
import IncidentGroupingRule from "../../../Models/DatabaseModels/IncidentGroupingRule";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { Orange500, Red500, Yellow500 } from "../../../Types/BrandColors";
import Color from "../../../Types/Color";
import OneUptimeDate from "../../../Types/Date";
import { EpisodeMembersAddResult } from "../../../Types/Episode/EpisodeMembersAdd";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import UserType from "../../../Types/UserType";
import readEpisodesAgainAsFound from "../TestingUtils/EpisodeReadAgainAsFound";
import { stubProjectDirectory } from "../TestingUtils/ProjectDirectory";
import { ON_HIGHEST_PLAN } from "../TestingUtils/RequestPlan";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../Server/Utils/Logger");

/*
 * AN ALERT OR INCIDENT THAT JOINS AN EPISODE RAISES THE EPISODE'S SEVERITY TO
 * ITS OWN, HOWEVER IT JOINS (#13623).
 *
 * An episode's severity rises to that of a more severe record that joins it:
 * its on-call rules match on severity, so a Critical alert put in a Warning
 * episode must make it Critical. Add Alerts / Add Incidents (the bulk add)
 * and a grouping rule's add raised it; a member created on its own - through
 * the API, a workflow, Terraform, the MCP server - did not, and its episode
 * stayed below the record it holds.
 *
 *   - One added on its own raises the episode's severity to its record's,
 *     only if that is the more severe: a less severe one, or one as severe,
 *     leaves it as it was. After the entry naming it, as the bulk add writes
 *     them, and through the raise every other path makes, so the episode's
 *     runs waiting for working hours start at once, as for any raise.
 *   - Several added together raise it once, to the most severe of them: the
 *     member creates of a batch leave it to the batch.
 *   - A grouping rule's add raises it once: its member create leaves it to
 *     the rule.
 *   - Adding one by hand for OneUptime (addAlertToEpisodeManually,
 *     addIncidentToEpisodeManually) raises it once: its member is one added
 *     on its own.
 *
 * The member services, the episode services' raise and update hook, and the
 * grouping engines run as written. The reads and writes around them are
 * stand-ins: one episode, at a severity its service reads and its raise
 * writes - held to the version it read (#13647) - the project's severities,
 * and the records with theirs. A member
 * create runs the member service's own success hook, as DatabaseService runs
 * it once the row is in.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "0193c0de-13a6-4aaa-8bbb-000000000001",
);
const EPISODE_ID: ObjectID = new ObjectID(
  "0193c0de-13a6-4aaa-8bbb-0000000000e1",
);
const PERSON_ID: ObjectID = new ObjectID(
  "0193c0de-13a6-4aaa-8bbb-0000000000a1",
);
const API_KEY_ID: ObjectID = new ObjectID(
  "0193c0de-13a6-4aaa-8bbb-0000000000b1",
);
const WORKFLOW_ID: ObjectID = new ObjectID(
  "0193c0de-13a6-4aaa-8bbb-0000000000d1",
);
const RULE_ID: ObjectID = new ObjectID("0193c0de-13a6-4aaa-8bbb-0000000000f1");

const CRITICAL_ID: string = "0193c0de-13a6-4aaa-8bbb-0000000000c1";
const MAJOR_ID: string = "0193c0de-13a6-4aaa-8bbb-0000000000c2";
const MINOR_ID: string = "0193c0de-13a6-4aaa-8bbb-0000000000c3";

// The project's severities: the lower the order, the more severe.
const SEVERITIES: Record<
  string,
  { order: number; name: string; color: Color }
> = {
  [CRITICAL_ID]: { order: 1, name: "Critical", color: Red500 },
  [MAJOR_ID]: { order: 2, name: "Major", color: Orange500 },
  [MINOR_ID]: { order: 3, name: "Minor", color: Yellow500 },
};

const EPISODE_TITLE: string = "Checkout degradation";

type RecordIdFunction = (index: number) => string;

const recordId: RecordIdFunction = (index: number): string => {
  return `0193c0de-13a6-4aaa-8bbb-${index.toString().padStart(12, "0")}`;
};

type AnyFunction = (...args: Array<any>) => any;
type AnyService = Record<string, AnyFunction>;
type HookFunction = (...args: Array<unknown>) => Promise<unknown>;

// One raise asked of the episode's service, whatever the kind's arguments.
interface RaiseAsked {
  episodeId: string;
  severityId: string;
  onlyIfHigher: boolean;
}

interface Kind {
  name: "alert" | "incident";
  plural: "alerts" | "incidents";
  // How the episode's entries name one of them.
  label: "Alert" | "Incident";
  memberService: AnyService;
  episodeService: AnyService;
  recordService: AnyService;
  severityService: AnyService;
  episodeFeedService: AnyService;
  episodeFeedMethod: string;
  feedEventTypeKey:
    | "alertEpisodeFeedEventType"
    | "incidentEpisodeFeedEventType";
  addedEventType: AlertEpisodeFeedEventType | IncidentEpisodeFeedEventType;
  severityChangedEventType:
    | AlertEpisodeFeedEventType
    | IncidentEpisodeFeedEventType;
  createAddedFeedMethod:
    | "createAlertsAddedFeedItem"
    | "createIncidentsAddedFeedItem";
  memberType: CreatedRecordType;
  recordFeedService: AnyService;
  recordFeedMethod: string;
  engine: AnyService;
  memberModel: new () => DatabaseBaseModel;
  recordModel: new () => DatabaseBaseModel;
  severityModel: new () => DatabaseBaseModel;
  episodeIdColumn: string;
  recordIdColumn: string;
  severityIdColumn: string;
  numberWithPrefixColumn: string;
  // The episode's count, up by those added (#12325).
  countMethod: string;
  // Add Alerts / Add Incidents: several in one request.
  addMethod: string;
  // The records an episode is created with.
  addNewMethod: string;
  idsKey: string;
  manualAddMethod: string;
  matchMethod: string;
  startWaitingRuns: "startForAlertEpisode" | "startForIncidentEpisode";
  // The episode as its service reads it, at a severity (or none).
  episode: (severityId: string | null) => DatabaseBaseModel;
  rule: () => DatabaseBaseModel;
  group: (record: DatabaseBaseModel) => Promise<GroupingResult>;
  updateSeverity: (severityId: string, onlyIfHigher: boolean) => Promise<void>;
  // Each raise asked of the episode's service so far.
  raisesAsked: () => Array<RaiseAsked>;
}

const KINDS: Array<Kind> = [
  {
    name: "alert",
    plural: "alerts",
    label: "Alert",
    memberService: AlertEpisodeMemberService as unknown as AnyService,
    episodeService: AlertEpisodeService as unknown as AnyService,
    recordService: AlertService as unknown as AnyService,
    severityService: AlertSeverityService as unknown as AnyService,
    episodeFeedService: AlertEpisodeFeedService as unknown as AnyService,
    episodeFeedMethod: "createAlertEpisodeFeedItem",
    feedEventTypeKey: "alertEpisodeFeedEventType",
    addedEventType: AlertEpisodeFeedEventType.AlertAdded,
    severityChangedEventType: AlertEpisodeFeedEventType.SeverityChanged,
    createAddedFeedMethod: "createAlertsAddedFeedItem",
    memberType: CreatedRecordType.Alert,
    recordFeedService: AlertFeedService as unknown as AnyService,
    recordFeedMethod: "createAlertFeedItem",
    engine: AlertGroupingEngineService as unknown as AnyService,
    memberModel: AlertEpisodeMember,
    recordModel: Alert,
    severityModel: AlertSeverity,
    episodeIdColumn: "alertEpisodeId",
    recordIdColumn: "alertId",
    severityIdColumn: "alertSeverityId",
    numberWithPrefixColumn: "alertNumberWithPrefix",
    countMethod: "countAlertsAdded",
    addMethod: "addAlertsToEpisode",
    addNewMethod: "addAlertsToNewEpisode",
    idsKey: "alertIds",
    manualAddMethod: "addAlertToEpisodeManually",
    matchMethod: "doesAlertMatchRule",
    startWaitingRuns: "startForAlertEpisode",
    episode: (severityId: string | null): DatabaseBaseModel => {
      const episode: AlertEpisode = new AlertEpisode();
      episode._id = EPISODE_ID.toString();
      episode.projectId = PROJECT_ID;
      episode.title = EPISODE_TITLE;
      episode.episodeNumberWithPrefix = "AE-7";
      episode.isPrivate = false;
      episode.version = world.episodeVersion;

      // Its severity, with the order the raise compares (alertSeverity.order).
      if (severityId) {
        const severity: AlertSeverity = new AlertSeverity();
        severity._id = severityId;
        severity.order = SEVERITIES[severityId]!.order;
        episode.alertSeverityId = new ObjectID(severityId);
        episode.alertSeverity = severity;
      }

      return episode;
    },
    rule: (): DatabaseBaseModel => {
      const rule: AlertGroupingRule = new AlertGroupingRule();
      rule._id = RULE_ID.toString();
      rule.projectId = PROJECT_ID;
      rule.name = "Checkout";
      return rule;
    },
    group: (record: DatabaseBaseModel): Promise<GroupingResult> => {
      return AlertGroupingEngineService.processAlert(record as Alert, {});
    },
    updateSeverity: async (
      severityId: string,
      onlyIfHigher: boolean,
    ): Promise<void> => {
      await AlertEpisodeService.updateEpisodeSeverity({
        episodeId: EPISODE_ID,
        severityId: new ObjectID(severityId),
        onlyIfHigher: onlyIfHigher,
      });
    },
    raisesAsked: (): Array<RaiseAsked> => {
      return jest
        .mocked(AlertEpisodeService.updateEpisodeSeverity)
        .mock.calls.map(
          (
            call: Parameters<typeof AlertEpisodeService.updateEpisodeSeverity>,
          ): RaiseAsked => {
            return {
              episodeId: idOf(call[0].episodeId),
              severityId: idOf(call[0].severityId),
              onlyIfHigher: call[0].onlyIfHigher,
            };
          },
        );
    },
  },
  {
    name: "incident",
    plural: "incidents",
    label: "Incident",
    memberService: IncidentEpisodeMemberService as unknown as AnyService,
    episodeService: IncidentEpisodeService as unknown as AnyService,
    recordService: IncidentService as unknown as AnyService,
    severityService: IncidentSeverityService as unknown as AnyService,
    episodeFeedService: IncidentEpisodeFeedService as unknown as AnyService,
    episodeFeedMethod: "createIncidentEpisodeFeedItem",
    feedEventTypeKey: "incidentEpisodeFeedEventType",
    addedEventType: IncidentEpisodeFeedEventType.IncidentAdded,
    severityChangedEventType: IncidentEpisodeFeedEventType.SeverityChanged,
    createAddedFeedMethod: "createIncidentsAddedFeedItem",
    memberType: CreatedRecordType.Incident,
    recordFeedService: IncidentFeedService as unknown as AnyService,
    recordFeedMethod: "createIncidentFeedItem",
    engine: IncidentGroupingEngineService as unknown as AnyService,
    memberModel: IncidentEpisodeMember,
    recordModel: Incident,
    severityModel: IncidentSeverity,
    episodeIdColumn: "incidentEpisodeId",
    recordIdColumn: "incidentId",
    severityIdColumn: "incidentSeverityId",
    numberWithPrefixColumn: "incidentNumberWithPrefix",
    countMethod: "countIncidentsAdded",
    addMethod: "addIncidentsToEpisode",
    addNewMethod: "addIncidentsToNewEpisode",
    idsKey: "incidentIds",
    manualAddMethod: "addIncidentToEpisodeManually",
    matchMethod: "doesIncidentMatchRule",
    startWaitingRuns: "startForIncidentEpisode",
    episode: (severityId: string | null): DatabaseBaseModel => {
      const episode: IncidentEpisode = new IncidentEpisode();
      episode._id = EPISODE_ID.toString();
      episode.projectId = PROJECT_ID;
      episode.title = EPISODE_TITLE;
      episode.episodeNumberWithPrefix = "IE-7";
      episode.isPrivate = false;
      episode.version = world.episodeVersion;

      // Its severity, with the order the raise compares (incidentSeverity.order).
      if (severityId) {
        const severity: IncidentSeverity = new IncidentSeverity();
        severity._id = severityId;
        severity.order = SEVERITIES[severityId]!.order;
        episode.incidentSeverityId = new ObjectID(severityId);
        episode.incidentSeverity = severity;
      }

      return episode;
    },
    rule: (): DatabaseBaseModel => {
      const rule: IncidentGroupingRule = new IncidentGroupingRule();
      rule._id = RULE_ID.toString();
      rule.projectId = PROJECT_ID;
      rule.name = "Checkout";
      return rule;
    },
    group: (record: DatabaseBaseModel): Promise<GroupingResult> => {
      return IncidentGroupingEngineService.processIncident(
        record as Incident,
        {},
      );
    },
    updateSeverity: async (
      severityId: string,
      onlyIfHigher: boolean,
    ): Promise<void> => {
      await IncidentEpisodeService.updateEpisodeSeverity(
        EPISODE_ID,
        new ObjectID(severityId),
        onlyIfHigher,
      );
    },
    raisesAsked: (): Array<RaiseAsked> => {
      return jest
        .mocked(IncidentEpisodeService.updateEpisodeSeverity)
        .mock.calls.map(
          (
            call: Parameters<
              typeof IncidentEpisodeService.updateEpisodeSeverity
            >,
          ): RaiseAsked => {
            return {
              episodeId: idOf(call[0]),
              severityId: idOf(call[1]),
              onlyIfHigher: call[2] === true,
            };
          },
        );
    },
  },
];

function idOf(value: unknown): string {
  return String(value).toLowerCase();
}

/*
 * The ids a QueryHelper.any filter asks for: a TypeORM Raw operator with
 * them as its one parameter.
 */
function idsOf(filter: unknown): Array<string> {
  const parameters: Record<string, unknown> =
    (filter as { objectLiteralParameters?: Record<string, unknown> })
      ?.objectLiteralParameters || {};
  const value: unknown = Object.values(parameters)[0];
  const ids: Array<unknown> = Array.isArray(value) ? value : [];
  return ids.map(idOf);
}

function valuesOf(model: DatabaseBaseModel): Record<string, unknown> {
  return model as unknown as Record<string, unknown>;
}

interface FeedEntry {
  markdown: string;
  eventType: string;
  displayColor: Color | undefined;
  postedAt: Date;
  insertedSeq: number;
}

// What the stand-ins hold, per test.
interface World {
  // The episode's severity: what its service reads, and what a raise writes.
  episodeSeverityId: string | null;
  /*
   * The episode's version, which every write of it moves on: a raise's
   * write is held to the one it read (EpisodeSeverityRaise, #13647).
   */
  episodeVersion: number;
  // Monotonic DB timestamp advanced on episode updates (onUpdatedAt, #13666).
  updatedAtMs: number;
  // Simulated wall clock when a feed entry omits postedAt.
  wallClockMs: number;
  // The records there are, and the severity each has.
  records: Record<string, string | null>;
  /*
   * What happened to the episode, in order: each entry in its feed
   * ("entry: ..."), each severity written to it ("severity: Critical"), and
   * each start of its runs waiting for working hours ("waiting runs").
   */
  events: Array<string>;
  // Each episode feed item written, with its event type, color, and postedAt.
  feedEntries: Array<FeedEntry>;
}

let world: World;

function recordRow(kind: Kind, id: string): DatabaseBaseModel | null {
  if (!Object.prototype.hasOwnProperty.call(world.records, id)) {
    return null;
  }

  const record: DatabaseBaseModel = new kind.recordModel();
  const values: Record<string, unknown> = valuesOf(record);
  const severityId: string | null = world.records[id] || null;

  values["_id"] = id;
  values["projectId"] = PROJECT_ID;
  values["title"] = `Title of ${id.slice(-3)}`;
  values["isPrivate"] = false;
  values[kind.numberWithPrefixColumn] = `#${Number(id.slice(-3))}`;
  values[kind.severityIdColumn] = severityId
    ? new ObjectID(severityId)
    : undefined;

  return record;
}

function severityRow(kind: Kind, id: string): DatabaseBaseModel | null {
  const known: { order: number; name: string; color: Color } | undefined =
    SEVERITIES[id];

  if (!known) {
    return null;
  }

  const severity: DatabaseBaseModel = new kind.severityModel();
  const values: Record<string, unknown> = valuesOf(severity);
  values["_id"] = id;
  values["order"] = known.order;
  values["name"] = known.name;
  values["color"] = known.color;
  return severity;
}

// A hook of a service, called as DatabaseService calls it.
function hookOf(service: AnyService, name: string): HookFunction {
  return (service as unknown as Record<string, HookFunction>)[name]!.bind(
    service,
  ) as HookFunction;
}

function stubWorld(kind: Kind): void {
  // The record's own side: the episode it is in, and its own entry.
  jest.spyOn(kind.recordService, "updateOneById").mockResolvedValue(1 as never);
  jest
    .spyOn(kind.recordFeedService, kind.recordFeedMethod)
    .mockResolvedValue(undefined as never);

  // The records, read one at a time (a member's hook) or by their ids.
  jest
    .spyOn(kind.recordService, "findOneById")
    .mockImplementation((async (read: { id: ObjectID | string }) => {
      return recordRow(kind, idOf(read.id));
    }) as never);
  jest.spyOn(kind.recordService, "findBy").mockImplementation((async (read: {
    query: JSONObject;
  }) => {
    return idsOf(read.query["_id"])
      .map((id: string): DatabaseBaseModel | null => {
        return recordRow(kind, id);
      })
      .filter((row: DatabaseBaseModel | null): row is DatabaseBaseModel => {
        return row !== null;
      });
  }) as never);

  // The episode, as its service reads it now, and its count.
  jest
    .spyOn(kind.episodeService, "findOneById")
    .mockImplementation((async () => {
      return kind.episode(world.episodeSeverityId);
    }) as never);
  jest
    .spyOn(kind.episodeService, kind.countMethod)
    .mockResolvedValue(undefined as never);

  // The project's severities, one at a time or by their ids.
  jest
    .spyOn(kind.severityService, "findOneById")
    .mockImplementation((async (read: { id: ObjectID | string }) => {
      return severityRow(kind, idOf(read.id));
    }) as never);
  jest.spyOn(kind.severityService, "findBy").mockImplementation((async (read: {
    query: JSONObject;
  }) => {
    return idsOf(read.query["_id"])
      .map((id: string): DatabaseBaseModel | null => {
        return severityRow(kind, id);
      })
      .filter((row: DatabaseBaseModel | null): row is DatabaseBaseModel => {
        return row !== null;
      });
  }) as never);

  // The episode's feed, in the order it is written.
  jest
    .spyOn(kind.episodeFeedService, kind.episodeFeedMethod)
    .mockImplementation((async (entry: {
      feedInfoInMarkdown: string;
      displayColor?: Color | undefined;
      postedAt?: Date | undefined;
      [key: string]: unknown;
    }) => {
      world.wallClockMs++;
      world.events.push(`entry: ${entry.feedInfoInMarkdown}`);
      world.feedEntries.push({
        markdown: entry.feedInfoInMarkdown,
        eventType: String(entry[kind.feedEventTypeKey] || ""),
        displayColor: entry.displayColor,
        postedAt: entry.postedAt ?? new Date(world.wallClockMs),
        insertedSeq: world.feedEntries.length + 1,
      });
    }) as never);

  /*
   * The episode's write: its severity, as a raise writes it - by id, or by
   * a query that names the version the raise read, written only while the
   * episode is still at it - then the episode service's own onUpdateSuccess
   * with the row written, as DatabaseService runs it.
   */
  const writeEpisode: (update: {
    query: JSONObject;
    data: JSONObject;
    onUpdatedAt?: ((updatedAt: Date) => void) | undefined;
    props: DatabaseCommonInteractionProps;
  }) => Promise<number> = async (update: {
    query: JSONObject;
    data: JSONObject;
    onUpdatedAt?: ((updatedAt: Date) => void) | undefined;
    props: DatabaseCommonInteractionProps;
  }): Promise<number> => {
    const expectedVersion: unknown = update.query["version"];
    const isWritten: boolean =
      typeof expectedVersion !== "number" ||
      expectedVersion === world.episodeVersion;
    const severityId: unknown = update.data[kind.severityIdColumn];

    if (isWritten) {
      world.episodeVersion++;
      world.updatedAtMs = Math.max(world.wallClockMs, world.updatedAtMs) + 1;
      update.onUpdatedAt?.(new Date(world.updatedAtMs));
    }

    if (isWritten && severityId) {
      world.episodeSeverityId = idOf(severityId);
      world.events.push(
        `severity: ${SEVERITIES[world.episodeSeverityId]!.name}`,
      );
    }

    await hookOf(kind.episodeService, "onUpdateSuccess")(
      {
        updateBy: {
          query: update.query,
          data: update.data,
          props: update.props,
        },
        carryForward: null,
      },
      isWritten ? [EPISODE_ID] : [],
    );

    return isWritten ? 1 : 0;
  };

  jest
    .spyOn(kind.episodeService, "updateOneById")
    .mockImplementation((async (update: {
      id: ObjectID;
      data: JSONObject;
      onUpdatedAt?: ((updatedAt: Date) => void) | undefined;
      props: DatabaseCommonInteractionProps;
    }) => {
      return await writeEpisode({
        query: { _id: update.id },
        data: update.data,
        onUpdatedAt: update.onUpdatedAt,
        props: update.props,
      });
    }) as never);
  jest
    .spyOn(kind.episodeService, "updateOneBy")
    .mockImplementation((async (update: {
      query: JSONObject;
      data: JSONObject;
      onUpdatedAt?: ((updatedAt: Date) => void) | undefined;
      props: DatabaseCommonInteractionProps;
    }) => {
      return await writeEpisode(update);
    }) as never);

  // Its runs waiting for working hours, as a write of its severity starts them.
  jest
    .spyOn(WaitingRunsOnRecordChange, kind.startWaitingRuns)
    .mockImplementation((async (episodeId: ObjectID) => {
      world.events.push(
        `waiting runs${idOf(episodeId) === idOf(EPISODE_ID) ? "" : " of another episode"}`,
      );
      return 0;
    }) as never);

  // Every raise asked of the episode's service: watched, and run as written.
  jest.spyOn(kind.episodeService, "updateEpisodeSeverity");
}

/*
 * A member's create, once its row is in: the member service's own success
 * hook, handed the create as DatabaseService hands it.
 */
function createRunsItsHook(kind: Kind): void {
  jest
    .spyOn(kind.memberService, "create")
    .mockImplementation((async (createBy: {
      data: DatabaseBaseModel;
      props: DatabaseCommonInteractionProps;
      miscDataProps?: JSONObject | undefined;
    }) => {
      return await hookOf(kind.memberService, "onCreateSuccess")(
        { createBy: createBy, carryForward: null },
        createBy.data,
      );
    }) as never);
}

function member(kind: Kind, id: string): DatabaseBaseModel {
  const created: DatabaseBaseModel = new kind.memberModel();
  const values: Record<string, unknown> = valuesOf(created);
  values["_id"] = ObjectID.generate().toString();
  values["projectId"] = PROJECT_ID;
  values[kind.episodeIdColumn] = EPISODE_ID;
  values[kind.recordIdColumn] = new ObjectID(id);
  return created;
}

// One added on its own: the member's create, once its row is in.
async function addOnItsOwn(
  kind: Kind,
  id: string,
  props: DatabaseCommonInteractionProps,
  miscDataProps?: JSONObject | undefined,
): Promise<unknown> {
  const created: DatabaseBaseModel = member(kind, id);

  return await hookOf(kind.memberService, "onCreateSuccess")(
    {
      createBy: { data: created, props: props, miscDataProps: miscDataProps },
      carryForward: null,
    },
    created,
  );
}

function userProps(): DatabaseCommonInteractionProps {
  return {
    tenantId: PROJECT_ID,
    userId: PERSON_ID,
    userType: UserType.User,
    ...ON_HIGHEST_PLAN,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        projectId: PROJECT_ID,
        _type: "UserTenantAccessPermission",
        permissions: [
          {
            _type: "UserPermission",
            permission: Permission.ProjectAdmin,
            labelIds: [],
            isBlockPermission: false,
          },
        ],
      },
    },
  };
}

function apiKeyProps(): DatabaseCommonInteractionProps {
  const props: DatabaseCommonInteractionProps = userProps();
  delete props.userId;
  props.userType = UserType.API;
  props.apiKeyId = API_KEY_ID;
  props.apiKeyName = "Terraform";
  return props;
}

// Who adds one on its own, and how their create reaches the member's hook.
interface OnItsOwn {
  who: string;
  props: () => DatabaseCommonInteractionProps;
  miscDataProps?: JSONObject | undefined;
}

const ADDED_ON_ITS_OWN: Array<OnItsOwn> = [
  {
    who: "a person, through the API",
    props: userProps,
  },
  {
    who: "an API key - Terraform, the MCP server",
    props: apiKeyProps,
  },
  {
    who: "a workflow",
    props: (): DatabaseCommonInteractionProps => {
      return {
        ...WorkflowPrincipal.getPropsWithoutPlan({
          projectId: PROJECT_ID,
          workflowId: WORKFLOW_ID,
        }),
        ...ON_HIGHEST_PLAN,
      };
    },
  },
  {
    who: "OneUptime, by hand",
    props: (): DatabaseCommonInteractionProps => {
      return { isRoot: true };
    },
  },
  {
    // The marker is OneUptime's own: an API client's is not honoured.
    who: "an API client that sends the marker of members added together",
    props: userProps,
    miscDataProps: EpisodeMembersBatch.getMiscDataProps(),
  },
];

function entries(): Array<string> {
  return world.events.filter((event: string): boolean => {
    return event.startsWith("entry: ");
  });
}

function feedOrderedByPostedAt(): Array<FeedEntry> {
  return [...world.feedEntries].sort((a: FeedEntry, b: FeedEntry): number => {
    const diff: number = a.postedAt.getTime() - b.postedAt.getTime();
    return diff !== 0 ? diff : a.insertedSeq - b.insertedSeq;
  });
}

function severityWrites(): Array<string> {
  return world.events.filter((event: string): boolean => {
    return event.startsWith("severity: ");
  });
}

beforeEach(() => {
  stubProjectDirectory({});
  jest.mocked(logger.error).mockClear();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe.each(KINDS)(
  "an $name added to an episode on its own (#13623)",
  (kind: Kind) => {
    beforeEach(() => {
      const startMs: number = Date.parse("2026-12-10T10:00:00.000Z");
      world = {
        episodeSeverityId: MINOR_ID,
        episodeVersion: 1,
        updatedAtMs: startMs,
        wallClockMs: startMs,
        records: {
          [recordId(1)]: CRITICAL_ID,
          [recordId(2)]: MINOR_ID,
          [recordId(3)]: MAJOR_ID,
          [recordId(4)]: null,
        },
        events: [],
        feedEntries: [],
      };
      stubWorld(kind);
    });

    test.each(ADDED_ON_ITS_OWN)(
      `added by $who: a more severe ${kind.name} raises the episode's severity to its own`,
      async (adder: OnItsOwn) => {
        await addOnItsOwn(
          kind,
          recordId(1),
          adder.props(),
          adder.miscDataProps,
        );

        expect(world.episodeSeverityId).toBe(CRITICAL_ID);
        expect(severityWrites()).toEqual(["severity: Critical"]);
        // Asked once, only if higher - as the bulk add and a rule ask it.
        expect(kind.raisesAsked()).toEqual([
          {
            episodeId: idOf(EPISODE_ID),
            severityId: CRITICAL_ID,
            onlyIfHigher: true,
          },
        ]);
      },
    );

    test("an episode with no severity yet takes its own", async () => {
      world.episodeSeverityId = null;

      await addOnItsOwn(kind, recordId(3), userProps());

      expect(world.episodeSeverityId).toBe(MAJOR_ID);
      expect(severityWrites()).toEqual(["severity: Major"]);
    });

    test("the episode's on-call rules see the severity it rose to: its runs waiting for working hours start", async () => {
      await addOnItsOwn(kind, recordId(1), userProps());

      const raised: number = world.events.indexOf("severity: Critical");

      expect(raised).toBeGreaterThanOrEqual(0);
      expect(world.events.slice(raised + 1)).toContain("waiting runs");
    });

    test("the feed reads what happened, then what that changed: the entry naming it, then the severity it raised (#13648)", async () => {
      await addOnItsOwn(kind, recordId(1), userProps());

      const added: string = `entry: **${kind.label} #1** added to episode: Title of 001`;
      const severityEntry: string =
        "entry: Episode severity changed to **Critical**";

      expect(entries()).toEqual([added, severityEntry]);
      expect(world.events.indexOf(added)).toBeLessThan(
        world.events.indexOf("severity: Critical"),
      );
      expect(world.events.indexOf("severity: Critical")).toBeLessThan(
        world.events.indexOf(severityEntry),
      );

      const ordered: Array<FeedEntry> = feedOrderedByPostedAt();
      expect(ordered).toHaveLength(2);
      expect(ordered[0]!.eventType).toBe(kind.addedEventType);
      expect(ordered[1]!.eventType).toBe(kind.severityChangedEventType);
      expect(ordered[1]!.displayColor).toEqual(Red500);
      expect(ordered[0]!.postedAt.getTime()).toBeLessThan(
        ordered[1]!.postedAt.getTime(),
      );
    });

    test("a raise that fails is logged, and never fails the add: the record's own side is still written", async () => {
      jest
        .mocked(kind.episodeService["updateEpisodeSeverity"]!)
        .mockRejectedValueOnce(new Error("database hiccup") as never);

      const created: DatabaseBaseModel = member(kind, recordId(1));

      await expect(
        hookOf(kind.memberService, "onCreateSuccess")(
          {
            createBy: { data: created, props: userProps() },
            carryForward: null,
          },
          created,
        ),
      ).resolves.toBe(created);

      expect(world.episodeSeverityId).toBe(MINOR_ID);
      expect(
        kind.recordFeedService[kind.recordFeedMethod],
      ).toHaveBeenCalledTimes(1);
      expect(
        jest.mocked(logger.error).mock.calls.map((call: Array<unknown>) => {
          return String(call[0]);
        }),
      ).toEqual([
        expect.stringContaining(
          "Error raising the episode's severity in ",
        ) as unknown as string,
      ]);
    });

    test.each([
      { as: "less severe than", severityId: MINOR_ID, index: 2 },
      { as: "as severe as", severityId: MAJOR_ID, index: 3 },
    ])(
      `one $as the episode leaves its severity as it was`,
      async (data: { as: string; severityId: string; index: number }) => {
        world.episodeSeverityId = MAJOR_ID;
        world.records[recordId(data.index)] = data.severityId;

        await addOnItsOwn(kind, recordId(data.index), userProps());

        expect(world.episodeSeverityId).toBe(MAJOR_ID);
        expect(severityWrites()).toEqual([]);
        expect(world.events).not.toContain("waiting runs");
        expect(entries()).toEqual([
          `entry: **${kind.label} #${data.index}** added to episode: Title of 00${data.index}`,
        ]);
      },
    );

    test("one with no severity leaves the episode's as it was", async () => {
      await addOnItsOwn(kind, recordId(4), userProps());

      expect(world.episodeSeverityId).toBe(MINOR_ID);
      expect(severityWrites()).toEqual([]);
      expect(kind.raisesAsked()).toEqual([]);
      expect(entries()).toEqual([
        `entry: **${kind.label} #4** added to episode: Title of 004`,
      ]);
    });

    test("one of several added together leaves the severity to whoever adds them", async () => {
      await addOnItsOwn(
        kind,
        recordId(1),
        { isRoot: true },
        EpisodeMembersBatch.getMiscDataProps(),
      );

      expect(world.episodeSeverityId).toBe(MINOR_ID);
      expect(kind.raisesAsked()).toEqual([]);
      // Nor its count nor its entry: the batch writes them.
      expect(entries()).toEqual([]);
      expect(kind.episodeService[kind.countMethod]).not.toHaveBeenCalled();
    });
  },
);

describe.each(KINDS)(
  "the episode's severity is raised once, however $plural join it",
  (kind: Kind) => {
    beforeEach(() => {
      const startMs: number = Date.parse("2026-12-10T10:00:00.000Z");
      world = {
        episodeSeverityId: MINOR_ID,
        episodeVersion: 1,
        updatedAtMs: startMs,
        wallClockMs: startMs,
        records: {
          [recordId(1)]: MAJOR_ID,
          [recordId(2)]: CRITICAL_ID,
          [recordId(3)]: MINOR_ID,
        },
        events: [],
        feedEntries: [],
      };
      stubWorld(kind);
      createRunsItsHook(kind);
    });

    test(`several added together (Add ${kind.plural === "alerts" ? "Alerts" : "Incidents"}): raised once, to the most severe of them, after the one entry naming them (#13648)`, async () => {
      // None of them is in this episode, or in another, yet.
      jest.spyOn(kind.memberService, "findBy").mockResolvedValue([] as never);

      const result: EpisodeMembersAddResult = (await kind.memberService[
        kind.addMethod
      ]!({
        [kind.episodeIdColumn]: EPISODE_ID.toString(),
        [kind.idsKey]: [recordId(1), recordId(2), recordId(3)],
        props: userProps(),
      })) as EpisodeMembersAddResult;

      expect(result.added).toEqual([recordId(1), recordId(2), recordId(3)]);
      expect(kind.raisesAsked()).toEqual([
        {
          episodeId: idOf(EPISODE_ID),
          severityId: CRITICAL_ID,
          onlyIfHigher: true,
        },
      ]);
      expect(severityWrites()).toEqual(["severity: Critical"]);
      expect(entries()).toEqual([
        expect.stringContaining(`**3 ${kind.plural}** added to episode:`),
        "entry: Episode severity changed to **Critical**",
      ]);
      expect(world.events.indexOf(entries()[0]!)).toBeLessThan(
        world.events.indexOf("severity: Critical"),
      );
      const ordered: Array<FeedEntry> = feedOrderedByPostedAt();
      expect(ordered).toHaveLength(2);
      expect(ordered[0]!.eventType).toBe(kind.addedEventType);
      expect(ordered[1]!.eventType).toBe(kind.severityChangedEventType);
      expect(ordered[1]!.displayColor).toEqual(Red500);
      expect(ordered[0]!.postedAt.getTime()).toBeLessThan(
        ordered[1]!.postedAt.getTime(),
      );
    });

    test(`several added together (Add ${kind.plural === "alerts" ? "Alerts" : "Incidents"}) that are no more severe than the episode write only the "added" entry (#13648)`, async () => {
      world.episodeSeverityId = MAJOR_ID;
      jest.spyOn(kind.memberService, "findBy").mockResolvedValue([] as never);

      const result: EpisodeMembersAddResult = (await kind.memberService[
        kind.addMethod
      ]!({
        [kind.episodeIdColumn]: EPISODE_ID.toString(),
        [kind.idsKey]: [recordId(1), recordId(3)],
        props: userProps(),
      })) as EpisodeMembersAddResult;

      expect(result.added).toEqual([recordId(1), recordId(3)]);
      expect(world.episodeSeverityId).toBe(MAJOR_ID);
      expect(severityWrites()).toEqual([]);
      expect(entries()).toEqual([
        expect.stringContaining(`**2 ${kind.plural}** added to episode:`),
      ]);
    });

    test("an episode created with them keeps the severity it was created with: none of its founding members raises it", async () => {
      await kind.memberService[kind.addNewMethod]!({
        projectId: PROJECT_ID,
        [kind.episodeIdColumn]: EPISODE_ID,
        [kind.idsKey]: [new ObjectID(recordId(1)), new ObjectID(recordId(2))],
        addedByUserId: PERSON_ID,
      });

      expect(kind.memberService["create"]).toHaveBeenCalledTimes(2);
      expect(kind.raisesAsked()).toEqual([]);
      expect(world.episodeSeverityId).toBe(MINOR_ID);
      expect(entries()).toEqual([]);
    });

    function stubRuleJoinOpenEpisode(): void {
      jest
        .spyOn(RuleSetCache, "findEnabledRules")
        .mockResolvedValue([kind.rule()] as never);
      jest
        .spyOn(kind.engine, kind.matchMethod)
        .mockResolvedValue(true as never);
      jest
        .spyOn(kind.engine, "buildGroupingKey")
        .mockResolvedValue("checkout" as never);
      jest
        .spyOn(kind.memberService, "findHoldingEpisodeId")
        .mockResolvedValue(null as never);
      // An open episode of the rule's to join, read open again under its lock.
      jest
        .spyOn(kind.engine, "findMatchingActiveEpisode")
        .mockImplementation((async () => {
          return kind.episode(world.episodeSeverityId);
        }) as never);
      readEpisodesAgainAsFound(kind.engine);
      jest.spyOn(Semaphore, "lock").mockResolvedValue({ key: "x" } as never);
      jest.spyOn(Semaphore, "release").mockResolvedValue(undefined as never);
    }

    test("a grouping rule's add: raised once, by the rule, after the entry naming it (#13648)", async () => {
      stubRuleJoinOpenEpisode();
      // No line to wait in (no Valkey): its entry is written as it joins.
      jest.spyOn(EpisodeMembersAddedPost, "queue").mockResolvedValue(false);

      const record: DatabaseBaseModel = recordRow(kind, recordId(2))!;

      const result: GroupingResult = await kind.group(record);

      expect(result).toEqual(
        expect.objectContaining({ grouped: true, isNewEpisode: false }),
      );
      expect(kind.memberService["create"]).toHaveBeenCalledTimes(1);
      expect(kind.raisesAsked()).toEqual([
        {
          episodeId: idOf(EPISODE_ID),
          severityId: CRITICAL_ID,
          onlyIfHigher: true,
        },
      ]);
      expect(severityWrites()).toEqual(["severity: Critical"]);
      expect(entries()).toEqual([
        `entry: **${kind.label} #2** added to episode: Title of 002`,
        "entry: Episode severity changed to **Critical**",
      ]);
      expect(world.events.indexOf(entries()[0]!)).toBeLessThan(
        world.events.indexOf("severity: Critical"),
      );
      const ordered: Array<FeedEntry> = feedOrderedByPostedAt();
      expect(ordered).toHaveLength(2);
      expect(ordered[0]!.eventType).toBe(kind.addedEventType);
      expect(ordered[1]!.eventType).toBe(kind.severityChangedEventType);
      expect(ordered[1]!.displayColor).toEqual(Red500);
      expect(ordered[0]!.postedAt.getTime()).toBeLessThan(
        ordered[1]!.postedAt.getTime(),
      );
    });

    test("REGRESSION (#13648): a grouping rule's join whose 'added' entry is held back (EpisodeMembersAddedPost) still orders 'added' before 'Episode severity changed to ...'", async () => {
      stubRuleJoinOpenEpisode();

      const firstAddedAt: Date = new Date(world.wallClockMs);
      let queuedIds: Array<ObjectID> = [];

      jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(firstAddedAt);
      jest
        .spyOn(EpisodeMembersAddedPost, "queue")
        .mockImplementation((async (queued: {
          memberType: CreatedRecordType;
          recordIds: Array<ObjectID>;
        }): Promise<boolean> => {
          expect(queued.memberType).toBe(kind.memberType);
          queuedIds = queued.recordIds;
          return true;
        }) as never);

      const record: DatabaseBaseModel = recordRow(kind, recordId(2))!;
      const result: GroupingResult = await kind.group(record);

      expect(result).toEqual(
        expect.objectContaining({ grouped: true, isNewEpisode: false }),
      );
      expect(queuedIds).toHaveLength(1);

      // Immediately after the rule runs, only SeverityChanged has been written so far.
      expect(entries()).toEqual([
        "entry: Episode severity changed to **Critical**",
      ]);

      // 10 seconds later, EpisodeMembersAddedPost's job writes the held "added" entry at firstAddedAt.
      world.wallClockMs += EpisodeMembersAddedPost.WINDOW_MS;
      await kind.memberService[kind.createAddedFeedMethod]!({
        projectId: PROJECT_ID,
        [kind.episodeIdColumn]: EPISODE_ID,
        [kind.idsKey]: queuedIds,
        addedByUserId: undefined,
        postedAt: firstAddedAt,
      });

      // Insertion order was SeverityChanged, then Added.
      expect(entries()).toEqual([
        "entry: Episode severity changed to **Critical**",
        `entry: **${kind.label} #2** added to episode: Title of 002`,
      ]);

      // Ordered by postedAt (as the feed displays it): Added, then SeverityChanged.
      const ordered: Array<FeedEntry> = feedOrderedByPostedAt();
      expect(
        ordered.map((entry: FeedEntry): string => {
          return entry.markdown;
        }),
      ).toEqual([
        `**${kind.label} #2** added to episode: Title of 002`,
        "Episode severity changed to **Critical**",
      ]);
      expect(ordered[0]!.eventType).toBe(kind.addedEventType);
      expect(ordered[1]!.eventType).toBe(kind.severityChangedEventType);
      expect(ordered[1]!.displayColor).toEqual(Red500);
      expect(ordered[0]!.postedAt.getTime()).toBeLessThan(
        ordered[1]!.postedAt.getTime(),
      );
    });

    test("a grouping rule's join of a less severe record writes only the 'added' entry, with no severity entry (#13648)", async () => {
      world.episodeSeverityId = MAJOR_ID;
      stubRuleJoinOpenEpisode();
      jest.spyOn(EpisodeMembersAddedPost, "queue").mockResolvedValue(false);

      const record: DatabaseBaseModel = recordRow(kind, recordId(3))!;
      const result: GroupingResult = await kind.group(record);

      expect(result).toEqual(
        expect.objectContaining({ grouped: true, isNewEpisode: false }),
      );
      expect(world.episodeSeverityId).toBe(MAJOR_ID);
      expect(severityWrites()).toEqual([]);
      expect(entries()).toEqual([
        `entry: **${kind.label} #3** added to episode: Title of 003`,
      ]);
    });

    test(`one added by hand for OneUptime (${kind.manualAddMethod}): raised once, by its member's own create, with its feed entry after "added" (#13648)`, async () => {
      const record: DatabaseBaseModel = recordRow(kind, recordId(2))!;

      await kind.engine[kind.manualAddMethod]!(record, EPISODE_ID);

      expect(kind.memberService["create"]).toHaveBeenCalledTimes(1);
      expect(kind.raisesAsked()).toEqual([
        {
          episodeId: idOf(EPISODE_ID),
          severityId: CRITICAL_ID,
          onlyIfHigher: true,
        },
      ]);
      expect(severityWrites()).toEqual(["severity: Critical"]);
      expect(entries()).toEqual([
        `entry: **${kind.label} #2** added to episode: Title of 002`,
        "entry: Episode severity changed to **Critical**",
      ]);
      const ordered: Array<FeedEntry> = feedOrderedByPostedAt();
      expect(ordered[0]!.eventType).toBe(kind.addedEventType);
      expect(ordered[1]!.eventType).toBe(kind.severityChangedEventType);
      expect(ordered[1]!.displayColor).toEqual(Red500);
      expect(ordered[0]!.postedAt.getTime()).toBeLessThan(
        ordered[1]!.postedAt.getTime(),
      );
    });

    test(`one less severe added by hand (${kind.manualAddMethod}) writes only the "added" entry, with no severity entry (#13648)`, async () => {
      world.episodeSeverityId = MAJOR_ID;
      const record: DatabaseBaseModel = recordRow(kind, recordId(3))!;

      await kind.engine[kind.manualAddMethod]!(record, EPISODE_ID);

      expect(world.episodeSeverityId).toBe(MAJOR_ID);
      expect(severityWrites()).toEqual([]);
      expect(entries()).toEqual([
        `entry: **${kind.label} #3** added to episode: Title of 003`,
      ]);
    });

    test("unconditional update (onlyIfHigher=false) writes SeverityChanged in the severity's color, stamped at updatedAt (#13648)", async () => {
      world.episodeSeverityId = CRITICAL_ID;

      await kind.updateSeverity(MAJOR_ID, false);

      expect(world.episodeSeverityId).toBe(MAJOR_ID);
      expect(world.feedEntries).toHaveLength(1);
      expect(world.feedEntries[0]).toEqual(
        expect.objectContaining({
          markdown: "Episode severity changed to **Major**",
          eventType: kind.severityChangedEventType,
          displayColor: Orange500,
          postedAt: new Date(world.updatedAtMs),
        }),
      );
    });

    test("a severity without color or name falls back to Yellow500 and Unknown (#13648)", async () => {
      jest
        .spyOn(kind.severityService, "findOneById")
        .mockImplementation((async (read: { id: ObjectID | string }) => {
          const row: DatabaseBaseModel | null = severityRow(
            kind,
            idOf(read.id),
          );
          if (row && idOf(read.id) === CRITICAL_ID) {
            valuesOf(row)["color"] = undefined;
            valuesOf(row)["name"] = undefined;
          }
          return row;
        }) as never);

      await kind.updateSeverity(CRITICAL_ID, true);

      expect(world.feedEntries).toHaveLength(1);
      expect(world.feedEntries[0]).toEqual(
        expect.objectContaining({
          markdown: "Episode severity changed to **Unknown**",
          eventType: kind.severityChangedEventType,
          displayColor: Yellow500,
        }),
      );
    });

    test("unconditional update on a missing episode throws BadDataException and writes no feed entry (#13648)", async () => {
      jest
        .spyOn(kind.episodeService, "findOneById")
        .mockResolvedValue(null as never);

      await expect(kind.updateSeverity(CRITICAL_ID, false)).rejects.toThrow(
        BadDataException,
      );
      expect(world.feedEntries).toEqual([]);
    });
  },
);
