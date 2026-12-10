import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import Semaphore, {
  SemaphoreMutex,
} from "../../../Server/Infrastructure/Semaphore";
import AlertEpisodeFeedService from "../../../Server/Services/AlertEpisodeFeedService";
import AlertEpisodeMemberService from "../../../Server/Services/AlertEpisodeMemberService";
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
import AlertStateService from "../../../Server/Services/AlertStateService";
import AlertStateTimelineService from "../../../Server/Services/AlertStateTimelineService";
import AutoRemediationRuleEngineService from "../../../Server/Services/AutoRemediationRuleEngineService";
import MonitorService from "../../../Server/Services/MonitorService";
import OnCallDutyPolicyService from "../../../Server/Services/OnCallDutyPolicyService";
import RunbookExecutionService from "../../../Server/Services/RunbookExecutionService";
import RunbookRuleEngineService from "../../../Server/Services/RunbookRuleEngineService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import FindOneByID from "../../../Server/Types/Database/FindOneByID";
import { OnCreate } from "../../../Server/Types/Database/Hooks";
import AiFirstResponder from "../../../Server/Utils/AI/FirstResponder/AiFirstResponder";
import AIAlertInvestigationRunner from "../../../Server/Utils/AI/SRE/AlertInvestigationRunner";
import IncidentFollowUpCheck from "../../../Server/Utils/AI/SRE/IncidentFollowUpCheck";
import AlertOnCallRulesOnOwnerChange from "../../../Server/Utils/Alert/AlertOnCallRulesOnOwnerChange";
import LinkedAffectedResources from "../../../Server/Utils/AffectedResources/LinkedAffectedResources";
import { EpisodeOpenState } from "../../../Server/Utils/Episode/EpisodeMembershipLock";
import CreatedNotificationHold from "../../../Server/Utils/Notification/CreatedNotificationHold";
import CreatedFollowUpSteps, {
  CreatedFollowUpProgress,
} from "../../../Server/Utils/RecordCreatedFollowUp/CreatedFollowUpSteps";
import GroupingRuleFlappingCheck from "../../../Server/Utils/Rules/GroupingRuleFlappingCheck";
import MonitorRuleCriteriaCache from "../../../Server/Utils/Rules/MonitorRuleCriteriaCache";
import RuleSetCache from "../../../Server/Utils/Rules/RuleSetCache";
import VideoCallRuleExecutor from "../../../Server/Utils/VideoCall/VideoCallRuleExecutor";
import ChannelMembersNotAddedNotice from "../../../Server/Utils/Workspace/LiveMessages/ChannelMembersNotAddedNotice";
import WorkspaceCreatedMessageFirst from "../../../Server/Utils/Workspace/WorkspaceCreatedMessageFirst";
import WorkspaceRuleOwnersOnCreate from "../../../Server/Utils/Workspace/WorkspaceRuleOwnersOnCreate";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import { StartingStage } from "../../../Utils/StartingStage";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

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
    jest.spyOn(alertEngine, "addAlertToEpisode").mockResolvedValue(undefined);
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
 * grouping kept: the alert's episode and the episode's rule, read with the
 * alert. It groups nothing again, pages nobody the rule suppressed, and its
 * feed still names the rule, not "Alert Grouping Rule".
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

  // Whether grouping has put the alert in the rule's episode.
  let isGrouped: boolean = false;
  // The rule's "Notify on episode instead of each alert".
  let ruleNotifiesOnEpisodeOnly: boolean = true;

  /*
   * The alert's row, read with the select the job reads it with
   * (readCreatedAlertForFollowUp): once grouped, its episode and the
   * episode's rule come back with the columns the select asks for, and only
   * those, as from the database.
   */
  function storedAlertAsRead(select: JSONObject): Alert {
    const alert: Alert = new Alert(ALERT_ID);
    alert.projectId = PROJECT_ID;
    alert.createdAt = CREATED_AT;
    alert.currentAlertStateId = new ObjectID(
      "13248000-0000-4000-8000-000000000010",
    );
    alert.onCallDutyPolicies = [new OnCallDutyPolicy(POLICY_ID)];

    if (!isGrouped) {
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

  interface JobSteps {
    grouping: SpyInstance<typeof AlertGroupingEngineService.processAlert>;
    // The engine putting the alert in an episode: grouping it again.
    regrouping: SpyInstance<(...args: Array<unknown>) => Promise<unknown>>;
    paging: SpyInstance<(...args: Array<unknown>) => Promise<unknown>>;
    pages: SpyInstance<typeof OnCallDutyPolicyService.executePolicy>;
    feed: SpyInstance<typeof AlertFeedService.createAlertFeedItem>;
  }

  /*
   * Every step the job takes over stood in, but those under test, which run
   * as they do: its read of the alert (from the row above), grouping, and
   * the paging step, which pages the alert's policies or writes in its feed
   * why it did not - the pages and the entry watched, not sent.
   */
  function standInJobSteps(): JobSteps {
    isGrouped = false;
    ruleNotifiesOnEpisodeOnly = true;

    jest
      .spyOn(AlertService, "findOneById")
      .mockImplementation(async (read: FindOneByID<Alert>): Promise<Alert> => {
        return storedAlertAsRead((read.select || {}) as JSONObject);
      });
    jest.spyOn(AlertService, "isAlertResolved").mockResolvedValue(false);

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
    jest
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
    jest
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
    jest
      .spyOn(VideoCallRuleExecutor, "startCallsForAlert")
      .mockResolvedValue(undefined);
    jest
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
});
