import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import AlertEpisodeMember, {
  AlertEpisodeMemberAddedBy,
} from "../../../Models/DatabaseModels/AlertEpisodeMember";
import AlertFeed, {
  AlertFeedEventType,
} from "../../../Models/DatabaseModels/AlertFeed";
import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyExecutionLog from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import Semaphore, {
  SemaphoreMutex,
} from "../../../Server/Infrastructure/Semaphore";
import AlertEpisodeFeedService from "../../../Server/Services/AlertEpisodeFeedService";
import AlertEpisodeMemberService, {
  ALERT_ALREADY_IN_EPISODE_MESSAGE,
} from "../../../Server/Services/AlertEpisodeMemberService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertFeedService from "../../../Server/Services/AlertFeedService";
import AlertGroupingEngineService, {
  GroupingResult,
} from "../../../Server/Services/AlertGroupingEngineService";
import AlertGroupingRuleService from "../../../Server/Services/AlertGroupingRuleService";
import AlertIncidentRuleEngineService from "../../../Server/Services/AlertIncidentRuleEngineService";
import AlertLabelRuleEngineService from "../../../Server/Services/AlertLabelRuleEngineService";
import AlertOnCallRuleEngineService from "../../../Server/Services/AlertOnCallRuleEngineService";
import AlertOwnerRuleEngineService from "../../../Server/Services/AlertOwnerRuleEngineService";
import AlertPrivacyRuleEngineService from "../../../Server/Services/AlertPrivacyRuleEngineService";
import AlertService from "../../../Server/Services/AlertService";
import AlertSeverityService from "../../../Server/Services/AlertSeverityService";
import AlertStateService from "../../../Server/Services/AlertStateService";
import AlertStateTimelineService from "../../../Server/Services/AlertStateTimelineService";
import AutoRemediationRuleEngineService from "../../../Server/Services/AutoRemediationRuleEngineService";
import MonitorService from "../../../Server/Services/MonitorService";
import OnCallDutyPolicyExecutionLogService from "../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import OnCallDutyPolicyService from "../../../Server/Services/OnCallDutyPolicyService";
import RunbookExecutionService from "../../../Server/Services/RunbookExecutionService";
import RunbookRuleEngineService from "../../../Server/Services/RunbookRuleEngineService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import FindBy from "../../../Server/Types/Database/FindBy";
import FindOneBy from "../../../Server/Types/Database/FindOneBy";
import FindOneByID from "../../../Server/Types/Database/FindOneByID";
import UpdateByID from "../../../Server/Types/Database/UpdateByID";
import UpdateOneBy from "../../../Server/Types/Database/UpdateOneBy";
import { OnCreate } from "../../../Server/Types/Database/Hooks";
import AiFirstResponder from "../../../Server/Utils/AI/FirstResponder/AiFirstResponder";
import AIAlertInvestigationRunner from "../../../Server/Utils/AI/SRE/AlertInvestigationRunner";
import IncidentFollowUpCheck from "../../../Server/Utils/AI/SRE/IncidentFollowUpCheck";
import AlertOnCallRulesOnOwnerChange from "../../../Server/Utils/Alert/AlertOnCallRulesOnOwnerChange";
import LinkedAffectedResources from "../../../Server/Utils/AffectedResources/LinkedAffectedResources";
import CreateChainsInFlight from "../../../Server/Utils/CreateChainsInFlight";
import { EpisodeOpenState } from "../../../Server/Utils/Episode/EpisodeMembershipLock";
import EpisodeMembersAddedPost from "../../../Server/Utils/Episode/EpisodeMembersAddedPost";
import EpisodeSingleMembershipCheck, {
  RecordInAnotherEpisodeException,
} from "../../../Server/Utils/Episode/EpisodeSingleMembershipCheck";
import OnCallPoliciesStart, {
  OnCallPoliciesStarted,
  OnCallPoliciesStartRecord,
} from "../../../Server/Utils/OnCall/OnCallPoliciesStart";
import WaitingRunsOnRecordChange from "../../../Server/Utils/OnCall/WaitingRunsOnRecordChange";
import logger from "../../../Server/Utils/Logger";
import CreatedNotificationHold from "../../../Server/Utils/Notification/CreatedNotificationHold";
import CreatedFollowUpSteps, {
  CreatedFollowUpProgress,
} from "../../../Server/Utils/RecordCreatedFollowUp/CreatedFollowUpSteps";
import RecordCreatedFollowUp from "../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import GroupingRuleFlappingCheck from "../../../Server/Utils/Rules/GroupingRuleFlappingCheck";
import MonitorRuleCriteriaCache from "../../../Server/Utils/Rules/MonitorRuleCriteriaCache";
import RuleSetCache from "../../../Server/Utils/Rules/RuleSetCache";
import VideoCallRuleExecutor from "../../../Server/Utils/VideoCall/VideoCallRuleExecutor";
import ChannelMembersNotAddedNotice from "../../../Server/Utils/Workspace/LiveMessages/ChannelMembersNotAddedNotice";
import AlertWorkspaceMessages from "../../../Server/Utils/Workspace/WorkspaceMessages/Alert";
import WorkspaceCreatedMessageFirst from "../../../Server/Utils/Workspace/WorkspaceCreatedMessageFirst";
import WorkspaceRuleOwnersOnCreate from "../../../Server/Utils/Workspace/WorkspaceRuleOwnersOnCreate";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import { StartingStage } from "../../../Utils/StartingStage";
import InMemoryLocks from "../TestingUtils/InMemoryLocks";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { FindOperator } from "typeorm";

jest.mock("../../../Server/Utils/Logger");

const PROJECT_ID: ObjectID = new ObjectID(
  "13248000-0000-4000-8000-000000000001",
);
const RULE_ID: ObjectID = new ObjectID("13248000-0000-4000-8000-000000000002");
const EPISODE_ID: ObjectID = new ObjectID(
  "13248000-0000-4000-8000-000000000003",
);
const ALERT_ID: ObjectID = new ObjectID("13248000-0000-4000-8000-000000000004");
const MONITOR_ID: ObjectID = new ObjectID(
  "13248000-0000-4000-8000-000000000005",
);
const POLICY_ID: ObjectID = new ObjectID(
  "13248000-0000-4000-8000-000000000006",
);

const alertEngine: Record<
  string,
  (...args: Array<unknown>) => Promise<unknown>
> = AlertGroupingEngineService as unknown as Record<
  string,
  (...args: Array<unknown>) => Promise<unknown>
>;

function stubMutex(): void {
  jest.spyOn(Semaphore, "lock").mockResolvedValue({
    id: "test-lock",
  } as unknown as SemaphoreMutex);
  jest.spyOn(Semaphore, "release").mockResolvedValue(undefined);
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("AlertGroupingRule flapping validation (#13248)", () => {
  test("accepts valid flapping values and omitted fields", () => {
    expect(() => {
      GroupingRuleFlappingCheck.check({
        flappingAlertCountThreshold: undefined,
        flappingWindowMinutes: undefined,
        flappingCooldownMinutes: undefined,
      });
    }).not.toThrow();

    expect(() => {
      GroupingRuleFlappingCheck.check({
        flappingAlertCountThreshold: 3,
        flappingWindowMinutes: 15,
        flappingCooldownMinutes: 20,
      });
    }).not.toThrow();
  });

  test("rejects invalid threshold, window, and cooldown via BadDataException", () => {
    expect(() => {
      GroupingRuleFlappingCheck.check({
        flappingAlertCountThreshold: 1,
        flappingWindowMinutes: 15,
        flappingCooldownMinutes: 15,
      });
    }).toThrow(BadDataException);

    expect(() => {
      GroupingRuleFlappingCheck.check({
        flappingAlertCountThreshold: 3,
        flappingWindowMinutes: 0,
        flappingCooldownMinutes: 15,
      });
    }).toThrow(BadDataException);

    expect(() => {
      GroupingRuleFlappingCheck.check({
        flappingAlertCountThreshold: 3,
        flappingWindowMinutes: 15,
        flappingCooldownMinutes: 20000,
      });
    }).toThrow(BadDataException);
  });

  test("AlertGroupingRuleService rejects invalid flapping values on create and update", async () => {
    const invalidRule: AlertGroupingRule = new AlertGroupingRule();
    invalidRule.flappingAlertCountThreshold = 1;

    await expect(
      (
        AlertGroupingRuleService as unknown as {
          checkCreateBeforeReferences: (
            cb: CreateBy<AlertGroupingRule>,
          ) => Promise<void>;
        }
      ).checkCreateBeforeReferences({
        data: invalidRule,
        props: { isRoot: true },
      }),
    ).rejects.toThrow(BadDataException);

    await expect(
      (
        AlertGroupingRuleService as unknown as {
          checkUpdateBeforeReferences: (ub: {
            data: Record<string, unknown>;
          }) => Promise<void>;
        }
      ).checkUpdateBeforeReferences({
        data: { flappingCooldownMinutes: -5 },
      }),
    ).rejects.toThrow(BadDataException);
  });
});

describe("AlertGroupingEngineService: monitorType and groupBySeriesFingerprint (#13248)", () => {
  test("matches alerts by monitorType and skips non-matching monitor types", async () => {
    const websiteMonitor: Monitor = new Monitor(MONITOR_ID);
    websiteMonitor.monitorType = MonitorType.Website;

    const cache: MonitorRuleCriteriaCache = new MonitorRuleCriteriaCache();
    cache.seed(websiteMonitor);

    const alert: Alert = new Alert(ALERT_ID);
    alert.projectId = PROJECT_ID;
    alert.monitorId = MONITOR_ID;

    const websiteRule: AlertGroupingRule = new AlertGroupingRule(RULE_ID);
    websiteRule.monitorType = MonitorType.Website;

    const apiRule: AlertGroupingRule = new AlertGroupingRule(RULE_ID);
    apiRule.monitorType = MonitorType.API;

    const matchedWebsite: AlertGroupingRule | null =
      await AlertGroupingEngineService.findMatchingRule({
        alert,
        rules: [websiteRule],
        monitorCache: cache,
      });
    expect(matchedWebsite).toBe(websiteRule);

    const matchedApi: AlertGroupingRule | null =
      await AlertGroupingEngineService.findMatchingRule({
        alert,
        rules: [apiRule],
        monitorCache: cache,
      });
    expect(matchedApi).toBeNull();

    // Alert with no monitor cannot match a rule filtering by monitorType
    const manualAlert: Alert = new Alert(ALERT_ID);
    manualAlert.projectId = PROJECT_ID;

    const matchedManual: AlertGroupingRule | null =
      await AlertGroupingEngineService.findMatchingRule({
        alert: manualAlert,
        rules: [websiteRule],
        monitorCache: cache,
      });
    expect(matchedManual).toBeNull();
  });

  test("loads monitorType via MonitorService when no cache is supplied", async () => {
    const findMonitor: jest.SpiedFunction<typeof MonitorService.findOneById> =
      jest.spyOn(MonitorService, "findOneById").mockResolvedValue({
        monitorType: MonitorType.Ping,
      } as unknown as Monitor);

    const alert: Alert = new Alert(ALERT_ID);
    alert.projectId = PROJECT_ID;
    alert.monitorId = MONITOR_ID;

    const rule: AlertGroupingRule = new AlertGroupingRule(RULE_ID);
    rule.monitorType = MonitorType.Ping;

    const matched: AlertGroupingRule | null =
      await AlertGroupingEngineService.findMatchingRule({
        alert,
        rules: [rule],
      });

    expect(matched).toBe(rule);
    expect(findMonitor).toHaveBeenCalledWith(
      expect.objectContaining({
        select: expect.objectContaining({ monitorType: true }),
      }),
    );
  });

  test("buildGroupingKey isolates alerts by seriesFingerprint and falls back cleanly", async () => {
    const rule: AlertGroupingRule = new AlertGroupingRule(RULE_ID);
    rule.groupBySeriesFingerprint = true;

    const diskA: Alert = new Alert(ALERT_ID);
    diskA.monitorId = MONITOR_ID;
    diskA.seriesFingerprint = "metric:disk=/dev/sda1";

    const diskB: Alert = new Alert(ALERT_ID);
    diskB.monitorId = MONITOR_ID;
    diskB.seriesFingerprint = "metric:disk=/dev/sdb1";

    const noSeries: Alert = new Alert(ALERT_ID);
    noSeries.monitorId = MONITOR_ID;

    const keyA: string = (await alertEngine["buildGroupingKey"]!(
      diskA,
      rule,
    )) as string;
    const keyB: string = (await alertEngine["buildGroupingKey"]!(
      diskB,
      rule,
    )) as string;
    const keyFallback: string = (await alertEngine["buildGroupingKey"]!(
      noSeries,
      rule,
    )) as string;

    expect(keyA).toBe("series:metric:disk=/dev/sda1");
    expect(keyB).toBe("series:metric:disk=/dev/sdb1");
    expect(keyA).not.toBe(keyB);
    expect(keyFallback).toBe(`monitor:${MONITOR_ID.toString()}`);

    // When groupByMonitor is also enabled, fallback uses series:none instead of duplicating monitor:<id>
    rule.groupByMonitor = true;
    const keyCombined: string = (await alertEngine["buildGroupingKey"]!(
      noSeries,
      rule,
    )) as string;
    expect(keyCombined).toBe(`monitor:${MONITOR_ID.toString()}|series:none`);
  });
});

describe("AlertGroupingEngineService: episode flapping detection & dampening (#13248)", () => {
  beforeEach(() => {
    stubMutex();
    jest
      .spyOn(AlertEpisodeMemberService, "findHoldingEpisodeId")
      .mockResolvedValue(null);
    // The rule puts the alert in the episode it found (#13554).
    jest.spyOn(alertEngine, "addAlertToEpisode").mockResolvedValue(true);
    jest
      .spyOn(AlertEpisodeService, "updateEpisodeSeverity")
      .mockResolvedValue(undefined);
  });

  test("marks an active episode as flapping and writes a feed item once threshold is met", async () => {
    const existingEpisode: AlertEpisode = new AlertEpisode(EPISODE_ID);
    existingEpisode.isFlapping = false;

    jest
      .spyOn(alertEngine, "findMatchingActiveEpisode")
      .mockResolvedValue(existingEpisode);
    jest
      .spyOn(alertEngine, "readEpisodeOpenState")
      .mockResolvedValue(EpisodeOpenState.Open);
    jest
      .spyOn(AlertEpisodeMemberService, "countBy")
      .mockResolvedValue(new PositiveNumber(3));
    const updateSpy: jest.SpiedFunction<
      typeof AlertEpisodeService.updateOneById
    > = jest
      .spyOn(AlertEpisodeService, "updateOneById")
      .mockResolvedValue(undefined as never);
    const feedSpy: jest.SpiedFunction<
      typeof AlertEpisodeFeedService.createAlertEpisodeFeedItem
    > = jest
      .spyOn(AlertEpisodeFeedService, "createAlertEpisodeFeedItem")
      .mockResolvedValue(undefined as never);

    const rule: AlertGroupingRule = new AlertGroupingRule(RULE_ID);
    rule.name = "Flapping Guard";
    rule.groupByMonitor = true;
    rule.enableFlappingDetection = true;
    rule.flappingAlertCountThreshold = 3;
    rule.flappingWindowMinutes = 15;
    rule.flappingCooldownMinutes = 20;
    rule.suppressAlertNotifications = true;

    const alert: Alert = new Alert(ALERT_ID);
    alert.projectId = PROJECT_ID;
    alert.monitorId = MONITOR_ID;

    jest
      .spyOn(RuleSetCache, "findEnabledRules")
      .mockResolvedValue([rule] as never);

    const result: GroupingResult =
      await AlertGroupingEngineService.processAlert(alert);

    expect(result).toEqual({
      grouped: true,
      episodeId: EPISODE_ID,
      isNewEpisode: false,
      suppressAlertNotifications: true,
      matchedRuleName: "Flapping Guard",
      isFlapping: true,
      enteredFlapping: true,
    });

    expect(updateSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        id: EPISODE_ID,
        data: expect.objectContaining({
          isFlapping: true,
          flappingResolvedAt: null,
        }),
      }),
    );
    expect(feedSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        alertEpisodeId: EPISODE_ID,
        feedInfoInMarkdown: expect.stringContaining("Flapping detected"),
      }),
    );
  });

  test("dampens reopen owner notifications when reopening pushes an episode over the flapping threshold", async () => {
    const resolvedEpisode: AlertEpisode = new AlertEpisode(EPISODE_ID);
    resolvedEpisode.isFlapping = false;

    jest
      .spyOn(alertEngine, "findMatchingActiveEpisode")
      .mockResolvedValue(null);
    jest
      .spyOn(alertEngine, "findRecentlyResolvedEpisode")
      .mockResolvedValue(resolvedEpisode);
    jest
      .spyOn(alertEngine, "readEpisodeOpenState")
      .mockResolvedValue(EpisodeOpenState.Resolved);

    // 2 prior alerts in window -> adding this 3rd reaches threshold 3
    jest
      .spyOn(AlertEpisodeMemberService, "countBy")
      .mockResolvedValueOnce(new PositiveNumber(2))
      .mockResolvedValueOnce(new PositiveNumber(3));

    const reopenSpy: jest.SpiedFunction<
      typeof AlertEpisodeService.reopenEpisode
    > = jest
      .spyOn(AlertEpisodeService, "reopenEpisode")
      .mockResolvedValue(undefined);
    jest
      .spyOn(AlertEpisodeService, "updateOneById")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(AlertEpisodeFeedService, "createAlertEpisodeFeedItem")
      .mockResolvedValue(undefined as never);

    const rule: AlertGroupingRule = new AlertGroupingRule(RULE_ID);
    rule.name = "Flapping Reopen Rule";
    rule.groupByMonitor = true;
    rule.enableReopenWindow = true;
    rule.reopenWindowMinutes = 30;
    rule.enableFlappingDetection = true;
    rule.flappingAlertCountThreshold = 3;
    rule.flappingWindowMinutes = 15;
    rule.flappingCooldownMinutes = 15;

    const alert: Alert = new Alert(ALERT_ID);
    alert.projectId = PROJECT_ID;
    alert.monitorId = MONITOR_ID;

    jest
      .spyOn(RuleSetCache, "findEnabledRules")
      .mockResolvedValue([rule] as never);

    const result: GroupingResult =
      await AlertGroupingEngineService.processAlert(alert);

    expect(result.wasReopened).toBe(true);
    expect(result.isFlapping).toBe(true);
    expect(result.enteredFlapping).toBe(true);
    expect(reopenSpy).toHaveBeenCalledWith(
      EPISODE_ID,
      undefined,
      expect.any(String),
      { notifyOwners: false },
    );
  });

  test("AlertEpisodeService.reopenEpisode increments reopenCount and respects notifyOwners: false", async () => {
    const createdStateId: ObjectID = new ObjectID(
      "13248000-0000-4000-8000-000000000099",
    );
    const existingEpisode: AlertEpisode = new AlertEpisode(EPISODE_ID);
    existingEpisode.projectId = PROJECT_ID;
    existingEpisode.reopenCount = 2;

    jest
      .spyOn(AlertEpisodeService, "findOneById")
      .mockResolvedValue(existingEpisode);
    jest
      .spyOn(AlertStateService, "getCreatedAlertStateId")
      .mockResolvedValue(createdStateId);
    const changeStateSpy: jest.SpiedFunction<
      typeof AlertEpisodeService.changeEpisodeState
    > = jest
      .spyOn(AlertEpisodeService, "changeEpisodeState")
      .mockResolvedValue(undefined);
    const updateSpy: jest.SpiedFunction<
      typeof AlertEpisodeService.updateOneById
    > = jest
      .spyOn(AlertEpisodeService, "updateOneById")
      .mockResolvedValue(undefined as never);

    await AlertEpisodeService.reopenEpisode(EPISODE_ID, undefined, "Flapping", {
      notifyOwners: false,
    });

    expect(changeStateSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        episodeId: EPISODE_ID,
        notifyOwners: false,
        isGroupingRuleReopen: true,
      }),
    );
    expect(updateSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        id: EPISODE_ID,
        data: {
          resolvedAt: null,
          allAlertsResolvedAt: null,
          reopenCount: 3,
        },
      }),
    );
  });
});

describe("AlertService: suppressAlertNotifications when grouped (#13248)", () => {
  test("suppresses on-call paging, owner creation email, workspace channels, chat broadcast, video calls, and reminders", async () => {
    const alert: Alert = new Alert(ALERT_ID);
    alert.projectId = PROJECT_ID;
    alert.currentAlertStateId = new ObjectID(
      "13248000-0000-4000-8000-000000000010",
    );
    alert.title = "High CPU on api-1";
    alert.alertNumber = 42;
    alert.createdAt = new Date();
    alert.createdNotificationHeldAt = new Date();

    const policy: OnCallDutyPolicy = new OnCallDutyPolicy(POLICY_ID);
    alert.onCallDutyPolicies = [policy];

    const onCreate: OnCreate<Alert> = {
      createBy: {
        data: alert,
        props: { isRoot: true },
      },
      carryForward: {
        startingStage: StartingStage.Open,
      },
    };

    CreatedNotificationHold.hold(onCreate.createBy);

    jest
      .spyOn(AlertPrivacyRuleEngineService, "applyRulesToAlert")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(
        AlertService as unknown as Record<
          string,
          (...a: Array<unknown>) => Promise<unknown>
        >,
        "handleAlertStateChangeAsync",
      )
      .mockResolvedValue(undefined);
    jest
      .spyOn(
        AlertService as unknown as Record<
          string,
          (...a: Array<unknown>) => Promise<unknown>
        >,
        "addMonitorCreateAdditions",
      )
      .mockResolvedValue(undefined);
    jest
      .spyOn(AlertOwnerRuleEngineService, "applyRulesToAlert")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(AlertLabelRuleEngineService, "applyRulesToAlert")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(AlertOnCallRulesOnOwnerChange, "waitForOwnersOfCreate")
      .mockResolvedValue(undefined);
    jest
      .spyOn(AlertOnCallRuleEngineService, "applyRulesToAlert")
      .mockResolvedValue({ holds: new Map(), observerPolicyIds: [] } as never);
    jest
      .spyOn(AiFirstResponder, "onRecordCreated")
      .mockResolvedValue(undefined);
    jest
      .spyOn(RunbookRuleEngineService, "applyRulesToAlert")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(AlertIncidentRuleEngineService, "applyRulesToAlert")
      .mockResolvedValue({ outcome: "NoRuleMatched" } as never);
    jest
      .spyOn(WorkspaceRuleOwnersOnCreate, "waitForOwnersOfCreate")
      .mockResolvedValue(undefined);
    jest
      .spyOn(WorkspaceCreatedMessageFirst, "hold")
      .mockResolvedValue(undefined);
    jest
      .spyOn(WorkspaceCreatedMessageFirst, "postHeld")
      .mockResolvedValue(undefined);
    jest
      .spyOn(ChannelMembersNotAddedNotice, "noteAll")
      .mockResolvedValue(undefined);
    jest
      .spyOn(AIAlertInvestigationRunner, "investigateNewAlert")
      .mockResolvedValue(false);
    jest
      .spyOn(AutoRemediationRuleEngineService, "onAlertCreated")
      .mockResolvedValue(undefined);
    jest
      .spyOn(IncidentFollowUpCheck, "onAlertOpened")
      .mockResolvedValue([] as never);
    jest.spyOn(LinkedAffectedResources, "readForAlert").mockResolvedValue([]);

    // Grouping matches a rule with suppressAlertNotifications: true
    jest.spyOn(AlertGroupingEngineService, "processAlert").mockResolvedValue({
      grouped: true,
      episodeId: EPISODE_ID,
      isNewEpisode: false,
      suppressAlertNotifications: true,
      matchedRuleName: "Consolidate flapping alerts",
    });

    jest
      .spyOn(
        AlertService as unknown as Record<
          string,
          (...a: Array<unknown>) => Promise<unknown>
        >,
        "claimOnCallPoliciesStart",
      )
      .mockResolvedValue(true);

    const casSpy: jest.SpiedFunction<
      typeof AlertService.compareAndSetColumnsByIdWithoutHooks
    > = jest
      .spyOn(AlertService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    const executePolicySpy: jest.SpiedFunction<
      typeof OnCallDutyPolicyService.executePolicy
    > = jest
      .spyOn(OnCallDutyPolicyService, "executePolicy")
      .mockResolvedValue(undefined);
    const workspaceOpsSpy: jest.SpiedFunction<
      (...a: Array<unknown>) => Promise<unknown>
    > = jest
      .spyOn(
        AlertService as unknown as Record<
          string,
          (...a: Array<unknown>) => Promise<unknown>
        >,
        "handleAlertWorkspaceOperationsAsync",
      )
      .mockResolvedValue([]);
    const videoCallSpy: jest.SpiedFunction<
      typeof VideoCallRuleExecutor.startCallsForAlert
    > = jest
      .spyOn(VideoCallRuleExecutor, "startCallsForAlert")
      .mockResolvedValue(undefined);
    const reminderSpy: jest.SpiedFunction<
      (...a: Array<unknown>) => Promise<unknown>
    > = jest
      .spyOn(
        AlertService as unknown as Record<
          string,
          (...a: Array<unknown>) => Promise<unknown>
        >,
        "refreshReminderSchedule",
      )
      .mockResolvedValue(undefined);

    jest.spyOn(AlertService, "findOneById").mockResolvedValue(alert);
    const feedSpy: jest.SpiedFunction<
      typeof AlertFeedService.createAlertFeedItem
    > = jest
      .spyOn(AlertFeedService, "createAlertFeedItem")
      .mockResolvedValue(undefined as never);

    await (
      AlertService as unknown as {
        onCreateSuccess: (
          onCreate: OnCreate<Alert>,
          createdItem: Alert,
        ) => Promise<Alert>;
      }
    ).onCreateSuccess(onCreate, alert);

    // Let the async create chain flush completely
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 50);
    });

    // 1. On-call paging was NOT executed
    expect(executePolicySpy).not.toHaveBeenCalled();

    // 2. Owner creation email hold cleared with isOwnerNotifiedOfAlertCreation: true (suppressed)
    expect(casSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        id: ALERT_ID,
        data: expect.objectContaining({
          isOwnerNotifiedOfAlertCreation: true,
          createdNotificationHeldAt: null,
        }),
      }),
    );

    // 3. Workspace channels, video calls, and reminders were skipped
    expect(workspaceOpsSpy).not.toHaveBeenCalled();
    expect(videoCallSpy).not.toHaveBeenCalled();
    expect(reminderSpy).not.toHaveBeenCalled();

    // 4. Alert Feed still recorded both the suppression reason and AlertCreated WITHOUT workspace broadcast
    type FeedCall = Parameters<typeof AlertFeedService.createAlertFeedItem>;
    const createdFeedCall: FeedCall | undefined = feedSpy.mock.calls.find(
      (call: FeedCall): boolean => {
        return call[0]?.alertFeedEventType === "AlertCreated";
      },
    );
    expect(createdFeedCall).toBeDefined();
    expect(createdFeedCall![0]?.workspaceNotification).toBeUndefined();

    const suppressedFeedCall: FeedCall | undefined = feedSpy.mock.calls.find(
      (call: FeedCall): boolean => {
        return String(call[0]?.feedInfoInMarkdown || "").includes(
          "Alert notifications suppressed",
        );
      },
    );
    expect(suppressedFeedCall).toBeDefined();
    expect(suppressedFeedCall![0]?.feedInfoInMarkdown).toContain(
      "Consolidate flapping alerts",
    );
  });
});

/*
 * AN ALERT'S FOLLOW-UP JOB, RUN AFTER GROUPING HAPPENED (#13529).
 *
 * Grouping runs before an alert's pages (#13515): a rule set to notify on the
 * episode instead of each alert skips the alert's own pages, and the alert's
 * feed names the rule. The job that takes over an alert's steps can run after
 * the alert was grouped: the server that made it grouped it and stopped
 * before its pages, or an earlier run of the job grouped it and its worker
 * stopped. Grouping then answers nothing new - its step is done, or the alert
 * is in its episode already - so the run knows the rule only from what
 * grouping kept: the alert's membership of its episode, which names the rule
 * it matched (#13540), read with the alert. It groups nothing again, pages
 * nobody the rule suppressed, and its feed still names the rule, not "Alert
 * Grouping Rule".
 */
describe("AlertService: a follow-up job run after grouping still names the rule that suppressed the alert's pages (#13529)", () => {
  const RULE_NAME: string = "Consolidate flapping alerts";
  const CREATED_AT: Date = new Date("2026-12-10T09:00:00.000Z");

  // What the create queued the job with (getCreatedFollowUpContext).
  const CONTEXT: JSONObject = {
    startingStage: StartingStage.Open,
    feedStartsAt: CREATED_AT.toISOString(),
    ownerUserIds: [],
    ownerTeamIds: [],
    notifyOwners: false,
  };

  const alertService: Record<
    string,
    (...args: Array<unknown>) => Promise<unknown>
  > = AlertService as unknown as Record<
    string,
    (...args: Array<unknown>) => Promise<unknown>
  >;

  // When its create held its owners' "Alert Created" email (CreatedNotificationHold).
  const HELD_AT: Date = new Date("2026-12-10T09:00:00.100Z");
  // The person who put the alert in the episode by hand (#13540).
  const PERSON_ID: ObjectID = new ObjectID(
    "13248000-0000-4000-8000-000000000020",
  );

  // Whether grouping has put the alert in the rule's episode.
  let isGrouped: boolean = false;
  /*
   * Who put the alert in the rule's episode when grouping did not: a person,
   * by hand, or a workflow - or an API key, which adds it as a workflow
   * does, with nobody named (#13540).
   */
  let addedBy: "person" | "workflow" | null = null;
  // The rule's "Notify on episode instead of each alert".
  let ruleNotifiesOnEpisodeOnly: boolean = true;

  function isInEpisode(): boolean {
    return isGrouped || addedBy !== null;
  }

  /*
   * The alert's row, read with the select the job reads it with
   * (readCreatedAlertForFollowUp): once in the episode, its episode and the
   * episode's rule come back with the columns the select asks for, and only
   * those, as from the database. The episode is the rule's, however the
   * alert joined it.
   */
  function storedAlertAsRead(select: JSONObject): Alert {
    const alert: Alert = new Alert(ALERT_ID);
    alert.projectId = PROJECT_ID;
    alert.createdAt = CREATED_AT;
    alert.currentAlertStateId = new ObjectID(
      "13248000-0000-4000-8000-000000000010",
    );
    alert.onCallDutyPolicies = [new OnCallDutyPolicy(POLICY_ID)];

    if (select["createdNotificationHeldAt"]) {
      alert.createdNotificationHeldAt = HELD_AT;
    }

    if (!isInEpisode()) {
      return alert;
    }

    if (select["alertEpisodeId"]) {
      alert.alertEpisodeId = EPISODE_ID;
    }

    const episodeSelect: JSONObject | undefined = select["alertEpisode"] as
      | JSONObject
      | undefined;

    if (episodeSelect) {
      const episode: AlertEpisode = new AlertEpisode(EPISODE_ID);
      const ruleSelect: JSONObject | undefined = episodeSelect[
        "alertGroupingRule"
      ] as JSONObject | undefined;

      if (ruleSelect) {
        const rule: AlertGroupingRule = new AlertGroupingRule(RULE_ID);

        if (ruleSelect["name"]) {
          rule.name = RULE_NAME;
        }

        if (ruleSelect["suppressAlertNotifications"]) {
          rule.suppressAlertNotifications = ruleNotifiesOnEpisodeOnly;
        }

        episode.alertGroupingRule = rule;
      }

      alert.alertEpisode = episode;
    }

    return alert;
  }

  /*
   * The alert's membership of the rule's episode, as the database holds it
   * and a read returns it: the columns its select asks for, and only those.
   * Grouping's names the rule it matched (matchedRuleId), which only
   * OneUptime writes. A person's names no rule, and says it was added by
   * hand and by whom. A workflow's names no rule either - a workflow cannot
   * write one - and says nothing of how it was added: the column's default,
   * "rule", is what its create leaves (#13540). A read whose query names the
   * matched rule finds only the memberships that name one.
   */
  function storedMembershipsAsRead(
    read: FindOneBy<AlertEpisodeMember>,
  ): Array<AlertEpisodeMember> {
    if (!isInEpisode()) {
      return [];
    }

    const select: JSONObject = (read.select || {}) as JSONObject;
    const query: JSONObject = (read.query || {}) as JSONObject;
    const member: AlertEpisodeMember = new AlertEpisodeMember();

    if (select["alertEpisodeId"]) {
      member.alertEpisodeId = EPISODE_ID;
    }

    if (select["addedBy"]) {
      member.addedBy =
        addedBy === "person"
          ? AlertEpisodeMemberAddedBy.Manual
          : AlertEpisodeMemberAddedBy.Rule;
    }

    if (select["addedByUserId"] && addedBy === "person") {
      member.addedByUserId = PERSON_ID;
    }

    if (!isGrouped) {
      return "matchedRuleId" in query ? [] : [member];
    }

    if (select["matchedRuleId"]) {
      member.matchedRuleId = RULE_ID;
    }

    const ruleSelect: JSONObject | undefined = select["matchedRule"] as
      | JSONObject
      | undefined;

    if (ruleSelect) {
      const rule: AlertGroupingRule = new AlertGroupingRule(RULE_ID);

      if (ruleSelect["name"]) {
        rule.name = RULE_NAME;
      }

      if (ruleSelect["suppressAlertNotifications"]) {
        rule.suppressAlertNotifications = ruleNotifiesOnEpisodeOnly;
      }

      member.matchedRule = rule;
    }

    return [member];
  }

  interface JobSteps {
    grouping: jest.SpiedFunction<
      typeof AlertGroupingEngineService.processAlert
    >;
    // The engine putting the alert in an episode: grouping it again.
    regrouping: jest.SpiedFunction<
      (...args: Array<unknown>) => Promise<unknown>
    >;
    paging: jest.SpiedFunction<(...args: Array<unknown>) => Promise<unknown>>;
    pages: jest.SpiedFunction<typeof OnCallDutyPolicyService.executePolicy>;
    feed: jest.SpiedFunction<typeof AlertFeedService.createAlertFeedItem>;
    // The alert's own notifications besides its pages.
    channels: jest.SpiedFunction<(...args: Array<unknown>) => Promise<unknown>>;
    videoCalls: jest.SpiedFunction<
      typeof VideoCallRuleExecutor.startCallsForAlert
    >;
    reminders: jest.SpiedFunction<
      (...args: Array<unknown>) => Promise<unknown>
    >;
    // Lets go of its owners' held "Alert Created" email.
    ownersEmail: jest.SpiedFunction<
      typeof AlertService.compareAndSetColumnsByIdWithoutHooks
    >;
    // Its memberships read.
    memberships: jest.SpiedFunction<typeof AlertEpisodeMemberService.findBy>;
  }

  /*
   * Every step the job takes over stood in, but those under test, which run
   * as they do: its read of the alert (from the row above) and of its
   * memberships, grouping, and the paging step, which pages the alert's
   * policies or writes in its feed why it did not - the pages and the entry
   * watched, not sent.
   */
  function standInJobSteps(): JobSteps {
    isGrouped = false;
    addedBy = null;
    ruleNotifiesOnEpisodeOnly = true;

    jest
      .spyOn(AlertService, "findOneById")
      .mockImplementation(async (read: FindOneByID<Alert>): Promise<Alert> => {
        return storedAlertAsRead((read.select || {}) as JSONObject);
      });
    jest.spyOn(AlertService, "isAlertResolved").mockResolvedValue(false);

    const memberships: jest.SpiedFunction<
      typeof AlertEpisodeMemberService.findBy
    > = jest
      .spyOn(AlertEpisodeMemberService, "findBy")
      .mockImplementation(
        async (
          read: FindBy<AlertEpisodeMember>,
        ): Promise<Array<AlertEpisodeMember>> => {
          return storedMembershipsAsRead(read);
        },
      );

    // Its first steps, as the job takes them over.
    jest
      .spyOn(AlertPrivacyRuleEngineService, "applyRulesToAlert")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(AlertStateTimelineService, "countBy")
      .mockResolvedValue(new PositiveNumber(1) as never);
    jest
      .spyOn(AlertOwnerRuleEngineService, "applyRulesToAlert")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(AlertLabelRuleEngineService, "applyRulesToAlert")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(RunbookExecutionService, "countBy")
      .mockResolvedValue(new PositiveNumber(1) as never);
    const ownersEmail: jest.SpiedFunction<
      typeof AlertService.compareAndSetColumnsByIdWithoutHooks
    > = jest
      .spyOn(AlertService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    jest
      .spyOn(AlertOnCallRuleEngineService, "applyRulesToAlert")
      .mockResolvedValue({ holds: new Map(), observerPolicyIds: [] } as never);
    jest
      .spyOn(AiFirstResponder, "onRecordCreated")
      .mockResolvedValue(undefined);
    // No earlier run started its on-call policies.
    jest
      .spyOn(alertService, "claimOnCallPoliciesStart")
      .mockResolvedValue(true);
    jest
      .spyOn(AlertIncidentRuleEngineService, "applyRulesToAlert")
      .mockResolvedValue({ outcome: "NoRuleMatched" } as never);

    // The rest of its steps.
    const channels: jest.SpiedFunction<
      (...args: Array<unknown>) => Promise<unknown>
    > = jest
      .spyOn(alertService, "handleAlertWorkspaceOperationsAsync")
      .mockResolvedValue([]);
    jest
      .spyOn(alertService, "createAlertFeedAsync")
      .mockResolvedValue(undefined);
    jest
      .spyOn(ChannelMembersNotAddedNotice, "noteAll")
      .mockResolvedValue(undefined);
    jest
      .spyOn(WorkspaceCreatedMessageFirst, "postHeld")
      .mockResolvedValue(undefined);
    const videoCalls: jest.SpiedFunction<
      typeof VideoCallRuleExecutor.startCallsForAlert
    > = jest
      .spyOn(VideoCallRuleExecutor, "startCallsForAlert")
      .mockResolvedValue(undefined);
    const reminders: jest.SpiedFunction<
      (...args: Array<unknown>) => Promise<unknown>
    > = jest
      .spyOn(alertService, "refreshReminderSchedule")
      .mockResolvedValue(undefined);
    jest
      .spyOn(AIAlertInvestigationRunner, "investigateNewAlert")
      .mockResolvedValue(false);
    jest
      .spyOn(AutoRemediationRuleEngineService, "onAlertCreated")
      .mockResolvedValue(undefined);
    jest
      .spyOn(IncidentFollowUpCheck, "onAlertOpened")
      .mockResolvedValue([] as never);

    return {
      grouping: jest.spyOn(AlertGroupingEngineService, "processAlert"),
      regrouping: jest
        .spyOn(alertEngine, "groupAlertWithRule")
        .mockResolvedValue({ grouped: false }),
      paging: jest.spyOn(alertService, "executeAlertOnCallDutyPoliciesAsync"),
      pages: jest
        .spyOn(OnCallDutyPolicyService, "executePolicy")
        .mockResolvedValue(undefined),
      feed: jest
        .spyOn(AlertFeedService, "createAlertFeedItem")
        .mockResolvedValue(undefined as never),
      channels: channels,
      videoCalls: videoCalls,
      reminders: reminders,
      ownersEmail: ownersEmail,
      memberships: memberships,
    };
  }

  // The alert's feed entries that say why its pages were skipped.
  function suppressionNotes(job: JobSteps): Array<string> {
    return job.feed.mock.calls
      .map((call: Parameters<typeof AlertFeedService.createAlertFeedItem>) => {
        return String(call[0]?.feedInfoInMarkdown || "");
      })
      .filter((note: string): boolean => {
        return note.includes("Alert notifications suppressed");
      });
  }

  // Nobody paged, and the feed says why once, naming the rule.
  function expectPagesSkippedForTheRule(job: JobSteps): void {
    expect(job.pages).not.toHaveBeenCalled();

    const notes: Array<string> = suppressionNotes(job);

    expect(notes).toHaveLength(1);
    expect(notes[0]).toContain(`grouping rule **${RULE_NAME}**`);
    expect(notes[0]).not.toContain("Alert Grouping Rule");
  }

  test("REGRESSION: run again after its grouping step, the job groups nothing again, pages nobody, and names the rule", async () => {
    const job: JobSteps = standInJobSteps();

    // Its first run groups the alert into the rule's episode...
    job.grouping.mockImplementation(async (): Promise<GroupingResult> => {
      isGrouped = true;

      return {
        grouped: true,
        episodeId: EPISODE_ID,
        isNewEpisode: true,
        suppressAlertNotifications: true,
        matchedRuleName: RULE_NAME,
      };
    });
    // ...and stops at its pages: the worker running it stopped.
    job.paging.mockRejectedValueOnce(new Error("The worker stopped"));

    const saved: Array<CreatedFollowUpProgress> = [];
    const save: (progress: CreatedFollowUpProgress) => Promise<void> = async (
      progress: CreatedFollowUpProgress,
    ): Promise<void> => {
      saved.push(progress);
    };

    await expect(
      AlertService.runCreatedFollowUpJob({
        alertId: ALERT_ID,
        context: CONTEXT,
        isTakeOver: true,
        steps: new CreatedFollowUpSteps({ save: save }),
      }),
    ).rejects.toThrow("The worker stopped");

    const progress: CreatedFollowUpProgress = saved[saved.length - 1]!;
    expect(progress.done).toContain("grouping");
    expect(progress.done).not.toContain("paging");

    // Its next run starts at its pages.
    await AlertService.runCreatedFollowUpJob({
      alertId: ALERT_ID,
      context: CONTEXT,
      isTakeOver: true,
      steps: new CreatedFollowUpSteps({ progress: progress, save: save }),
    });

    expect(job.grouping).toHaveBeenCalledTimes(1);
    expect(job.paging).toHaveBeenCalledTimes(2);
    expectPagesSkippedForTheRule(job);
  });

  test("REGRESSION: taking over from a server that grouped the alert and stopped before its pages, the job groups nothing again, pages nobody, and names the rule", async () => {
    const job: JobSteps = standInJobSteps();
    // The server that made the alert grouped it, then stopped.
    isGrouped = true;

    await AlertService.runCreatedFollowUpJob({
      alertId: ALERT_ID,
      context: CONTEXT,
      isTakeOver: true,
      steps: new CreatedFollowUpSteps(),
    });

    // Its grouping step finds it in its episode already.
    expect(job.grouping).toHaveBeenCalledTimes(1);
    await expect(job.grouping.mock.results[0]!.value).resolves.toEqual({
      grouped: true,
      episodeId: EPISODE_ID,
    });
    expect(job.regrouping).not.toHaveBeenCalled();
    expectPagesSkippedForTheRule(job);
  });

  test("taking over an alert grouped by a rule that notifies on each alert, the job pages it, with no such entry", async () => {
    const job: JobSteps = standInJobSteps();
    isGrouped = true;
    ruleNotifiesOnEpisodeOnly = false;

    await AlertService.runCreatedFollowUpJob({
      alertId: ALERT_ID,
      context: CONTEXT,
      isTakeOver: true,
      steps: new CreatedFollowUpSteps(),
    });

    expect(job.regrouping).not.toHaveBeenCalled();
    expect(job.pages).toHaveBeenCalledTimes(1);
    expect(job.pages.mock.calls[0]![0].toString()).toBe(POLICY_ID.toString());
    expect(suppressionNotes(job)).toEqual([]);
  });

  // Where the alert is made, the steps that run there and not in its job.
  function standInFirstStepsWhereMade(): void {
    jest
      .spyOn(alertService, "handleAlertStateChangeAsync")
      .mockResolvedValue(undefined);
    jest
      .spyOn(alertService, "addMonitorCreateAdditions")
      .mockResolvedValue(undefined);
    jest
      .spyOn(AlertOnCallRulesOnOwnerChange, "waitForOwnersOfCreate")
      .mockResolvedValue(undefined);
    jest
      .spyOn(RunbookRuleEngineService, "applyRulesToAlert")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(WorkspaceRuleOwnersOnCreate, "waitForOwnersOfCreate")
      .mockResolvedValue(undefined);
    jest
      .spyOn(WorkspaceCreatedMessageFirst, "hold")
      .mockResolvedValue(undefined);
  }

  /*
   * AN ALERT A PERSON OR A WORKFLOW PUT IN THE RULE'S EPISODE BEFORE IT WAS
   * GROUPED (#13540).
   *
   * A rule set to notify on the episode instead of each alert skips an
   * alert's own pages when it groups the alert. A person, an API key or a
   * workflow can put the alert in such a rule's episode first: a workflow
   * that runs as the alert is created, before the server that made it gets
   * to grouping, or anybody, in the lease the job waits out once that server
   * stopped. The server that made it pages it then - grouping finds it in its
   * episode, and the rule did not put it there. The job read the rule from
   * the alert's episode, so when it ran again - taking over from that server,
   * or after its own first run stopped - it skipped the alert's pages, and its
   * feed said the rule had grouped it. Nobody was paged for it: the episode's
   * own pages went out when the episode opened. Only a membership grouping
   * made names the rule it matched, and the job reads that.
   */
  describe("put in the rule's episode by a person or a workflow, not by grouping (#13540)", () => {
    /*
     * The grouping engine as it runs, in a project whose one rule matches
     * every alert and that allows an alert in only one episode: the alert's
     * memberships say which episode holds it (findHoldingEpisodeId), as for
     * any alert put in one since it was created.
     */
    function runGroupingEngine(job: JobSteps): void {
      job.regrouping.mockRestore();
      stubMutex();

      const rule: AlertGroupingRule = new AlertGroupingRule(RULE_ID);
      rule.name = RULE_NAME;
      rule.suppressAlertNotifications = ruleNotifiesOnEpisodeOnly;

      jest
        .spyOn(RuleSetCache, "findEnabledRules")
        .mockImplementation((async (read: {
          service: unknown;
        }): Promise<Array<AlertGroupingRule>> => {
          return read.service === AlertGroupingRuleService ? [rule] : [];
        }) as never);
      jest.spyOn(EpisodeSingleMembershipCheck, "isOn").mockResolvedValue(true);
      jest
        .spyOn(AlertEpisodeMemberService, "findOneBy")
        .mockImplementation(
          async (
            read: FindOneBy<AlertEpisodeMember>,
          ): Promise<AlertEpisodeMember | null> => {
            return storedMembershipsAsRead(read)[0] || null;
          },
        );
    }

    // Its policy paged, and nothing in its feed says a rule skipped it.
    function expectPaged(job: JobSteps): void {
      expect(job.pages).toHaveBeenCalledTimes(1);
      expect(job.pages.mock.calls[0]![0].toString()).toBe(POLICY_ID.toString());
      expect(suppressionNotes(job)).toEqual([]);
    }

    test("the server that made it pages it: grouping finds it in the episode, and the rule did not put it there", async () => {
      const job: JobSteps = standInJobSteps();
      runGroupingEngine(job);
      standInFirstStepsWhereMade();

      // A workflow put it in the rule's episode as it was created.
      addedBy = "workflow";

      // As its create wrote it: in no episode, which a create cannot give.
      const alert: Alert = storedAlertAsRead({});
      const onCreate: OnCreate<Alert> = {
        createBy: { data: alert, props: { isRoot: true } },
        carryForward: { startingStage: StartingStage.Open },
      };

      await (
        AlertService as unknown as {
          onCreateSuccess: (
            onCreate: OnCreate<Alert>,
            createdItem: Alert,
          ) => Promise<Alert>;
        }
      ).onCreateSuccess(onCreate, alert);

      expect(await CreateChainsInFlight.waitForAll(4000)).toBe(true);

      expect(job.grouping).toHaveBeenCalledTimes(1);
      await expect(job.grouping.mock.results[0]!.value).resolves.toEqual({
        grouped: true,
        episodeId: EPISODE_ID,
      });
      expectPaged(job);
    });

    test.each(["person", "workflow"] as const)(
      "REGRESSION: taking over from the server that made it, the job pages an alert a %s put in the episode, as that server did, and tells its owners and channels",
      async (who: "person" | "workflow") => {
        const job: JobSteps = standInJobSteps();
        addedBy = who;

        await AlertService.runCreatedFollowUpJob({
          alertId: ALERT_ID,
          context: CONTEXT,
          isTakeOver: true,
          steps: new CreatedFollowUpSteps(),
        });

        // Grouping finds it in its episode, and puts it in no other.
        await expect(job.grouping.mock.results[0]!.value).resolves.toEqual({
          grouped: true,
          episodeId: EPISODE_ID,
        });
        expect(job.regrouping).not.toHaveBeenCalled();

        expectPaged(job);

        // Its owners' "Alert Created" email goes out: it is let go unsent.
        expect(job.ownersEmail).toHaveBeenCalledTimes(1);
        expect(job.ownersEmail.mock.calls[0]![0].data).toEqual({
          isOwnerNotifiedOfAlertCreation: false,
          createdNotificationHeldAt: null,
        });

        // And its own channels, video calls and reminders.
        expect(job.channels).toHaveBeenCalledTimes(1);
        expect(job.videoCalls).toHaveBeenCalledTimes(1);
        expect(job.reminders).toHaveBeenCalledTimes(1);
      },
    );

    test("REGRESSION: put there while the job's first run was under way, before its grouping step, it is paged when the job runs again", async () => {
      const job: JobSteps = standInJobSteps();
      runGroupingEngine(job);

      // A workflow puts it in the rule's episode as the job adds its labels.
      jest
        .spyOn(AlertLabelRuleEngineService, "applyRulesToAlert")
        .mockImplementation((async (): Promise<void> => {
          addedBy = "workflow";
        }) as never);
      // Its first run stops at its pages: the worker running it stopped.
      job.paging.mockRejectedValueOnce(new Error("The worker stopped"));

      const saved: Array<CreatedFollowUpProgress> = [];
      const save: (progress: CreatedFollowUpProgress) => Promise<void> = async (
        progress: CreatedFollowUpProgress,
      ): Promise<void> => {
        saved.push(progress);
      };

      await expect(
        AlertService.runCreatedFollowUpJob({
          alertId: ALERT_ID,
          context: CONTEXT,
          isTakeOver: true,
          steps: new CreatedFollowUpSteps({ save: save }),
        }),
      ).rejects.toThrow("The worker stopped");

      /*
       * Its grouping found it in the episode, which the rule did not put it
       * in: the first run went to page it, skipping nothing.
       */
      await expect(job.grouping.mock.results[0]!.value).resolves.toEqual({
        grouped: true,
        episodeId: EPISODE_ID,
      });
      expect(job.paging.mock.calls[0]![3]).toBeUndefined();

      const progress: CreatedFollowUpProgress = saved[saved.length - 1]!;
      expect(progress.done).toContain("grouping");
      expect(progress.done).not.toContain("paging");

      // Run again, from its pages, it pages it all the same.
      await AlertService.runCreatedFollowUpJob({
        alertId: ALERT_ID,
        context: CONTEXT,
        isTakeOver: true,
        steps: new CreatedFollowUpSteps({ progress: progress, save: save }),
      });

      expect(job.grouping).toHaveBeenCalledTimes(1);
      expect(job.paging).toHaveBeenCalledTimes(2);
      expect(job.paging.mock.calls[1]![3]).toBeUndefined();
      expectPaged(job);
    });

    /*
     * The rest of its steps, in the job the server that made it handed them
     * to: its channels, its "Alert Created" posted to them, its video calls
     * and its reminders - each skipped only when grouping put it in the
     * episode, as that server skipped its pages.
     */
    function runRestOfItsSteps(): Promise<void> {
      // Its "Alert Created" entry written as the job writes it.
      jest.spyOn(alertService, "createAlertFeedAsync").mockRestore();
      jest.spyOn(LinkedAffectedResources, "readForAlert").mockResolvedValue([]);
      jest
        .spyOn(AlertWorkspaceMessages, "getAlertCreateMessageBlocks")
        .mockResolvedValue([]);

      return AlertService.runCreatedFollowUpJob({
        alertId: ALERT_ID,
        context: CONTEXT,
        isTakeOver: false,
        steps: new CreatedFollowUpSteps(),
      });
    }

    // Its "Alert Created" entry, as the job wrote it.
    function alertCreatedEntry(
      job: JobSteps,
    ): Parameters<typeof AlertFeedService.createAlertFeedItem>[0] {
      const entries: Array<
        Parameters<typeof AlertFeedService.createAlertFeedItem>[0]
      > = job.feed.mock.calls
        .map(
          (call: Parameters<typeof AlertFeedService.createAlertFeedItem>) => {
            return call[0];
          },
        )
        .filter(
          (
            entry: Parameters<typeof AlertFeedService.createAlertFeedItem>[0],
          ) => {
            return entry.alertFeedEventType === AlertFeedEventType.AlertCreated;
          },
        );

      expect(entries).toHaveLength(1);

      return entries[0]!;
    }

    test.each(["person", "workflow"] as const)(
      "REGRESSION: handed over by the server that made it, which paged it, the job opens its channels and posts Alert Created to them for an alert a %s put in the episode",
      async (who: "person" | "workflow") => {
        const job: JobSteps = standInJobSteps();
        addedBy = who;

        await runRestOfItsSteps();

        expect(job.channels).toHaveBeenCalledTimes(1);
        expect(alertCreatedEntry(job).workspaceNotification).toEqual(
          expect.objectContaining({ sendWorkspaceNotification: true }),
        );
        expect(job.videoCalls).toHaveBeenCalledTimes(1);
        expect(job.reminders).toHaveBeenCalledTimes(1);
      },
    );

    test("handed over for an alert grouping put in the episode, the job opens no channel and posts Alert Created to none, as its pages were skipped", async () => {
      const job: JobSteps = standInJobSteps();
      isGrouped = true;

      await runRestOfItsSteps();

      expect(job.channels).not.toHaveBeenCalled();
      expect(alertCreatedEntry(job).workspaceNotification).toBeUndefined();
      expect(job.videoCalls).not.toHaveBeenCalled();
      expect(job.reminders).not.toHaveBeenCalled();
    });

    test("an alert in no episode was grouped into none: its job reads none of its memberships, and pages it", async () => {
      const job: JobSteps = standInJobSteps();
      job.grouping.mockResolvedValue({ grouped: false });

      await AlertService.runCreatedFollowUpJob({
        alertId: ALERT_ID,
        context: CONTEXT,
        isTakeOver: true,
        steps: new CreatedFollowUpSteps(),
      });

      expect(job.memberships).not.toHaveBeenCalled();
      expectPaged(job);
    });

    test("the rule is read from the memberships grouping made: the first whose rule notifies on the episode instead of each alert, or none", async () => {
      const groupedBy: (
        ruleName: string,
        notifiesOnEpisodeOnly: boolean,
      ) => AlertEpisodeMember = (
        ruleName: string,
        notifiesOnEpisodeOnly: boolean,
      ): AlertEpisodeMember => {
        const rule: AlertGroupingRule = new AlertGroupingRule(
          ObjectID.generate(),
        );
        rule.name = ruleName;
        rule.suppressAlertNotifications = notifiesOnEpisodeOnly;

        const member: AlertEpisodeMember = new AlertEpisodeMember();
        member.matchedRule = rule;
        return member;
      };

      const read: jest.SpiedFunction<typeof AlertEpisodeMemberService.findBy> =
        jest
          .spyOn(AlertEpisodeMemberService, "findBy")
          .mockResolvedValueOnce([
            groupedBy("Notify on each alert", false),
            groupedBy(RULE_NAME, true),
          ])
          .mockResolvedValueOnce([groupedBy("Notify on each alert", false)])
          .mockResolvedValueOnce([]);

      const rule: AlertGroupingRule | null =
        await AlertEpisodeMemberService.findSuppressingGroupingRule({
          projectId: PROJECT_ID,
          alertId: ALERT_ID,
        });

      expect(rule?.name).toBe(RULE_NAME);

      for (let none: number = 0; none < 2; none++) {
        await expect(
          AlertEpisodeMemberService.findSuppressingGroupingRule({
            projectId: PROJECT_ID,
            alertId: ALERT_ID,
          }),
        ).resolves.toBeNull();
      }

      /*
       * Only this alert's memberships, and only those that name the rule
       * they matched: grouping's. A person's, an API key's and a workflow's
       * name none.
       */
      const query: Record<string, unknown> = read.mock.calls[0]![0]
        .query as Record<string, unknown>;

      expect(query["projectId"]).toEqual(PROJECT_ID);
      expect(query["alertId"]).toEqual(ALERT_ID);
      expect(
        (
          query["matchedRuleId"] as { getSql: (alias: string) => string }
        ).getSql("COLUMN"),
      ).toBe("(COLUMN IS NOT NULL)");
      expect(read.mock.calls[0]![0].props).toEqual({ isRoot: true });
    });
  });

  /*
   * ITS FEED SAYS ONCE THAT THE RULE SKIPPED ITS PAGES, HOWEVER ITS RUNS
   * STOP (#13540).
   *
   * Paging claims the start of the alert's on-call policies
   * (OnCallPoliciesStart), then writes the entry that says the rule skipped
   * its pages. A run that found the start claimed wrote no entry: it took
   * the claim to mean the entry was in. A run that stopped between the two -
   * the job's own, or the server's that made the alert - or whose write
   * failed left the alert's feed without it for good, and nobody could tell
   * from it why nobody was paged.
   */
  describe("the entry that says the rule skipped its pages (#13540)", () => {
    // Whether the alert's on-call start is claimed, as its row holds it.
    let marked: boolean = false;
    // The alert's feed, as the database holds it.
    let feedRows: Array<AlertFeed> = [];
    // How many of the next writes to the alert's feed fail.
    let writesToFail: number = 0;

    /*
     * The feed read as the database reads it: the alert's entries of the
     * kind asked for, whose text has what the query looks for in it (the
     * `%...%` of its case-insensitive LIKE).
     */
    function feedRowsAsRead(read: FindOneBy<AlertFeed>): Array<AlertFeed> {
      const query: Record<string, unknown> = read.query as Record<
        string,
        unknown
      >;
      const textFilter: { objectLiteralParameters?: JSONObject } | undefined =
        query["feedInfoInMarkdown"] as
          | { objectLiteralParameters?: JSONObject }
          | undefined;
      const lookedFor: Array<string> = Object.values(
        textFilter?.objectLiteralParameters || {},
      ).map((pattern: unknown): string => {
        return String(pattern).replace(/^%|%$/g, "");
      });

      return feedRows.filter((row: AlertFeed): boolean => {
        return (
          row.alertId?.toString() === String(query["alertId"]) &&
          (!query["alertFeedEventType"] ||
            row.alertFeedEventType === query["alertFeedEventType"]) &&
          lookedFor.every((text: string): boolean => {
            return (row.feedInfoInMarkdown || "").toLowerCase().includes(text);
          })
        );
      });
    }

    /*
     * The paging step as it runs: its start claimed only while unclaimed,
     * nobody paged before, and its entry written as the feed writes it,
     * into the feed above. The rule groups the alert into its episode and
     * notifies on the episode instead of each alert.
     */
    function standInPagingAndFeed(job: JobSteps): void {
      isGrouped = true;
      marked = false;
      feedRows = [];
      writesToFail = 0;

      job.feed.mockRestore();

      jest
        .spyOn(alertService, "claimOnCallPoliciesStart")
        .mockImplementation(async (): Promise<boolean> => {
          if (marked) {
            return false;
          }

          marked = true;
          return true;
        });
      jest
        .spyOn(OnCallDutyPolicyExecutionLogService, "findBy")
        .mockResolvedValue([]);
      jest
        .spyOn(AlertFeedService, "create")
        .mockImplementation(
          async (createBy: CreateBy<AlertFeed>): Promise<AlertFeed> => {
            if (writesToFail > 0) {
              writesToFail--;
              throw new Error("The database is gone");
            }

            feedRows.push(createBy.data);
            return createBy.data;
          },
        );
      jest
        .spyOn(AlertFeedService, "findOneBy")
        .mockImplementation(
          async (read: FindOneBy<AlertFeed>): Promise<AlertFeed | null> => {
            return feedRowsAsRead(read)[0] || null;
          },
        );
    }

    /*
     * The job taking over the alert's steps, run again from the progress
     * it saved whenever a run throws, as the queue runs it, up to its
     * attempts. How many runs it took.
     */
    async function runJobUntilItSucceeds(): Promise<number> {
      // How far it got, as the queue keeps it between runs.
      const job: { progress?: CreatedFollowUpProgress } = {};
      const save: (progress: CreatedFollowUpProgress) => Promise<void> = async (
        progress: CreatedFollowUpProgress,
      ): Promise<void> => {
        job.progress = progress;
      };

      for (
        let run: number = 1;
        run <= RecordCreatedFollowUp.JOB_ATTEMPTS;
        run++
      ) {
        try {
          await AlertService.runCreatedFollowUpJob({
            alertId: ALERT_ID,
            context: CONTEXT,
            isTakeOver: true,
            steps: new CreatedFollowUpSteps({
              progress: job.progress,
              save: save,
            }),
          });

          return run;
        } catch {
          // The queue runs it again, from the first step not done.
        }
      }

      throw new Error("The job never got to the end of its steps");
    }

    // The entries in its feed that say its pages were skipped.
    function suppressionEntries(): Array<string> {
      return feedRows
        .map((row: AlertFeed): string => {
          return row.feedInfoInMarkdown || "";
        })
        .filter((text: string): boolean => {
          return text.includes("Alert notifications suppressed");
        });
    }

    // Nobody paged, and the feed says why once, naming the rule.
    function expectSaidOnce(job: JobSteps): void {
      expect(job.pages).not.toHaveBeenCalled();

      const entries: Array<string> = suppressionEntries();

      expect(entries).toHaveLength(1);
      expect(entries[0]).toContain(`grouping rule **${RULE_NAME}**`);
    }

    test("its first run writes the entry once, and does not look for it first", async () => {
      const job: JobSteps = standInJobSteps();
      standInPagingAndFeed(job);

      expect(await runJobUntilItSucceeds()).toBe(1);

      expectSaidOnce(job);
      expect(AlertFeedService.findOneBy).not.toHaveBeenCalled();
    });

    test("REGRESSION: its first write fails: the paging step fails with it, and the job's next run writes the entry", async () => {
      const job: JobSteps = standInJobSteps();
      standInPagingAndFeed(job);
      writesToFail = 1;

      expect(await runJobUntilItSucceeds()).toBe(2);

      expectSaidOnce(job);
    });

    test("REGRESSION: a run that stopped after claiming the start, before the entry: the next run writes it", async () => {
      const job: JobSteps = standInJobSteps();
      standInPagingAndFeed(job);
      jest
        .spyOn(AlertFeedService, "createAlertFeedItem")
        .mockRejectedValueOnce(new Error("The worker stopped"));

      expect(await runJobUntilItSucceeds()).toBe(2);

      expectSaidOnce(job);
    });

    test("REGRESSION: taking over from the server that made it, which claimed the start and stopped before the entry, the job writes it", async () => {
      const job: JobSteps = standInJobSteps();
      standInPagingAndFeed(job);
      marked = true;

      expect(await runJobUntilItSucceeds()).toBe(1);

      expectSaidOnce(job);
    });

    test("its steps run again from the start - a take-over after a server that wrote the entry - and its feed still says it once", async () => {
      const job: JobSteps = standInJobSteps();
      standInPagingAndFeed(job);

      // Every step, as where it was made, the entry written.
      expect(await runJobUntilItSucceeds()).toBe(1);
      // Then every step again, its job knowing none of them done.
      expect(await runJobUntilItSucceeds()).toBe(1);

      expectSaidOnce(job);
    });
  });

  /*
   * WHERE IT WAS MADE AND ON A RE-RUN, ONE ANSWER: ONLY GROUPING'S OWN
   * PLACEMENT SKIPS THE ALERT'S PAGES (#13554).
   *
   * A run of the alert's follow-up job skips its pages only for a membership
   * grouping made itself, one that names the rule it matched (#13540). The
   * server that made the alert went by what grouping answered instead: a
   * rule that notifies on the episode instead of each alert matched it, and
   * picked an episode. Grouping answered so even when its add of the alert
   * to that episode was refused:
   *
   *   - in a project that allows an alert in several episodes, a person or a
   *     workflow had put the alert in the very episode the rule picks:
   *     "already a member", taken as joined;
   *   - in a project that allows one, another episode took the alert between
   *     grouping's look for one that holds it and its add
   *     (RecordInAnotherEpisodeException).
   *
   * That server skipped the alert's pages then, and its feed said the rule
   * had grouped the alert, where a re-run - its job taking over, had that
   * server stopped right after grouping - paged it. The rule put the alert
   * in no episode, so neither skips them now. Each test runs the alert's
   * steps where it was made, through the real grouping engine, then the same
   * alert's steps taken over by its job, which reads what grouping left in
   * the database, and compares what the two did.
   */
  describe("where it was made and on a re-run, only grouping's own placement skips its pages (#13554)", () => {
    // An episode other than the rule's: a person's, or another rule's.
    const OTHER_EPISODE_ID: ObjectID = new ObjectID(
      "13248000-0000-4000-8000-000000000030",
    );

    // An alert's membership of an episode, as the database holds it.
    interface StoredMembership {
      episodeId: ObjectID;
      // The rule grouping matched: only grouping names one (matchedRuleId).
      matchedRuleId: ObjectID | null;
    }

    // The alert's memberships, oldest first.
    let memberships: Array<StoredMembership> = [];
    // Whether its project allows an alert in only one episode.
    let onlyOneEpisode: boolean = false;
    /*
     * What happens while grouping looks for the rule's open episode, once it
     * has asked which episode holds the alert: another episode takes the
     * alert, when a test says so.
     */
    let meanwhile: (() => void) | null = null;
    // Whether the alert's on-call start is claimed, as its row holds it.
    let marked: boolean = false;

    // What a run of the alert's steps did of its own notifications.
    interface Notified {
      // Its on-call policy paged.
      pages: number;
      // The entries in its feed that say a grouping rule skipped its pages.
      skippedForTheRule: number;
      // Its owners' held "Alert Created" email skipped, or let go to be sent.
      ownersEmailSkipped: boolean | undefined;
      // Its own channels opened.
      channelsOpened: number;
    }

    const PAGED: Notified = {
      pages: 1,
      skippedForTheRule: 0,
      ownersEmailSkipped: false,
      channelsOpened: 1,
    };

    const SKIPPED: Notified = {
      pages: 0,
      skippedForTheRule: 1,
      ownersEmailSkipped: true,
      channelsOpened: 0,
    };

    function notifiedBy(job: JobSteps): Notified {
      const ownersEmail: { isOwnerNotifiedOfAlertCreation?: boolean } = (job
        .ownersEmail.mock.calls[0]?.[0].data || {}) as {
        isOwnerNotifiedOfAlertCreation?: boolean;
      };

      return {
        pages: job.pages.mock.calls.length,
        skippedForTheRule: suppressionNotes(job).length,
        ownersEmailSkipped: ownersEmail.isOwnerNotifiedOfAlertCreation,
        channelsOpened: job.channels.mock.calls.length,
      };
    }

    // The alert as its create wrote it: in no episode, which a create cannot give.
    function alertAsCreated(): Alert {
      const alert: Alert = new Alert(ALERT_ID);
      alert.projectId = PROJECT_ID;
      alert.createdAt = CREATED_AT;
      alert.currentAlertStateId = new ObjectID(
        "13248000-0000-4000-8000-000000000010",
      );
      alert.onCallDutyPolicies = [new OnCallDutyPolicy(POLICY_ID)];
      return alert;
    }

    function asMember(stored: StoredMembership): AlertEpisodeMember {
      const member: AlertEpisodeMember = new AlertEpisodeMember();
      member.alertEpisodeId = stored.episodeId;

      if (stored.matchedRuleId) {
        const rule: AlertGroupingRule = new AlertGroupingRule(
          stored.matchedRuleId,
        );
        rule.name = RULE_NAME;
        rule.suppressAlertNotifications = true;

        member.matchedRuleId = stored.matchedRuleId;
        member.matchedRule = rule;
      }

      return member;
    }

    /*
     * What both runs read and write, as the database holds it: the alert's
     * row - its episode the latest one it joined, as the member's create
     * writes it there - and its memberships; the member's create, refused as
     * its own hook refuses one; the claim of the alert's on-call start, and
     * the logs of the policies paged for it. The grouping engine runs as it
     * does: its project's one rule matches every alert, notifies on the
     * episode instead of each alert, and has an open episode for it.
     */
    function standInDatabase(job: JobSteps): void {
      memberships = [];
      onlyOneEpisode = false;
      meanwhile = null;
      marked = false;

      job.regrouping.mockRestore();
      stubMutex();

      const rule: AlertGroupingRule = new AlertGroupingRule(RULE_ID);
      rule.name = RULE_NAME;
      rule.suppressAlertNotifications = true;

      jest
        .spyOn(RuleSetCache, "findEnabledRules")
        .mockImplementation((async (read: {
          service: unknown;
        }): Promise<Array<AlertGroupingRule>> => {
          return read.service === AlertGroupingRuleService ? [rule] : [];
        }) as never);
      jest
        .spyOn(EpisodeSingleMembershipCheck, "isOn")
        .mockImplementation(async (): Promise<boolean> => {
          return onlyOneEpisode;
        });
      jest
        .spyOn(alertEngine, "findMatchingActiveEpisode")
        .mockImplementation(async (): Promise<AlertEpisode> => {
          meanwhile?.();
          return new AlertEpisode(EPISODE_ID);
        });
      jest
        .spyOn(alertEngine, "readEpisodeOpenState")
        .mockResolvedValue(EpisodeOpenState.Open);
      jest.spyOn(EpisodeMembersAddedPost, "queue").mockResolvedValue(true);
      jest
        .spyOn(AlertEpisodeMemberService, "updateEpisodeAfterAddingTogether")
        .mockResolvedValue(undefined);

      jest
        .spyOn(AlertService, "findOneById")
        .mockImplementation(
          async (read: FindOneByID<Alert>): Promise<Alert> => {
            const select: JSONObject = (read.select || {}) as JSONObject;
            const alert: Alert = alertAsCreated();
            const latest: StoredMembership | undefined =
              memberships[memberships.length - 1];

            if (select["createdNotificationHeldAt"]) {
              alert.createdNotificationHeldAt = HELD_AT;
            }

            if (latest && select["alertEpisodeId"]) {
              alert.alertEpisodeId = latest.episodeId;
            }

            return alert;
          },
        );

      // The episode that holds it, by its latest membership (findHoldingEpisodeId).
      jest
        .spyOn(AlertEpisodeMemberService, "findOneBy")
        .mockImplementation(async (): Promise<AlertEpisodeMember | null> => {
          const latest: StoredMembership | undefined =
            memberships[memberships.length - 1];

          return latest ? asMember({ ...latest, matchedRuleId: null }) : null;
        });

      // The memberships that name the rule they matched (findSuppressingGroupingRule).
      job.memberships.mockImplementation(
        async (
          read: FindBy<AlertEpisodeMember>,
        ): Promise<Array<AlertEpisodeMember>> => {
          const query: JSONObject = (read.query || {}) as JSONObject;

          return memberships
            .filter((stored: StoredMembership): boolean => {
              return (
                !("matchedRuleId" in query) || Boolean(stored.matchedRuleId)
              );
            })
            .map(asMember);
        },
      );

      /*
       * A membership created as the member's hook lets one be: not of an
       * episode the alert is in already, nor - in a project that allows an
       * alert in only one - of any other episode once it is in one.
       */
      jest
        .spyOn(AlertEpisodeMemberService, "create")
        .mockImplementation(
          async (
            createBy: CreateBy<AlertEpisodeMember>,
          ): Promise<AlertEpisodeMember> => {
            const episodeId: ObjectID = createBy.data.alertEpisodeId!;

            if (
              memberships.some((stored: StoredMembership): boolean => {
                return stored.episodeId.toString() === episodeId.toString();
              })
            ) {
              throw new BadDataException(ALERT_ALREADY_IN_EPISODE_MESSAGE);
            }

            if (onlyOneEpisode && memberships.length > 0) {
              throw new RecordInAnotherEpisodeException(
                "This alert is in another episode already.",
              );
            }

            memberships.push({
              episodeId: episodeId,
              matchedRuleId: createBy.data.matchedRuleId || null,
            });

            return createBy.data;
          },
        );

      jest
        .spyOn(alertService, "claimOnCallPoliciesStart")
        .mockImplementation(async (): Promise<boolean> => {
          if (marked) {
            return false;
          }

          marked = true;
          return true;
        });
      jest
        .spyOn(OnCallDutyPolicyExecutionLogService, "findBy")
        .mockImplementation(
          async (): Promise<Array<OnCallDutyPolicyExecutionLog>> => {
            return job.pages.mock.calls.map(
              (
                call: Parameters<typeof OnCallDutyPolicyService.executePolicy>,
              ): OnCallDutyPolicyExecutionLog => {
                const log: OnCallDutyPolicyExecutionLog =
                  new OnCallDutyPolicyExecutionLog();
                log.onCallDutyPolicyId = call[0];
                return log;
              },
            );
          },
        );
    }

    /*
     * Its steps where it was made, through the real grouping engine, its
     * owners' "Alert Created" email held by its create: what they did.
     */
    async function runWhereMade(job: JobSteps): Promise<Notified> {
      const alert: Alert = alertAsCreated();
      alert.createdNotificationHeldAt = HELD_AT;

      const onCreate: OnCreate<Alert> = {
        createBy: { data: alert, props: { isRoot: true } },
        carryForward: { startingStage: StartingStage.Open },
      };

      CreatedNotificationHold.hold(onCreate.createBy);

      await (
        AlertService as unknown as {
          onCreateSuccess: (
            onCreate: OnCreate<Alert>,
            createdItem: Alert,
          ) => Promise<Alert>;
        }
      ).onCreateSuccess(onCreate, alert);

      expect(await CreateChainsInFlight.waitForAll(4000)).toBe(true);

      return notifiedBy(job);
    }

    // Every step of its job, taking over from the server that made it.
    function takeOver(): Promise<void> {
      return AlertService.runCreatedFollowUpJob({
        alertId: ALERT_ID,
        context: CONTEXT,
        isTakeOver: true,
        steps: new CreatedFollowUpSteps(),
      });
    }

    /*
     * The same alert's steps taken over by its job, as had the server that
     * made it stopped right after grouping, before its owners were told and
     * its pages started: what grouping left is read back. What they did.
     */
    async function runTakenOverAfterGrouping(job: JobSteps): Promise<Notified> {
      const watched: Array<{ mockClear: () => unknown }> = [
        job.grouping,
        job.pages,
        job.feed,
        job.channels,
        job.ownersEmail,
      ];

      for (const spy of watched) {
        spy.mockClear();
      }

      marked = false;

      await takeOver();

      return notifiedBy(job);
    }

    function setUp(): JobSteps {
      const job: JobSteps = standInJobSteps();
      standInFirstStepsWhereMade();
      standInDatabase(job);
      return job;
    }

    // A person, an API key or a workflow puts it in an episode: no rule named.
    function putInEpisode(episodeId: ObjectID): void {
      memberships.push({ episodeId: episodeId, matchedRuleId: null });
    }

    test("REGRESSION: in a project that allows an alert in several episodes, a person or a workflow put it in the very episode its rule picks: it is paged where it was made, as on a re-run", async () => {
      const job: JobSteps = setUp();
      onlyOneEpisode = false;
      // Put in the rule's episode as it was created.
      putInEpisode(EPISODE_ID);

      const whereMade: Notified = await runWhereMade(job);
      const onReRun: Notified = await runTakenOverAfterGrouping(job);

      expect({ whereMade: whereMade, onReRun: onReRun }).toEqual({
        whereMade: PAGED,
        onReRun: PAGED,
      });

      // Grouping went to add it there, and found it in the episode already.
      expect(AlertEpisodeMemberService.create).toHaveBeenCalledTimes(1);
      expect(memberships).toEqual([
        { episodeId: EPISODE_ID, matchedRuleId: null },
      ]);
    });

    test("REGRESSION: in a project that allows an alert in only one episode, another episode took it as grouping went to add it: it is paged where it was made, as on a re-run", async () => {
      const job: JobSteps = setUp();
      onlyOneEpisode = true;
      // A person or a workflow puts it in another episode, as grouping looks.
      meanwhile = (): void => {
        meanwhile = null;
        putInEpisode(OTHER_EPISODE_ID);
      };

      const whereMade: Notified = await runWhereMade(job);
      const onReRun: Notified = await runTakenOverAfterGrouping(job);

      expect({ whereMade: whereMade, onReRun: onReRun }).toEqual({
        whereMade: PAGED,
        onReRun: PAGED,
      });

      // Its add was refused: it stays in the episode that took it.
      expect(AlertEpisodeMemberService.create).toHaveBeenCalledTimes(1);
      expect(memberships).toEqual([
        { episodeId: OTHER_EPISODE_ID, matchedRuleId: null },
      ]);
    });

    test("an alert grouping put in the rule's episode itself has its pages skipped where it was made, as on a re-run, and its feed names the rule", async () => {
      const job: JobSteps = setUp();

      const whereMade: Notified = await runWhereMade(job);
      const onReRun: Notified = await runTakenOverAfterGrouping(job);

      expect({ whereMade: whereMade, onReRun: onReRun }).toEqual({
        whereMade: SKIPPED,
        onReRun: SKIPPED,
      });
      expect(suppressionNotes(job)[0]).toContain(
        `grouping rule **${RULE_NAME}**`,
      );

      // Its membership names the rule that matched it.
      expect(memberships).toEqual([
        { episodeId: EPISODE_ID, matchedRuleId: RULE_ID },
      ]);
    });

    test.each([
      {
        name: "a project that allows several episodes, the alert put in the rule's episode by hand",
        onlyOne: false,
      },
      {
        name: "a project that allows one, another episode taking the alert as grouping went to add it",
        onlyOne: true,
      },
    ])(
      "paged where it was made - $name - it is not paged again by its job, taking over from that server once it stopped",
      async (refused: { name: string; onlyOne: boolean }) => {
        const job: JobSteps = setUp();
        onlyOneEpisode = refused.onlyOne;

        if (refused.onlyOne) {
          meanwhile = (): void => {
            meanwhile = null;
            putInEpisode(OTHER_EPISODE_ID);
          };
        } else {
          putInEpisode(EPISODE_ID);
        }

        expect(await runWhereMade(job)).toEqual(PAGED);

        // That server stopped before it handed its steps over.
        await takeOver();

        expect(job.pages).toHaveBeenCalledTimes(1);
        expect(job.pages.mock.calls[0]![0].toString()).toBe(
          POLICY_ID.toString(),
        );
        expect(suppressionNotes(job)).toEqual([]);
      },
    );
  });
});

/*
 * AN ALERT FEED ENTRY ITS CALLER WRITES AGAIN (#13540).
 *
 * An alert's feed entry that cannot be written is logged and dropped: most
 * are not worth stopping for. The one that says a grouping rule skipped the
 * alert's pages is written again by the next run of its paging step, so its
 * write throws instead (throwIfNotWritten) - but not for a Slack or Microsoft
 * Teams post that fails: the entry is in.
 */
describe("AlertFeedService.createAlertFeedItem: an entry its caller writes again (#13540)", () => {
  function entry(): Parameters<typeof AlertFeedService.createAlertFeedItem>[0] {
    return {
      alertId: ALERT_ID,
      projectId: PROJECT_ID,
      alertFeedEventType: AlertFeedEventType.OnCallPolicy,
      feedInfoInMarkdown: "🔕 **Alert notifications suppressed**",
    };
  }

  test("an entry that cannot be written is dropped, as ever, unless its caller writes it again: then the write throws", async () => {
    jest
      .spyOn(AlertFeedService, "create")
      .mockRejectedValue(new Error("The database is gone"));

    await expect(
      AlertFeedService.createAlertFeedItem(entry()),
    ).resolves.toBeUndefined();

    await expect(
      AlertFeedService.createAlertFeedItem({
        ...entry(),
        throwIfNotWritten: true,
      }),
    ).rejects.toThrow("The database is gone");
  });

  test("once the entry is in, a Slack or Microsoft Teams post that fails throws nothing", async () => {
    const write: jest.SpiedFunction<typeof AlertFeedService.create> = jest
      .spyOn(AlertFeedService, "create")
      .mockImplementation(
        async (createBy: CreateBy<AlertFeed>): Promise<AlertFeed> => {
          return createBy.data;
        },
      );
    jest
      .spyOn(AlertFeedService, "sendWorkspaceNotification")
      .mockRejectedValue(new Error("Slack is gone"));

    await expect(
      AlertFeedService.createAlertFeedItem({
        ...entry(),
        workspaceNotification: { sendWorkspaceNotification: true },
        throwIfNotWritten: true,
      }),
    ).resolves.toBeUndefined();

    expect(write).toHaveBeenCalledTimes(1);
  });
});

/*
 * A RULE GROUPS AN ALERT, AND SKIPS ITS PAGES, ONLY WHEN IT PUTS THE ALERT
 * IN THE EPISODE ITSELF (#13554, #13596).
 *
 * Grouping puts an alert in the episode its rule finds for it: the rule's
 * open episode, its resolved one reopened, or a new one, opened with the
 * alerts that waited for it or alone. The alert's add can be refused: the
 * alert is in that episode already, put there by a person, an API key or a
 * workflow, or, in a project that allows an alert in only one episode, in
 * another. The rule grouped it into none then, and changes nothing for it:
 *
 *   - it skips none of the alert's pages (#13554): a run of the alert's
 *     follow-up job, which reads the memberships grouping made, pages it
 *     (#13540);
 *   - the episode is not raised to the alert's severity, its flapping is
 *     not looked at for it, and a resolved one is not reopened (#13596);
 *   - a new episode no alert joined is taken out again before its create's
 *     paging reads it - which waits for the rule, holding the episode's
 *     membership lock - so no empty episode is left, and none pages its
 *     on-call policies (#13596). One that holds an alert pages: the alerts
 *     that waited for it, or this one, put in it by hand.
 */
describe("AlertGroupingEngineService: a rule groups an alert, and skips its pages, only when it put the alert in the episode (#13554, #13596)", () => {
  const RULE_NAME: string = "Consolidate flapping alerts";
  const WAITING_ALERT_ID: ObjectID = new ObjectID(
    "13248000-0000-4000-8000-000000000041",
  );
  // An alert in the rule's episode before this one.
  const EARLIER_ALERT_ID: ObjectID = new ObjectID(
    "13248000-0000-4000-8000-000000000042",
  );
  // An episode other than the rule's: a person's, or another rule's.
  const OTHER_EPISODE_ID: ObjectID = new ObjectID(
    "13248000-0000-4000-8000-000000000043",
  );
  const SEVERITY_ID: ObjectID = new ObjectID(
    "13248000-0000-4000-8000-000000000044",
  );
  // Where a stand-in stops an episode's paging, once it was claimed.
  const STOPPED_AT_ITS_PAGES: string = "Stopped at its pages";

  type EpisodeFound =
    | "its open episode"
    | "its resolved episode, reopened"
    | "a new episode"
    | "a new episode, with the alerts that waited for one";

  /*
   * What the member's create answers for the alert. "fails" is not a
   * refusal: the add throws - the database, say (#13596).
   */
  type AddAnswer =
    | "added"
    | "in that episode already"
    | "in another episode"
    | "fails";

  // The error an add that fails throws.
  const ADD_FAILURE: string = "The database is gone";

  const WAITED: EpisodeFound =
    "a new episode, with the alerts that waited for one";

  // What grouping did, and what it left behind.
  interface Outcome {
    // The rule grouped the alert (GroupingResult.grouped).
    grouped: boolean;
    // The episode raised to the alert's severity.
    severityRaised: boolean;
    // The episode's flapping looked at, once the rule's adds were made.
    flappingLookedAt: boolean;
    // The resolved episode reopened.
    reopened: boolean;
    // Episodes left with no alert in them.
    emptyEpisodesLeft: number;
    // Episodes grouping opened whose on-call policies paged.
    episodesPaged: number;
  }

  // The rule put the alert in the episode it found, which took it as ever.
  const JOINED: Outcome = {
    grouped: true,
    severityRaised: true,
    flappingLookedAt: true,
    reopened: false,
    emptyEpisodesLeft: 0,
    episodesPaged: 0,
  };

  // Its add refused: the rule grouped it into none, and changed nothing.
  const LEFT_AS_IT_WAS: Outcome = {
    grouped: false,
    severityRaised: false,
    flappingLookedAt: false,
    reopened: false,
    emptyEpisodesLeft: 0,
    episodesPaged: 0,
  };

  interface GroupingCase {
    found: EpisodeFound;
    answer: AddAnswer;
    // Whether the rule skips the alert's pages.
    skips: boolean;
    expected: Outcome;
  }

  function groupingCase(
    found: EpisodeFound,
    answer: AddAnswer,
    expected: Outcome,
  ): GroupingCase {
    return {
      found: found,
      answer: answer,
      skips: answer === "added",
      expected: expected,
    };
  }

  const CASES: Array<GroupingCase> = [
    groupingCase("its open episode", "added", JOINED),
    groupingCase("its open episode", "in that episode already", LEFT_AS_IT_WAS),
    groupingCase("its open episode", "in another episode", LEFT_AS_IT_WAS),
    groupingCase("its resolved episode, reopened", "added", {
      ...JOINED,
      reopened: true,
    }),
    // Left resolved: the rule did not put the alert in it.
    groupingCase(
      "its resolved episode, reopened",
      "in that episode already",
      LEFT_AS_IT_WAS,
    ),
    groupingCase(
      "its resolved episode, reopened",
      "in another episode",
      LEFT_AS_IT_WAS,
    ),
    // Opened for it alone, with its severity: nothing to raise, nor to look at.
    groupingCase("a new episode", "added", {
      ...JOINED,
      severityRaised: false,
      flappingLookedAt: false,
      episodesPaged: 1,
    }),
    // Put in it by hand the moment it was opened: it holds the alert, and pages.
    groupingCase("a new episode", "in that episode already", {
      ...LEFT_AS_IT_WAS,
      episodesPaged: 1,
    }),
    // No alert joined it: taken out again, and it never paged.
    groupingCase("a new episode", "in another episode", LEFT_AS_IT_WAS),
    groupingCase(WAITED, "added", { ...JOINED, episodesPaged: 1 }),
    /*
     * The alerts that waited are in it: it pages, and its flapping is
     * looked at for them - not for this one.
     */
    groupingCase(WAITED, "in that episode already", {
      ...LEFT_AS_IT_WAS,
      flappingLookedAt: true,
      episodesPaged: 1,
    }),
    groupingCase(WAITED, "in another episode", {
      ...LEFT_AS_IT_WAS,
      flappingLookedAt: true,
      episodesPaged: 1,
    }),
  ];

  const ANSWERS: Array<AddAnswer> = [
    "added",
    "in that episode already",
    "in another episode",
  ];

  // An episode as the stand-in database holds it.
  interface StoredEpisode {
    alertIds: Set<string>;
    isResolved: boolean;
  }

  // The project's episodes, by id.
  let episodes: Map<string, StoredEpisode> = new Map();
  // The episodes grouping opened, in the order it opened them.
  let openedEpisodeIds: Array<string> = [];
  // The episodes whose on-call policies paged: their start was claimed.
  let pagedEpisodeIds: Array<string> = [];
  // The paging of each episode opened, as its create's chain runs it.
  let pagings: Array<Promise<void>> = [];

  function store(
    episodeId: ObjectID,
    data: { alertIds: Array<ObjectID>; isResolved: boolean },
  ): void {
    episodes.set(episodeId.toString(), {
      alertIds: new Set<string>(
        data.alertIds.map((alertId: ObjectID): string => {
          return alertId.toString();
        }),
      ),
      isResolved: data.isResolved,
    });
  }

  function alertToGroup(): Alert {
    const alert: Alert = new Alert(ALERT_ID);
    alert.projectId = PROJECT_ID;
    alert.alertSeverityId = SEVERITY_ID;
    return alert;
  }

  function waitingAlert(): Alert {
    const alert: Alert = new Alert(WAITING_ALERT_ID);
    alert.projectId = PROJECT_ID;
    return alert;
  }

  /*
   * A new episode's on-call policies, paged as its create's chain pages
   * them, beside the rule that opened it: nothing waits for it. Stopped once
   * their start is claimed (below).
   */
  function pageAsItsCreateDoes(episodeId: ObjectID): Promise<void> {
    const episode: AlertEpisode = new AlertEpisode(episodeId);
    episode.projectId = PROJECT_ID;
    episode.alertGroupingRuleId = RULE_ID;

    return (
      AlertEpisodeService as unknown as {
        executeEpisodeOnCallDutyPoliciesAsync: (
          episode: AlertEpisode,
          stage: StartingStage,
        ) => Promise<void>;
      }
    )
      .executeEpisodeOnCallDutyPoliciesAsync(episode, StartingStage.Open)
      .catch((error: Error): void => {
        expect(error.message).toBe(STOPPED_AT_ITS_PAGES);
      });
  }

  /*
   * The engine, its reads and writes stood in by a database in memory, with
   * locks that exclude as Valkey's do. The project's one rule matches every
   * alert, notifies on the episode instead of each alert, reopens episodes
   * and looks for flapping; no episode holds the alert as grouping starts,
   * and the episode its rule finds is `found`. The member's create answers
   * as its hook does - for this alert, `answer` - and a new episode's
   * on-call policies page, as its create's chain pages them, beside the
   * rule that opened it.
   */
  function standInEngine(found: EpisodeFound, answer: AddAnswer): void {
    episodes = new Map();
    openedEpisodeIds = [];
    pagedEpisodeIds = [];
    pagings = [];

    new InMemoryLocks().install();

    const rule: AlertGroupingRule = new AlertGroupingRule(RULE_ID);
    rule.name = RULE_NAME;
    rule.suppressAlertNotifications = true;
    rule.enableReopenWindow = true;
    rule.reopenWindowMinutes = 30;
    rule.enableFlappingDetection = true;

    if (found === WAITED) {
      rule.enableMinimumAlertCount = true;
      rule.minimumAlertCount = 2;
    }

    // The rule's own episode, open or resolved a moment ago.
    if (
      found === "its open episode" ||
      found === "its resolved episode, reopened"
    ) {
      store(EPISODE_ID, {
        alertIds:
          answer === "in that episode already"
            ? [EARLIER_ALERT_ID, ALERT_ID]
            : [EARLIER_ALERT_ID],
        isResolved: found === "its resolved episode, reopened",
      });
    }

    // Put in another episode as grouping went on.
    if (answer === "in another episode") {
      store(OTHER_EPISODE_ID, { alertIds: [ALERT_ID], isResolved: false });
    }

    jest
      .spyOn(RuleSetCache, "findEnabledRules")
      .mockResolvedValue([rule] as never);
    jest
      .spyOn(AlertEpisodeMemberService, "findHoldingEpisodeId")
      .mockResolvedValue(null);
    jest
      .spyOn(alertEngine, "findMatchingActiveEpisode")
      .mockResolvedValue(
        found === "its open episode" ? new AlertEpisode(EPISODE_ID) : null,
      );
    jest
      .spyOn(alertEngine, "findRecentlyResolvedEpisode")
      .mockResolvedValue(
        found === "its resolved episode, reopened"
          ? new AlertEpisode(EPISODE_ID)
          : null,
      );
    jest.spyOn(alertEngine, "readEpisodeOpenState").mockImplementation((async (
      _projectId: ObjectID,
      episodeId: ObjectID,
    ): Promise<EpisodeOpenState> => {
      const episode: StoredEpisode | undefined = episodes.get(
        episodeId.toString(),
      );

      if (!episode) {
        return EpisodeOpenState.Missing;
      }

      return episode.isResolved
        ? EpisodeOpenState.Resolved
        : EpisodeOpenState.Open;
    }) as never);
    jest
      .spyOn(AlertEpisodeService, "reopenEpisode")
      .mockImplementation(async (episodeId: ObjectID): Promise<void> => {
        episodes.get(episodeId.toString())!.isResolved = false;
      });
    jest
      .spyOn(alertEngine, "shouldDampenReopenNotification")
      .mockResolvedValue(false);
    jest
      .spyOn(alertEngine, "evaluateAndUpdateEpisodeFlapping")
      .mockResolvedValue({ isFlapping: false, enteredFlapping: false });
    jest
      .spyOn(AlertEpisodeService, "updateEpisodeSeverity")
      .mockResolvedValue(undefined);
    jest
      .spyOn(AlertEpisodeMemberService, "updateEpisodeAfterAddingTogether")
      .mockResolvedValue(undefined);
    jest.spyOn(EpisodeMembersAddedPost, "queue").mockResolvedValue(true);
    jest
      .spyOn(alertEngine, "findAlertsWaitingForEpisode")
      .mockResolvedValue(found === WAITED ? [waitingAlert()] : []);
    jest.spyOn(alertEngine, "waitForEpisode").mockResolvedValue(undefined);

    /*
     * A new episode: opened with the id the engine picked for it - put in it
     * by hand the moment it exists, when this alert's add says so - and
     * paged by its create's chain.
     */
    jest.spyOn(alertEngine, "createNewEpisode").mockImplementation((async (
      ...args: Array<unknown>
    ): Promise<AlertEpisode> => {
      const episodeId: ObjectID =
        (args[3] as ObjectID | undefined) || EPISODE_ID;

      store(episodeId, {
        alertIds: answer === "in that episode already" ? [ALERT_ID] : [],
        isResolved: false,
      });
      openedEpisodeIds.push(episodeId.toString());
      pagings.push(pageAsItsCreateDoes(episodeId));

      return new AlertEpisode(episodeId);
    }) as never);

    /*
     * A membership created as the member's hook lets one be: not of an
     * episode the alert is in already, nor - in a project that allows an
     * alert in only one - of any other episode once it is in one.
     */
    jest
      .spyOn(AlertEpisodeMemberService, "create")
      .mockImplementation(
        async (
          createBy: CreateBy<AlertEpisodeMember>,
        ): Promise<AlertEpisodeMember> => {
          const alertId: string = createBy.data.alertId!.toString();
          const episode: StoredEpisode | undefined = episodes.get(
            createBy.data.alertEpisodeId!.toString(),
          );

          if (!episode) {
            throw new Error("The episode is gone.");
          }

          if (answer === "fails" && alertId === ALERT_ID.toString()) {
            throw new Error(ADD_FAILURE);
          }

          if (episode.alertIds.has(alertId)) {
            throw new BadDataException(ALERT_ALREADY_IN_EPISODE_MESSAGE);
          }

          for (const other of episodes.values()) {
            if (other.alertIds.has(alertId)) {
              throw new RecordInAnotherEpisodeException(
                "This alert is in another episode already.",
              );
            }
          }

          episode.alertIds.add(alertId);

          return createBy.data;
        },
      );

    // Whether an episode holds any alert, as one read of its members says.
    jest
      .spyOn(AlertEpisodeMemberService, "findOneBy")
      .mockImplementation(
        async (
          read: FindOneBy<AlertEpisodeMember>,
        ): Promise<AlertEpisodeMember | null> => {
          const episode: StoredEpisode | undefined = episodes.get(
            String((read.query as JSONObject)["alertEpisodeId"]),
          );

          return episode && episode.alertIds.size > 0
            ? new AlertEpisodeMember()
            : null;
        },
      );

    jest
      .spyOn(AlertEpisodeService, "deleteOneById")
      .mockImplementation(
        async (deleteBy: { id: ObjectID }): Promise<number> => {
          return episodes.delete(deleteBy.id.toString()) ? 1 : 0;
        },
      );

    // An episode as its paging reads it back: with its rule's policy, or gone.
    jest
      .spyOn(AlertEpisodeService, "findOneById")
      .mockImplementation(
        async (
          read: FindOneByID<AlertEpisode>,
        ): Promise<AlertEpisode | null> => {
          if (!episodes.has(read.id.toString())) {
            return null;
          }

          const episode: AlertEpisode = new AlertEpisode(
            new ObjectID(read.id.toString()),
          );
          episode.onCallDutyPolicies = [new OnCallDutyPolicy(POLICY_ID)];
          return episode;
        },
      );

    // An episode's pages start once their start is claimed: counted there.
    jest
      .spyOn(OnCallPoliciesStart, "claim")
      .mockImplementation(
        async (data: {
          record: OnCallPoliciesStartRecord;
        }): Promise<OnCallPoliciesStarted> => {
          pagedEpisodeIds.push(
            String(
              (data.record as { triggeredByAlertEpisodeId: ObjectID })
                .triggeredByAlertEpisodeId,
            ),
          );

          throw new Error(STOPPED_AT_ITS_PAGES);
        },
      );
  }

  // The episode the rule found for the alert, or opened for it.
  function foundEpisodeId(found: EpisodeFound): string {
    return found === "its open episode" ||
      found === "its resolved episode, reopened"
      ? EPISODE_ID.toString()
      : openedEpisodeIds[0]!;
  }

  function outcomeOf(result: GroupingResult): Outcome {
    const raisedForIt: boolean = jest
      .mocked(AlertEpisodeService.updateEpisodeSeverity)
      .mock.calls.some(
        (
          call: Parameters<typeof AlertEpisodeService.updateEpisodeSeverity>,
        ): boolean => {
          return call[0].severityId.toString() === SEVERITY_ID.toString();
        },
      );

    const raisedWithOthers: boolean = jest
      .mocked(AlertEpisodeMemberService.updateEpisodeAfterAddingTogether)
      .mock.calls.some(
        (
          call: Parameters<
            typeof AlertEpisodeMemberService.updateEpisodeAfterAddingTogether
          >,
        ): boolean => {
          return (
            call[0].raiseSeverity &&
            call[0].addedAlertIds.some((alertId: ObjectID): boolean => {
              return alertId.toString() === ALERT_ID.toString();
            })
          );
        },
      );

    return {
      grouped: result.grouped,
      severityRaised: raisedForIt || raisedWithOthers,
      flappingLookedAt:
        jest.mocked(alertEngine["evaluateAndUpdateEpisodeFlapping"]!).mock.calls
          .length > 0,
      reopened:
        jest.mocked(AlertEpisodeService.reopenEpisode).mock.calls.length > 0,
      emptyEpisodesLeft: [...episodes.values()].filter(
        (episode: StoredEpisode): boolean => {
          return episode.alertIds.size === 0;
        },
      ).length,
      episodesPaged: pagedEpisodeIds.length,
    };
  }

  test.each(CASES)(
    "grouping finds $found, and the alert's add answers $answer: grouped - $expected.grouped, and the episode is left as the rule's adds leave it",
    async (groupingCase: GroupingCase) => {
      standInEngine(groupingCase.found, groupingCase.answer);

      const result: GroupingResult =
        await AlertGroupingEngineService.processAlert(alertToGroup());

      // The pages of the episodes it opened, as far as they went.
      await Promise.all(pagings);

      expect(outcomeOf(result)).toEqual(groupingCase.expected);
    },
  );

  test.each(CASES)(
    "grouping finds $found, and the alert's add answers $answer: the rule skips its pages - $skips",
    async (groupingCase: GroupingCase) => {
      standInEngine(groupingCase.found, groupingCase.answer);

      const result: GroupingResult =
        await AlertGroupingEngineService.processAlert(alertToGroup());

      await Promise.all(pagings);

      // Its add of the alert was made, to the episode it found.
      expect(
        jest
          .mocked(AlertEpisodeMemberService.create)
          .mock.calls.filter(
            (call: Parameters<typeof AlertEpisodeMemberService.create>) => {
              return (
                call[0].data.alertId?.toString() === ALERT_ID.toString() &&
                call[0].data.alertEpisodeId?.toString() ===
                  foundEpisodeId(groupingCase.found) &&
                call[0].data.matchedRuleId?.toString() === RULE_ID.toString()
              );
            },
          ),
      ).toHaveLength(1);

      expect({
        suppressAlertNotifications: result.suppressAlertNotifications,
        matchedRuleName: result.matchedRuleName,
      }).toEqual(
        groupingCase.skips
          ? { suppressAlertNotifications: true, matchedRuleName: RULE_NAME }
          : {
              suppressAlertNotifications: undefined,
              matchedRuleName: undefined,
            },
      );
    },
  );

  test("a rule that notifies on each alert skips nobody's pages, and groups the alert only when it put it in the episode", async () => {
    for (const answer of ANSWERS) {
      standInEngine("its open episode", answer);
      jest
        .mocked(RuleSetCache.findEnabledRules)
        .mockImplementation((async (): Promise<Array<AlertGroupingRule>> => {
          const rule: AlertGroupingRule = new AlertGroupingRule(RULE_ID);
          rule.name = RULE_NAME;
          rule.suppressAlertNotifications = false;
          return [rule];
        }) as never);

      const result: GroupingResult =
        await AlertGroupingEngineService.processAlert(alertToGroup());

      expect(result.grouped).toBe(answer === "added");
      expect(result.suppressAlertNotifications).toBeUndefined();
      expect(result.matchedRuleName).toBeUndefined();

      jest.restoreAllMocks();
    }
  });

  /*
   * AN ADD THAT FAILS, RATHER THAN BEING REFUSED (#13596). The member's
   * create throws - the database, say. The error reaches processAlert,
   * which logs it and leaves the alert ungrouped, as it always did. The
   * episode the rule found is left as it was all the same: a new one no
   * alert is in is taken out again before its paging reads it, and a
   * resolved one is not reopened.
   */
  const TAKE_OUT_FAILURE: string = "The database is still gone";

  // The errors logged while the alert was grouped, in order.
  function errorsLogged(): Array<string> {
    return jest
      .mocked(logger.error)
      .mock.calls.map((call: Parameters<typeof logger.error>): string => {
        return String(call[0]);
      });
  }

  test("REGRESSION: an add that fails on the new episode the rule opened for it leaves no empty episode, pages nobody, and its error reaches processAlert's log", async () => {
    standInEngine("a new episode", "fails");
    jest.mocked(logger.error).mockClear();

    const result: GroupingResult =
      await AlertGroupingEngineService.processAlert(alertToGroup());

    await Promise.all(pagings);

    expect(outcomeOf(result)).toEqual(LEFT_AS_IT_WAS);
    expect(errorsLogged()).toContain(
      `Error processing alert for grouping: Error: ${ADD_FAILURE}`,
    );
  });

  test("REGRESSION: an add that fails on its resolved episode reopens nothing", async () => {
    standInEngine("its resolved episode, reopened", "fails");

    const result: GroupingResult =
      await AlertGroupingEngineService.processAlert(alertToGroup());

    expect(outcomeOf(result)).toEqual(LEFT_AS_IT_WAS);
    expect(episodes.get(EPISODE_ID.toString())!.isResolved).toBe(true);
  });

  test("REGRESSION: an add that fails on a new episode that cannot be taken out either: both failures are logged, and the episode stays, as one nothing took out", async () => {
    standInEngine("a new episode", "fails");
    jest
      .spyOn(AlertEpisodeService, "deleteOneById")
      .mockRejectedValue(new Error(TAKE_OUT_FAILURE));
    jest.mocked(logger.error).mockClear();

    const result: GroupingResult =
      await AlertGroupingEngineService.processAlert(alertToGroup());

    await Promise.all(pagings);

    // It stays, empty, and pages, as every such episode did before #13596.
    expect(outcomeOf(result)).toEqual({
      ...LEFT_AS_IT_WAS,
      emptyEpisodesLeft: 1,
      episodesPaged: 1,
    });

    const errors: Array<string> = errorsLogged();
    const tookOut: number = errors.findIndex((error: string): boolean => {
      return error.includes(
        `which no alert joined: Error: ${TAKE_OUT_FAILURE}`,
      );
    });
    const grouped: number = errors.indexOf(
      `Error processing alert for grouping: Error: ${ADD_FAILURE}`,
    );

    // The take-out is tried, and logged, before the add's error goes on.
    expect(tookOut).toBeGreaterThanOrEqual(0);
    expect(grouped).toBeGreaterThan(tookOut);
  });
});

/*
 * AN EPISODE A RULE OPENS ONCE ENOUGH ALERTS WAITED IS NAMED AFTER, AND AS
 * SEVERE AS, THE ALERTS THAT JOINED IT (#13624).
 *
 * A rule that waits for more alerts opens its episode with the oldest one
 * that waited: its title, description and severity. In a project that
 * allows an alert in only one episode, that alert can be put in another
 * episode - by a person, a workflow, its cause's episode - between the
 * rule's read of the alerts that waited and its add, which then skips it.
 * The episode is then named after the oldest alert that did join it, in its
 * title and description and in the templates they are written again from
 * as alerts join, and is as severe as the most severe of them - never the
 * skipped one's, though the adds only raise it. That is done holding its
 * membership lock, so its paging, which runs beside the rule, reads it so.
 * An episode fewer alerts joined than the rule waits for stays open with
 * them. One the oldest waiting alert joined is opened as before.
 *
 * The engine runs as written down to the rows of the episode and its
 * members, which a database in memory holds, with locks that exclude as
 * Valkey's do.
 */
describe("AlertGroupingEngineService: an episode a rule opens once enough alerts waited is named after, and as severe as, the alerts that joined it (#13624)", () => {
  const RULE_NAME: string = "Checkout alerts";
  // Another episode: a person's, a workflow's, or the one of an alert's cause.
  const OTHER_EPISODE_ID: ObjectID = new ObjectID(
    "13624000-0000-4000-8000-000000000001",
  );
  // Where a stand-in stops an episode's paging, once it was claimed.
  const STOPPED_AT_ITS_PAGES: string = "Stopped at its pages";

  interface Severity {
    id: ObjectID;
    name: string;
    // Lower is more severe, as Alerts > Settings > Alert Severity lists them.
    order: number;
  }

  const CRITICAL: Severity = {
    id: new ObjectID("13624000-0000-4000-8000-0000000000a1"),
    name: "Critical",
    order: 1,
  };
  const MAJOR: Severity = {
    id: new ObjectID("13624000-0000-4000-8000-0000000000a2"),
    name: "Major",
    order: 2,
  };
  const MINOR: Severity = {
    id: new ObjectID("13624000-0000-4000-8000-0000000000a3"),
    name: "Minor",
    order: 3,
  };
  const SEVERITIES: Array<Severity> = [CRITICAL, MAJOR, MINOR];

  // An alert of the group, as the rule reads one that waited.
  interface AlertShape {
    id: ObjectID;
    title: string;
    description: string;
    monitorName: string;
    severity: Severity;
    isPrivate?: boolean | undefined;
  }

  // The oldest that waited: the alert the episode is opened with.
  const OLDEST: AlertShape = {
    id: new ObjectID("13624000-0000-4000-8000-0000000000b1"),
    title: "Checkout is down",
    description: "Checkout answers 503",
    monitorName: "checkout-api",
    severity: CRITICAL,
  };
  const OLDER: AlertShape = {
    id: new ObjectID("13624000-0000-4000-8000-0000000000b2"),
    title: "Checkout is slow",
    description: "Checkout answers in 9 s",
    monitorName: "checkout-web",
    severity: MINOR,
  };
  // The alert being grouped: the one that makes the count.
  const NEWEST: AlertShape = {
    id: ALERT_ID,
    title: "Checkout is flaky",
    description: "Checkout fails one request in ten",
    monitorName: "checkout-worker",
    severity: MAJOR,
  };
  // One that joins the episode once it is open.
  const LATER: AlertShape = {
    id: new ObjectID("13624000-0000-4000-8000-0000000000b3"),
    title: "Checkout is still flaky",
    description: "Checkout fails one request in twenty",
    monitorName: "checkout-worker",
    severity: MINOR,
  };
  /*
   * One put in the new episode on its own as the rule fills it: a data
   * alert, in its cause's episode (DataAlertCause).
   */
  const CONSEQUENCE: AlertShape = {
    id: new ObjectID("13624000-0000-4000-8000-0000000000b4"),
    title: "Orders table is stale",
    description: "No order written for 20 minutes",
    monitorName: "orders-table",
    severity: CRITICAL,
  };
  const ALERTS: Array<AlertShape> = [OLDEST, OLDER, NEWEST, LATER, CONSEQUENCE];

  const TITLE_TEMPLATE: string =
    "{{alertTitle}} on {{monitorName}} (alerts: {{alertCount}})";
  const DESCRIPTION_TEMPLATE: string =
    "{{alertDescription}} - {{alertSeverity}}";

  // An episode as the stand-in database holds it.
  interface StoredEpisode {
    alertIds: Set<string>;
    title: string;
    description: string | null;
    titleTemplate: string | null;
    descriptionTemplate: string | null;
    alertSeverityId: string | null;
    alertCount: number;
    /*
     * Its version, which every write through its service moves on: a raise
     * is written only at the version it read (EpisodeSeverityRaise, #13647).
     */
    version: number;
  }

  // What an episode is named, and how severe it is.
  interface EpisodeName {
    title: string;
    description: string | null;
    titleTemplate: string | null;
    descriptionTemplate: string | null;
    severity: string | null;
  }

  interface PagingRead extends EpisodeName {
    episodeId: string;
  }

  // The project's episodes, by id.
  let episodes: Map<string, StoredEpisode> = new Map();
  // The episodes grouping opened, in the order it opened them.
  let openedEpisodeIds: Array<string> = [];
  // Each episode as its paging read it back, under its membership lock.
  let pagingReads: Array<PagingRead> = [];
  // The episodes whose on-call policies paged: their start was claimed.
  let pagedEpisodeIds: Array<string> = [];
  // The paging of each episode opened, as its create's chain runs it.
  let pagings: Array<Promise<void>> = [];
  // The alerts marked as waiting, or no longer: "<alert>:<its group's key>".
  let waitMarks: Array<string> = [];
  // The rule's open episode, as the next alert of its group finds it.
  let openEpisodeId: ObjectID | null = null;
  // The episode's feed entries written by its raises (#13648).
  let episodeFeedEntries: Array<string> = [];

  function severityById(severityId: string | null): Severity | undefined {
    return SEVERITIES.find((severity: Severity): boolean => {
      return severity.id.toString() === severityId;
    });
  }

  function asSeverity(severity: Severity): AlertSeverity {
    const model: AlertSeverity = new AlertSeverity(severity.id);
    model.name = severity.name;
    model.order = severity.order;
    return model;
  }

  // An alert as the rule reads it: with its monitor's and severity's names.
  function newAlert(shape: AlertShape): Alert {
    const alert: Alert = new Alert(shape.id);
    alert.projectId = PROJECT_ID;
    alert.title = shape.title;
    alert.description = shape.description;
    alert.isPrivate = shape.isPrivate === true;
    alert.alertSeverityId = shape.severity.id;
    alert.alertSeverity = asSeverity(shape.severity);

    const monitor: Monitor = new Monitor();
    monitor.name = shape.monitorName;
    alert.monitor = monitor;

    return alert;
  }

  // The rule: it waits for `count` alerts, named as its templates say.
  function newRule(data: {
    count: number;
    hasTemplates: boolean;
    descriptionTemplate?: string | undefined;
  }): AlertGroupingRule {
    const rule: AlertGroupingRule = new AlertGroupingRule(RULE_ID);
    rule.name = RULE_NAME;
    rule.suppressAlertNotifications = true;
    rule.enableMinimumAlertCount = true;
    rule.minimumAlertCount = data.count;

    if (data.hasTemplates) {
      rule.episodeTitleTemplate = TITLE_TEMPLATE;
      rule.episodeDescriptionTemplate =
        data.descriptionTemplate ?? DESCRIPTION_TEMPLATE;
    }

    return rule;
  }

  // The ids a read asks for (QueryHelper.any).
  function idsIn(condition: unknown): Set<string> {
    return new Set<string>(
      Object.values(
        (condition as FindOperator<unknown>).objectLiteralParameters || {},
      )
        .flat()
        .map((id: unknown): string => {
          return String(id);
        }),
    );
  }

  function nameOf(stored: StoredEpisode): EpisodeName {
    return {
      title: stored.title,
      description: stored.description,
      titleTemplate: stored.titleTemplate,
      descriptionTemplate: stored.descriptionTemplate,
      severity: severityById(stored.alertSeverityId)?.name || null,
    };
  }

  // The one episode grouping opened.
  function openedEpisode(): StoredEpisode {
    expect(openedEpisodeIds).toHaveLength(1);
    return episodes.get(openedEpisodeIds[0]!)!;
  }

  function alertIdsOf(...shapes: Array<AlertShape>): Array<string> {
    return shapes.map((shape: AlertShape): string => {
      return shape.id.toString();
    });
  }

  // An episode as a read gives it: an empty column is null.
  function asRead(episodeId: string, stored: StoredEpisode): AlertEpisode {
    const episode: AlertEpisode = new AlertEpisode(new ObjectID(episodeId));
    episode.projectId = PROJECT_ID;
    episode.alertGroupingRuleId = RULE_ID;
    episode.title = stored.title;
    episode.description = stored.description as string;
    episode.titleTemplate = stored.titleTemplate as string;
    episode.descriptionTemplate = stored.descriptionTemplate as string;
    episode.alertCount = stored.alertCount;
    episode.version = stored.version;

    const severity: Severity | undefined = severityById(stored.alertSeverityId);

    if (severity) {
      episode.alertSeverityId = severity.id;
      episode.alertSeverity = asSeverity(severity);
    }

    episode.onCallDutyPolicies = [new OnCallDutyPolicy(POLICY_ID)];

    return episode;
  }

  // An empty column, as the database stores one: null.
  function storedText(value: unknown): string | null {
    return value === null || value === undefined ? null : String(value);
  }

  // The columns a write gives an episode, as the database stores them.
  function write(stored: StoredEpisode, data: Record<string, unknown>): void {
    for (const [column, value] of Object.entries(data)) {
      if (column === "title") {
        stored.title = String(value);
      } else if (column === "description") {
        stored.description = storedText(value);
      } else if (column === "titleTemplate") {
        stored.titleTemplate = storedText(value);
      } else if (column === "descriptionTemplate") {
        stored.descriptionTemplate = storedText(value);
      } else if (column === "alertSeverityId") {
        stored.alertSeverityId = storedText(value);
      }
    }
  }

  /*
   * A new episode's on-call policies, paged as its create's chain pages
   * them, beside the rule that opened it: nothing waits for it. Stopped once
   * their start is claimed (below).
   */
  function pageAsItsCreateDoes(episodeId: ObjectID): Promise<void> {
    const episode: AlertEpisode = new AlertEpisode(episodeId);
    episode.projectId = PROJECT_ID;
    episode.alertGroupingRuleId = RULE_ID;

    return (
      AlertEpisodeService as unknown as {
        executeEpisodeOnCallDutyPoliciesAsync: (
          episode: AlertEpisode,
          stage: StartingStage,
        ) => Promise<void>;
      }
    )
      .executeEpisodeOnCallDutyPoliciesAsync(episode, StartingStage.Open)
      .catch((error: Error): void => {
        expect(error.message).toBe(STOPPED_AT_ITS_PAGES);
      });
  }

  /*
   * The engine, its reads and writes of the episode and its members stood
   * in by a database in memory, with locks that exclude as Valkey's do. The
   * project's one rule matches every alert and waits for `rule`'s count;
   * `waiting` waited for it, oldest first, and `takenMeanwhile` were put in
   * another episode after the rule read them. `addedOnItsOwn` is put in the
   * new episode on its own as the rule adds the alert being grouped, its
   * own create counting it and raising the episode's severity to its own
   * when that is the more severe (#13623); `addedOnItsOwnAsNamed` likewise,
   * once the rename has read the alerts the episode holds, as its write
   * lands (#13647). The member's create answers as
   * its hook does in a project that allows an alert in only one episode,
   * and a new episode's on-call policies page, as its create's chain pages
   * them, beside the rule that opened it.
   */
  function standInWorld(data: {
    rule: AlertGroupingRule;
    waiting: Array<AlertShape>;
    takenMeanwhile: Array<AlertShape>;
    addedOnItsOwn?: AlertShape | undefined;
    addedOnItsOwnAsNamed?: AlertShape | Array<AlertShape> | undefined;
    addedOnItsOwnAsRefreshed?: AlertShape | undefined;
  }): void {
    episodes = new Map();
    openedEpisodeIds = [];
    pagingReads = [];
    pagedEpisodeIds = [];
    pagings = [];
    waitMarks = [];
    openEpisodeId = null;
    episodeFeedEntries = [];

    new InMemoryLocks().install();

    /*
     * The follow-ons of an alert's own create, once it is in the episode: it
     * is counted, and raises the episode's severity to its own when that is
     * the more severe (#13623).
     */
    async function addOnItsOwn(
      episodeId: ObjectID,
      shape: AlertShape,
    ): Promise<void> {
      await AlertEpisodeService.countAlertsAdded({
        episodeId: episodeId,
        added: 1,
      });
      await AlertEpisodeService.updateEpisodeSeverity({
        episodeId: episodeId,
        severityId: shape.severity.id,
        onlyIfHigher: true,
      });
    }

    if (data.takenMeanwhile.length > 0) {
      episodes.set(OTHER_EPISODE_ID.toString(), {
        alertIds: new Set<string>(alertIdsOf(...data.takenMeanwhile)),
        title: "Another episode",
        description: null,
        titleTemplate: null,
        descriptionTemplate: null,
        alertSeverityId: null,
        alertCount: data.takenMeanwhile.length,
        version: 1,
      });
    }

    jest
      .spyOn(RuleSetCache, "findEnabledRules")
      .mockResolvedValue([data.rule] as never);
    jest
      .spyOn(AlertEpisodeMemberService, "findHoldingEpisodeId")
      .mockResolvedValue(null);
    jest
      .spyOn(alertEngine, "findMatchingActiveEpisode")
      .mockImplementation((async (): Promise<AlertEpisode | null> => {
        return openEpisodeId ? new AlertEpisode(openEpisodeId) : null;
      }) as never);
    jest.spyOn(alertEngine, "readEpisodeOpenState").mockImplementation((async (
      _projectId: ObjectID,
      episodeId: ObjectID,
    ): Promise<EpisodeOpenState> => {
      return episodes.has(episodeId.toString())
        ? EpisodeOpenState.Open
        : EpisodeOpenState.Missing;
    }) as never);
    // The ones that waited, newest first, as the rule reads them.
    jest
      .spyOn(alertEngine, "findAlertsWaitingForEpisode")
      .mockImplementation((async (): Promise<Array<Alert>> => {
        return [...data.waiting].reverse().map(newAlert);
      }) as never);
    jest.spyOn(alertEngine, "waitForEpisode").mockImplementation((async (
      alert: Alert,
      groupingWaitKey: string | null,
    ): Promise<void> => {
      waitMarks.push(`${alert.id?.toString()}:${groupingWaitKey}`);
    }) as never);
    jest.spyOn(EpisodeMembersAddedPost, "queue").mockResolvedValue(true);
    jest
      .spyOn(WaitingRunsOnRecordChange, "startForAlertEpisode")
      .mockResolvedValue(0);
    jest
      .spyOn(AlertEpisodeFeedService, "createAlertEpisodeFeedItem")
      .mockImplementation(
        async (entry: { feedInfoInMarkdown: string }): Promise<void> => {
          episodeFeedEntries.push(entry.feedInfoInMarkdown);
        },
      );

    // A new episode, as its create writes it, paged by its create's chain.
    jest
      .spyOn(AlertEpisodeService, "create")
      .mockImplementation(
        async (createBy: CreateBy<AlertEpisode>): Promise<AlertEpisode> => {
          const episode: AlertEpisode = createBy.data;
          const episodeId: string = episode.id!.toString();

          episodes.set(episodeId, {
            alertIds: new Set<string>(),
            title: episode.title!,
            description: storedText(episode.description),
            titleTemplate: storedText(episode.titleTemplate),
            descriptionTemplate: storedText(episode.descriptionTemplate),
            alertSeverityId: storedText(episode.alertSeverityId),
            alertCount: 0,
            version: 1,
          });
          openedEpisodeIds.push(episodeId);
          pagings.push(pageAsItsCreateDoes(episode.id!));

          return episode;
        },
      );

    /*
     * A membership created as the member's hook lets one be: not of an
     * episode the alert is in already, nor - in a project that allows an
     * alert in only one - of any other episode once it is in one.
     */
    jest
      .spyOn(AlertEpisodeMemberService, "create")
      .mockImplementation(
        async (
          createBy: CreateBy<AlertEpisodeMember>,
        ): Promise<AlertEpisodeMember> => {
          const alertId: string = createBy.data.alertId!.toString();
          const episode: StoredEpisode | undefined = episodes.get(
            createBy.data.alertEpisodeId!.toString(),
          );

          if (!episode) {
            throw new Error("The episode is gone.");
          }

          if (episode.alertIds.has(alertId)) {
            throw new BadDataException(ALERT_ALREADY_IN_EPISODE_MESSAGE);
          }

          for (const other of episodes.values()) {
            if (other.alertIds.has(alertId)) {
              throw new RecordInAnotherEpisodeException(
                "This alert is in another episode already.",
              );
            }
          }

          episode.alertIds.add(alertId);

          const episodeId: ObjectID = createBy.data.alertEpisodeId!;

          /*
           * Put in it on its own as the rule adds the alert being grouped:
           * its own create counts it and raises the episode's severity to
           * its own, when that is the more severe (#13623).
           */
          if (
            data.addedOnItsOwn &&
            alertId === NEWEST.id.toString() &&
            openedEpisodeIds.includes(episodeId.toString())
          ) {
            episode.alertIds.add(data.addedOnItsOwn.id.toString());
            await addOnItsOwn(episodeId, data.addedOnItsOwn);
          }

          return createBy.data;
        },
      );

    // Whether an episode holds any alert, as one read of its members says.
    jest
      .spyOn(AlertEpisodeMemberService, "findOneBy")
      .mockImplementation(
        async (
          read: FindOneBy<AlertEpisodeMember>,
        ): Promise<AlertEpisodeMember | null> => {
          const episode: StoredEpisode | undefined = episodes.get(
            String((read.query as JSONObject)["alertEpisodeId"]),
          );

          return episode && episode.alertIds.size > 0
            ? new AlertEpisodeMember()
            : null;
        },
      );

    // The alerts an episode holds, as its member rows say.
    jest
      .spyOn(AlertEpisodeMemberService, "findBy")
      .mockImplementation(
        async (
          read: FindBy<AlertEpisodeMember>,
        ): Promise<Array<AlertEpisodeMember>> => {
          const episode: StoredEpisode | undefined = episodes.get(
            String((read.query as JSONObject)["alertEpisodeId"]),
          );

          return [...(episode?.alertIds || [])].map(
            (alertId: string): AlertEpisodeMember => {
              const member: AlertEpisodeMember = new AlertEpisodeMember();
              member.alertId = new ObjectID(alertId);
              return member;
            },
          );
        },
      );

    jest
      .spyOn(AlertEpisodeService, "deleteOneById")
      .mockImplementation(
        async (deleteBy: { id: ObjectID }): Promise<number> => {
          return episodes.delete(deleteBy.id.toString()) ? 1 : 0;
        },
      );

    // An episode read: by its paging, under its membership lock, or by a write.
    jest
      .spyOn(AlertEpisodeService, "findOneById")
      .mockImplementation(
        async (
          read: FindOneByID<AlertEpisode>,
        ): Promise<AlertEpisode | null> => {
          const episodeId: string = read.id.toString();
          const stored: StoredEpisode | undefined = episodes.get(episodeId);

          if (!stored) {
            return null;
          }

          if ((read.select as JSONObject | undefined)?.["onCallDutyPolicies"]) {
            pagingReads.push({ episodeId: episodeId, ...nameOf(stored) });
          }

          return asRead(episodeId, stored);
        },
      );

    /*
     * A write by id: the rename's. `addedOnItsOwnAsNamed` is put in the new
     * episode on its own as it lands - once the rename has read the
     * alerts the episode holds - and its own create counts it and
     * raises the episode's severity to its own, should its own be more
     * severe than the one the rename is about to replace (#13647).
     */
    let isAddedAsNamed: boolean = false;

    jest
      .spyOn(AlertEpisodeService, "updateOneById")
      .mockImplementation(
        async (update: UpdateByID<AlertEpisode>): Promise<number> => {
          const stored: StoredEpisode | undefined = episodes.get(
            update.id.toString(),
          );

          if (!stored) {
            return 0;
          }

          if (
            data.addedOnItsOwnAsNamed &&
            !isAddedAsNamed &&
            Object.prototype.hasOwnProperty.call(update.data, "title")
          ) {
            isAddedAsNamed = true;
            const shapes: Array<AlertShape> = Array.isArray(
              data.addedOnItsOwnAsNamed,
            )
              ? data.addedOnItsOwnAsNamed
              : [data.addedOnItsOwnAsNamed];

            for (const shape of shapes) {
              stored.alertIds.add(shape.id.toString());
              await addOnItsOwn(update.id, shape);
            }
          }

          write(stored, update.data as Record<string, unknown>);
          stored.version++;
          return 1;
        },
      );

    // A write by query: a raise's, held to the version it read (#13647).
    jest
      .spyOn(AlertEpisodeService, "updateOneBy")
      .mockImplementation(
        async (update: UpdateOneBy<AlertEpisode>): Promise<number> => {
          const query: JSONObject = update.query as JSONObject;
          const stored: StoredEpisode | undefined = episodes.get(
            String(query["_id"]),
          );

          if (
            !stored ||
            (typeof query["version"] === "number" &&
              query["version"] !== stored.version)
          ) {
            return 0;
          }

          write(stored, update.data as Record<string, unknown>);
          stored.version++;
          return 1;
        },
      );

    // Its count, up by as many as were added (countAlertsAdded).
    jest
      .spyOn(
        AlertEpisodeService,
        "atomicAddToColumnsByIdAndGetValuesWithoutHooks",
      )
      .mockImplementation((async (input: {
        id: ObjectID;
        add: { alertCount?: number };
      }): Promise<{ alertCount: number } | null> => {
        const stored: StoredEpisode | undefined = episodes.get(
          input.id.toString(),
        );

        if (!stored) {
          return null;
        }

        stored.alertCount += input.add.alertCount || 0;
        return { alertCount: stored.alertCount };
      }) as never);

    // Its title and description, written again while its count and templates hold.
    let isAddedAsRefreshed: boolean = false;

    jest
      .spyOn(AlertEpisodeService, "compareAndSetColumnsByIdWithoutHooks")
      .mockImplementation((async (input: {
        id: ObjectID;
        data: Record<string, unknown>;
        expectedData: Record<string, unknown>;
      }): Promise<boolean> => {
        const stored: StoredEpisode | undefined = episodes.get(
          input.id.toString(),
        );

        if (!stored) {
          return false;
        }

        if (
          data.addedOnItsOwnAsRefreshed &&
          isAddedAsNamed &&
          !isAddedAsRefreshed &&
          typeof input.expectedData["titleTemplate"] === "string" &&
          input.expectedData["titleTemplate"].includes(OLDER.title)
        ) {
          isAddedAsRefreshed = true;
          stored.alertIds.add(data.addedOnItsOwnAsRefreshed.id.toString());
          await addOnItsOwn(input.id, data.addedOnItsOwnAsRefreshed);
        }

        for (const [column, expected] of Object.entries(input.expectedData)) {
          if (
            ((stored as unknown as Record<string, unknown>)[column] ?? null) !==
            (expected ?? null)
          ) {
            return false;
          }
        }

        write(stored, input.data);
        return true;
      }) as never);

    // The alerts added, with their severities, for the most severe of them.
    jest
      .spyOn(AlertService, "findBy")
      .mockImplementation(
        async (read: FindBy<Alert>): Promise<Array<Alert>> => {
          const ids: Set<string> = idsIn((read.query as JSONObject)["_id"]);

          return ALERTS.filter((shape: AlertShape): boolean => {
            return ids.has(shape.id.toString());
          }).map(newAlert);
        },
      );
    jest
      .spyOn(AlertSeverityService, "findBy")
      .mockImplementation(
        async (read: FindBy<AlertSeverity>): Promise<Array<AlertSeverity>> => {
          const ids: Set<string> = idsIn((read.query as JSONObject)["_id"]);

          return SEVERITIES.filter((severity: Severity): boolean => {
            return ids.has(severity.id.toString());
          }).map(asSeverity);
        },
      );
    jest
      .spyOn(AlertSeverityService, "findOneById")
      .mockImplementation(
        async (
          read: FindOneByID<AlertSeverity>,
        ): Promise<AlertSeverity | null> => {
          const severity: Severity | undefined = severityById(
            read.id.toString(),
          );

          return severity ? asSeverity(severity) : null;
        },
      );

    // An episode's pages start once their start is claimed: counted there.
    jest
      .spyOn(OnCallPoliciesStart, "claim")
      .mockImplementation(
        async (claim: {
          record: OnCallPoliciesStartRecord;
        }): Promise<OnCallPoliciesStarted> => {
          pagedEpisodeIds.push(
            String(
              (claim.record as { triggeredByAlertEpisodeId: ObjectID })
                .triggeredByAlertEpisodeId,
            ),
          );

          throw new Error(STOPPED_AT_ITS_PAGES);
        },
      );
  }

  // The alert grouped as its create groups it, and the episodes it opened paged.
  async function group(shape: AlertShape): Promise<GroupingResult> {
    const result: GroupingResult =
      await AlertGroupingEngineService.processAlert(newAlert(shape));

    await Promise.all(pagings);

    return result;
  }

  // The rule waits for 3, and the oldest that waited went into another episode.
  function standInOldestTaken(
    older: AlertShape = OLDER,
    hasTemplates: boolean = true,
  ): void {
    standInWorld({
      rule: newRule({ count: 3, hasTemplates: hasTemplates }),
      waiting: [OLDEST, older],
      takenMeanwhile: [OLDEST],
    });
  }

  // Named after the alert that waited after the oldest; as severe as NEWEST.
  const NAMED_AFTER_OLDER: EpisodeName = {
    title: "Checkout is slow on checkout-web (alerts: 2)",
    description: "Checkout answers in 9 s - Minor",
    titleTemplate: "Checkout is slow on checkout-web (alerts: {{alertCount}})",
    descriptionTemplate: "Checkout answers in 9 s - Minor",
    severity: "Major",
  };

  test("REGRESSION: the oldest alert that waited went into another episode meanwhile: the episode is named after the oldest that joined, and is as severe as the most severe of them", async () => {
    standInOldestTaken();

    const result: GroupingResult = await group(NEWEST);

    expect(result).toMatchObject({
      grouped: true,
      isNewEpisode: true,
      suppressAlertNotifications: true,
    });

    const episode: StoredEpisode = openedEpisode();

    expect([...episode.alertIds]).toEqual(alertIdsOf(OLDER, NEWEST));
    // Neither "Checkout is down on checkout-api" nor Critical: OLDEST is not in it.
    expect(nameOf(episode)).toEqual(NAMED_AFTER_OLDER);
    expect(episodeFeedEntries).toEqual([]);
  });

  test("REGRESSION: its paging, which runs beside the rule, reads it named after, and as severe as, the alerts that joined it", async () => {
    standInOldestTaken();

    await group(NEWEST);

    expect(pagingReads).toEqual([
      { episodeId: openedEpisodeIds[0], ...NAMED_AFTER_OLDER },
    ]);
    expect(pagedEpisodeIds).toEqual(openedEpisodeIds);
  });

  test("REGRESSION: it keeps that name as more alerts join it, and its severity rises only for them", async () => {
    standInOldestTaken();

    await group(NEWEST);

    openEpisodeId = new ObjectID(openedEpisodeIds[0]!);

    const joined: GroupingResult = await group(LATER);

    expect(joined).toMatchObject({
      grouped: true,
      isNewEpisode: false,
      episodeId: openEpisodeId,
    });

    const episode: StoredEpisode = openedEpisode();

    expect([...episode.alertIds]).toEqual(alertIdsOf(OLDER, NEWEST, LATER));
    expect(nameOf(episode)).toEqual({
      ...NAMED_AFTER_OLDER,
      title: "Checkout is slow on checkout-web (alerts: 3)",
    });
  });

  test("REGRESSION: the first alert that joined is private: the episode reads 'Private alert' where its title and description would be", async () => {
    standInOldestTaken({ ...OLDER, isPrivate: true });

    await group(NEWEST);

    expect(nameOf(openedEpisode())).toEqual({
      title: "Private alert on checkout-web (alerts: 2)",
      description: "Private alert - Minor",
      titleTemplate: "Private alert on checkout-web (alerts: {{alertCount}})",
      descriptionTemplate: "Private alert - Minor",
      severity: "Major",
    });
  });

  test("REGRESSION: a rule with no templates: the episode is named after the monitor of the first alert that joined, and has no description", async () => {
    standInOldestTaken(OLDER, false);

    await group(NEWEST);

    expect(nameOf(openedEpisode())).toEqual({
      title: "checkout-web",
      description: null,
      titleTemplate: null,
      descriptionTemplate: null,
      severity: "Major",
    });
  });

  /*
   * FEWER JOINED THAN THE RULE WAITS FOR: IT STAYS OPEN WITH THEM (#13624).
   * The count was met when the rule looked, by alerts that are all still
   * ongoing; the ones put elsewhere are in another episode, not over. The
   * episode is not taken out again - only one that holds no alert is
   * (#13596) - and the alerts in it do not go back to waiting.
   */
  test("REGRESSION: fewer alerts joined than the rule waits for - the others went into another episode meanwhile: the episode stays open with them, named after the first, and as severe as theirs", async () => {
    standInWorld({
      rule: newRule({ count: 3, hasTemplates: true }),
      waiting: [OLDEST, OLDER],
      takenMeanwhile: [OLDEST, OLDER],
    });

    const result: GroupingResult = await group(NEWEST);

    expect(result).toMatchObject({
      grouped: true,
      isNewEpisode: true,
      suppressAlertNotifications: true,
    });
    expect(result.isWaitingForMore).toBeUndefined();

    const episode: StoredEpisode = openedEpisode();

    expect([...episode.alertIds]).toEqual(alertIdsOf(NEWEST));
    expect(nameOf(episode)).toEqual({
      title: "Checkout is flaky on checkout-worker (alerts: 1)",
      description: "Checkout fails one request in ten - Major",
      titleTemplate:
        "Checkout is flaky on checkout-worker (alerts: {{alertCount}})",
      descriptionTemplate: "Checkout fails one request in ten - Major",
      severity: "Major",
    });

    // Nothing goes back to waiting, and it pages, once.
    expect(waitMarks).toEqual([]);
    expect(pagedEpisodeIds).toEqual(openedEpisodeIds);
  });

  /*
   * AN ALERT PUT IN THE NEW EPISODE ON ITS OWN MEANWHILE KEEPS THE SEVERITY
   * ITS ADD RAISED IT TO (#13623, #13624). A data alert joins its cause's
   * episode on its own (DataAlertCause) - here, as the rule fills the
   * episode it opened - and its own create raises the episode to its
   * severity. The episode is named after the first alert the rule added,
   * and its severity is the most severe of all the alerts it holds: never
   * lowered below one in it.
   */
  test("REGRESSION: an alert put in the new episode on its own as the rule filled it keeps the severity its add raised it to, and the episode is named after the first alert the rule added", async () => {
    standInWorld({
      rule: newRule({ count: 3, hasTemplates: true }),
      waiting: [OLDEST, OLDER],
      takenMeanwhile: [OLDEST],
      addedOnItsOwn: CONSEQUENCE,
    });

    const result: GroupingResult = await group(NEWEST);

    expect(result).toMatchObject({ grouped: true, isNewEpisode: true });

    const episode: StoredEpisode = openedEpisode();

    expect([...episode.alertIds]).toEqual(
      alertIdsOf(OLDER, NEWEST, CONSEQUENCE),
    );
    // Critical for the data alert in it, though OLDEST - also Critical - is not.
    expect(nameOf(episode)).toEqual({
      ...NAMED_AFTER_OLDER,
      title: "Checkout is slow on checkout-web (alerts: 3)",
      severity: "Critical",
    });
    expect(pagingReads).toEqual([
      { episodeId: openedEpisodeIds[0], ...nameOf(episode) },
    ]);
  });

  /*
   * AN ALERT PUT IN THE NEW EPISODE ON ITS OWN AS THE RULE NAMES IT IS NOT
   * LOWERED BELOW (#13647). The rename reads the alerts the episode holds,
   * then writes the most severe of their severities: Major, lower than the
   * Critical it was opened with. A data alert joins it on its own in
   * between, Critical: its own raise finds the episode Critical already and
   * writes nothing. The rename's write would leave the episode at Major,
   * holding a Critical alert; once it is in, the episode is raised again to
   * the alerts it holds, before its paging reads it.
   */
  test("REGRESSION: an alert put in the new episode on its own once the rename read the alerts it holds, as severe as the severity the rename replaces, is not lowered below", async () => {
    standInWorld({
      rule: newRule({ count: 3, hasTemplates: true }),
      waiting: [OLDEST, OLDER],
      takenMeanwhile: [OLDEST],
      addedOnItsOwnAsNamed: CONSEQUENCE,
    });

    const result: GroupingResult = await group(NEWEST);

    expect(result).toMatchObject({ grouped: true, isNewEpisode: true });

    const episode: StoredEpisode = openedEpisode();

    expect([...episode.alertIds]).toEqual(
      alertIdsOf(OLDER, NEWEST, CONSEQUENCE),
    );
    expect(episode.alertCount).toBe(3);
    // Critical, for the data alert in it, and title at 3 - not 2 as the rename read it (#13647, #13665).
    expect(nameOf(episode)).toEqual({
      ...NAMED_AFTER_OLDER,
      title: "Checkout is slow on checkout-web (alerts: 3)",
      severity: "Critical",
    });
    expect(episodeFeedEntries).toEqual([
      "Episode severity changed to **Critical**",
    ]);
    expect(pagingReads).toEqual([
      { episodeId: openedEpisodeIds[0], ...nameOf(episode) },
    ]);
  });

  test("REGRESSION (#13665): a same-severity alert joining on its own as the rename writes still updates the title to the real count before paging reads it", async () => {
    standInWorld({
      rule: newRule({ count: 3, hasTemplates: true }),
      waiting: [OLDEST, OLDER],
      takenMeanwhile: [OLDEST],
      addedOnItsOwnAsNamed: LATER,
    });

    const result: GroupingResult = await group(NEWEST);

    expect(result).toMatchObject({ grouped: true, isNewEpisode: true });

    const episode: StoredEpisode = openedEpisode();

    expect([...episode.alertIds]).toEqual(alertIdsOf(OLDER, NEWEST, LATER));
    expect(episode.alertCount).toBe(3);
    expect(nameOf(episode)).toEqual({
      ...NAMED_AFTER_OLDER,
      title: "Checkout is slow on checkout-web (alerts: 3)",
      severity: "Major",
    });
    expect(episodeFeedEntries).toEqual([]);
    expect(pagingReads).toEqual([
      { episodeId: openedEpisodeIds[0], ...nameOf(episode) },
    ]);
  });

  test("REGRESSION (#13665): a description template with {{alertCount}} is also refreshed at the real count when an alert joins mid-rename", async () => {
    standInWorld({
      rule: newRule({
        count: 3,
        hasTemplates: true,
        descriptionTemplate:
          "{{alertDescription}} - {{alertSeverity}} ({{alertCount}})",
      }),
      waiting: [OLDEST, OLDER],
      takenMeanwhile: [OLDEST],
      addedOnItsOwnAsNamed: LATER,
    });

    await group(NEWEST);

    const episode: StoredEpisode = openedEpisode();

    expect(episode.alertCount).toBe(3);
    expect(nameOf(episode)).toEqual({
      title: "Checkout is slow on checkout-web (alerts: 3)",
      description: "Checkout answers in 9 s - Minor (3)",
      titleTemplate:
        "Checkout is slow on checkout-web (alerts: {{alertCount}})",
      descriptionTemplate: "Checkout answers in 9 s - Minor ({{alertCount}})",
      severity: "Major",
    });
    expect(pagingReads).toEqual([
      { episodeId: openedEpisodeIds[0], ...nameOf(episode) },
    ]);
  });

  test("REGRESSION (#13665): multiple concurrent standalone joins mid-rename and mid-refresh retry CAS and settle on the exact count", async () => {
    standInWorld({
      rule: newRule({
        count: 3,
        hasTemplates: true,
        descriptionTemplate:
          "{{alertDescription}} - {{alertSeverity}} ({{alertCount}})",
      }),
      waiting: [OLDEST, OLDER],
      takenMeanwhile: [OLDEST],
      addedOnItsOwnAsNamed: LATER,
      addedOnItsOwnAsRefreshed: CONSEQUENCE,
    });

    await group(NEWEST);

    const episode: StoredEpisode = openedEpisode();

    expect([...episode.alertIds]).toEqual(
      alertIdsOf(OLDER, NEWEST, LATER, CONSEQUENCE),
    );
    expect(episode.alertCount).toBe(4);
    expect(nameOf(episode)).toEqual({
      title: "Checkout is slow on checkout-web (alerts: 4)",
      description: "Checkout answers in 9 s - Minor (4)",
      titleTemplate:
        "Checkout is slow on checkout-web (alerts: {{alertCount}})",
      descriptionTemplate: "Checkout answers in 9 s - Minor ({{alertCount}})",
      severity: "Critical",
    });
    expect(pagingReads).toEqual([
      { episodeId: openedEpisodeIds[0], ...nameOf(episode) },
    ]);
  });

  test("REGRESSION (#13665): an in-flight countAlertsAdded that read the opening alert's template before the rename cannot overwrite the renamed title after the rename lands", async () => {
    standInOldestTaken();

    // Pause a standalone countAlertsAdded right after it reads the old template, until rename completes.
    let releaseStaleCas: (() => void) | null = null;
    const staleCasReached: Promise<void> = new Promise<void>(
      (resolve: () => void) => {
        const realCas: (...args: Array<any>) => Promise<boolean> = jest
          .mocked(AlertEpisodeService.compareAndSetColumnsByIdWithoutHooks)
          .getMockImplementation() as (...args: Array<any>) => Promise<boolean>;

        let isHoldingStale: boolean = false;
        jest
          .mocked(AlertEpisodeService.compareAndSetColumnsByIdWithoutHooks)
          .mockImplementation((async (input: {
            id: ObjectID;
            data: Record<string, unknown>;
            expectedData: Record<string, unknown>;
          }): Promise<boolean> => {
            if (
              !isHoldingStale &&
              input.expectedData["alertCount"] === 3 &&
              typeof input.expectedData["titleTemplate"] === "string" &&
              input.expectedData["titleTemplate"].includes(OLDEST.title)
            ) {
              isHoldingStale = true;
              resolve();
              await new Promise<void>((resume: () => void) => {
                releaseStaleCas = resume;
              });
            }

            return await realCas(input);
          }) as never);
      },
    );

    const realUpdateById: (...args: Array<any>) => Promise<number> = jest
      .mocked(AlertEpisodeService.updateOneById)
      .getMockImplementation() as (...args: Array<any>) => Promise<number>;
    const staleAdd: { promise?: Promise<void> } = {};

    jest
      .mocked(AlertEpisodeService.updateOneById)
      .mockImplementation(
        async (update: UpdateByID<AlertEpisode>): Promise<number> => {
          if (
            !staleAdd.promise &&
            Object.prototype.hasOwnProperty.call(update.data, "title")
          ) {
            const stored: StoredEpisode = episodes.get(update.id.toString())!;
            stored.alertIds.add(LATER.id.toString());
            // Start standalone countAlertsAdded; wait until it has incremented count & read OLDEST's template.
            staleAdd.promise = AlertEpisodeService.countAlertsAdded({
              episodeId: update.id,
              added: 1,
            });
            await staleCasReached;
          }

          return await realUpdateById(update);
        },
      );

    await group(NEWEST);

    // Release the paused old-template CAS write now that the rename and refresh have completed.
    expect(releaseStaleCas).not.toBeNull();
    releaseStaleCas!();
    expect(staleAdd.promise).toBeDefined();
    await staleAdd.promise!;

    const episode: StoredEpisode = openedEpisode();
    expect(episode.alertCount).toBe(3);
    expect(episode.title).toBe("Checkout is slow on checkout-web (alerts: 3)");
  });

  test("REGRESSION (#13665): when no alert joined mid-rename, the post-rename refresh makes no redundant compare-and-set write", async () => {
    standInOldestTaken();

    await group(NEWEST);

    const casCalls: Array<unknown> = jest
      .mocked(AlertEpisodeService.compareAndSetColumnsByIdWithoutHooks)
      .mock.calls.map((call: [unknown]): unknown => {
        return call[0];
      });

    // Only the initial addWaitingAlertsToNewEpisode countAlertsAdded wrote via CAS (count 2, opening template).
    expect(casCalls).toHaveLength(1);
    expect(openedEpisode().title).toBe(NAMED_AFTER_OLDER.title);
  });

  test("REGRESSION (#13665): a post-rename text refresh that fails is logged and never fails grouping or blocks the severity raise", async () => {
    standInWorld({
      rule: newRule({ count: 3, hasTemplates: true }),
      waiting: [OLDEST, OLDER],
      takenMeanwhile: [OLDEST],
      addedOnItsOwnAsNamed: CONSEQUENCE,
    });

    jest
      .spyOn(AlertEpisodeService, "syncTextsToAlertCount")
      .mockRejectedValue(new Error("refresh read failed"));
    jest.mocked(logger.error).mockClear();

    const result: GroupingResult = await group(NEWEST);

    expect(result).toMatchObject({ grouped: true, isNewEpisode: true });
    // Severity raise still ran despite refresh error.
    expect(nameOf(openedEpisode()).severity).toBe("Critical");
    expect(
      jest
        .mocked(logger.error)
        .mock.calls.map((call: Parameters<typeof logger.error>): string => {
          return String(call[0]);
        }),
    ).toContain(
      `Error refreshing title and description of episode ${openedEpisodeIds[0]} for its alert count, once it was named after the alerts that joined it: Error: refresh read failed`,
    );
  });

  interface OpenedAsBefore {
    name: string;
    waiting: Array<AlertShape>;
    takenMeanwhile: Array<AlertShape>;
    alertIds: Array<string>;
    title: string;
    severity: string;
    // The episode's feed, as the adds' raise writes it (#13648).
    feed: Array<string>;
  }

  /*
   * THE OLDEST THAT WAITED JOINED: THE EPISODE IS OPENED AS BEFORE. Named
   * after it, and as severe as the most severe of those that joined - the
   * adds raise it when one is more severe, and its feed says so (#13648) -
   * and nothing else writes it.
   */
  const OPENED_AS_BEFORE: Array<OpenedAsBefore> = [
    {
      name: "every one that waited joined",
      waiting: [OLDEST, OLDER],
      takenMeanwhile: [],
      alertIds: alertIdsOf(OLDEST, OLDER, NEWEST),
      title: "Checkout is down on checkout-api (alerts: 3)",
      severity: "Critical",
      feed: [],
    },
    {
      name: "one that waited after it went into another episode",
      waiting: [OLDEST, OLDER],
      takenMeanwhile: [OLDER],
      alertIds: alertIdsOf(OLDEST, NEWEST),
      title: "Checkout is down on checkout-api (alerts: 2)",
      severity: "Critical",
      feed: [],
    },
    {
      name: "a more severe alert joined it, and raised it",
      waiting: [OLDER],
      takenMeanwhile: [],
      alertIds: alertIdsOf(OLDER, NEWEST),
      title: "Checkout is slow on checkout-web (alerts: 2)",
      severity: "Major",
      feed: ["Episode severity changed to **Major**"],
    },
  ];

  test.each(OPENED_AS_BEFORE)(
    "the oldest alert that waited joined - $name: the episode is opened as before",
    async (opened: OpenedAsBefore) => {
      standInWorld({
        rule: newRule({
          count: opened.waiting.length + 1,
          hasTemplates: true,
        }),
        waiting: opened.waiting,
        takenMeanwhile: opened.takenMeanwhile,
      });

      const result: GroupingResult = await group(NEWEST);

      expect(result).toMatchObject({ grouped: true, isNewEpisode: true });

      const episode: StoredEpisode = openedEpisode();

      expect([...episode.alertIds]).toEqual(opened.alertIds);
      expect(episode.title).toBe(opened.title);
      expect(nameOf(episode).severity).toBe(opened.severity);
      expect(episodeFeedEntries).toEqual(opened.feed);
      expect(pagingReads).toEqual([
        { episodeId: openedEpisodeIds[0], ...nameOf(episode) },
      ]);

      // Only a raise writes it again: nothing names it anew.
      for (const written of [
        ...jest
          .mocked(AlertEpisodeService.updateOneById)
          .mock.calls.map((call: [UpdateByID<AlertEpisode>]) => {
            return call[0].data;
          }),
        ...jest
          .mocked(AlertEpisodeService.updateOneBy)
          .mock.calls.map((call: [UpdateOneBy<AlertEpisode>]) => {
            return call[0].data;
          }),
      ]) {
        expect(Object.keys(written)).toEqual(["alertSeverityId"]);
      }
    },
  );

  test("a name that cannot be written again is logged, and grouping goes on: the episode keeps the name it was opened with, and pages", async () => {
    standInOldestTaken();
    jest
      .mocked(AlertEpisodeService.updateOneById)
      .mockRejectedValue(new Error("The database is gone"));
    jest.mocked(logger.error).mockClear();

    const result: GroupingResult = await group(NEWEST);

    expect(result).toMatchObject({ grouped: true, isNewEpisode: true });
    expect(openedEpisode().title).toBe(
      "Checkout is down on checkout-api (alerts: 2)",
    );
    expect(pagedEpisodeIds).toEqual(openedEpisodeIds);
    expect(
      jest
        .mocked(logger.error)
        .mock.calls.map((call: Parameters<typeof logger.error>): string => {
          return String(call[0]);
        }),
    ).toContain(
      `Error naming episode ${openedEpisodeIds[0]} after the alerts that joined it, rather than alert ${OLDEST.id.toString()}, which went into another episode: Error: The database is gone`,
    );
  });
});
