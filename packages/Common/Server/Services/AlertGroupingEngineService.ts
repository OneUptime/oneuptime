import ObjectID from "../../Types/ObjectID";
import HandedOverOwners from "../Utils/RecordCreatedFollowUp/HandedOverOwners";
import GroupingRuleEpisodeAdditionsUtil, {
  GroupingRuleEpisodeCreatedEntry,
} from "../Utils/Episode/GroupingRuleEpisodeAdditions";
import { OwnersToAssign } from "../Utils/Rules/OwnerRuleAssignment";
import AlertGroupingRule from "../../Models/DatabaseModels/AlertGroupingRule";
import Alert from "../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../Models/DatabaseModels/AlertEpisode";
import CreateBy from "../Types/Database/CreateBy";
import AlertEpisodeMember, {
  AlertEpisodeMemberAddedBy,
} from "../../Models/DatabaseModels/AlertEpisodeMember";
import Label from "../../Models/DatabaseModels/Label";
import OnCallDutyPolicy from "../../Models/DatabaseModels/OnCallDutyPolicy";
import RuleRecordScope from "../Utils/Rules/RuleRecordScope";
import Monitor from "../../Models/DatabaseModels/Monitor";
import AlertSeverity from "../../Models/DatabaseModels/AlertSeverity";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import logger, { LogAttributes } from "../Utils/Logger";
import GroupingRuleEpisodeOwners, {
  LegacyAssigneeInProject,
} from "../Utils/Rules/GroupingRuleEpisodeOwners";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../Types/Date";
import QueryHelper from "../Types/Database/QueryHelper";
import AlertGroupingRuleService from "./AlertGroupingRuleService";
import AlertService from "./AlertService";
import AlertEpisodeService from "./AlertEpisodeService";
import AlertEpisodeMemberService from "./AlertEpisodeMemberService";
import EpisodeMembersBatch from "../Utils/Episode/EpisodeMembersBatch";
import EpisodeMembersAddedPost from "../Utils/Episode/EpisodeMembersAddedPost";
import { CreatedRecordType } from "../Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import FeedPostLater from "../Utils/Feed/FeedPostLater";
import MonitorService from "./MonitorService";
import Semaphore, { SemaphoreMutex } from "../Infrastructure/Semaphore";
import EpisodeMembershipLock, {
  EpisodeMembershipLockKind,
  EpisodeOpenState,
  getEpisodeOpenState,
} from "../Utils/Episode/EpisodeMembershipLock";
import { Red500, Yellow500 } from "../../Types/BrandColors";
import AlertFeedService from "./AlertFeedService";
import AlertEpisodeFeedService from "./AlertEpisodeFeedService";
import { AlertFeedEventType } from "../../Models/DatabaseModels/AlertFeed";
import { AlertEpisodeFeedEventType } from "../../Models/DatabaseModels/AlertEpisodeFeed";
import PositiveNumber from "../../Types/PositiveNumber";
import {
  EffectiveFlappingConfig,
  EvaluateEpisodeFlappingResult,
  evaluateEpisodeFlapping,
  getEffectiveFlappingConfig,
} from "../../Utils/Episode/EpisodeFlapping";
import { getEpisodeNotOpenedFeedMarkdown } from "../Utils/Rules/GroupingRuleEpisodeNotOpened";
import logIfRuleReadWasTruncated from "../Utils/Rules/RuleEngineRuleRead";
import RuleSetCache from "../Utils/Rules/RuleSetCache";
import Select from "../Types/Database/Select";
import Sort from "../Types/Database/Sort";
import { RuleCriteriaMatcher } from "../../Utils/Rules/RuleCriteriaMatcher";
import { GroupingOptions } from "../../Utils/StartingStage";
import MonitorRuleCriteriaCache from "../Utils/Rules/MonitorRuleCriteriaCache";
import EpisodeGroupingKey from "../Utils/Rules/EpisodeGroupingKey";
import AffectedResourceGroupingKey from "../Utils/Rules/AffectedResourceGroupingKey";
import {
  clearPlaceholders,
  clearPlaceholdersExcept,
  fitEpisodeTitle,
  replaceAllLiterally,
} from "../Utils/Rules/GroupingRuleEpisodeTemplate";
import { mdText } from "../../Utils/Markdown/FeedMarkdown";
import { RecordInAnotherEpisodeException } from "../Utils/Episode/EpisodeSingleMembershipCheck";
import RulePatternMatchUtil from "../../Utils/Rules/RulePatternMatchUtil";
import { RuleEvaluation } from "../Utils/PatternWorkScope";
import AlertStateService from "./AlertStateService";
import {
  MAX_RECORDS_TO_OPEN_EPISODE,
  getRecordsToOpenEpisode,
} from "../../Utils/Episode/EpisodeOpeningThreshold";
import {
  getGroupingWaitKey,
  getRecordsArrivedTogether,
} from "../Utils/Rules/GroupingRuleEpisodeWait";
import ConnectedServices, {
  MAX_EPISODES_COMPARED,
  RecordServices,
} from "../Utils/Topology/ConnectedServices";
import { EPISODE_REOPENED_BY_NEW_ALERT } from "../../Utils/Monitor/StatusChangeNotes";

export interface GroupingResult {
  grouped: boolean;
  episodeId?: ObjectID;
  isNewEpisode?: boolean;
  wasReopened?: boolean;
  /*
   * Not grouped yet: the rule waits for more matching alerts before it opens
   * an episode, and this one waits with them (GroupingRuleEpisodeWait).
   */
  isWaitingForMore?: boolean;
  /*
   * True when the matching rule suppresses individual alert notifications
   * (on-call paging, owner creation emails, workspace chat broadcasts, video
   * calls, and reminders) so only the episode notifies responders, and the
   * rule put the alert in the episode itself. Not when the alert's add was
   * refused (addAlertToEpisode): a person, an API key or a workflow had put
   * it in that episode, or another episode took it. The rule grouped it into
   * none then, and a later run of the alert's follow-up job, which reads the
   * membership grouping made, pages it (#13540, #13554).
   */
  suppressAlertNotifications?: boolean;
  matchedRuleName?: string;
  isFlapping?: boolean;
  enteredFlapping?: boolean;
}

/*
 * An episode a rule found for an alert, joined: whether the rule put the
 * alert in it, or the alert's add was refused (addAlertToEpisode).
 */
interface JoinedEpisode {
  isPlacedByRule: boolean;
}

/*
 * A recently resolved episode a rule found for an alert: the state it was
 * read in under its membership lock - still resolved, and reopened for the
 * alert; reopened another way since; or gone, and not joined - and whether
 * the rule put the alert in it.
 */
interface ReopenedEpisode extends JoinedEpisode {
  state: EpisodeOpenState;
}

/*
 * The minutes the engine groups with when a rule's time window is switched
 * on with none saved.
 */
const FALLBACK_TIME_WINDOW_MINUTES: number = 60;

/*
 * How often an alert waiting for its group's lock asks Valkey for it
 * again (#12325). redis-semaphore asks every 10 ms by default: a storm's
 * thousand alerts of one group, waiting together, sent Valkey about
 * 100,000 commands a second.
 */
const GROUPING_LOCK_RETRY_INTERVAL_MS: number = 100;

/*
 * What an episode's {{alertTitle}} and {{alertDescription}} read when the
 * alert that opens it is private (see getEpisodeTemplateValues).
 */
const PRIVATE_ALERT_TEMPLATE_VALUE: string = "Private alert";

// A private alert's title, where the new episode's feed shows its key.
const PRIVATE_ALERT_TITLE_GROUPING_KEY_PART: string = "title:(private alert)";

/*
 * The {{variables}} of an episode's title and description templates
 * (Common/Utils/Episode/EpisodeTemplateVariables), read from the alert that
 * opens the episode.
 */
interface EpisodeTemplateValues {
  alertTitle: string | undefined;
  alertDescription: string | undefined;
  monitorName: string | undefined;
  alertSeverity: string | undefined;
}

// What grouping an alert needs of each of the project's grouping rules.
const GROUPING_RULE_SELECT: Select<AlertGroupingRule> = {
  _id: true,
  name: true,
  priority: true,
  criteria: true,
  // Match criteria fields
  monitors: {
    _id: true,
  },
  alertSeverities: {
    _id: true,
  },
  alertLabels: {
    _id: true,
  },
  monitorLabels: {
    _id: true,
  },
  alertTitlePattern: true,
  alertDescriptionPattern: true,
  monitorNamePattern: true,
  monitorDescriptionPattern: true,
  monitorType: true,
  // Group by fields
  groupByMonitor: true,
  groupBySeverity: true,
  groupByAlertTitle: true,
  groupByAlertLabels: true,
  groupByMonitorLabels: true,
  groupByConnectedServices: true,
  groupByAffectedResource: true,
  groupBySeriesFingerprint: true,
  // Time settings
  enableTimeWindow: true,
  timeWindowMinutes: true,
  // How many matching alerts it waits for
  enableMinimumAlertCount: true,
  minimumAlertCount: true,
  // Flapping detection & dampening
  enableFlappingDetection: true,
  flappingAlertCountThreshold: true,
  flappingWindowMinutes: true,
  flappingCooldownMinutes: true,
  // Notification suppression
  suppressAlertNotifications: true,
  episodeTitleTemplate: true,
  episodeDescriptionTemplate: true,
  enableResolveDelay: true,
  resolveDelayMinutes: true,
  enableReopenWindow: true,
  reopenWindowMinutes: true,
  enableInactivityTimeout: true,
  inactivityTimeoutMinutes: true,
  defaultAssignToUserId: true,
  defaultAssignToTeamId: true,
  onCallDutyPolicies: {
    _id: true,
  },
  // Episode configuration fields
  episodeLabels: {
    _id: true,
  },
  episodeOwnerUsers: {
    _id: true,
  },
  episodeOwnerTeams: {
    _id: true,
  },
};

// The first rule an alert matches wins: by priority.
const GROUPING_RULE_SORT: Sort<AlertGroupingRule> = {
  priority: SortOrder.Ascending,
};

class AlertGroupingEngineServiceClass {
  @CaptureSpan()
  @RuleEvaluation()
  public async processAlert(
    alert: Alert,
    options: GroupingOptions = {},
  ): Promise<GroupingResult> {
    logger.debug(`Processing alert ${alert.id} for grouping`, {
      projectId: alert.projectId?.toString(),
    } as LogAttributes);

    try {
      if (!alert.id || !alert.projectId) {
        logger.warn("Alert missing id or projectId, skipping grouping", {
          projectId: alert.projectId?.toString(),
        } as LogAttributes);
        return { grouped: false };
      }

      // If alert already has an episode, don't reprocess
      if (alert.alertEpisodeId) {
        return { grouped: true, episodeId: alert.alertEpisodeId };
      }

      /*
       * Enabled rules sorted by priority: kept until any of the project's
       * rules changes (RuleSetCache).
       */
      const rules: Array<AlertGroupingRule> =
        await RuleSetCache.findEnabledRules<AlertGroupingRule>({
          service: AlertGroupingRuleService,
          projectId: alert.projectId,
          select: GROUPING_RULE_SELECT,
          sort: GROUPING_RULE_SORT,
        });

      logIfRuleReadWasTruncated({
        ruleKind: "AlertGroupingRule",
        projectId: alert.projectId,
        rulesRead: rules.length,
      });

      if (rules.length === 0) {
        logger.debug(
          `No enabled grouping rules found for project ${alert.projectId}`,
          { projectId: alert.projectId?.toString() } as LogAttributes,
        );
        return { grouped: false };
      }

      logger.debug(
        `Found ${rules.length} enabled grouping rules for project ${alert.projectId}`,
        { projectId: alert.projectId?.toString() } as LogAttributes,
      );

      // Find first matching rule
      for (const rule of rules) {
        const matches: boolean = await this.doesAlertMatchRule(alert, rule);

        if (matches) {
          logger.debug(
            `Alert ${alert.id} matches rule ${rule.name || rule.id}`,
            { projectId: alert.projectId?.toString() } as LogAttributes,
          );

          // Try to find existing episode or create new one
          const result: GroupingResult = await this.groupAlertWithRule(
            alert,
            rule,
            options,
          );
          return result;
        }
      }

      logger.debug(`Alert ${alert.id} did not match any grouping rules`, {
        projectId: alert.projectId?.toString(),
      } as LogAttributes);
      return { grouped: false };
    } catch (error) {
      logger.error(`Error processing alert for grouping: ${error}`, {
        projectId: alert.projectId?.toString(),
      } as LogAttributes);
      return { grouped: false };
    }
  }

  @CaptureSpan()
  public async getEnabledRules(
    projectId: ObjectID,
  ): Promise<Array<AlertGroupingRule>> {
    return await RuleSetCache.findEnabledRules<AlertGroupingRule>({
      service: AlertGroupingRuleService,
      projectId: projectId,
      select: GROUPING_RULE_SELECT,
      sort: GROUPING_RULE_SORT,
    });
  }

  /*
   * First enabled grouping rule that matches an alert (read-only preview for
   * WhoIsToldService; creates no episodes).
   */
  @CaptureSpan()
  @RuleEvaluation()
  public async findMatchingRule(data: {
    alert: Alert;
    rules: ReadonlyArray<AlertGroupingRule>;
    monitorCache?: MonitorRuleCriteriaCache | undefined;
  }): Promise<AlertGroupingRule | null> {
    for (const rule of data.rules) {
      const matches: boolean = await this.doesAlertMatchRule(
        data.alert,
        rule,
        data.monitorCache,
      );

      if (matches) {
        return rule;
      }
    }

    return null;
  }

  @CaptureSpan()
  private async doesAlertMatchRule(
    alert: Alert,
    rule: AlertGroupingRule,
    monitorCache?: MonitorRuleCriteriaCache | undefined,
  ): Promise<boolean> {
    return await RuleCriteriaMatcher.matchesWithLegacy({
      rule,
      legacyFields: [
        "monitors",
        "alertSeverities",
        "alertLabels",
        "monitorLabels",
        "alertTitlePattern",
        "alertDescriptionPattern",
        "monitorNamePattern",
        "monitorDescriptionPattern",
        "monitorType",
      ],
      emptyResult: true,
      matchesLegacyRule: async (
        legacyRule: AlertGroupingRule,
      ): Promise<boolean> => {
        return await this.doesAlertMatchLegacyRule(
          alert,
          legacyRule,
          monitorCache,
        );
      },
    });
  }

  private async doesAlertMatchLegacyRule(
    alert: Alert,
    rule: AlertGroupingRule,
    monitorCache?: MonitorRuleCriteriaCache | undefined,
  ): Promise<boolean> {
    logger.debug(
      `Checking if alert ${alert.id} matches rule ${rule.name || rule.id}`,
      { projectId: alert.projectId?.toString() } as LogAttributes,
    );

    // Check monitor IDs - if monitors are specified, alert must be from one of them
    if (rule.monitors && rule.monitors.length > 0) {
      if (!alert.monitorId) {
        return false;
      }
      const monitorIds: Array<string> = rule.monitors.map((m: Monitor) => {
        return m.id?.toString() || "";
      });
      const alertMonitorIdStr: string = alert.monitorId.toString();
      if (!monitorIds.includes(alertMonitorIdStr)) {
        return false;
      }
    }

    // Check alert severity IDs - if severities are specified, alert must have one of them
    if (rule.alertSeverities && rule.alertSeverities.length > 0) {
      if (!alert.alertSeverityId) {
        return false;
      }
      const severityIds: Array<string> = rule.alertSeverities.map(
        (s: AlertSeverity) => {
          return s.id?.toString() || "";
        },
      );
      const alertSeverityIdStr: string = alert.alertSeverityId.toString();
      if (!severityIds.includes(alertSeverityIdStr)) {
        return false;
      }
    }

    // Check alert label IDs - if alert labels are specified, alert must have at least one of them
    if (rule.alertLabels && rule.alertLabels.length > 0) {
      if (!alert.labels || alert.labels.length === 0) {
        return false;
      }
      const ruleLabelIds: Array<string> = rule.alertLabels.map((l: Label) => {
        return l.id?.toString() || "";
      });
      const alertLabelIds: Array<string> = alert.labels.map((l: Label) => {
        return l.id?.toString() || "";
      });
      const hasMatchingLabel: boolean = ruleLabelIds.some((labelId: string) => {
        return alertLabelIds.includes(labelId);
      });
      if (!hasMatchingLabel) {
        return false;
      }
    }

    // Check monitor-related criteria (labels, name pattern, description pattern, monitor type)
    const hasMonitorCriteria: boolean = Boolean(
      (rule.monitorLabels && rule.monitorLabels.length > 0) ||
        rule.monitorNamePattern ||
        rule.monitorDescriptionPattern ||
        rule.monitorType,
    );

    if (hasMonitorCriteria) {
      if (!alert.monitorId) {
        return false;
      }

      // Load monitor with all needed fields (from pre-seeded cache when previewing)
      const monitor: Monitor | null = monitorCache
        ? await monitorCache.getMonitor(alert.monitorId)
        : await MonitorService.findOneById({
            id: alert.monitorId,
            select: {
              name: true,
              description: true,
              monitorType: true,
              labels: {
                _id: true,
              },
            },
            props: {
              isRoot: true,
            },
          });

      if (!monitor) {
        return false;
      }

      // Check monitor type
      if (rule.monitorType && monitor.monitorType !== rule.monitorType) {
        return false;
      }

      // Check monitor labels
      if (rule.monitorLabels && rule.monitorLabels.length > 0) {
        if (!monitor.labels || monitor.labels.length === 0) {
          return false;
        }

        const ruleMonitorLabelIds: Array<string> = rule.monitorLabels.map(
          (l: Label) => {
            return l.id?.toString() || "";
          },
        );
        const monitorLabelIds: Array<string> = monitor.labels.map(
          (l: Label) => {
            return l.id?.toString() || "";
          },
        );
        const hasMatchingMonitorLabel: boolean = ruleMonitorLabelIds.some(
          (labelId: string) => {
            return monitorLabelIds.includes(labelId);
          },
        );
        if (!hasMatchingMonitorLabel) {
          return false;
        }
      }

      // Check monitor name pattern (regex)
      if (rule.monitorNamePattern) {
        if (!monitor.name) {
          return false;
        }
        try {
          if (
            !RulePatternMatchUtil.testRegex(
              rule.monitorNamePattern,
              monitor.name,
            )
          ) {
            return false;
          }
        } catch {
          logger.warn(
            `Invalid regex pattern in rule ${rule.id}: ${rule.monitorNamePattern}`,
            { projectId: alert.projectId?.toString() } as LogAttributes,
          );
          return false;
        }
      }

      // Check monitor description pattern (regex)
      if (rule.monitorDescriptionPattern) {
        if (!monitor.description) {
          return false;
        }
        try {
          if (
            !RulePatternMatchUtil.testRegex(
              rule.monitorDescriptionPattern,
              monitor.description,
            )
          ) {
            return false;
          }
        } catch {
          logger.warn(
            `Invalid regex pattern in rule ${rule.id}: ${rule.monitorDescriptionPattern}`,
            { projectId: alert.projectId?.toString() } as LogAttributes,
          );
          return false;
        }
      }
    }

    // Check alert title pattern (regex)
    if (rule.alertTitlePattern) {
      if (!alert.title) {
        return false;
      }
      try {
        if (
          !RulePatternMatchUtil.testRegex(rule.alertTitlePattern, alert.title)
        ) {
          return false;
        }
      } catch {
        logger.warn(
          `Invalid regex pattern in rule ${rule.id}: ${rule.alertTitlePattern}`,
          { projectId: alert.projectId?.toString() } as LogAttributes,
        );
        return false;
      }
    }

    // Check alert description pattern (regex)
    if (rule.alertDescriptionPattern) {
      if (!alert.description) {
        return false;
      }
      try {
        if (
          !RulePatternMatchUtil.testRegex(
            rule.alertDescriptionPattern,
            alert.description,
          )
        ) {
          return false;
        }
      } catch {
        logger.warn(
          `Invalid regex pattern in rule ${rule.id}: ${rule.alertDescriptionPattern}`,
          { projectId: alert.projectId?.toString() } as LogAttributes,
        );
        return false;
      }
    }

    // If no criteria specified (all fields empty), rule matches all alerts
    logger.debug(
      `Rule ${rule.name || rule.id} matched alert ${alert.id} (all criteria passed)`,
      { projectId: alert.projectId?.toString() } as LogAttributes,
    );
    return true;
  }

  @CaptureSpan()
  private async groupAlertWithRule(
    alert: Alert,
    rule: AlertGroupingRule,
    options: GroupingOptions = {},
  ): Promise<GroupingResult> {
    /*
     * A rule that groups by connected services: the services the alert is
     * on and those connected to them on the Service Map, read before the
     * lock is taken. Null for any other rule.
     */
    const services: RecordServices | null = await this.readConnectedServices(
      alert,
      rule,
    );

    /*
     * The alert is on a service: which of the rule's open episodes it joins
     * is decided by the services of the alerts in them (ConnectedServices).
     */
    const connectedServiceIds: Set<string> | undefined =
      services && services.serviceIds.size > 0
        ? services.connectedServiceIds
        : undefined;

    // Build the grouping key based on groupBy fields
    const groupingKey: string = await this.buildGroupingKey(
      alert,
      rule,
      services,
    );

    /*
     * The keys an episode of the alert's group can be stored with: as built,
     * or with the title hashed when a private alert opened it
     * (getGroupingKeysToMatch). The alert finds the episode by either.
     */
    const groupingKeysToMatch: Array<string> = this.getGroupingKeysToMatch(
      alert,
      rule,
      groupingKey,
    );

    /*
     * Create mutex key to prevent race conditions when creating episodes.
     * It is the key as built, whether the alert is private or not: the same
     * for every alert of the group, so a private and a public one arriving
     * together never both open an episode - and the one pods still on the
     * previous version lock on during a rolling deploy. It names a lock and
     * is never stored.
     */
    const mutexKey: string = `${alert.projectId?.toString()}-${rule.id?.toString()}-${groupingKey}`;

    let mutex: SemaphoreMutex | null = null;

    /*
     * The Slack and Microsoft Teams posts of the "alert added" entries
     * written while the lock is held, sent once it is given back
     * (FeedPostLater).
     */
    const postsAfterRelease: Array<() => Promise<void>> = [];
    const postAfterRelease: FeedPostLater = (
      post: () => Promise<void>,
    ): void => {
      postsAfterRelease.push(post);
    };

    try {
      /*
       * Acquire mutex to prevent concurrent episode creation for the same grouping key
       * This is critical - we must have the lock before proceeding to prevent race conditions
       */
      logger.debug(
        `Acquiring mutex for grouping key: ${mutexKey} for alert ${alert.id}`,
        { projectId: alert.projectId?.toString() } as LogAttributes,
      );
      mutex = await Semaphore.lock({
        key: mutexKey,
        namespace: "AlertGroupingEngine.groupAlertWithRule",
        lockTimeout: 30000, // 30 seconds - enough time to complete episode creation
        acquireTimeout: 60000, // Wait up to 60 seconds to acquire the lock
        retryInterval: GROUPING_LOCK_RETRY_INTERVAL_MS,
      });
      logger.debug(
        `Acquired mutex for grouping key: ${mutexKey} for alert ${alert.id}`,
        { projectId: alert.projectId?.toString() } as LogAttributes,
      );

      /*
       * Put in an episode since it was created - by a workflow, or by
       * someone - in a project that allows an alert in only one
       * (EpisodeSingleMembership): no rule may put it in another. Read
       * before an episode is found, reopened or opened, so none is reopened
       * or opened - and nobody paged - for an alert that could not join it.
       */
      const holdingEpisodeId: ObjectID | null =
        await AlertEpisodeMemberService.findHoldingEpisodeId({
          projectId: alert.projectId!,
          alertId: alert.id!,
        });

      if (holdingEpisodeId) {
        logger.debug(
          `Alert ${alert.id} is in episode ${holdingEpisodeId} already, and its project allows an alert in only one episode: not grouped`,
          { projectId: alert.projectId?.toString() } as LogAttributes,
        );

        return { grouped: true, episodeId: holdingEpisodeId };
      }

      // Calculate time window cutoff (only if time window is enabled)
      const timeWindowMinutes: number | null = rule.enableTimeWindow
        ? rule.timeWindowMinutes || FALLBACK_TIME_WINDOW_MINUTES
        : null;
      const timeWindowCutoff: Date | null =
        timeWindowMinutes === null
          ? null
          : OneUptimeDate.getSomeMinutesAgo(timeWindowMinutes);

      // Find existing active episode that matches
      const existingEpisode: AlertEpisode | null =
        await this.findMatchingActiveEpisode(
          alert.projectId!,
          rule.id!,
          groupingKeysToMatch,
          timeWindowCutoff,
          connectedServiceIds,
        );

      /*
       * Joined holding the episode's membership lock, once it is read open
       * again there (EpisodeMembershipLock, #13294): an episode the
       * auto-resolve jobs (AlertEpisode:AutoResolve and the inactivity job)
       * resolved since it was found is not joined, to sit open in a
       * resolved episode. The alert then goes on as if there were no open
       * episode: it reopens it, if the rule reopens episodes, or opens a
       * new one. Null when it was not joined.
       */
      const joinedExistingEpisode: JoinedEpisode | null =
        existingEpisode && existingEpisode.id
          ? await EpisodeMembershipLock.run({
              kind: EpisodeMembershipLockKind.Alert,
              episodeId: existingEpisode.id,
              work: async (): Promise<JoinedEpisode | null> => {
                const episodeState: EpisodeOpenState =
                  await this.readEpisodeOpenState(
                    alert.projectId!,
                    existingEpisode.id!,
                  );

                if (episodeState !== EpisodeOpenState.Open) {
                  logger.debug(
                    `Episode ${existingEpisode.id} is ${episodeState} since alert ${alert.id} found it open: not joined`,
                    { projectId: alert.projectId?.toString() } as LogAttributes,
                  );
                  return null;
                }

                return {
                  isPlacedByRule: await this.addAlertToEpisode(
                    alert,
                    existingEpisode.id!,
                    AlertEpisodeMemberAddedBy.Rule,
                    rule.id!,
                    postAfterRelease,
                  ),
                };
              },
            })
          : null;

      if (existingEpisode && existingEpisode.id && joinedExistingEpisode) {
        // Update episode severity if alert has higher severity
        if (alert.alertSeverityId) {
          await AlertEpisodeService.updateEpisodeSeverity({
            episodeId: existingEpisode.id,
            severityId: alert.alertSeverityId,
            onlyIfHigher: true,
          });
        }

        const flappingOutcome: {
          isFlapping: boolean;
          enteredFlapping: boolean;
        } = await this.evaluateAndUpdateEpisodeFlapping({
          projectId: alert.projectId!,
          episodeId: existingEpisode.id,
          rule: rule,
          wasAlreadyFlapping: existingEpisode.isFlapping,
        });

        return {
          grouped: true,
          episodeId: existingEpisode.id,
          isNewEpisode: false,
          ...this.getNotificationsSkipped({
            rule: rule,
            isPlacedByRule: joinedExistingEpisode.isPlacedByRule,
          }),
          ...(flappingOutcome.isFlapping
            ? {
                isFlapping: true,
                ...(flappingOutcome.enteredFlapping
                  ? { enteredFlapping: true }
                  : {}),
              }
            : {}),
        };
      }

      /*
       * How many matching alerts of the group must be ongoing before the
       * rule opens an episode for them (EpisodeOpeningThreshold): 1 - this
       * one - unless the rule waits for more. The group they wait in is the
       * rule and the key as built, whether the alert is private or not.
       */
      const alertsToOpenEpisode: number = getRecordsToOpenEpisode({
        enabled: rule.enableMinimumAlertCount,
        count: rule.minimumAlertCount,
      });

      const groupingWaitKey: string = getGroupingWaitKey({
        ruleId: rule.id!,
        groupingKey: groupingKey,
      });

      /*
       * No open episode to join, and the alert may not open or reopen one
       * (GroupingOptions): a new episode would page its own on-call policies
       * for an alert that pages nobody. It stays on its own. A rule that
       * waits for more alerts counts it all the same: it waits with the
       * others, and joins the episode a live alert of the group opens.
       */
      if (options.mayOpenEpisode === false) {
        if (alertsToOpenEpisode > 1) {
          await this.waitForEpisode(alert, groupingWaitKey);
          return { grouped: false, isWaitingForMore: true };
        }

        return { grouped: false };
      }

      // Check if we can reopen a recently resolved episode (only if enabled)
      if (rule.enableReopenWindow) {
        const reopenWindowMinutes: number = rule.reopenWindowMinutes || 0;
        if (reopenWindowMinutes > 0) {
          const reopenCutoff: Date =
            OneUptimeDate.getSomeMinutesAgo(reopenWindowMinutes);
          const recentlyResolvedEpisode: AlertEpisode | null =
            await this.findRecentlyResolvedEpisode(
              alert.projectId!,
              rule.id!,
              groupingKeysToMatch,
              reopenCutoff,
              connectedServiceIds,
            );

          /*
           * Reopened and joined under the episode's membership lock, as one
           * step: AlertEpisode:AutoResolve, which resolves an open episode whose
           * alerts are all resolved, never finds it reopened without this
           * alert in it - so it never resolves it again, and the alert with
           * it, seconds after the alert was created (EpisodeMembershipLock,
           * #13294).
           */
          const reopenedEpisode: ReopenedEpisode | null =
            recentlyResolvedEpisode && recentlyResolvedEpisode.id
              ? await EpisodeMembershipLock.run({
                  kind: EpisodeMembershipLockKind.Alert,
                  episodeId: recentlyResolvedEpisode.id,
                  work: async (): Promise<ReopenedEpisode> => {
                    const episodeState: EpisodeOpenState =
                      await this.readEpisodeOpenState(
                        alert.projectId!,
                        recentlyResolvedEpisode.id!,
                      );

                    if (episodeState === EpisodeOpenState.Missing) {
                      return { state: episodeState, isPlacedByRule: false };
                    }

                    /*
                     * Still resolved: reopened for it. Reopened another way
                     * since it was found: just joined. When flapping detection
                     * is enabled and the episode is already flapping or about
                     * to enter flapping on this reopen, dampen reopen owner
                     * notifications so responders are not paged again.
                     */
                    if (episodeState === EpisodeOpenState.Resolved) {
                      const dampenReopenNotification: boolean =
                        await this.shouldDampenReopenNotification({
                          projectId: alert.projectId!,
                          episode: recentlyResolvedEpisode,
                          rule: rule,
                        });

                      if (dampenReopenNotification) {
                        await AlertEpisodeService.reopenEpisode(
                          recentlyResolvedEpisode.id!,
                          undefined,
                          EPISODE_REOPENED_BY_NEW_ALERT,
                          { notifyOwners: false },
                        );
                      } else {
                        await AlertEpisodeService.reopenEpisode(
                          recentlyResolvedEpisode.id!,
                          undefined,
                          EPISODE_REOPENED_BY_NEW_ALERT,
                        );
                      }
                    }

                    return {
                      state: episodeState,
                      isPlacedByRule: await this.addAlertToEpisode(
                        alert,
                        recentlyResolvedEpisode.id!,
                        AlertEpisodeMemberAddedBy.Rule,
                        rule.id!,
                        postAfterRelease,
                      ),
                    };
                  },
                })
              : null;

          if (
            recentlyResolvedEpisode &&
            recentlyResolvedEpisode.id &&
            reopenedEpisode &&
            reopenedEpisode.state !== EpisodeOpenState.Missing
          ) {
            // Update episode severity if alert has higher severity
            if (alert.alertSeverityId) {
              await AlertEpisodeService.updateEpisodeSeverity({
                episodeId: recentlyResolvedEpisode.id,
                severityId: alert.alertSeverityId,
                onlyIfHigher: true,
              });
            }

            const flappingOutcome: {
              isFlapping: boolean;
              enteredFlapping: boolean;
            } = await this.evaluateAndUpdateEpisodeFlapping({
              projectId: alert.projectId!,
              episodeId: recentlyResolvedEpisode.id,
              rule: rule,
              wasAlreadyFlapping: recentlyResolvedEpisode.isFlapping,
            });

            return {
              grouped: true,
              episodeId: recentlyResolvedEpisode.id,
              isNewEpisode: false,
              wasReopened: reopenedEpisode.state === EpisodeOpenState.Resolved,
              ...this.getNotificationsSkipped({
                rule: rule,
                isPlacedByRule: reopenedEpisode.isPlacedByRule,
              }),
              ...(flappingOutcome.isFlapping
                ? {
                    isFlapping: true,
                    ...(flappingOutcome.enteredFlapping
                      ? { enteredFlapping: true }
                      : {}),
                  }
                : {}),
            };
          }
        }
      }

      /*
       * A rule that waits for more alerts opens the episode only once enough
       * of the group's are ongoing, this one among them
       * (GroupingRuleEpisodeWait). Until then this one waits too, on its
       * own, paging only its own on-call policies.
       */
      let alertsWaiting: Array<Alert> = [];

      if (alertsToOpenEpisode > 1) {
        alertsWaiting = await this.findAlertsWaitingForEpisode({
          alert: alert,
          groupingWaitKey: groupingWaitKey,
          timeWindowMinutes: timeWindowMinutes,
          connectedServiceIds: connectedServiceIds,
        });

        if (alertsWaiting.length + 1 < alertsToOpenEpisode) {
          await this.waitForEpisode(alert, groupingWaitKey);
          return { grouped: false, isWaitingForMore: true };
        }
      }

      /*
       * An episode opens with its group's first alert: the oldest one that
       * waited - its title, monitor and severity are the episode's - or this
       * one, when none did.
       */
      const openingAlert: Alert =
        alertsWaiting[alertsWaiting.length - 1] || alert;

      // Create new episode
      const newEpisode: AlertEpisode | null = await this.createNewEpisode(
        openingAlert,
        rule,
        groupingKey,
      );

      if (newEpisode && newEpisode.id) {
        // Whether the rule put this alert in the episode it opened.
        let isPlacedByRule: boolean;

        if (alertsWaiting.length > 0) {
          /*
           * Hold the episode's membership lock while every waiting alert AND
           * the triggering open alert are inserted, so auto-acknowledge and
           * auto-resolve never inspect a half-populated episode whose first
           * inserted waiting alert happened to be acknowledged.
           */
          isPlacedByRule = await EpisodeMembershipLock.run({
            kind: EpisodeMembershipLockKind.Alert,
            episodeId: newEpisode.id,
            work: async (): Promise<boolean> => {
              // Every alert that waited, then this one.
              return await this.addWaitingAlertsToNewEpisode({
                alert: alert,
                alertsWaiting: alertsWaiting,
                episodeId: newEpisode.id!,
                rule: rule,
                postWorkspaceNotificationLater: postAfterRelease,
              });
            },
          });
        } else {
          // Add alert to new episode
          isPlacedByRule = await this.addAlertToEpisode(
            alert,
            newEpisode.id,
            AlertEpisodeMemberAddedBy.Rule,
            rule.id!,
            postAfterRelease,
          );
        }

        const flappingOutcome: {
          isFlapping: boolean;
          enteredFlapping: boolean;
        } =
          alertsWaiting.length > 0
            ? await this.evaluateAndUpdateEpisodeFlapping({
                projectId: alert.projectId!,
                episodeId: newEpisode.id,
                rule: rule,
                wasAlreadyFlapping: false,
              })
            : { isFlapping: false, enteredFlapping: false };

        return {
          grouped: true,
          episodeId: newEpisode.id,
          isNewEpisode: true,
          ...this.getNotificationsSkipped({
            rule: rule,
            isPlacedByRule: isPlacedByRule,
          }),
          ...(flappingOutcome.isFlapping
            ? {
                isFlapping: true,
                ...(flappingOutcome.enteredFlapping
                  ? { enteredFlapping: true }
                  : {}),
              }
            : {}),
        };
      }

      /*
       * The episode could not be opened. For a rule that waits, this alert
       * waits with the others, so the next one of the group counts it and
       * opens the episode with it.
       */
      if (alertsToOpenEpisode > 1) {
        await this.waitForEpisode(alert, groupingWaitKey);
        return { grouped: false, isWaitingForMore: true };
      }

      return { grouped: false };
    } finally {
      // Release mutex
      if (mutex) {
        try {
          logger.debug(
            `Releasing mutex for grouping key: ${mutexKey} for alert ${alert.id}`,
            { projectId: alert.projectId?.toString() } as LogAttributes,
          );
          await Semaphore.release(mutex);
          logger.debug(
            `Released mutex for grouping key: ${mutexKey} for alert ${alert.id}`,
            { projectId: alert.projectId?.toString() } as LogAttributes,
          );
        } catch (err) {
          logger.error(
            `Error releasing mutex for grouping key: ${mutexKey}: ${err}`,
            { projectId: alert.projectId?.toString() } as LogAttributes,
          );
        }
      }

      // Each logs its own failure, and never throws.
      for (const post of postsAfterRelease) {
        await post();
      }
    }
  }

  @CaptureSpan()
  private async buildGroupingKey(
    alert: Alert,
    rule: AlertGroupingRule,
    services: RecordServices | null = null,
  ): Promise<string> {
    const parts: Array<string> = [];

    // Group by monitor - only if explicitly enabled
    if (rule.groupByMonitor && alert.monitorId) {
      parts.push(`monitor:${alert.monitorId.toString()}`);
    }

    // Group by severity - only if explicitly enabled
    if (rule.groupBySeverity && alert.alertSeverityId) {
      parts.push(`severity:${alert.alertSeverityId.toString()}`);
    }

    // Group by alert title - only if explicitly enabled
    if (rule.groupByAlertTitle && alert.title) {
      parts.push(EpisodeGroupingKey.getTitlePart(alert.title));
    }

    // Group by alert labels (exact set match) - only if explicitly enabled
    if (rule.groupByAlertLabels && alert.id) {
      const alertLabels: Array<Label> = await this.getAlertLabels(alert);
      const sortedLabelIds: Array<string> = alertLabels
        .map((l: Label) => {
          return l.id?.toString() || "";
        })
        .filter((id: string) => {
          return id.length > 0;
        })
        .sort();
      parts.push(`alertLabels:${sortedLabelIds.join(",")}`);
    }

    // Group by monitor labels (exact set match) - only if explicitly enabled
    if (rule.groupByMonitorLabels && alert.monitorId) {
      const monitorLabels: Array<Label> = await this.getMonitorLabels(
        alert.monitorId,
      );
      const sortedLabelIds: Array<string> = monitorLabels
        .map((l: Label) => {
          return l.id?.toString() || "";
        })
        .filter((id: string) => {
          return id.length > 0;
        })
        .sort();
      parts.push(`monitorLabels:${sortedLabelIds.join(",")}`);
    }

    /*
     * Group by connected services - only if explicitly enabled. An alert on
     * a service shares its part with every other; one on no service is
     * grouped by its monitor (ConnectedServices.getGroupingKeyPart).
     */
    if (rule.groupByConnectedServices) {
      parts.push(
        ConnectedServices.getGroupingKeyPart({
          services: services,
          monitorId: alert.monitorId,
          groupsByMonitor: Boolean(rule.groupByMonitor),
        }),
      );
    }

    if (rule.groupByAffectedResource) {
      parts.push(
        await AffectedResourceGroupingKey.getKeyPartForAlert({
          alert: alert,
          groupsByMonitor: Boolean(rule.groupByMonitor),
        }),
      );
    }

    if (rule.groupBySeriesFingerprint) {
      if (alert.seriesFingerprint) {
        parts.push(`series:${alert.seriesFingerprint}`);
      } else if (!rule.groupByMonitor && alert.monitorId) {
        parts.push(`monitor:${alert.monitorId.toString()}`);
      } else {
        parts.push("series:none");
      }
    }

    // If no group by options are enabled, all matching alerts go into a single episode
    return parts.join("|") || "default";
  }

  /*
   * The services the alert is on and those connected to them on the Service
   * Map, for a rule that groups by connected services; null for any other
   * rule. A read that fails is logged and leaves the alert on no service:
   * it is grouped by its monitor rather than not at all.
   */
  @CaptureSpan()
  private async readConnectedServices(
    alert: Alert,
    rule: AlertGroupingRule,
  ): Promise<RecordServices | null> {
    if (!rule.groupByConnectedServices || !alert.id || !alert.projectId) {
      return null;
    }

    try {
      return await ConnectedServices.readForAlert({
        projectId: alert.projectId,
        alertId: alert.id,
      });
    } catch (error) {
      logger.error(
        `Error reading the connected services of alert ${alert.id.toString()}; grouping it by its monitor: ${error}`,
        { projectId: alert.projectId.toString() } as LogAttributes,
      );

      return {
        serviceIds: new Set<string>(),
        connectedServiceIds: new Set<string>(),
      };
    }
  }

  /*
   * Of the rule's episodes found for the alert's group, the most recently
   * active first, the first that holds an alert on a service connected to
   * the alert's (ConnectedServices). Null when none does.
   */
  @CaptureSpan()
  private async findConnectedEpisode(
    projectId: ObjectID,
    episodes: Array<AlertEpisode>,
    connectedServiceIds: Set<string>,
  ): Promise<AlertEpisode | null> {
    const episodeIds: Array<ObjectID> = episodes
      .map((episode: AlertEpisode): ObjectID | undefined => {
        return episode.id || undefined;
      })
      .filter((id: ObjectID | undefined): id is ObjectID => {
        return Boolean(id);
      });

    if (episodeIds.length === 0) {
      return null;
    }

    const connectedEpisodeId: ObjectID | null =
      ConnectedServices.pickConnectedEpisodeId({
        episodeIds: episodeIds,
        servicesByEpisode: await ConnectedServices.readServicesOfAlertEpisodes({
          projectId: projectId,
          episodeIds: episodeIds,
        }),
        connectedServiceIds: connectedServiceIds,
      });

    if (!connectedEpisodeId) {
      return null;
    }

    return (
      episodes.find((episode: AlertEpisode): boolean => {
        return episode.id?.toString() === connectedEpisodeId.toString();
      }) || null
    );
  }

  @CaptureSpan()
  private async getAlertLabels(alert: Alert): Promise<Array<Label>> {
    // If labels are already loaded on the alert, use them
    if (alert.labels && Array.isArray(alert.labels)) {
      return alert.labels;
    }

    if (!alert.id) {
      return [];
    }

    // Re-load alert with labels
    const reloadedAlert: Alert | null = await AlertService.findOneById({
      id: alert.id,
      select: {
        labels: {
          _id: true,
        },
      },
      props: {
        isRoot: true,
      },
    });

    return reloadedAlert?.labels || [];
  }

  @CaptureSpan()
  private async getMonitorLabels(monitorId: ObjectID): Promise<Array<Label>> {
    const monitor: Monitor | null = await MonitorService.findOneById({
      id: monitorId,
      select: {
        labels: {
          _id: true,
        },
      },
      props: {
        isRoot: true,
      },
    });

    return monitor?.labels || [];
  }

  @CaptureSpan()
  private async findMatchingActiveEpisode(
    projectId: ObjectID,
    ruleId: ObjectID,
    groupingKeys: Array<string>,
    timeWindowCutoff: Date | null,
    connectedServiceIds?: Set<string> | undefined,
  ): Promise<AlertEpisode | null> {
    /*
     * Find active episode with matching rule and any of the grouping keys
     * the group's episodes are stored with (getGroupingKeysToMatch)
     * Active episodes have resolvedAt = null (not yet resolved)
     * If time window is enabled, also filter by lastAlertAddedAt
     * If time window is disabled (timeWindowCutoff is null), find any matching active episode
     */
    interface EpisodeQueryType {
      projectId: ObjectID;
      alertGroupingRuleId: ObjectID;
      groupingKey: ReturnType<typeof QueryHelper.any>;
      resolvedAt: null;
      lastAlertAddedAt?: ReturnType<typeof QueryHelper.greaterThanEqualTo>;
    }

    const query: EpisodeQueryType = {
      projectId: projectId,
      alertGroupingRuleId: ruleId,
      groupingKey: QueryHelper.any(groupingKeys),
      resolvedAt: null, // Only find active (non-resolved) episodes
    };

    // Only add time window filter if enabled
    if (timeWindowCutoff) {
      query.lastAlertAddedAt = QueryHelper.greaterThanEqualTo(timeWindowCutoff);
    }

    /*
     * Grouping by connected services: every alert of the rule on a service
     * shares the key, so the open episodes found are compared by the
     * services of their alerts.
     */
    if (connectedServiceIds) {
      const episodes: Array<AlertEpisode> = await AlertEpisodeService.findBy({
        query: query as any,
        sort: {
          lastAlertAddedAt: SortOrder.Descending,
        },
        select: {
          _id: true,
          lastAlertAddedAt: true,
          isFlapping: true,
        },
        limit: MAX_EPISODES_COMPARED,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

      return await this.findConnectedEpisode(
        projectId,
        episodes,
        connectedServiceIds,
      );
    }

    const episode: AlertEpisode | null = await AlertEpisodeService.findOneBy({
      query: query as any,
      sort: {
        lastAlertAddedAt: SortOrder.Descending,
      },
      select: {
        _id: true,
        lastAlertAddedAt: true,
      },
      props: {
        isRoot: true,
      },
    });

    return episode;
  }

  /*
   * Whether the episode is open, resolved or gone, read again under its
   * membership lock (EpisodeMembershipLock): what the rule found a moment
   * ago, before the lock, may have changed since.
   */
  @CaptureSpan()
  private async readEpisodeOpenState(
    projectId: ObjectID,
    episodeId: ObjectID,
  ): Promise<EpisodeOpenState> {
    const episode: AlertEpisode | null = await AlertEpisodeService.findOneBy({
      query: {
        _id: episodeId,
        projectId: projectId,
      },
      select: {
        _id: true,
        resolvedAt: true,
      },
      props: {
        isRoot: true,
      },
    });

    return getEpisodeOpenState(episode);
  }

  @CaptureSpan()
  private async findRecentlyResolvedEpisode(
    projectId: ObjectID,
    ruleId: ObjectID,
    groupingKeys: Array<string>,
    reopenCutoff: Date,
    connectedServiceIds?: Set<string> | undefined,
  ): Promise<AlertEpisode | null> {
    /*
     * Grouping by connected services: the recently resolved episodes found
     * are compared by the services of their alerts, the most recently
     * resolved first.
     */
    if (connectedServiceIds) {
      const episodes: Array<AlertEpisode> = await AlertEpisodeService.findBy({
        query: {
          projectId: projectId,
          alertGroupingRuleId: ruleId,
          groupingKey: QueryHelper.any(groupingKeys),
          resolvedAt: QueryHelper.greaterThanEqualTo(reopenCutoff),
        },
        sort: {
          resolvedAt: SortOrder.Descending,
        },
        select: {
          _id: true,
          resolvedAt: true,
          isFlapping: true,
          flappingDetectedAt: true,
        },
        limit: MAX_EPISODES_COMPARED,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

      return await this.findConnectedEpisode(
        projectId,
        episodes,
        connectedServiceIds,
      );
    }

    /*
     * Find recently resolved episode with matching rule and any of the
     * grouping keys the group's episodes are stored with
     * (getGroupingKeysToMatch)
     */
    const episode: AlertEpisode | null = await AlertEpisodeService.findOneBy({
      query: {
        projectId: projectId,
        alertGroupingRuleId: ruleId,
        groupingKey: QueryHelper.any(groupingKeys),
        resolvedAt: QueryHelper.greaterThanEqualTo(reopenCutoff),
      },
      sort: {
        resolvedAt: SortOrder.Descending,
      },
      select: {
        _id: true,
        resolvedAt: true,
      },
      props: {
        isRoot: true,
      },
    });

    return episode;
  }

  /*
   * The alerts waiting in the alert's group for the rule to open its
   * episode (GroupingRuleEpisodeWait), newest first: marked with the group,
   * in no episode, still ongoing - in a state that does not count as
   * resolved (Common/Utils/ResolvedState) - and, with the rule's time window
   * on, the run of them that arrived close together. At most as many as an
   * episode can open with, besides the alert itself. Read as root, with what
   * the episode is opened with when the oldest of them opens it.
   */
  @CaptureSpan()
  private async findAlertsWaitingForEpisode(data: {
    alert: Alert;
    groupingWaitKey: string;
    timeWindowMinutes: number | null;
    /*
     * Grouping by connected services: only the alerts waiting on a service
     * connected to the alert's wait with it.
     */
    connectedServiceIds?: Set<string> | undefined;
  }): Promise<Array<Alert>> {
    const projectId: ObjectID = data.alert.projectId!;

    const unresolvedStateIds: Array<ObjectID> =
      await AlertStateService.getUnresolvedAlertStateIds(projectId);

    if (unresolvedStateIds.length === 0) {
      return [];
    }

    const alertsWaiting: Array<Alert> = await AlertService.findBy({
      query: {
        projectId: projectId,
        groupingWaitKey: data.groupingWaitKey,
        alertEpisodeId: QueryHelper.isNull(),
        currentAlertStateId: QueryHelper.any(unresolvedStateIds),
        _id: QueryHelper.notEquals(data.alert.id!),
      },
      sort: {
        createdAt: SortOrder.Descending,
      },
      select: {
        _id: true,
        projectId: true,
        createdAt: true,
        title: true,
        description: true,
        isPrivate: true,
        alertSeverityId: true,
        alertSeverity: {
          name: true,
        },
        monitorId: true,
        monitor: {
          _id: true,
          name: true,
        },
      },
      limit: MAX_RECORDS_TO_OPEN_EPISODE - 1,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    let connectedAlertsWaiting: Array<Alert> = alertsWaiting;

    if (data.connectedServiceIds && alertsWaiting.length > 0) {
      const servicesByAlert: Map<
        string,
        Set<string>
      > = await ConnectedServices.readServicesOfAlerts({
        projectId: projectId,
        alertIds: alertsWaiting
          .map((waiting: Alert): ObjectID | undefined => {
            return waiting.id || undefined;
          })
          .filter((id: ObjectID | undefined): id is ObjectID => {
            return Boolean(id);
          }),
      });

      connectedAlertsWaiting = alertsWaiting.filter(
        (waiting: Alert): boolean => {
          return ConnectedServices.intersects(
            servicesByAlert.get(ConnectedServices.key(waiting.id)),
            data.connectedServiceIds,
          );
        },
      );
    }

    return getRecordsArrivedTogether({
      waiting: connectedAlertsWaiting,
      timeWindowMinutes: data.timeWindowMinutes,
      now: OneUptimeDate.getCurrentDate(),
    });
  }

  /*
   * The alert waits in its group for more (GroupingRuleEpisodeWait), or
   * stops waiting (null): the mark the next alert of the group finds it by.
   * Bookkeeping, not an edit of the alert: no hooks, no updatedAt.
   */
  @CaptureSpan()
  private async waitForEpisode(
    alert: Alert,
    groupingWaitKey: string | null,
  ): Promise<void> {
    await AlertService.updateColumnsByIdWithoutHooks({
      id: alert.id!,
      data: {
        groupingWaitKey: groupingWaitKey,
      },
      skipUpdateDateColumn: true,
    });
  }

  /*
   * The episode a rule opened once enough alerts of the group were ongoing:
   * every one that waited, oldest first, then the alert that arrived last -
   * added together, so the episode is counted, raised to its most severe
   * alert and told what joined it once
   * (AlertEpisodeMemberService.addAlertsGroupedByRule). The ones added wait
   * no more. True when the alert that arrived last was added: false when it
   * could not be - in the episode already, or in another one in a project
   * that allows an alert in only one - and the rule did not group it
   * (#13554).
   */
  @CaptureSpan()
  private async addWaitingAlertsToNewEpisode(data: {
    alert: Alert;
    alertsWaiting: Array<Alert>;
    episodeId: ObjectID;
    rule: AlertGroupingRule;
    // The feed entry's post, sent once the group's lock is given back.
    postWorkspaceNotificationLater?: FeedPostLater | undefined;
  }): Promise<boolean> {
    const alertsWaitingOldestFirst: Array<Alert> = [
      ...data.alertsWaiting,
    ].reverse();

    const addedAlertIds: Array<ObjectID> =
      await AlertEpisodeMemberService.addAlertsGroupedByRule({
        projectId: data.alert.projectId!,
        alertEpisodeId: data.episodeId,
        alertIds: [
          ...alertsWaitingOldestFirst.map((waiting: Alert): ObjectID => {
            return waiting.id!;
          }),
          data.alert.id!,
        ],
        matchedRuleId: data.rule.id!,
        postWorkspaceNotificationLater: data.postWorkspaceNotificationLater,
      });

    const added: Set<string> = new Set<string>(
      addedAlertIds.map((id: ObjectID): string => {
        return id.toString();
      }),
    );

    for (const waiting of alertsWaitingOldestFirst) {
      if (!waiting.id || !added.has(waiting.id.toString())) {
        continue;
      }

      try {
        await this.waitForEpisode(waiting, null);
      } catch (error) {
        logger.error(
          `Error clearing the grouping wait of alert ${waiting.id.toString()}, now in episode ${data.episodeId.toString()}: ${error}`,
          { projectId: data.alert.projectId?.toString() } as LogAttributes,
        );
      }
    }

    return added.has(data.alert.id!.toString());
  }

  /*
   * THE EPISODE A RULE OPENS FOR AN ALERT, AS IT IS CREATED - READ ONLY
   * (#12124): its title and description from the rule's templates, with the
   * alert's count of 1 - the title held to the length a title holds - and
   * the alert's severity. What createNewEpisode starts from, and what
   * "When this goes down" and Setup health (WhoIsToldService) match the
   * episode's on-call rules on, as its create's chain matches them. The
   * rule's episode labels and on-call policies are the episode's too, kept
   * to the project's own as createNewEpisode copies them. Nothing is
   * created.
   */
  public planNewEpisode(data: {
    alert: Alert;
    rule: AlertGroupingRule;
  }): AlertEpisode {
    const templateValues: EpisodeTemplateValues = this.getEpisodeTemplateValues(
      data.alert,
    );

    const episode: AlertEpisode = new AlertEpisode();
    episode.projectId = data.alert.projectId!;
    // Held to the length a title holds (fitEpisodeTitle).
    episode.title = fitEpisodeTitle(
      this.generateEpisodeTitle(
        data.alert,
        data.rule,
        templateValues,
        1, // Initial alert count
      ),
    );

    const description: string | undefined = this.generateEpisodeDescription(
      templateValues,
      data.rule.episodeDescriptionTemplate,
      1, // Initial alert count
    );

    if (description) {
      episode.description = description;
    }

    // Its severity is the alert's.
    if (data.alert.alertSeverityId) {
      episode.alertSeverityId = data.alert.alertSeverityId;
    }

    return episode;
  }

  @CaptureSpan()
  private async createNewEpisode(
    alert: Alert,
    rule: AlertGroupingRule,
    groupingKey: string,
  ): Promise<AlertEpisode | null> {
    const templateValues: EpisodeTemplateValues =
      this.getEpisodeTemplateValues(alert);

    // Its title, description and severity, as planNewEpisode works them out.
    const newEpisode: AlertEpisode = this.planNewEpisode({
      alert: alert,
      rule: rule,
    });

    /*
     * Store preprocessed templates for dynamic variable updates
     * Static variables are replaced, dynamic ones (like {{alertCount}}) remain as placeholders
     */
    if (rule.episodeTitleTemplate) {
      newEpisode.titleTemplate = this.preprocessTemplate(
        templateValues,
        rule.episodeTitleTemplate,
      );
    }
    if (rule.episodeDescriptionTemplate) {
      newEpisode.descriptionTemplate = this.preprocessTemplate(
        templateValues,
        rule.episodeDescriptionTemplate,
      );
    }
    newEpisode.alertGroupingRuleId = rule.id!;
    newEpisode.groupingKey = this.getGroupingKeyToStore(
      alert,
      rule,
      groupingKey,
    );
    newEpisode.isManuallyCreated = false;
    newEpisode.lastAlertAddedAt = OneUptimeDate.getCurrentDate();

    /*
     * The rule's default assignee, from before the rule asked for episode
     * owners. Still copied for API readers of the episode - while it names
     * the project's own team and a member - but no page, notification or
     * worker reads it: owners are what make people responsible for the
     * episode (below).
     */
    if (rule.defaultAssignToUserId || rule.defaultAssignToTeamId) {
      const assignee: LegacyAssigneeInProject =
        await GroupingRuleEpisodeOwners.getLegacyAssigneeInProject({
          projectId: alert.projectId!,
          userId: rule.defaultAssignToUserId,
          teamId: rule.defaultAssignToTeamId,
          ruleName: rule.name || rule.id?.toString(),
        });

      if (assignee.userId) {
        newEpisode.assignedToUserId = assignee.userId;
      }

      if (assignee.teamId) {
        newEpisode.assignedToTeamId = assignee.teamId;
      }
    }

    /*
     * The rule's on-call policies and episode labels, copied onto the episode
     * as root - only the project's own (see RuleRecordScope).
     */
    const ruleLogAttributes: LogAttributes = {
      projectId: alert.projectId?.toString(),
    };
    const ruleDescription: string = `grouping rule ${rule.name || rule.id?.toString() || ""}`;

    const onCallDutyPolicies: Array<OnCallDutyPolicy> =
      await RuleRecordScope.keepRecordsInProject({
        projectId: alert.projectId!,
        records: rule.onCallDutyPolicies,
        modelType: OnCallDutyPolicy,
        description: `on-call policies of ${ruleDescription}`,
        logAttributes: ruleLogAttributes,
      });

    if (onCallDutyPolicies.length > 0) {
      newEpisode.onCallDutyPolicies = onCallDutyPolicies;
    }

    const episodeLabels: Array<Label> =
      await RuleRecordScope.keepRecordsInProject({
        projectId: alert.projectId!,
        records: rule.episodeLabels,
        modelType: Label,
        description: `episode labels of ${ruleDescription}`,
        logAttributes: ruleLogAttributes,
      });

    if (episodeLabels.length > 0) {
      newEpisode.labels = episodeLabels;
    }

    /*
     * What the rule gives the episode beyond its row - its Episode Owners
     * and the "Episode Created by grouping rule" entry - is handed over with
     * its create (#12693). The episode's own first steps add them, in this
     * server or in its follow-up job when this server stops right after the
     * create (RecordCreatedFollowUp). Added once the create had returned, a
     * stop then lost them for good. The owners, told they were added as any
     * owner is, are in before its owner and notification rules run
     * (GroupingRuleEpisodeOwners).
     */
    const owners: OwnersToAssign =
      await GroupingRuleEpisodeOwners.getOwnersToHandOver({
        projectId: alert.projectId!,
        users: rule.episodeOwnerUsers,
        teams: rule.episodeOwnerTeams,
        ruleName: rule.name || rule.id?.toString(),
      });

    const createBy: CreateBy<AlertEpisode> = {
      data: newEpisode,
      miscDataProps: {
        ...HandedOverOwners.toMiscDataProps({
          userIds: owners.userIds,
          teamIds: owners.teamIds,
        }),
        ...GroupingRuleEpisodeAdditionsUtil.toMiscDataProps({
          createdEntry: this.getCreatedByRuleEntry(alert, rule, groupingKey),
        }),
      },
      props: {
        isRoot: true,
      },
    };

    try {
      return await AlertEpisodeService.create(createBy);
    } catch (error) {
      logger.error(
        `Error creating new episode for alert ${alert.id?.toString()} by grouping rule ${rule.id?.toString()}: ${error}`,
        {
          projectId: alert.projectId?.toString(),
        } as LogAttributes,
      );

      await this.announceEpisodeNotOpened({
        alert: alert,
        rule: rule,
        error: error,
      });

      return null;
    }
  }

  /*
   * The episode's "Episode Created by grouping rule" entry: the rule, its
   * grouping key, how it groups and its window. Built before the create and
   * handed over with it (GroupingRuleEpisodeAdditions), so the episode's own
   * first steps write it, wherever they run.
   */
  private getCreatedByRuleEntry(
    alert: Alert,
    rule: AlertGroupingRule,
    groupingKey: string,
  ): GroupingRuleEpisodeCreatedEntry {
    const groupByParts: Array<string> = [];

    if (rule.groupByMonitor) {
      groupByParts.push("Monitor");
    }
    if (rule.groupBySeverity) {
      groupByParts.push("Severity");
    }
    if (rule.groupByAlertTitle) {
      groupByParts.push("Alert Title");
    }
    if (rule.groupByAlertLabels) {
      groupByParts.push("Alert Labels");
    }
    if (rule.groupByMonitorLabels) {
      groupByParts.push("Monitor Labels");
    }
    if (rule.groupByConnectedServices) {
      groupByParts.push("Connected Services");
    }
    if (rule.groupByAffectedResource) {
      groupByParts.push("Affected Resource");
    }
    if (rule.groupBySeriesFingerprint) {
      groupByParts.push("Alert Series");
    }

    const groupByDescription: string =
      groupByParts.length > 0
        ? `Grouping by: ${groupByParts.join(", ")}`
        : "Grouping all matching alerts together";
    /*
     * The rule's name is plain text, and so is the grouping key: it can
     * hold the title the rule groups by. Both are placed as text
     * (mdText). The key is not put in a code span: a "`" in the title
     * would end the span early, a backslash cannot escape one there, and
     * chat tools pass a code span's text on as it is. A sentence leaves
     * a bare web address in it whole, so the link renderers make of an
     * address in a title still opens it.
     */
    let moreInfo: string =
      mdText`**Rule:** ${rule.name || "Unnamed Rule"}\n\n`.toString();
    moreInfo += mdText`**Grouping Key:** ${this.getGroupingKeyToShow(alert, rule, groupingKey)}\n\n`;
    moreInfo += mdText`**${groupByDescription}**`;

    if (rule.enableTimeWindow && rule.timeWindowMinutes) {
      moreInfo += mdText`\n\n**Time Window:** ${rule.timeWindowMinutes} minutes`;
    }

    const alertsToOpenEpisode: number = getRecordsToOpenEpisode({
      enabled: rule.enableMinimumAlertCount,
      count: rule.minimumAlertCount,
    });

    if (alertsToOpenEpisode > 1) {
      moreInfo += mdText`\n\n**Opened once:** ${alertsToOpenEpisode} matching alerts were ongoing`;
    }

    return {
      feedInfoInMarkdown:
        mdText`🔔 **Episode Created** by grouping rule **${rule.name || "Unnamed Rule"}**`.toString(),
      moreInformationInMarkdown: moreInfo,
    };
  }

  /*
   * The alert's feed says its rule could not open an episode for it, and
   * why (GroupingRuleEpisodeNotOpened): a failure here was only logged,
   * and a rule that opened no episode looked like one that worked (#12125).
   * Never throws: the alert is grouped, or left alone, as before.
   */
  private async announceEpisodeNotOpened(data: {
    alert: Alert;
    rule: AlertGroupingRule;
    error: unknown;
  }): Promise<void> {
    try {
      if (!data.alert.id || !data.alert.projectId) {
        return;
      }

      await AlertFeedService.createAlertFeedItem({
        alertId: data.alert.id,
        projectId: data.alert.projectId,
        alertFeedEventType: AlertFeedEventType.EpisodeNotOpened,
        displayColor: Red500,
        feedInfoInMarkdown: getEpisodeNotOpenedFeedMarkdown({
          recordNoun: "alert",
          ruleName: data.rule.name,
          error: data.error,
        }),
      });
    } catch (feedError) {
      logger.error(
        `Error recording that grouping rule ${data.rule.id?.toString()} opened no episode for alert ${data.alert.id?.toString()}: ${feedError}`,
        { projectId: data.alert.projectId?.toString() } as LogAttributes,
      );
    }
  }

  /*
   * What the episode's title and description templates are filled with, from
   * the alert that opens it.
   *
   * A private alert is seen only by its owners and the project's owners and
   * admins (AlertPrivacyFilter), and the episode it opens is not private:
   * whoever can see the episode reads its title and description - in the
   * dashboard, in its Slack / Microsoft Teams channels and in every
   * notification about it. So a private alert's title and description never
   * go into the episode: both read "Private alert", in the title and
   * description written now and in the templates stored to write them again
   * as alerts join - as IncidentAlertService and AlertEpisodeMemberService
   * leave a private alert's title out of entries others read. Its monitor's
   * name and its severity are the project's, not the alert's, and are used
   * as for any alert.
   *
   * The episode is not made private instead: it gathers every alert the rule
   * matches, and the first one to arrive should not decide who sees the rest
   * - nor would it keep the title from the rule's owners and on-call, who
   * need not be able to see the alert.
   */
  private getEpisodeTemplateValues(alert: Alert): EpisodeTemplateValues {
    const isPrivate: boolean = alert.isPrivate === true;

    return {
      alertTitle: isPrivate ? PRIVATE_ALERT_TEMPLATE_VALUE : alert.title,
      alertDescription: isPrivate
        ? PRIVATE_ALERT_TEMPLATE_VALUE
        : alert.description,
      monitorName: alert.monitor?.name,
      alertSeverity: alert.alertSeverity?.name,
    };
  }

  /*
   * The grouping key as the new episode's feed shows it. A rule that groups
   * by title puts the alert's title in the key
   * (EpisodeGroupingKey.getTitlePart); a private alert's is shown as
   * private, as everywhere else in the episode (getEpisodeTemplateValues),
   * and stored hashed (getGroupingKeyToStore).
   */
  private getGroupingKeyToShow(
    alert: Alert,
    rule: AlertGroupingRule,
    groupingKey: string,
  ): string {
    if (alert.isPrivate !== true || !rule.groupByAlertTitle || !alert.title) {
      return groupingKey;
    }

    return groupingKey
      .split(EpisodeGroupingKey.getTitlePart(alert.title))
      .join(PRIVATE_ALERT_TITLE_GROUPING_KEY_PART);
  }

  /*
   * The grouping key the new episode is stored with. It is read with the
   * episode - through the API, by everyone who can see it - so a private
   * alert's title is in it only hashed (EpisodeGroupingKey), as it is not the
   * episode's to show (getEpisodeTemplateValues); the alerts that come later
   * find the episode by that form too (getGroupingKeysToMatch). Any other
   * alert's key is stored as built, as before.
   * Either is fitted to the key's column (EpisodeGroupingKey.fitToColumn),
   * as every key the alerts that come later match it by is: a key that
   * fits is stored as it is.
   */
  private getGroupingKeyToStore(
    alert: Alert,
    rule: AlertGroupingRule,
    groupingKey: string,
  ): string {
    if (alert.isPrivate !== true) {
      return EpisodeGroupingKey.fitToColumn(groupingKey);
    }

    return EpisodeGroupingKey.fitToColumn(
      this.getGroupingKeyWithTitleHashed(alert, rule, groupingKey),
    );
  }

  /*
   * Every key an episode of the alert's group can be stored with
   * (getGroupingKeyToStore): as built - opened by an alert that is not
   * private, or by any alert before titles were hashed - and with the title
   * hashed - opened by a private one. The alert is matched against both, so
   * it joins its group's episode whether it is private or not and whoever
   * opened it.
   */
  private getGroupingKeysToMatch(
    alert: Alert,
    rule: AlertGroupingRule,
    groupingKey: string,
  ): Array<string> {
    const keyWithTitleHashed: string = this.getGroupingKeyWithTitleHashed(
      alert,
      rule,
      groupingKey,
    );

    /*
     * Each fitted to the key's column, as the episode's own key was stored
     * (getGroupingKeyToStore).
     */
    if (keyWithTitleHashed === groupingKey) {
      return [EpisodeGroupingKey.fitToColumn(groupingKey)];
    }

    return [
      EpisodeGroupingKey.fitToColumn(groupingKey),
      EpisodeGroupingKey.fitToColumn(keyWithTitleHashed),
    ];
  }

  // The key as built, with the alert's title in it hashed.
  private getGroupingKeyWithTitleHashed(
    alert: Alert,
    rule: AlertGroupingRule,
    groupingKey: string,
  ): string {
    if (!rule.groupByAlertTitle || !alert.title || !alert.projectId) {
      return groupingKey;
    }

    return EpisodeGroupingKey.hashTitle({
      groupingKey: groupingKey,
      projectId: alert.projectId,
      title: alert.title,
    });
  }

  private generateEpisodeTitle(
    alert: Alert,
    rule: AlertGroupingRule,
    values: EpisodeTemplateValues,
    alertCount: number = 1,
  ): string {
    if (!rule.episodeTitleTemplate) {
      // Default title based on alert
      if (values.monitorName) {
        return values.monitorName;
      }
      /*
       * A private alert's title is not the episode's to show
       * (getEpisodeTemplateValues): the episode is named after its rule.
       */
      if (alert.isPrivate === true) {
        return rule.name || "Untitled Episode";
      }
      if (alert.title) {
        return alert.title.substring(0, 50);
      }
      return "Untitled Episode";
    }

    return (
      this.replaceTemplatePlaceholders(
        values,
        rule.episodeTitleTemplate,
        alertCount,
      ) || "Untitled Episode"
    );
  }

  private generateEpisodeDescription(
    values: EpisodeTemplateValues,
    template: string | undefined,
    alertCount: number = 1,
  ): string | undefined {
    if (!template) {
      return undefined;
    }

    return (
      this.replaceTemplatePlaceholders(values, template, alertCount) ||
      undefined
    );
  }

  private replaceTemplatePlaceholders(
    values: EpisodeTemplateValues,
    template: string,
    alertCount: number = 1,
  ): string {
    /*
     * The template as the episode stores it, with the count filled in - just
     * as AlertEpisodeService writes the title and description again as
     * alerts join (countAlertsAdded) or leave (updateAlertCount). So they
     * only ever change by their count.
     */
    let result: string = this.preprocessTemplate(values, template);

    /*
     * Dynamic variables (updated when alerts are added/removed)
     * {{alertCount}}
     */
    result = result.replace(/\{\{alertCount\}\}/g, alertCount.toString());

    // Clean up any remaining unknown placeholders
    result = clearPlaceholders(result);

    return result;
  }

  /*
   * Preprocess template: replace static variables, clear unknown ones and keep dynamic ones as placeholders
   * This is stored on the episode so we can re-render with updated dynamic values later
   */
  private preprocessTemplate(
    values: EpisodeTemplateValues,
    template: string,
  ): string {
    let result: string = template;

    /*
     * Replace static variables (from first alert)
     * {{alertTitle}}
     */
    if (values.alertTitle) {
      result = replaceAllLiterally(
        result,
        /\{\{alertTitle\}\}/g,
        values.alertTitle,
      );
    }

    // {{alertDescription}}
    if (values.alertDescription) {
      result = replaceAllLiterally(
        result,
        /\{\{alertDescription\}\}/g,
        values.alertDescription,
      );
    }

    // {{monitorName}}
    if (values.monitorName) {
      result = replaceAllLiterally(
        result,
        /\{\{monitorName\}\}/g,
        values.monitorName,
      );
    }

    // {{alertSeverity}}
    if (values.alertSeverity) {
      result = replaceAllLiterally(
        result,
        /\{\{alertSeverity\}\}/g,
        values.alertSeverity,
      );
    }

    /*
     * Keep dynamic variables as placeholders (e.g., {{alertCount}})
     * They will be replaced when title/description is re-rendered - and
     * nothing else is: a variable this alert has no value for (no monitor,
     * say), or one no alert has, is cleared now, as the title and
     * description written from this template clear it.
     */
    return clearPlaceholdersExcept(result, "{{alertCount}}");
  }

  /*
   * Puts the alert in the episode, as its rule groups it. True when this add
   * put it there: false when the add was refused - the alert is in the
   * episode already, put there by a person, an API key or a workflow, or,
   * in a project that allows an alert in only one episode, it is in another
   * (RecordInAnotherEpisodeException). It stays where it is then, and the
   * rule grouped it into no episode: a rule that notifies on the episode
   * instead of each alert skips none of its pages (getNotificationsSkipped,
   * #13554).
   */
  @CaptureSpan()
  private async addAlertToEpisode(
    alert: Alert,
    episodeId: ObjectID,
    addedBy: AlertEpisodeMemberAddedBy,
    ruleId?: ObjectID,
    postWorkspaceNotificationLater?: FeedPostLater | undefined,
  ): Promise<boolean> {
    const member: AlertEpisodeMember = new AlertEpisodeMember();
    member.projectId = alert.projectId!;
    member.alertEpisodeId = episodeId;
    member.alertId = alert.id!;
    member.addedBy = addedBy;

    if (ruleId) {
      member.matchedRuleId = ruleId;
    }

    try {
      /*
       * The member's hook writes the alert's side - its episode, its
       * "added to episode" entry - and leaves the episode's side to this
       * add, as it does for alerts added together (EpisodeMembersBatch).
       */
      await AlertEpisodeMemberService.create({
        data: member,
        props: {
          isRoot: true,
        },
        miscDataProps: EpisodeMembersBatch.getMiscDataProps(),
      });
    } catch (error) {
      // Check if it's a duplicate error (alert already in episode)
      if (
        error instanceof Error &&
        error.message.includes("already a member")
      ) {
        logger.debug(`Alert ${alert.id} is already in episode ${episodeId}`, {
          projectId: alert.projectId?.toString(),
        } as LogAttributes);
        return false;
      }

      /*
       * Put in another episode a moment ago, in a project that allows an
       * alert in only one (EpisodeSingleMembership): it stays there.
       */
      if (error instanceof RecordInAnotherEpisodeException) {
        logger.debug(
          `Alert ${alert.id} is in another episode, and its project allows an alert in only one episode: not added to episode ${episodeId}`,
          { projectId: alert.projectId?.toString() } as LogAttributes,
        );
        return false;
      }

      throw error;
    }

    /*
     * Its "alert added" entry waits in the episode's line, with the others
     * the rule adds this window: one entry names them all, posted once
     * (EpisodeMembersAddedPost, #12325). False when it is to be written
     * here instead.
     */
    const isNamedLater: boolean = await EpisodeMembersAddedPost.queue({
      memberType: CreatedRecordType.Alert,
      projectId: alert.projectId!,
      episodeId: episodeId,
      recordIds: [alert.id!],
    });

    /*
     * The episode's side, as the member's hook wrote it for one alert
     * added alone: its count, its last-added time and - when it is not
     * named later - its "alert added" entry, in that order, the entry's
     * Slack and Microsoft Teams post handed to the caller, which sends it
     * once the group's lock is given back (FeedPostLater). Never throws.
     */
    await AlertEpisodeMemberService.updateEpisodeAfterAddingTogether({
      projectId: alert.projectId!,
      alertEpisodeId: episodeId,
      addedAlertIds: [alert.id!],
      addedByUserId: undefined,
      raiseSeverity: false,
      writeFeedItem: !isNamedLater,
      postWorkspaceNotificationLater: postWorkspaceNotificationLater,
    });

    return true;
  }

  /*
   * What a grouping result says of its rule's "Notify on episode instead of
   * each alert" (suppressAlertNotifications, #13248): that the alert's own
   * pages and notifications are skipped, with the rule's name for the
   * alert's feed - only when the rule put the alert in the episode itself.
   * An add that was refused (addAlertToEpisode) skips nothing: the rule
   * grouped the alert into no episode, and a later run of its follow-up
   * job, which reads the membership grouping made
   * (AlertEpisodeMemberService.findSuppressingGroupingRule), pages it - so
   * the server that made the alert pages it too (#13554).
   */
  private getNotificationsSkipped(data: {
    rule: AlertGroupingRule;
    isPlacedByRule: boolean;
  }): Pick<GroupingResult, "suppressAlertNotifications" | "matchedRuleName"> {
    if (!data.isPlacedByRule || data.rule.suppressAlertNotifications !== true) {
      return {};
    }

    return {
      suppressAlertNotifications: true,
      ...(data.rule.name ? { matchedRuleName: data.rule.name } : {}),
    };
  }

  /*
   * Decides whether reopening a recently resolved episode should dampen owner
   * reopen notifications (issue #13248). True when flapping detection is
   * enabled on the rule and either the episode is already flapping or adding
   * this alert reaches the rule's flapping alert count threshold in the
   * flapping window.
   */
  @CaptureSpan()
  private async shouldDampenReopenNotification(data: {
    projectId: ObjectID;
    episode: AlertEpisode;
    rule: AlertGroupingRule;
  }): Promise<boolean> {
    if (data.rule.enableFlappingDetection !== true || !data.episode.id) {
      return false;
    }

    if (data.episode.isFlapping === true) {
      return true;
    }

    try {
      const config: EffectiveFlappingConfig = getEffectiveFlappingConfig(
        data.rule,
      );
      const windowCutoff: Date = OneUptimeDate.getSomeMinutesAgo(
        config.windowMinutes,
      );
      const existingRecentCount: PositiveNumber =
        await AlertEpisodeMemberService.countBy({
          query: {
            projectId: data.projectId,
            alertEpisodeId: data.episode.id,
            createdAt: QueryHelper.greaterThanEqualTo(windowCutoff),
          },
          props: {
            isRoot: true,
          },
        });

      return existingRecentCount.toNumber() + 1 >= config.alertCountThreshold;
    } catch (error) {
      logger.error(
        `Error checking flapping reopen dampening for episode ${data.episode.id.toString()}: ${error}`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
      return false;
    }
  }

  /*
   * Evaluates whether an episode has entered a flapping state after an alert
   * joins or reopens it (issue #13248). When triggered, marks the episode as
   * flapping and posts a feed entry; never throws so grouping always finishes.
   */
  @CaptureSpan()
  private async evaluateAndUpdateEpisodeFlapping(data: {
    projectId: ObjectID;
    episodeId: ObjectID;
    rule: AlertGroupingRule;
    wasAlreadyFlapping?: boolean | undefined;
  }): Promise<{
    isFlapping: boolean;
    enteredFlapping: boolean;
  }> {
    if (data.rule.enableFlappingDetection !== true) {
      return {
        isFlapping: false,
        enteredFlapping: false,
      };
    }

    if (data.wasAlreadyFlapping === true) {
      return {
        isFlapping: true,
        enteredFlapping: false,
      };
    }

    try {
      const config: EffectiveFlappingConfig = getEffectiveFlappingConfig(
        data.rule,
      );
      const windowCutoff: Date = OneUptimeDate.getSomeMinutesAgo(
        config.windowMinutes,
      );

      const recentMemberCount: PositiveNumber =
        await AlertEpisodeMemberService.countBy({
          query: {
            projectId: data.projectId,
            alertEpisodeId: data.episodeId,
            createdAt: QueryHelper.greaterThanEqualTo(windowCutoff),
          },
          props: {
            isRoot: true,
          },
        });

      const evaluation: EvaluateEpisodeFlappingResult = evaluateEpisodeFlapping(
        {
          enabled: config.enabled,
          alertCountThreshold: config.alertCountThreshold,
          windowMinutes: config.windowMinutes,
          recentAlertCountInWindow: recentMemberCount.toNumber(),
          wasAlreadyFlapping: Boolean(data.wasAlreadyFlapping),
        },
      );

      if (!evaluation.enteredFlapping) {
        return {
          isFlapping: evaluation.isFlapping,
          enteredFlapping: false,
        };
      }

      await AlertEpisodeService.updateOneById({
        id: data.episodeId,
        data: {
          isFlapping: true,
          flappingDetectedAt: OneUptimeDate.getCurrentDate(),
          flappingResolvedAt: null,
        },
        props: {
          isRoot: true,
        },
      });

      await AlertEpisodeFeedService.createAlertEpisodeFeedItem({
        alertEpisodeId: data.episodeId,
        projectId: data.projectId,
        alertEpisodeFeedEventType: AlertEpisodeFeedEventType.EpisodeUpdated,
        displayColor: Yellow500,
        feedInfoInMarkdown:
          mdText`⚠️ **Flapping detected** — ${recentMemberCount.toNumber()} alerts arrived within ${config.windowMinutes} minutes.`.toString(),
        moreInformationInMarkdown:
          mdText`Auto-resolve will wait at least **${config.cooldownMinutes} minutes** after all alerts resolve, and extra reopen notifications are dampened until this episode stabilizes.`.toString(),
      });

      return {
        isFlapping: true,
        enteredFlapping: true,
      };
    } catch (error) {
      logger.error(
        `Error evaluating episode flapping for episode ${data.episodeId.toString()}: ${error}`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );

      return {
        isFlapping: Boolean(data.wasAlreadyFlapping),
        enteredFlapping: false,
      };
    }
  }

  @CaptureSpan()
  public async addAlertToEpisodeManually(
    alert: Alert,
    episodeId: ObjectID,
    addedByUserId?: ObjectID,
  ): Promise<void> {
    const member: AlertEpisodeMember = new AlertEpisodeMember();
    member.projectId = alert.projectId!;
    member.alertEpisodeId = episodeId;
    member.alertId = alert.id!;
    member.addedBy = AlertEpisodeMemberAddedBy.Manual;

    if (addedByUserId) {
      member.addedByUserId = addedByUserId;
    }

    await AlertEpisodeMemberService.create({
      data: member,
      props: {
        isRoot: true,
      },
    });

    // Feed entries are created by AlertEpisodeMemberService.onCreateSuccess

    // Update episode severity if needed
    if (alert.alertSeverityId) {
      await AlertEpisodeService.updateEpisodeSeverity({
        episodeId: episodeId,
        severityId: alert.alertSeverityId,
        onlyIfHigher: true,
      });
    }
  }
}

export default new AlertGroupingEngineServiceClass();
