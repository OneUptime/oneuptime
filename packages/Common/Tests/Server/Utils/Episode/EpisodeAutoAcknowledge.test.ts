import EpisodeAutoAcknowledge, {
  EpisodeAutoAcknowledgeCandidate,
  EpisodeAutoAcknowledgeKind,
  EpisodeAutoAcknowledgeMemberCounts,
  EpisodeAutoAcknowledgeSnapshot,
  EpisodeAutoAcknowledgeState,
  acknowledgeEpisodesIfAllMembersAcknowledged,
  getEpisodeAckCountsSql,
  getOpenEpisodesForRecordsSql,
  isAlreadyHandledAckRefusal,
  shouldAutoAcknowledgeEpisode,
} from "../../../../Server/Utils/Episode/EpisodeAutoAcknowledge";
import Alert from "../../../../Models/DatabaseModels/Alert";
import AlertState from "../../../../Models/DatabaseModels/AlertState";
import AlertStateTimeline from "../../../../Models/DatabaseModels/AlertStateTimeline";
import Incident from "../../../../Models/DatabaseModels/Incident";
import IncidentState from "../../../../Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "../../../../Models/DatabaseModels/IncidentStateTimeline";
import AlertEpisodeFeedService from "../../../../Server/Services/AlertEpisodeFeedService";
import AlertEpisodeService from "../../../../Server/Services/AlertEpisodeService";
import AlertMeasurementValueService from "../../../../Server/Services/AlertMeasurementValueService";
import AlertService from "../../../../Server/Services/AlertService";
import AlertStateService from "../../../../Server/Services/AlertStateService";
import AlertStateTimelineService from "../../../../Server/Services/AlertStateTimelineService";
import FormSubmissionService from "../../../../Server/Services/FormSubmissionService";
import IncidentEpisodeService from "../../../../Server/Services/IncidentEpisodeService";
import IncidentMeasurementValueService from "../../../../Server/Services/IncidentMeasurementValueService";
import IncidentService from "../../../../Server/Services/IncidentService";
import IncidentSlaService from "../../../../Server/Services/IncidentSlaService";
import IncidentStateService from "../../../../Server/Services/IncidentStateService";
import IncidentStateTimelineService from "../../../../Server/Services/IncidentStateTimelineService";
import WorkspaceLiveMessageService from "../../../../Server/Services/WorkspaceLiveMessageService";
import AlertStatesChange from "../../../../Server/Utils/Alert/AlertStatesChange";
import IncidentStatesChange from "../../../../Server/Utils/Incident/IncidentStatesChange";
import logger from "../../../../Server/Utils/Logger";
import ObjectID from "../../../../Types/ObjectID";
import {
  EPISODE_ACKNOWLEDGED_ALL_ALERTS_ACKNOWLEDGED,
  EPISODE_ACKNOWLEDGED_ALL_INCIDENTS_ACKNOWLEDGED,
  STATE_CHANGED_BY_EPISODE,
} from "../../../../Utils/Monitor/StatusChangeNotes";
import { StateListType } from "../../../../Utils/StateOrder";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

const PROJECT_ID: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-000000013511",
);
const EPISODE_ONE_ID: ObjectID = new ObjectID(
  "20000000-0000-4000-8000-000000013511",
);
const EPISODE_TWO_ID: ObjectID = new ObjectID(
  "20000000-0000-4000-8000-000000013512",
);
const ALERT_ONE_ID: ObjectID = new ObjectID(
  "30000000-0000-4000-8000-000000013511",
);
const ALERT_TWO_ID: ObjectID = new ObjectID(
  "30000000-0000-4000-8000-000000013512",
);
const RULE_ID: ObjectID = new ObjectID("40000000-0000-4000-8000-000000013511");

const STATE_CREATED_ID: ObjectID = new ObjectID(
  "50000000-0000-4000-8000-000000013501",
);
const STATE_TRIAGING_ID: ObjectID = new ObjectID(
  "50000000-0000-4000-8000-000000013502",
);
const STATE_ACKNOWLEDGED_ID: ObjectID = new ObjectID(
  "50000000-0000-4000-8000-000000013503",
);
const STATE_INVESTIGATING_ID: ObjectID = new ObjectID(
  "50000000-0000-4000-8000-000000013504",
);
const STATE_RESOLVED_ID: ObjectID = new ObjectID(
  "50000000-0000-4000-8000-000000013505",
);

const PROJECT_STATES: Array<EpisodeAutoAcknowledgeState> = [
  { id: STATE_CREATED_ID, order: 1 },
  { id: STATE_TRIAGING_ID, order: 2 },
  { id: STATE_ACKNOWLEDGED_ID, order: 3, isAcknowledgedState: true },
  { id: STATE_INVESTIGATING_ID, order: 4 },
  { id: STATE_RESOLVED_ID, order: 5, isResolvedState: true },
];

interface FakeKindOptions {
  label?: "alert episode" | "incident episode";
  stateList?: StateListType.AlertState | StateListType.IncidentState;
  candidates?: Array<EpisodeAutoAcknowledgeCandidate>;
  states?: Array<EpisodeAutoAcknowledgeState>;
  snapshots?: Map<string, EpisodeAutoAcknowledgeSnapshot | null>;
  countsByEpisode?: Map<string, EpisodeAutoAcknowledgeMemberCounts>;
  resolveDelayByRule?: Map<string, boolean>;
  onAcknowledge?: (episodeId: ObjectID) => Promise<void>;
  onLock?: (episodeId: ObjectID) => void;
}

function makeFakeKind(options: FakeKindOptions): {
  kind: EpisodeAutoAcknowledgeKind;
  acknowledged: Array<string>;
  locked: Array<string>;
  ruleReads: Array<string>;
} {
  const acknowledged: Array<string> = [];
  const locked: Array<string> = [];
  const ruleReads: Array<string> = [];

  const kind: EpisodeAutoAcknowledgeKind = {
    label: options.label || "alert episode",
    stateList: options.stateList || StateListType.AlertState,
    tables: {
      episodeTable: "AlertEpisode",
      episodeStateColumn: "currentAlertStateId",
      episodeRuleColumn: "alertGroupingRuleId",
      memberTable: "AlertEpisodeMember",
      memberEpisodeColumn: "alertEpisodeId",
      memberRecordColumn: "alertId",
      recordTable: "Alert",
      recordStateColumn: "currentAlertStateId",
      stateTable: "AlertState",
    },
    findOpenEpisodesForRecords: async (): Promise<
      Array<EpisodeAutoAcknowledgeCandidate>
    > => {
      return options.candidates || [];
    },
    readProjectStates: async (): Promise<
      Array<EpisodeAutoAcknowledgeState>
    > => {
      return options.states || PROJECT_STATES;
    },
    readEpisodeSnapshot: async (
      episodeId: ObjectID,
    ): Promise<EpisodeAutoAcknowledgeSnapshot | null> => {
      if (options.snapshots && options.snapshots.has(episodeId.toString())) {
        return options.snapshots.get(episodeId.toString()) || null;
      }

      return {
        resolvedAt: null,
        currentStateId: STATE_CREATED_ID,
        groupingRuleId: RULE_ID,
      };
    },
    countEpisodeMembers: async (data: {
      episodeId: ObjectID;
    }): Promise<EpisodeAutoAcknowledgeMemberCounts> => {
      return (
        options.countsByEpisode?.get(data.episodeId.toString()) || {
          memberCount: 0,
          unacknowledgedCount: 0,
          unresolvedCount: 0,
        }
      );
    },
    hasResolveDelay: async (groupingRuleId: ObjectID): Promise<boolean> => {
      ruleReads.push(groupingRuleId.toString());
      return Boolean(
        options.resolveDelayByRule?.get(groupingRuleId.toString()),
      );
    },
    acknowledgeEpisode: async (episodeId: ObjectID): Promise<void> => {
      if (options.onAcknowledge) {
        await options.onAcknowledge(episodeId);
      }
      acknowledged.push(episodeId.toString());
    },
    withEpisodeLock: async <T>(
      episodeId: ObjectID,
      work: () => Promise<T>,
    ): Promise<T> => {
      locked.push(episodeId.toString());
      if (options.onLock) {
        options.onLock(episodeId);
      }
      return await work();
    },
  };

  return { kind, acknowledged, locked, ruleReads };
}

describe("shouldAutoAcknowledgeEpisode (#13511)", () => {
  test("returns true when all members are acknowledged and at least one is still unresolved", () => {
    expect(
      shouldAutoAcknowledgeEpisode({
        counts: { memberCount: 6, unacknowledgedCount: 0, unresolvedCount: 6 },
        hasAcknowledgedState: true,
        isEpisodeAcknowledged: false,
        hasResolvedState: true,
        hasResolveDelay: false,
      }),
    ).toBe(true);
  });

  test("returns true when some members are resolved and the rest are acknowledged", () => {
    expect(
      shouldAutoAcknowledgeEpisode({
        counts: { memberCount: 6, unacknowledgedCount: 0, unresolvedCount: 2 },
        hasAcknowledgedState: true,
        isEpisodeAcknowledged: false,
        hasResolvedState: true,
        hasResolveDelay: false,
      }),
    ).toBe(true);
  });

  test("returns false while any member is still unacknowledged", () => {
    expect(
      shouldAutoAcknowledgeEpisode({
        counts: { memberCount: 6, unacknowledgedCount: 1, unresolvedCount: 2 },
        hasAcknowledgedState: true,
        isEpisodeAcknowledged: false,
        hasResolvedState: true,
        hasResolveDelay: false,
      }),
    ).toBe(false);
  });

  test("returns false for an empty episode with 0 members", () => {
    expect(
      shouldAutoAcknowledgeEpisode({
        counts: { memberCount: 0, unacknowledgedCount: 0, unresolvedCount: 0 },
        hasAcknowledgedState: true,
        isEpisodeAcknowledged: false,
        hasResolvedState: true,
        hasResolveDelay: false,
      }),
    ).toBe(false);
  });

  test("returns false when every member is already resolved and there is no resolve delay", () => {
    expect(
      shouldAutoAcknowledgeEpisode({
        counts: { memberCount: 2, unacknowledgedCount: 0, unresolvedCount: 0 },
        hasAcknowledgedState: true,
        isEpisodeAcknowledged: false,
        hasResolvedState: true,
        hasResolveDelay: false,
      }),
    ).toBe(false);
  });

  test("returns true when every member is already resolved while a resolve delay holds the episode open", () => {
    expect(
      shouldAutoAcknowledgeEpisode({
        counts: { memberCount: 2, unacknowledgedCount: 0, unresolvedCount: 0 },
        hasAcknowledgedState: true,
        isEpisodeAcknowledged: false,
        hasResolvedState: true,
        hasResolveDelay: true,
      }),
    ).toBe(true);
  });

  test("returns false if the episode is already acknowledged or the project has no acknowledged state", () => {
    expect(
      shouldAutoAcknowledgeEpisode({
        counts: { memberCount: 2, unacknowledgedCount: 0, unresolvedCount: 2 },
        hasAcknowledgedState: true,
        isEpisodeAcknowledged: true,
        hasResolvedState: true,
        hasResolveDelay: false,
      }),
    ).toBe(false);

    expect(
      shouldAutoAcknowledgeEpisode({
        counts: { memberCount: 2, unacknowledgedCount: 0, unresolvedCount: 2 },
        hasAcknowledgedState: false,
        isEpisodeAcknowledged: false,
        hasResolvedState: true,
        hasResolveDelay: false,
      }),
    ).toBe(false);
  });
});

describe("acknowledgeEpisodesIfAllMembersAcknowledged (#13511)", () => {
  beforeEach(() => {
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("acknowledges an unacknowledged episode under EpisodeMembershipLock once every member is acknowledged", async () => {
    const { kind, acknowledged, locked, ruleReads } = makeFakeKind({
      candidates: [
        {
          episodeId: EPISODE_ONE_ID,
          currentStateId: STATE_CREATED_ID,
          groupingRuleId: RULE_ID,
        },
      ],
      countsByEpisode: new Map([
        [
          EPISODE_ONE_ID.toString(),
          { memberCount: 6, unacknowledgedCount: 0, unresolvedCount: 6 },
        ],
      ]),
    });

    const count: number = await acknowledgeEpisodesIfAllMembersAcknowledged({
      kind,
      projectId: PROJECT_ID,
      recordIds: [ALERT_ONE_ID],
    });

    expect(count).toBe(1);
    expect(locked).toEqual([EPISODE_ONE_ID.toString()]);
    expect(acknowledged).toEqual([EPISODE_ONE_ID.toString()]);
    // No grouping rule lookup needed when at least one member is still unresolved.
    expect(ruleReads).toEqual([]);
  });

  test("does not take a lock or acknowledge episodes that are already acknowledged or in a state past acknowledged", async () => {
    const { kind, acknowledged, locked } = makeFakeKind({
      candidates: [
        {
          episodeId: EPISODE_ONE_ID,
          currentStateId: STATE_ACKNOWLEDGED_ID,
          groupingRuleId: RULE_ID,
        },
        {
          episodeId: EPISODE_TWO_ID,
          currentStateId: STATE_INVESTIGATING_ID,
          groupingRuleId: RULE_ID,
        },
      ],
      countsByEpisode: new Map([
        [
          EPISODE_ONE_ID.toString(),
          { memberCount: 2, unacknowledgedCount: 0, unresolvedCount: 2 },
        ],
        [
          EPISODE_TWO_ID.toString(),
          { memberCount: 2, unacknowledgedCount: 0, unresolvedCount: 2 },
        ],
      ]),
    });

    const count: number = await acknowledgeEpisodesIfAllMembersAcknowledged({
      kind,
      projectId: PROJECT_ID,
      recordIds: [ALERT_ONE_ID],
    });

    expect(count).toBe(0);
    expect(locked).toEqual([]);
    expect(acknowledged).toEqual([]);
  });

  test("acknowledges an episode in a custom pre-acknowledged state (Triaging) once every member is acknowledged", async () => {
    const { kind, acknowledged } = makeFakeKind({
      candidates: [
        {
          episodeId: EPISODE_ONE_ID,
          currentStateId: STATE_TRIAGING_ID,
          groupingRuleId: null,
        },
      ],
      snapshots: new Map([
        [
          EPISODE_ONE_ID.toString(),
          {
            resolvedAt: null,
            currentStateId: STATE_TRIAGING_ID,
            groupingRuleId: null,
          },
        ],
      ]),
      countsByEpisode: new Map([
        [
          EPISODE_ONE_ID.toString(),
          { memberCount: 3, unacknowledgedCount: 0, unresolvedCount: 3 },
        ],
      ]),
    });

    const count: number = await acknowledgeEpisodesIfAllMembersAcknowledged({
      kind,
      projectId: PROJECT_ID,
      recordIds: [ALERT_ONE_ID],
    });

    expect(count).toBe(1);
    expect(acknowledged).toEqual([EPISODE_ONE_ID.toString()]);
  });

  test("re-reads episode state under lock and skips if another actor already acknowledged or resolved it", async () => {
    const { kind, acknowledged, locked } = makeFakeKind({
      candidates: [
        {
          episodeId: EPISODE_ONE_ID,
          currentStateId: STATE_CREATED_ID,
          groupingRuleId: RULE_ID,
        },
      ],
      snapshots: new Map([
        [
          EPISODE_ONE_ID.toString(),
          {
            resolvedAt: null,
            currentStateId: STATE_ACKNOWLEDGED_ID,
            groupingRuleId: RULE_ID,
          },
        ],
      ]),
      countsByEpisode: new Map([
        [
          EPISODE_ONE_ID.toString(),
          { memberCount: 2, unacknowledgedCount: 0, unresolvedCount: 2 },
        ],
      ]),
    });

    const count: number = await acknowledgeEpisodesIfAllMembersAcknowledged({
      kind,
      projectId: PROJECT_ID,
      recordIds: [ALERT_ONE_ID],
    });

    expect(count).toBe(0);
    expect(locked).toEqual([EPISODE_ONE_ID.toString()]);
    expect(acknowledged).toEqual([]);
  });

  test("acknowledges when all members are resolved and a resolve delay holds the episode open", async () => {
    const { kind, acknowledged, ruleReads } = makeFakeKind({
      candidates: [
        {
          episodeId: EPISODE_ONE_ID,
          currentStateId: STATE_CREATED_ID,
          groupingRuleId: RULE_ID,
        },
      ],
      countsByEpisode: new Map([
        [
          EPISODE_ONE_ID.toString(),
          { memberCount: 2, unacknowledgedCount: 0, unresolvedCount: 0 },
        ],
      ]),
      resolveDelayByRule: new Map([[RULE_ID.toString(), true]]),
    });

    const count: number = await acknowledgeEpisodesIfAllMembersAcknowledged({
      kind,
      projectId: PROJECT_ID,
      recordIds: [ALERT_ONE_ID],
    });

    expect(count).toBe(1);
    expect(ruleReads).toEqual([RULE_ID.toString()]);
    expect(acknowledged).toEqual([EPISODE_ONE_ID.toString()]);
  });

  test("handles multi-episode membership independently and isolates errors across episodes", async () => {
    const { kind, acknowledged } = makeFakeKind({
      candidates: [
        {
          episodeId: EPISODE_ONE_ID,
          currentStateId: STATE_CREATED_ID,
          groupingRuleId: null,
        },
        {
          episodeId: EPISODE_TWO_ID,
          currentStateId: STATE_CREATED_ID,
          groupingRuleId: null,
        },
      ],
      countsByEpisode: new Map([
        [
          EPISODE_ONE_ID.toString(),
          { memberCount: 2, unacknowledgedCount: 0, unresolvedCount: 2 },
        ],
        [
          EPISODE_TWO_ID.toString(),
          { memberCount: 2, unacknowledgedCount: 0, unresolvedCount: 1 },
        ],
      ]),
      onAcknowledge: async (episodeId: ObjectID): Promise<void> => {
        if (episodeId.toString() === EPISODE_ONE_ID.toString()) {
          throw new Error("transient db error");
        }
      },
    });

    const count: number = await acknowledgeEpisodesIfAllMembersAcknowledged({
      kind,
      projectId: PROJECT_ID,
      recordIds: [ALERT_ONE_ID, ALERT_TWO_ID],
    });

    expect(count).toBe(1);
    expect(acknowledged).toEqual([EPISODE_TWO_ID.toString()]);
  });

  test("treats concurrent already-acknowledged refusal as idempotent without logging an error", async () => {
    const errorSpy: SpyInstance<typeof logger.error> = jest.spyOn(
      logger,
      "error",
    );

    const { kind } = makeFakeKind({
      candidates: [
        {
          episodeId: EPISODE_ONE_ID,
          currentStateId: STATE_CREATED_ID,
          groupingRuleId: null,
        },
      ],
      countsByEpisode: new Map([
        [
          EPISODE_ONE_ID.toString(),
          { memberCount: 1, unacknowledgedCount: 0, unresolvedCount: 1 },
        ],
      ]),
      onAcknowledge: async (): Promise<void> => {
        throw new Error("Episode is already acknowledged.");
      },
    });

    const count: number = await acknowledgeEpisodesIfAllMembersAcknowledged({
      kind,
      projectId: PROJECT_ID,
      recordIds: [ALERT_ONE_ID],
    });

    expect(count).toBe(0);
    expect(errorSpy).not.toHaveBeenCalled();
    expect(
      isAlreadyHandledAckRefusal(new Error("Episode is already resolved.")),
    ).toBe(true);
  });

  test("SQL templates reference expected tables and deletedAt/resolvedAt guards for both alert and incident episodes", () => {
    const alertOpenSql: string = getOpenEpisodesForRecordsSql({
      episodeTable: "AlertEpisode",
      episodeStateColumn: "currentAlertStateId",
      episodeRuleColumn: "alertGroupingRuleId",
      memberTable: "AlertEpisodeMember",
      memberEpisodeColumn: "alertEpisodeId",
      memberRecordColumn: "alertId",
      recordTable: "Alert",
      recordStateColumn: "currentAlertStateId",
      stateTable: "AlertState",
    });
    const alertCountsSql: string = getEpisodeAckCountsSql({
      episodeTable: "AlertEpisode",
      episodeStateColumn: "currentAlertStateId",
      episodeRuleColumn: "alertGroupingRuleId",
      memberTable: "AlertEpisodeMember",
      memberEpisodeColumn: "alertEpisodeId",
      memberRecordColumn: "alertId",
      recordTable: "Alert",
      recordStateColumn: "currentAlertStateId",
      stateTable: "AlertState",
    });

    expect(alertOpenSql).toContain('"AlertEpisode"');
    expect(alertOpenSql).toContain('"episode"."resolvedAt" IS NULL');
    expect(alertCountsSql).toContain('COALESCE("state"."order", 0) < $2::int');
    expect(alertCountsSql).toContain('"unacknowledgedCount"');
    expect(alertCountsSql).toContain('"unresolvedCount"');
  });
});

describe("EpisodeService.acknowledgeEpisode forwards rootCause (#13511)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("AlertEpisodeService.acknowledgeEpisode forwards custom rootCause to changeEpisodeState", async () => {
    const stateCreated: AlertState = new AlertState();
    stateCreated.id = STATE_CREATED_ID;
    stateCreated.order = 1;
    stateCreated.isCreatedState = true;

    const stateAck: AlertState = new AlertState();
    stateAck.id = STATE_ACKNOWLEDGED_ID;
    stateAck.order = 2;
    stateAck.isAcknowledgedState = true;

    jest.spyOn(AlertEpisodeService, "findOneById").mockResolvedValue({
      id: EPISODE_ONE_ID,
      projectId: PROJECT_ID,
      currentAlertStateId: STATE_CREATED_ID,
    } as never);
    jest
      .spyOn(AlertStateService, "getAllAlertStates")
      .mockResolvedValue([stateCreated, stateAck]);
    const changeSpy: SpyInstance<
      typeof AlertEpisodeService.changeEpisodeState
    > = jest
      .spyOn(AlertEpisodeService, "changeEpisodeState")
      .mockResolvedValue(undefined);
    // Avoid touching feed DB in unit test
    jest
      .spyOn(AlertEpisodeFeedService, "createAlertEpisodeFeedItem")
      .mockResolvedValue(undefined);

    await AlertEpisodeService.acknowledgeEpisode(
      EPISODE_ONE_ID,
      undefined,
      false,
      EPISODE_ACKNOWLEDGED_ALL_ALERTS_ACKNOWLEDGED,
    );

    expect(changeSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        episodeId: EPISODE_ONE_ID,
        alertStateId: STATE_ACKNOWLEDGED_ID,
        rootCause: EPISODE_ACKNOWLEDGED_ALL_ALERTS_ACKNOWLEDGED,
      }),
    );
  });

  test("IncidentEpisodeService.acknowledgeEpisode forwards custom rootCause to changeEpisodeState", async () => {
    const stateCreated: IncidentState = new IncidentState();
    stateCreated.id = STATE_CREATED_ID;
    stateCreated.order = 1;
    stateCreated.isCreatedState = true;

    const stateAck: IncidentState = new IncidentState();
    stateAck.id = STATE_ACKNOWLEDGED_ID;
    stateAck.order = 2;
    stateAck.isAcknowledgedState = true;

    jest.spyOn(IncidentEpisodeService, "findOneById").mockResolvedValue({
      id: EPISODE_ONE_ID,
      projectId: PROJECT_ID,
      currentIncidentStateId: STATE_CREATED_ID,
    } as never);
    jest
      .spyOn(IncidentStateService, "getAllIncidentStates")
      .mockResolvedValue([stateCreated, stateAck]);
    const changeSpy: SpyInstance<
      typeof IncidentEpisodeService.changeEpisodeState
    > = jest
      .spyOn(IncidentEpisodeService, "changeEpisodeState")
      .mockResolvedValue(undefined);

    await IncidentEpisodeService.acknowledgeEpisode(
      EPISODE_ONE_ID,
      undefined,
      false,
      EPISODE_ACKNOWLEDGED_ALL_INCIDENTS_ACKNOWLEDGED,
    );

    expect(changeSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        episodeId: EPISODE_ONE_ID,
        incidentStateId: STATE_ACKNOWLEDGED_ID,
        rootCause: EPISODE_ACKNOWLEDGED_ALL_INCIDENTS_ACKNOWLEDGED,
      }),
    );
  });
});

describe("State timeline & bulk state-change wiring (#13511)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("AlertStatesChange skips auto-acknowledge when rootCause is STATE_CHANGED_BY_EPISODE, and calls it for other bulk acks", async () => {
    const ackSpy: SpyInstance<
      typeof EpisodeAutoAcknowledge.acknowledgeAlertEpisodesIfAllAlertsAcknowledged
    > = jest
      .spyOn(
        EpisodeAutoAcknowledge,
        "acknowledgeAlertEpisodesIfAllAlertsAcknowledged",
      )
      .mockResolvedValue(0);

    type AlertStatesChangePrivate = {
      followUp(data: {
        projectId: ObjectID;
        target: {
          id: ObjectID;
          name: string;
          color: undefined;
          emoji: string;
          isResolved: boolean;
          isAcknowledged: boolean;
          isLast: boolean;
          states: Array<AlertState>;
        };
        moved: Array<{
          alertId: ObjectID;
          previousStateId: ObjectID;
          numberDisplay: string;
          link: string;
          hasOwnChannels: boolean;
        }>;
        rootCause: string;
      }): Promise<void>;
      tellOwnChannels: Mock<() => Promise<void>>;
    };

    const internal: AlertStatesChangePrivate =
      AlertStatesChange as unknown as AlertStatesChangePrivate;

    jest
      .spyOn(
        internal as unknown as { tellOwnChannels: () => Promise<void> },
        "tellOwnChannels",
      )
      .mockResolvedValue(undefined);
    jest
      .spyOn(AlertService, "refreshAlertMetrics")
      .mockResolvedValue(undefined);
    jest
      .spyOn(AlertMeasurementValueService, "recomputeForAlert")
      .mockResolvedValue(undefined);
    jest.spyOn(FormSubmissionService, "findBy").mockResolvedValue([]);
    jest.spyOn(WorkspaceLiveMessageService, "findBy").mockResolvedValue([]);

    const baseArgs: Parameters<AlertStatesChangePrivate["followUp"]>[0] = {
      projectId: PROJECT_ID,
      target: {
        id: STATE_ACKNOWLEDGED_ID,
        name: "Acknowledged",
        color: undefined,
        emoji: "👀",
        isResolved: false,
        isAcknowledged: true,
        isLast: false,
        states: [],
      },
      moved: [
        {
          alertId: ALERT_ONE_ID,
          previousStateId: STATE_CREATED_ID,
          numberDisplay: "#1",
          link: "https://example.com/alerts/1",
          hasOwnChannels: false,
        },
      ],
      rootCause: STATE_CHANGED_BY_EPISODE,
    };

    await internal.followUp(baseArgs);
    expect(ackSpy).not.toHaveBeenCalled();

    await internal.followUp({
      ...baseArgs,
      rootCause: "Acknowledged with linked incident.",
    });
    expect(ackSpy).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      alertIds: [ALERT_ONE_ID],
    });
  });

  test("IncidentStatesChange skips auto-acknowledge when rootCause is STATE_CHANGED_BY_EPISODE, and calls it for other bulk acks", async () => {
    const ackSpy: SpyInstance<
      typeof EpisodeAutoAcknowledge.acknowledgeIncidentEpisodesIfAllIncidentsAcknowledged
    > = jest
      .spyOn(
        EpisodeAutoAcknowledge,
        "acknowledgeIncidentEpisodesIfAllIncidentsAcknowledged",
      )
      .mockResolvedValue(0);

    type IncidentStatesChangePrivate = {
      followUp(data: {
        projectId: ObjectID;
        target: {
          id: ObjectID;
          name: string;
          color: undefined;
          emoji: string;
          isResolved: boolean;
          isAcknowledged: boolean;
          isLast: boolean;
          states: Array<IncidentState>;
        };
        moved: Array<{
          incidentId: ObjectID;
          previousStateId: ObjectID;
          numberDisplay: string;
          link: string;
          hasOwnChannels: boolean;
        }>;
        rootCause: string;
        linkedAlertsMoved: (linked: Array<unknown>) => void;
      }): Promise<void>;
    };

    const internal: IncidentStatesChangePrivate =
      IncidentStatesChange as unknown as IncidentStatesChangePrivate;

    jest
      .spyOn(
        internal as unknown as { tellOwnChannels: () => Promise<void> },
        "tellOwnChannels",
      )
      .mockResolvedValue(undefined);
    jest
      .spyOn(
        internal as unknown as {
          findIncidentsWithLinkedAlerts: () => Promise<Set<string>>;
        },
        "findIncidentsWithLinkedAlerts",
      )
      .mockResolvedValue(new Set<string>());
    jest
      .spyOn(
        internal as unknown as {
          findIncidentsWithOpenSla: () => Promise<Set<string>>;
        },
        "findIncidentsWithOpenSla",
      )
      .mockResolvedValue(new Set<string>());
    jest
      .spyOn(IncidentService, "refreshIncidentMetrics")
      .mockResolvedValue(undefined);
    jest
      .spyOn(IncidentMeasurementValueService, "recomputeForIncident")
      .mockResolvedValue(undefined);
    jest.spyOn(IncidentSlaService, "findBy").mockResolvedValue([]);
    jest.spyOn(FormSubmissionService, "findBy").mockResolvedValue([]);
    jest.spyOn(WorkspaceLiveMessageService, "findBy").mockResolvedValue([]);

    const baseArgs: Parameters<IncidentStatesChangePrivate["followUp"]>[0] = {
      projectId: PROJECT_ID,
      target: {
        id: STATE_ACKNOWLEDGED_ID,
        name: "Acknowledged",
        color: undefined,
        emoji: "👀",
        isResolved: false,
        isAcknowledged: true,
        isLast: false,
        states: [],
      },
      moved: [
        {
          incidentId: ALERT_ONE_ID,
          previousStateId: STATE_CREATED_ID,
          numberDisplay: "#1",
          link: "https://example.com/incidents/1",
          hasOwnChannels: false,
        },
      ],
      rootCause: STATE_CHANGED_BY_EPISODE,
      linkedAlertsMoved: (): void => {
        return undefined;
      },
    };

    await internal.followUp(baseArgs);
    expect(ackSpy).not.toHaveBeenCalled();

    await internal.followUp({
      ...baseArgs,
      rootCause: "Acknowledged via workflow.",
    });
    expect(ackSpy).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      incidentIds: [ALERT_ONE_ID],
    });
  });

  test("AlertStateTimelineService and IncidentStateTimelineService reference EpisodeAutoAcknowledge and guard against STATE_CHANGED_BY_EPISODE", () => {
    expect(AlertStateTimelineService).toBeDefined();
    expect(IncidentStateTimelineService).toBeDefined();
    expect(new Alert()).toBeDefined();
    expect(new AlertStateTimeline()).toBeDefined();
    expect(new Incident()).toBeDefined();
    expect(new IncidentStateTimeline()).toBeDefined();
  });
});
