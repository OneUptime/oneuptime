import ObjectID from "../../Types/ObjectID";
import HandedOverOwners from "../Utils/RecordCreatedFollowUp/HandedOverOwners";
import GroupingRuleEpisodeAdditionsUtil, {
  GroupingRuleEpisodeCreatedEntry,
} from "../Utils/Episode/GroupingRuleEpisodeAdditions";
import { OwnersToAssign } from "../Utils/Rules/OwnerRuleAssignment";
import IncidentGroupingRule from "../../Models/DatabaseModels/IncidentGroupingRule";
import Incident from "../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../Models/DatabaseModels/IncidentEpisode";
import CreateBy from "../Types/Database/CreateBy";
import IncidentEpisodeMember, {
  IncidentEpisodeMemberAddedBy,
} from "../../Models/DatabaseModels/IncidentEpisodeMember";
import Label from "../../Models/DatabaseModels/Label";
import OnCallDutyPolicy from "../../Models/DatabaseModels/OnCallDutyPolicy";
import RuleRecordScope from "../Utils/Rules/RuleRecordScope";
import Monitor from "../../Models/DatabaseModels/Monitor";
import IncidentSeverity from "../../Models/DatabaseModels/IncidentSeverity";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import logger, { LogAttributes } from "../Utils/Logger";
import GroupingRuleEpisodeOwners, {
  LegacyAssigneeInProject,
} from "../Utils/Rules/GroupingRuleEpisodeOwners";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../Types/Date";
import QueryDeepPartialEntity from "../../Types/Database/PartialEntity";
import QueryHelper from "../Types/Database/QueryHelper";
import IncidentGroupingRuleService from "./IncidentGroupingRuleService";
import IncidentService from "./IncidentService";
import IncidentEpisodeService from "./IncidentEpisodeService";
import IncidentEpisodeMemberService from "./IncidentEpisodeMemberService";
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
import { Red500 } from "../../Types/BrandColors";
import IncidentFeedService from "./IncidentFeedService";
import { IncidentFeedEventType } from "../../Models/DatabaseModels/IncidentFeed";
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
import IncidentStateService from "./IncidentStateService";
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
import { EPISODE_REOPENED_BY_NEW_INCIDENT } from "../../Utils/Monitor/StatusChangeNotes";

export interface GroupingResult {
  /*
   * Whether the incident is in the episode named (episodeId) as grouping
   * leaves it: put there by its rule now, or found in one before the rule
   * looked for any - an incident that names an episode is not grouped
   * again, and one an episode holds, in a project that allows an incident
   * in only one episode, stays there (findHoldingEpisodeId). False when the
   * rule put it in none: no rule matched it, it waits for more, it may not
   * open an episode, the episode could not be opened - or its add was
   * refused (addIncidentToEpisode). The episode the rule found is left as
   * it was then (#13596).
   */
  grouped: boolean;
  episodeId?: ObjectID;
  isNewEpisode?: boolean;
  wasReopened?: boolean;
  /*
   * Not grouped yet: the rule waits for more matching incidents before it
   * opens an episode, and this one waits with them (GroupingRuleEpisodeWait).
   */
  isWaitingForMore?: boolean;
}

/*
 * A recently resolved episode a rule found for an incident: the state it
 * was read in under its membership lock - still resolved, and reopened for
 * the incident once the rule put it in it; reopened another way since; or
 * gone, and not joined - and whether the rule put the incident in it.
 */
interface ReopenedEpisode {
  state: EpisodeOpenState;
  isPlacedByRule: boolean;
}

// What a rule's adds put in the episode it opened (#13596).
interface NewEpisodeAdds {
  // The incident being grouped is in it by the rule.
  isIncidentAdded: boolean;
  // Any incident is in it by the rule: that one, or one that waited for it.
  isAnyIncidentAdded: boolean;
  /*
   * The incidents the rule put in it, in the order it added them: the ones
   * that waited, oldest first, then the incident being grouped. The episode
   * is named after the first of them (nameEpisodeAfterIncidentsThatJoined,
   * #13624).
   */
  incidentsAdded: Array<Incident>;
}

/*
 * The episode a rule opened for an incident, and what its adds left in it:
 * one no incident joined is taken out again
 * (takeOutEpisodeNoIncidentJoined).
 */
interface OpenedEpisode extends NewEpisodeAdds {
  episode: IncidentEpisode;
  isTakenOut: boolean;
}

/*
 * The minutes the engine groups with when a rule's time window is switched
 * on with none saved.
 */
const FALLBACK_TIME_WINDOW_MINUTES: number = 60;

/*
 * How often an incident waiting for its group's lock asks Valkey for it
 * again (#12325). redis-semaphore asks every 10 ms by default: a storm's
 * thousand incidents of one group, waiting together, sent Valkey about
 * 100,000 commands a second.
 */
const GROUPING_LOCK_RETRY_INTERVAL_MS: number = 100;

/*
 * What an episode's {{incidentTitle}} and {{incidentDescription}} read when
 * the incident that opens it is private (see getEpisodeTemplateValues).
 */
const PRIVATE_INCIDENT_TEMPLATE_VALUE: string = "Private incident";

// A private incident's title, where the new episode's feed shows its key.
const PRIVATE_INCIDENT_TITLE_GROUPING_KEY_PART: string =
  "title:(private incident)";

/*
 * The {{variables}} of an episode's title and description templates
 * (Common/Utils/Episode/EpisodeTemplateVariables), read from the incident
 * that opens the episode.
 */
interface EpisodeTemplateValues {
  incidentTitle: string | undefined;
  incidentDescription: string | undefined;
  monitorName: string | undefined;
  incidentSeverity: string | undefined;
}

/*
 * What an episode takes from the incident it is named after
 * (getEpisodeTexts): its title and description, and the templates it keeps
 * to write them again as incidents join. A template is undefined where the
 * rule has none, and so is the description, where the rule has no
 * description template or it comes out empty.
 */
interface EpisodeTexts {
  title: string;
  description: string | undefined;
  titleTemplate: string | undefined;
  descriptionTemplate: string | undefined;
}

// What grouping an incident needs of each of the project's grouping rules.
const GROUPING_RULE_SELECT: Select<IncidentGroupingRule> = {
  _id: true,
  name: true,
  priority: true,
  criteria: true,
  // Match criteria fields
  monitors: {
    _id: true,
  },
  incidentSeverities: {
    _id: true,
  },
  incidentLabels: {
    _id: true,
  },
  monitorLabels: {
    _id: true,
  },
  incidentTitlePattern: true,
  incidentDescriptionPattern: true,
  monitorNamePattern: true,
  monitorDescriptionPattern: true,
  // Group by fields
  groupByMonitor: true,
  groupBySeverity: true,
  groupByIncidentTitle: true,
  groupByIncidentLabels: true,
  groupByMonitorLabels: true,
  groupByConnectedServices: true,
  groupByAffectedResource: true,
  // Time settings
  enableTimeWindow: true,
  timeWindowMinutes: true,
  // How many matching incidents it waits for
  enableMinimumIncidentCount: true,
  minimumIncidentCount: true,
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
  episodeMemberRoles: {
    _id: true,
  },
  episodeMemberRoleAssignments: true,
};

// The first rule an incident matches wins: by priority.
const GROUPING_RULE_SORT: Sort<IncidentGroupingRule> = {
  priority: SortOrder.Ascending,
};

class IncidentGroupingEngineServiceClass {
  @CaptureSpan()
  @RuleEvaluation()
  public async processIncident(
    incident: Incident,
    options: GroupingOptions = {},
  ): Promise<GroupingResult> {
    logger.debug(`Processing incident ${incident.id} for grouping`, {
      projectId: incident.projectId?.toString(),
    } as LogAttributes);

    try {
      if (!incident.id || !incident.projectId) {
        logger.warn("Incident missing id or projectId, skipping grouping", {
          projectId: incident.projectId?.toString(),
        } as LogAttributes);
        return { grouped: false };
      }

      // If incident already has an episode, don't reprocess
      if (incident.incidentEpisodeId) {
        return { grouped: true, episodeId: incident.incidentEpisodeId };
      }

      /*
       * Enabled rules sorted by priority: kept until any of the project's
       * rules changes (RuleSetCache).
       */
      const rules: Array<IncidentGroupingRule> =
        await RuleSetCache.findEnabledRules<IncidentGroupingRule>({
          service: IncidentGroupingRuleService,
          projectId: incident.projectId,
          select: GROUPING_RULE_SELECT,
          sort: GROUPING_RULE_SORT,
        });

      logIfRuleReadWasTruncated({
        ruleKind: "IncidentGroupingRule",
        projectId: incident.projectId,
        rulesRead: rules.length,
      });

      if (rules.length === 0) {
        logger.debug(
          `No enabled grouping rules found for project ${incident.projectId}`,
          { projectId: incident.projectId?.toString() } as LogAttributes,
        );
        return { grouped: false };
      }

      logger.debug(
        `Found ${rules.length} enabled grouping rules for project ${incident.projectId}`,
        { projectId: incident.projectId?.toString() } as LogAttributes,
      );

      // Find first matching rule
      for (const rule of rules) {
        const matches: boolean = await this.doesIncidentMatchRule(
          incident,
          rule,
        );

        if (matches) {
          logger.debug(
            `Incident ${incident.id} matches rule ${rule.name || rule.id}`,
            { projectId: incident.projectId?.toString() } as LogAttributes,
          );

          // Try to find existing episode or create new one
          const result: GroupingResult = await this.groupIncidentWithRule(
            incident,
            rule,
            options,
          );
          return result;
        }
      }

      logger.debug(`Incident ${incident.id} did not match any grouping rules`, {
        projectId: incident.projectId?.toString(),
      } as LogAttributes);
      return { grouped: false };
    } catch (error) {
      logger.error(`Error processing incident for grouping: ${error}`, {
        projectId: incident.projectId?.toString(),
      } as LogAttributes);
      return { grouped: false };
    }
  }

  @CaptureSpan()
  public async getEnabledRules(
    projectId: ObjectID,
  ): Promise<Array<IncidentGroupingRule>> {
    return await RuleSetCache.findEnabledRules<IncidentGroupingRule>({
      service: IncidentGroupingRuleService,
      projectId: projectId,
      select: GROUPING_RULE_SELECT,
      sort: GROUPING_RULE_SORT,
    });
  }

  /*
   * First enabled grouping rule that matches an incident (read-only preview for
   * WhoIsToldService; creates no episodes).
   */
  @CaptureSpan()
  @RuleEvaluation()
  public async findMatchingRule(data: {
    incident: Incident;
    rules: ReadonlyArray<IncidentGroupingRule>;
    monitorCache?: MonitorRuleCriteriaCache | undefined;
  }): Promise<IncidentGroupingRule | null> {
    for (const rule of data.rules) {
      const matches: boolean = await this.doesIncidentMatchRule(
        data.incident,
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
  private async doesIncidentMatchRule(
    incident: Incident,
    rule: IncidentGroupingRule,
    providedMonitorCache?: MonitorRuleCriteriaCache | undefined,
  ): Promise<boolean> {
    const monitorCache: MonitorRuleCriteriaCache =
      providedMonitorCache || new MonitorRuleCriteriaCache();

    return await RuleCriteriaMatcher.matchesWithLegacy({
      rule,
      legacyFields: [
        "monitors",
        "incidentSeverities",
        "incidentLabels",
        "monitorLabels",
        "incidentTitlePattern",
        "incidentDescriptionPattern",
        "monitorNamePattern",
        "monitorDescriptionPattern",
      ],
      emptyResult: true,
      matchesLegacyRule: async (
        legacyRule: IncidentGroupingRule,
      ): Promise<boolean> => {
        return await this.doesIncidentMatchLegacyRule(
          incident,
          legacyRule,
          monitorCache,
        );
      },
      correlation: {
        fields: [
          "monitorLabels",
          "monitorNamePattern",
          "monitorDescriptionPattern",
        ],
        getCandidates: (): Array<Monitor> => {
          return incident.monitors || [];
        },
        matchesLegacyRuleForCandidate: async (
          legacyRule: IncidentGroupingRule,
          incidentMonitor: Monitor,
        ): Promise<boolean> => {
          const correlatedIncident: Incident = Object.assign(
            new Incident(),
            incident,
          );
          correlatedIncident.monitors = [incidentMonitor];
          return await this.doesIncidentMatchLegacyRule(
            correlatedIncident,
            legacyRule,
            monitorCache,
          );
        },
      },
    });
  }

  private async doesIncidentMatchLegacyRule(
    incident: Incident,
    rule: IncidentGroupingRule,
    monitorCache: MonitorRuleCriteriaCache,
  ): Promise<boolean> {
    logger.debug(
      `Checking if incident ${incident.id} matches rule ${rule.name || rule.id}`,
      { projectId: incident.projectId?.toString() } as LogAttributes,
    );

    // Check monitor IDs - if monitors are specified, incident must be from one of them
    if (rule.monitors && rule.monitors.length > 0) {
      if (!incident.monitors || incident.monitors.length === 0) {
        return false;
      }
      const ruleMonitorIds: Array<string> = rule.monitors.map((m: Monitor) => {
        return m.id?.toString() || "";
      });
      const incidentMonitorIds: Array<string> = incident.monitors.map(
        (m: Monitor) => {
          return m.id?.toString() || "";
        },
      );
      const hasMatchingMonitor: boolean = ruleMonitorIds.some(
        (monitorId: string) => {
          return incidentMonitorIds.includes(monitorId);
        },
      );
      if (!hasMatchingMonitor) {
        return false;
      }
    }

    // Check incident severity IDs - if severities are specified, incident must have one of them
    if (rule.incidentSeverities && rule.incidentSeverities.length > 0) {
      if (!incident.incidentSeverityId) {
        return false;
      }
      const severityIds: Array<string> = rule.incidentSeverities.map(
        (s: IncidentSeverity) => {
          return s.id?.toString() || "";
        },
      );
      const incidentSeverityIdStr: string =
        incident.incidentSeverityId.toString();
      if (!severityIds.includes(incidentSeverityIdStr)) {
        return false;
      }
    }

    // Check incident label IDs - if incident labels are specified, incident must have at least one of them
    if (rule.incidentLabels && rule.incidentLabels.length > 0) {
      if (!incident.labels || incident.labels.length === 0) {
        return false;
      }
      const ruleLabelIds: Array<string> = rule.incidentLabels.map(
        (l: Label) => {
          return l.id?.toString() || "";
        },
      );
      const incidentLabelIds: Array<string> = incident.labels.map(
        (l: Label) => {
          return l.id?.toString() || "";
        },
      );
      const hasMatchingLabel: boolean = ruleLabelIds.some((labelId: string) => {
        return incidentLabelIds.includes(labelId);
      });
      if (!hasMatchingLabel) {
        return false;
      }
    }

    // Check monitor-related criteria (labels, name pattern, description pattern)
    const hasMonitorCriteria: boolean = Boolean(
      (rule.monitorLabels && rule.monitorLabels.length > 0) ||
        rule.monitorNamePattern ||
        rule.monitorDescriptionPattern,
    );

    if (hasMonitorCriteria) {
      if (!incident.monitors || incident.monitors.length === 0) {
        return false;
      }

      // Check at least one monitor matches all criteria
      let anyMonitorMatches: boolean = false;

      for (const incidentMonitor of incident.monitors) {
        if (!incidentMonitor.id) {
          continue;
        }

        // Load monitor with all needed fields
        const monitor: Monitor | null = await monitorCache.getMonitor(
          incidentMonitor.id,
        );

        if (!monitor) {
          continue;
        }

        let monitorMatches: boolean = true;

        // Check monitor labels
        if (rule.monitorLabels && rule.monitorLabels.length > 0) {
          if (!monitor.labels || monitor.labels.length === 0) {
            monitorMatches = false;
          } else {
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
              monitorMatches = false;
            }
          }
        }

        // Check monitor name pattern (regex)
        if (monitorMatches && rule.monitorNamePattern) {
          if (!monitor.name) {
            monitorMatches = false;
          } else {
            try {
              if (
                !RulePatternMatchUtil.testRegex(
                  rule.monitorNamePattern,
                  monitor.name,
                )
              ) {
                monitorMatches = false;
              }
            } catch {
              logger.warn(
                `Invalid regex pattern in rule ${rule.id}: ${rule.monitorNamePattern}`,
                { projectId: incident.projectId?.toString() } as LogAttributes,
              );
              monitorMatches = false;
            }
          }
        }

        // Check monitor description pattern (regex)
        if (monitorMatches && rule.monitorDescriptionPattern) {
          if (!monitor.description) {
            monitorMatches = false;
          } else {
            try {
              if (
                !RulePatternMatchUtil.testRegex(
                  rule.monitorDescriptionPattern,
                  monitor.description,
                )
              ) {
                monitorMatches = false;
              }
            } catch {
              logger.warn(
                `Invalid regex pattern in rule ${rule.id}: ${rule.monitorDescriptionPattern}`,
                { projectId: incident.projectId?.toString() } as LogAttributes,
              );
              monitorMatches = false;
            }
          }
        }

        if (monitorMatches) {
          anyMonitorMatches = true;
          break;
        }
      }

      if (!anyMonitorMatches) {
        return false;
      }
    }

    // Check incident title pattern (regex)
    if (rule.incidentTitlePattern) {
      if (!incident.title) {
        return false;
      }
      try {
        if (
          !RulePatternMatchUtil.testRegex(
            rule.incidentTitlePattern,
            incident.title,
          )
        ) {
          return false;
        }
      } catch {
        logger.warn(
          `Invalid regex pattern in rule ${rule.id}: ${rule.incidentTitlePattern}`,
          { projectId: incident.projectId?.toString() } as LogAttributes,
        );
        return false;
      }
    }

    // Check incident description pattern (regex)
    if (rule.incidentDescriptionPattern) {
      if (!incident.description) {
        return false;
      }
      try {
        if (
          !RulePatternMatchUtil.testRegex(
            rule.incidentDescriptionPattern,
            incident.description,
          )
        ) {
          return false;
        }
      } catch {
        logger.warn(
          `Invalid regex pattern in rule ${rule.id}: ${rule.incidentDescriptionPattern}`,
          { projectId: incident.projectId?.toString() } as LogAttributes,
        );
        return false;
      }
    }

    // If no criteria specified (all fields empty), rule matches all incidents
    logger.debug(
      `Rule ${rule.name || rule.id} matched incident ${incident.id} (all criteria passed)`,
      { projectId: incident.projectId?.toString() } as LogAttributes,
    );
    return true;
  }

  @CaptureSpan()
  private async groupIncidentWithRule(
    incident: Incident,
    rule: IncidentGroupingRule,
    options: GroupingOptions = {},
  ): Promise<GroupingResult> {
    /*
     * A rule that groups by connected services: the services the incident
     * is on and those connected to them on the Service Map, read before the
     * lock is taken. Null for any other rule.
     */
    const services: RecordServices | null = await this.readConnectedServices(
      incident,
      rule,
    );

    /*
     * The incident is on a service: which of the rule's open episodes it
     * joins is decided by the services of the incidents in them
     * (ConnectedServices).
     */
    const connectedServiceIds: Set<string> | undefined =
      services && services.serviceIds.size > 0
        ? services.connectedServiceIds
        : undefined;

    // Build the grouping key based on groupBy fields
    const groupingKey: string = await this.buildGroupingKey(
      incident,
      rule,
      services,
    );

    /*
     * The keys an episode of the incident's group can be stored with: as
     * built, or with the title hashed when a private incident opened it
     * (getGroupingKeysToMatch). The incident finds the episode by either.
     */
    const groupingKeysToMatch: Array<string> = this.getGroupingKeysToMatch(
      incident,
      rule,
      groupingKey,
    );

    /*
     * Create mutex key to prevent race conditions when creating episodes.
     * It is the key as built, whether the incident is private or not: the
     * same for every incident of the group, so a private and a public one
     * arriving together never both open an episode - and the one pods still
     * on the previous version lock on during a rolling deploy. It names a
     * lock and is never stored.
     */
    const mutexKey: string = `${incident.projectId?.toString()}-${rule.id?.toString()}-${groupingKey}`;

    let mutex: SemaphoreMutex | null = null;

    /*
     * The Slack and Microsoft Teams posts of the "incident added" entries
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
        `Acquiring mutex for grouping key: ${mutexKey} for incident ${incident.id}`,
        { projectId: incident.projectId?.toString() } as LogAttributes,
      );
      mutex = await Semaphore.lock({
        key: mutexKey,
        namespace: "IncidentGroupingEngine.groupIncidentWithRule",
        lockTimeout: 30000, // 30 seconds - enough time to complete episode creation
        acquireTimeout: 60000, // Wait up to 60 seconds to acquire the lock
        retryInterval: GROUPING_LOCK_RETRY_INTERVAL_MS,
      });
      logger.debug(
        `Acquired mutex for grouping key: ${mutexKey} for incident ${incident.id}`,
        { projectId: incident.projectId?.toString() } as LogAttributes,
      );

      /*
       * Put in an episode since it was created - by a workflow, or by
       * someone - in a project that allows an incident in only one
       * (EpisodeSingleMembership): no rule may put it in another. Read
       * before an episode is found, reopened or opened, so none is reopened
       * or opened - and nobody paged - for an incident that could not join
       * it. One that another episode takes after this read is refused as it
       * is added, and the rule changes nothing for it (addIncidentToEpisode,
       * #13596).
       */
      const holdingEpisodeId: ObjectID | null =
        await IncidentEpisodeMemberService.findHoldingEpisodeId({
          projectId: incident.projectId!,
          incidentId: incident.id!,
        });

      if (holdingEpisodeId) {
        logger.debug(
          `Incident ${incident.id} is in episode ${holdingEpisodeId} already, and its project allows an incident in only one episode: not grouped`,
          { projectId: incident.projectId?.toString() } as LogAttributes,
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
      const existingEpisode: IncidentEpisode | null =
        await this.findMatchingActiveEpisode(
          incident.projectId!,
          rule.id!,
          groupingKeysToMatch,
          timeWindowCutoff,
          connectedServiceIds,
        );

      /*
       * Joined holding the episode's membership lock, once it is read open
       * again there (EpisodeMembershipLock, #13294): an episode the
       * auto-resolve jobs (IncidentEpisode:AutoResolve and the inactivity job)
       * resolved since it was found is not joined, to sit open in a
       * resolved episode. The incident then goes on as if there were no open
       * episode: it reopens it, if the rule reopens episodes, or opens a
       * new one. Null when it was not joined; else whether the rule put the
       * incident in it, or its add was refused (addIncidentToEpisode).
       */
      const isPlacedInExistingEpisode: boolean | null =
        existingEpisode && existingEpisode.id
          ? await EpisodeMembershipLock.run({
              kind: EpisodeMembershipLockKind.Incident,
              episodeId: existingEpisode.id,
              work: async (): Promise<boolean | null> => {
                const episodeState: EpisodeOpenState =
                  await this.readEpisodeOpenState(
                    incident.projectId!,
                    existingEpisode.id!,
                  );

                if (episodeState !== EpisodeOpenState.Open) {
                  logger.debug(
                    `Episode ${existingEpisode.id} is ${episodeState} since incident ${incident.id} found it open: not joined`,
                    {
                      projectId: incident.projectId?.toString(),
                    } as LogAttributes,
                  );
                  return null;
                }

                return await this.addIncidentToEpisode(
                  incident,
                  existingEpisode.id!,
                  IncidentEpisodeMemberAddedBy.Rule,
                  rule.id!,
                  postAfterRelease,
                );
              },
            })
          : null;

      if (
        existingEpisode &&
        existingEpisode.id &&
        isPlacedInExistingEpisode !== null
      ) {
        /*
         * Its add was refused (addIncidentToEpisode): the rule grouped it
         * into none, and the episode is left as it was - not raised to the
         * incident's severity for an incident the rule did not put in it
         * (#13596).
         */
        if (!isPlacedInExistingEpisode) {
          return { grouped: false };
        }

        // Update episode severity if incident has higher severity
        if (incident.incidentSeverityId) {
          await IncidentEpisodeService.updateEpisodeSeverity(
            existingEpisode.id,
            incident.incidentSeverityId,
            true, // onlyIfHigher
          );
        }

        return {
          grouped: true,
          episodeId: existingEpisode.id,
          isNewEpisode: false,
        };
      }

      /*
       * How many matching incidents of the group must be ongoing before the
       * rule opens an episode for them (EpisodeOpeningThreshold): 1 - this
       * one - unless the rule waits for more. The group they wait in is the
       * rule and the key as built, whether the incident is private or not.
       */
      const incidentsToOpenEpisode: number = getRecordsToOpenEpisode({
        enabled: rule.enableMinimumIncidentCount,
        count: rule.minimumIncidentCount,
      });

      const groupingWaitKey: string = getGroupingWaitKey({
        ruleId: rule.id!,
        groupingKey: groupingKey,
      });

      /*
       * No open episode to join, and the incident may not open or reopen one
       * (GroupingOptions): a new episode would page its own on-call policies
       * for an incident that pages nobody. It stays on its own. A rule that
       * waits for more incidents counts it all the same: it waits with the
       * others, and joins the episode a live incident of the group opens.
       */
      if (options.mayOpenEpisode === false) {
        if (incidentsToOpenEpisode > 1) {
          await this.waitForEpisode(incident, groupingWaitKey);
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
          const recentlyResolvedEpisode: IncidentEpisode | null =
            await this.findRecentlyResolvedEpisode(
              incident.projectId!,
              rule.id!,
              groupingKeysToMatch,
              reopenCutoff,
              connectedServiceIds,
            );

          /*
           * Joined and reopened under the episode's membership lock, as one
           * step: IncidentEpisode:AutoResolve, which resolves an open episode whose
           * incidents are all resolved, never finds it reopened without this
           * incident in it - so it never resolves it again, and the incident with
           * it, seconds after the incident was created (EpisodeMembershipLock,
           * #13294). The incident goes in first, and the episode is reopened
           * only once it is in: an add that is refused
           * (addIncidentToEpisode) reopens nothing, so no episode is left
           * open without the incident that reopened it (#13596).
           */
          const reopenedEpisode: ReopenedEpisode | null =
            recentlyResolvedEpisode && recentlyResolvedEpisode.id
              ? await EpisodeMembershipLock.run({
                  kind: EpisodeMembershipLockKind.Incident,
                  episodeId: recentlyResolvedEpisode.id,
                  work: async (): Promise<ReopenedEpisode> => {
                    const episodeState: EpisodeOpenState =
                      await this.readEpisodeOpenState(
                        incident.projectId!,
                        recentlyResolvedEpisode.id!,
                      );

                    if (episodeState === EpisodeOpenState.Missing) {
                      return { state: episodeState, isPlacedByRule: false };
                    }

                    const isPlacedByRule: boolean =
                      await this.addIncidentToEpisode(
                        incident,
                        recentlyResolvedEpisode.id!,
                        IncidentEpisodeMemberAddedBy.Rule,
                        rule.id!,
                        postAfterRelease,
                      );

                    /*
                     * Still resolved: reopened for it, now that it is in it.
                     * Reopened another way since it was found: just joined.
                     */
                    if (
                      isPlacedByRule &&
                      episodeState === EpisodeOpenState.Resolved
                    ) {
                      await IncidentEpisodeService.reopenEpisode(
                        recentlyResolvedEpisode.id!,
                        undefined,
                        true,
                        EPISODE_REOPENED_BY_NEW_INCIDENT,
                      );
                    }

                    return {
                      state: episodeState,
                      isPlacedByRule: isPlacedByRule,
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
            /*
             * Its add was refused: the rule grouped it into none, and the
             * episode is left as it was - not reopened, nor raised
             * (#13596).
             */
            if (!reopenedEpisode.isPlacedByRule) {
              return { grouped: false };
            }

            // Update episode severity if incident has higher severity
            if (incident.incidentSeverityId) {
              await IncidentEpisodeService.updateEpisodeSeverity(
                recentlyResolvedEpisode.id,
                incident.incidentSeverityId,
                true, // onlyIfHigher
              );
            }

            return {
              grouped: true,
              episodeId: recentlyResolvedEpisode.id,
              isNewEpisode: false,
              wasReopened: reopenedEpisode.state === EpisodeOpenState.Resolved,
            };
          }
        }
      }

      /*
       * A rule that waits for more incidents opens the episode only once
       * enough of the group's are ongoing, this one among them
       * (GroupingRuleEpisodeWait). Until then this one waits too, on its
       * own, paging only its own on-call policies.
       */
      let incidentsWaiting: Array<Incident> = [];

      if (incidentsToOpenEpisode > 1) {
        incidentsWaiting = await this.findIncidentsWaitingForEpisode({
          incident: incident,
          groupingWaitKey: groupingWaitKey,
          timeWindowMinutes: timeWindowMinutes,
          connectedServiceIds: connectedServiceIds,
        });

        if (incidentsWaiting.length + 1 < incidentsToOpenEpisode) {
          await this.waitForEpisode(incident, groupingWaitKey);
          return { grouped: false, isWaitingForMore: true };
        }
      }

      /*
       * An episode opens with its group's first incident: the oldest one
       * that waited - its title, monitor and severity are the episode's -
       * or this one, when none did. In a project that allows an incident in
       * only one episode, it can be put in another between this read and
       * its add, which then skips it: the episode is named after, and as
       * severe as, the incidents that did join it
       * (nameEpisodeAfterIncidentsThatJoined, #13624). It stays open with
       * them, even when fewer joined than the rule waits for. The rule's
       * count was met when it looked, by incidents that are all still
       * ongoing - the ones put elsewhere are in another episode, not over.
       * Taking it out again would delete an episode that holds incidents,
       * as only one that holds none is taken out (#13596): its delete runs
       * its workflows and uses up its number, and the incidents in it would
       * have to leave it and wait again.
       */
      const openingIncident: Incident =
        incidentsWaiting[incidentsWaiting.length - 1] || incident;

      /*
       * Opened, and the incidents it opens with put in it, holding the
       * episode's membership lock (EpisodeMembershipLock) from before it
       * exists: its id is picked first. Its create's paging reads it under
       * the same lock (IncidentEpisodeService), so it never pages before
       * they are in it; nor do auto-acknowledge and auto-resolve inspect it
       * half populated. Should none of them join it - each put in another
       * episode meanwhile, in a project that allows an incident in only
       * one, or its add failing - it is taken out again before the lock is
       * given back: no empty episode is left, and none pages its on-call
       * policies for incidents it does not hold (#13596).
       */
      const newEpisodeId: ObjectID = ObjectID.generate();

      const openedEpisode: OpenedEpisode | null =
        await EpisodeMembershipLock.run({
          kind: EpisodeMembershipLockKind.Incident,
          episodeId: newEpisodeId,
          work: async (): Promise<OpenedEpisode | null> => {
            // Create new episode
            const newEpisode: IncidentEpisode | null =
              await this.createNewEpisode(
                openingIncident,
                rule,
                groupingKey,
                newEpisodeId,
              );

            if (!newEpisode || !newEpisode.id) {
              return null;
            }

            let added: NewEpisodeAdds;

            try {
              if (incidentsWaiting.length > 0) {
                // Every incident that waited, then this one.
                added = await this.addWaitingIncidentsToNewEpisode({
                  incident: incident,
                  incidentsWaiting: incidentsWaiting,
                  episodeId: newEpisode.id,
                  rule: rule,
                  postWorkspaceNotificationLater: postAfterRelease,
                });
              } else {
                // Add incident to new episode
                const isIncidentAdded: boolean =
                  await this.addIncidentToEpisode(
                    incident,
                    newEpisode.id,
                    IncidentEpisodeMemberAddedBy.Rule,
                    rule.id!,
                    postAfterRelease,
                  );

                added = {
                  isIncidentAdded: isIncidentAdded,
                  isAnyIncidentAdded: isIncidentAdded,
                  incidentsAdded: isIncidentAdded ? [incident] : [],
                };
              }
            } catch (error) {
              /*
               * The add failed, rather than being refused: the database,
               * say. The episode is taken out again all the same when no
               * incident is in it, before the lock is given back, so it
               * neither sits open empty nor pages its on-call policies.
               * Then the error goes on, and the incident's grouping logs it
               * (processIncident); a take-out that fails too is logged
               * where it is tried (takeOutEpisodeNoIncidentJoined).
               */
              await this.takeOutEpisodeNoIncidentJoined({
                projectId: incident.projectId!,
                episodeId: newEpisode.id,
              });

              throw error;
            }

            /*
             * Named after, and as severe as, the incidents that joined it,
             * before the lock is given back - so before its paging reads
             * it (#13624).
             */
            await this.nameEpisodeAfterIncidentsThatJoined({
              episodeId: newEpisode.id,
              rule: rule,
              openingIncident: openingIncident,
              incidentsAdded: added.incidentsAdded,
            });

            return {
              ...added,
              episode: newEpisode,
              isTakenOut:
                !added.isAnyIncidentAdded &&
                (await this.takeOutEpisodeNoIncidentJoined({
                  projectId: incident.projectId!,
                  episodeId: newEpisode.id,
                })),
            };
          },
        });

      if (openedEpisode && openedEpisode.episode.id) {
        /*
         * No incident joined it, and it was taken out again; or this one's
         * add was refused, and the episode was kept: it holds the incidents
         * that waited, or this one, put in it by hand meanwhile. Either way
         * this one stays where it is, grouped into none (#13596).
         */
        if (openedEpisode.isTakenOut || !openedEpisode.isIncidentAdded) {
          return { grouped: false };
        }

        return {
          grouped: true,
          episodeId: openedEpisode.episode.id,
          isNewEpisode: true,
        };
      }

      /*
       * The episode could not be opened. For a rule that waits, this
       * incident waits with the others, so the next one of the group counts
       * it and opens the episode with it.
       */
      if (incidentsToOpenEpisode > 1) {
        await this.waitForEpisode(incident, groupingWaitKey);
        return { grouped: false, isWaitingForMore: true };
      }

      return { grouped: false };
    } finally {
      // Release mutex
      if (mutex) {
        try {
          logger.debug(
            `Releasing mutex for grouping key: ${mutexKey} for incident ${incident.id}`,
            { projectId: incident.projectId?.toString() } as LogAttributes,
          );
          await Semaphore.release(mutex);
          logger.debug(
            `Released mutex for grouping key: ${mutexKey} for incident ${incident.id}`,
            { projectId: incident.projectId?.toString() } as LogAttributes,
          );
        } catch (err) {
          logger.error(
            `Error releasing mutex for grouping key: ${mutexKey}: ${err}`,
            { projectId: incident.projectId?.toString() } as LogAttributes,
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
    incident: Incident,
    rule: IncidentGroupingRule,
    services: RecordServices | null = null,
  ): Promise<string> {
    const parts: Array<string> = [];

    // Group by monitor - only if explicitly enabled
    if (
      rule.groupByMonitor &&
      incident.monitors &&
      incident.monitors.length > 0
    ) {
      // Use the first monitor for grouping key
      const firstMonitor: Monitor | undefined = incident.monitors[0];
      if (firstMonitor && firstMonitor.id) {
        parts.push(`monitor:${firstMonitor.id.toString()}`);
      }
    }

    // Group by severity - only if explicitly enabled
    if (rule.groupBySeverity && incident.incidentSeverityId) {
      parts.push(`severity:${incident.incidentSeverityId.toString()}`);
    }

    // Group by incident title - only if explicitly enabled
    if (rule.groupByIncidentTitle && incident.title) {
      parts.push(EpisodeGroupingKey.getTitlePart(incident.title));
    }

    // Group by incident labels (exact set match) - only if explicitly enabled
    if (rule.groupByIncidentLabels && incident.id) {
      const incidentLabels: Array<Label> =
        await this.getIncidentLabels(incident);
      const sortedLabelIds: Array<string> = incidentLabels
        .map((l: Label) => {
          return l.id?.toString() || "";
        })
        .filter((id: string) => {
          return id.length > 0;
        })
        .sort();
      parts.push(`incidentLabels:${sortedLabelIds.join(",")}`);
    }

    /*
     * Group by monitor labels (exact set match) - only if explicitly enabled
     * Incidents can be associated with multiple monitors; we union and dedupe labels across all of them.
     */
    if (
      rule.groupByMonitorLabels &&
      incident.monitors &&
      incident.monitors.length > 0
    ) {
      const monitorLabelIdSet: Set<string> = new Set<string>();
      for (const incidentMonitor of incident.monitors) {
        if (!incidentMonitor || !incidentMonitor.id) {
          continue;
        }
        const monitorLabels: Array<Label> = await this.getMonitorLabels(
          incidentMonitor.id,
        );
        for (const label of monitorLabels) {
          const labelIdStr: string = label.id?.toString() || "";
          if (labelIdStr.length > 0) {
            monitorLabelIdSet.add(labelIdStr);
          }
        }
      }
      const sortedLabelIds: Array<string> =
        Array.from(monitorLabelIdSet).sort();
      parts.push(`monitorLabels:${sortedLabelIds.join(",")}`);
    }

    /*
     * Group by connected services - only if explicitly enabled. An incident
     * on a service shares its part with every other; one on no service is
     * grouped by its first monitor (ConnectedServices.getGroupingKeyPart).
     */
    if (rule.groupByConnectedServices) {
      parts.push(
        ConnectedServices.getGroupingKeyPart({
          services: services,
          monitorId: incident.monitors?.[0]?.id,
          groupsByMonitor: Boolean(rule.groupByMonitor),
        }),
      );
    }

    if (rule.groupByAffectedResource) {
      parts.push(
        await AffectedResourceGroupingKey.getKeyPartForIncident({
          incident: incident,
          groupsByMonitor: Boolean(rule.groupByMonitor),
        }),
      );
    }

    // If no group by options are enabled, all matching incidents go into a single episode
    return parts.join("|") || "default";
  }

  /*
   * The services the incident is on and those connected to them on the
   * Service Map, for a rule that groups by connected services; null for any
   * other rule. A read that fails is logged and leaves the incident on no
   * service: it is grouped by its monitor rather than not at all.
   */
  @CaptureSpan()
  private async readConnectedServices(
    incident: Incident,
    rule: IncidentGroupingRule,
  ): Promise<RecordServices | null> {
    if (!rule.groupByConnectedServices || !incident.id || !incident.projectId) {
      return null;
    }

    try {
      return await ConnectedServices.readForIncident({
        projectId: incident.projectId,
        incidentId: incident.id,
      });
    } catch (error) {
      logger.error(
        `Error reading the connected services of incident ${incident.id.toString()}; grouping it by its monitor: ${error}`,
        { projectId: incident.projectId.toString() } as LogAttributes,
      );

      return {
        serviceIds: new Set<string>(),
        connectedServiceIds: new Set<string>(),
      };
    }
  }

  /*
   * Of the rule's episodes found for the incident's group, the most
   * recently active first, the first that holds an incident on a service
   * connected to the incident's (ConnectedServices). Null when none does.
   */
  @CaptureSpan()
  private async findConnectedEpisode(
    projectId: ObjectID,
    episodes: Array<IncidentEpisode>,
    connectedServiceIds: Set<string>,
  ): Promise<IncidentEpisode | null> {
    const episodeIds: Array<ObjectID> = episodes
      .map((episode: IncidentEpisode): ObjectID | undefined => {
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
        servicesByEpisode:
          await ConnectedServices.readServicesOfIncidentEpisodes({
            projectId: projectId,
            episodeIds: episodeIds,
          }),
        connectedServiceIds: connectedServiceIds,
      });

    if (!connectedEpisodeId) {
      return null;
    }

    return (
      episodes.find((episode: IncidentEpisode): boolean => {
        return episode.id?.toString() === connectedEpisodeId.toString();
      }) || null
    );
  }

  @CaptureSpan()
  private async getIncidentLabels(incident: Incident): Promise<Array<Label>> {
    // If labels are already loaded on the incident, use them
    if (incident.labels && Array.isArray(incident.labels)) {
      return incident.labels;
    }

    if (!incident.id) {
      return [];
    }

    // Re-load incident with labels
    const reloadedIncident: Incident | null = await IncidentService.findOneById(
      {
        id: incident.id,
        select: {
          labels: {
            _id: true,
          },
        },
        props: {
          isRoot: true,
        },
      },
    );

    return reloadedIncident?.labels || [];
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
  ): Promise<IncidentEpisode | null> {
    /*
     * Find active episode with matching rule and any of the grouping keys
     * the group's episodes are stored with (getGroupingKeysToMatch)
     * Active episodes have resolvedAt = null (not yet resolved)
     * If time window is enabled, also filter by lastIncidentAddedAt
     * If time window is disabled (timeWindowCutoff is null), find any matching active episode
     */
    interface EpisodeQueryType {
      projectId: ObjectID;
      incidentGroupingRuleId: ObjectID;
      groupingKey: ReturnType<typeof QueryHelper.any>;
      resolvedAt: null;
      lastIncidentAddedAt?: ReturnType<typeof QueryHelper.greaterThanEqualTo>;
    }

    const query: EpisodeQueryType = {
      projectId: projectId,
      incidentGroupingRuleId: ruleId,
      groupingKey: QueryHelper.any(groupingKeys),
      resolvedAt: null, // Only find active (non-resolved) episodes
    };

    // Only add time window filter if enabled
    if (timeWindowCutoff) {
      query.lastIncidentAddedAt =
        QueryHelper.greaterThanEqualTo(timeWindowCutoff);
    }

    /*
     * Grouping by connected services: every incident of the rule on a
     * service shares the key, so the open episodes found are compared by the
     * services of their incidents.
     */
    if (connectedServiceIds) {
      const episodes: Array<IncidentEpisode> =
        await IncidentEpisodeService.findBy({
          query: query as any,
          sort: {
            lastIncidentAddedAt: SortOrder.Descending,
          },
          select: {
            _id: true,
            lastIncidentAddedAt: true,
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

    const episode: IncidentEpisode | null =
      await IncidentEpisodeService.findOneBy({
        query: query as any,
        sort: {
          lastIncidentAddedAt: SortOrder.Descending,
        },
        select: {
          _id: true,
          lastIncidentAddedAt: true,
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
    const episode: IncidentEpisode | null =
      await IncidentEpisodeService.findOneBy({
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
  ): Promise<IncidentEpisode | null> {
    /*
     * Grouping by connected services: the recently resolved episodes found
     * are compared by the services of their incidents, the most recently
     * resolved first.
     */
    if (connectedServiceIds) {
      const episodes: Array<IncidentEpisode> =
        await IncidentEpisodeService.findBy({
          query: {
            projectId: projectId,
            incidentGroupingRuleId: ruleId,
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
    const episode: IncidentEpisode | null =
      await IncidentEpisodeService.findOneBy({
        query: {
          projectId: projectId,
          incidentGroupingRuleId: ruleId,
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
   * The incidents waiting in the incident's group for the rule to open its
   * episode (GroupingRuleEpisodeWait), newest first: marked with the group,
   * in no episode, still ongoing - in a state that does not count as
   * resolved (Common/Utils/ResolvedState) - and, with the rule's time window
   * on, the run of them that arrived close together. At most as many as an
   * episode can open with, besides the incident itself. Read as root, with
   * what the episode is opened with when the oldest of them opens it.
   */
  @CaptureSpan()
  private async findIncidentsWaitingForEpisode(data: {
    incident: Incident;
    groupingWaitKey: string;
    timeWindowMinutes: number | null;
    /*
     * Grouping by connected services: only the incidents waiting on a
     * service connected to the incident's wait with it.
     */
    connectedServiceIds?: Set<string> | undefined;
  }): Promise<Array<Incident>> {
    const projectId: ObjectID = data.incident.projectId!;

    const unresolvedStateIds: Array<ObjectID> =
      await IncidentStateService.getUnresolvedIncidentStateIds(projectId);

    if (unresolvedStateIds.length === 0) {
      return [];
    }

    const incidentsWaiting: Array<Incident> = await IncidentService.findBy({
      query: {
        projectId: projectId,
        groupingWaitKey: data.groupingWaitKey,
        incidentEpisodeId: QueryHelper.isNull(),
        currentIncidentStateId: QueryHelper.any(unresolvedStateIds),
        _id: QueryHelper.notEquals(data.incident.id!),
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
        incidentSeverityId: true,
        incidentSeverity: {
          name: true,
        },
        monitors: {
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

    let connectedIncidentsWaiting: Array<Incident> = incidentsWaiting;

    if (data.connectedServiceIds && incidentsWaiting.length > 0) {
      const servicesByIncident: Map<
        string,
        Set<string>
      > = await ConnectedServices.readServicesOfIncidents({
        projectId: projectId,
        incidentIds: incidentsWaiting
          .map((waiting: Incident): ObjectID | undefined => {
            return waiting.id || undefined;
          })
          .filter((id: ObjectID | undefined): id is ObjectID => {
            return Boolean(id);
          }),
      });

      connectedIncidentsWaiting = incidentsWaiting.filter(
        (waiting: Incident): boolean => {
          return ConnectedServices.intersects(
            servicesByIncident.get(ConnectedServices.key(waiting.id)),
            data.connectedServiceIds,
          );
        },
      );
    }

    return getRecordsArrivedTogether({
      waiting: connectedIncidentsWaiting,
      timeWindowMinutes: data.timeWindowMinutes,
      now: OneUptimeDate.getCurrentDate(),
    });
  }

  /*
   * The incident waits in its group for more (GroupingRuleEpisodeWait), or
   * stops waiting (null): the mark the next incident of the group finds it
   * by. Bookkeeping, not an edit of the incident: no hooks, no updatedAt.
   */
  @CaptureSpan()
  private async waitForEpisode(
    incident: Incident,
    groupingWaitKey: string | null,
  ): Promise<void> {
    await IncidentService.updateColumnsByIdWithoutHooks({
      id: incident.id!,
      data: {
        groupingWaitKey: groupingWaitKey,
      },
      skipUpdateDateColumn: true,
    });
  }

  /*
   * The episode a rule opened once enough incidents of the group were
   * ongoing: every one that waited, oldest first, then the incident that
   * arrived last - added together, so the episode is counted, raised to its
   * most severe incident and told what joined it once
   * (IncidentEpisodeMemberService.addIncidentsGroupedByRule). The ones added
   * wait no more. Says whether the incident that arrived last was added -
   * not when it could not be: in the episode already, or in another one in
   * a project that allows an incident in only one, and the rule did not
   * group it - whether any incident was, so that an episode none joined is
   * taken out again (#13596), and which were, in the order they were added,
   * so that it is named after the first of them (#13624).
   */
  @CaptureSpan()
  private async addWaitingIncidentsToNewEpisode(data: {
    incident: Incident;
    incidentsWaiting: Array<Incident>;
    episodeId: ObjectID;
    rule: IncidentGroupingRule;
    // The feed entry's post, sent once the group's lock is given back.
    postWorkspaceNotificationLater?: FeedPostLater | undefined;
  }): Promise<NewEpisodeAdds> {
    const incidentsWaitingOldestFirst: Array<Incident> = [
      ...data.incidentsWaiting,
    ].reverse();

    const addedIncidentIds: Array<ObjectID> =
      await IncidentEpisodeMemberService.addIncidentsGroupedByRule({
        projectId: data.incident.projectId!,
        incidentEpisodeId: data.episodeId,
        incidentIds: [
          ...incidentsWaitingOldestFirst.map((waiting: Incident): ObjectID => {
            return waiting.id!;
          }),
          data.incident.id!,
        ],
        matchedRuleId: data.rule.id!,
        postWorkspaceNotificationLater: data.postWorkspaceNotificationLater,
      });

    const added: Set<string> = new Set<string>(
      addedIncidentIds.map((id: ObjectID): string => {
        return id.toString();
      }),
    );

    for (const waiting of incidentsWaitingOldestFirst) {
      if (!waiting.id || !added.has(waiting.id.toString())) {
        continue;
      }

      try {
        await this.waitForEpisode(waiting, null);
      } catch (error) {
        logger.error(
          `Error clearing the grouping wait of incident ${waiting.id.toString()}, now in episode ${data.episodeId.toString()}: ${error}`,
          { projectId: data.incident.projectId?.toString() } as LogAttributes,
        );
      }
    }

    return {
      isIncidentAdded: added.has(data.incident.id!.toString()),
      isAnyIncidentAdded: added.size > 0,
      incidentsAdded: [...incidentsWaitingOldestFirst, data.incident].filter(
        (candidate: Incident): boolean => {
          return Boolean(candidate.id) && added.has(candidate.id!.toString());
        },
      ),
    };
  }

  /*
   * AN EPISODE THE RULE OPENED THAT NO INCIDENT JOINED IS TAKEN OUT AGAIN
   * (#13596). Each incident it was opened with was refused
   * (addIncidentToEpisode) - put in another episode between grouping's
   * check for one that holds it and its add, in a project that allows an
   * incident in only one - or its add failed. Left, the episode would sit
   * open with no incident in it, and its on-call policies would page for
   * incidents it does not hold. Called holding its membership lock, which
   * its create's paging reads it under (IncidentEpisodeService), so it is
   * gone before it can page. One that holds an incident after all - put in
   * it by a person, an API key or a workflow meanwhile - is kept. True when
   * it was taken out. One that cannot be is logged, and stays. Never throws.
   */
  @CaptureSpan()
  private async takeOutEpisodeNoIncidentJoined(data: {
    projectId: ObjectID;
    episodeId: ObjectID;
  }): Promise<boolean> {
    const logAttributes: LogAttributes = {
      projectId: data.projectId.toString(),
      incidentEpisodeId: data.episodeId.toString(),
    };

    try {
      const member: IncidentEpisodeMember | null =
        await IncidentEpisodeMemberService.findOneBy({
          query: {
            projectId: data.projectId,
            incidentEpisodeId: data.episodeId,
          },
          select: {
            _id: true,
          },
          props: {
            isRoot: true,
          },
        });

      if (member) {
        return false;
      }

      await IncidentEpisodeService.deleteOneById({
        id: data.episodeId,
        props: {
          isRoot: true,
        },
      });

      logger.debug(
        `Episode ${data.episodeId.toString()} was opened for incidents that each went into another episode meanwhile: no incident joined it, so it was taken out again`,
        logAttributes,
      );

      return true;
    } catch (error) {
      logger.error(
        `Error taking out episode ${data.episodeId.toString()}, which no incident joined: ${error}`,
        logAttributes,
      );

      return false;
    }
  }

  /*
   * AN EPISODE A RULE OPENED IS NAMED AFTER, AND AS SEVERE AS, THE INCIDENTS
   * THAT JOINED IT (#13624). It is opened with the oldest incident that
   * waited for it: its title and description, the templates they are
   * written again from as incidents join, and its severity are that
   * incident's (createNewEpisode). In a project that allows an incident in
   * only one episode, that incident can be put in another between the
   * rule's read of the incidents that waited and its add, which then skips
   * it (IncidentEpisodeMemberService.addIncidentsGroupedByRule). Left so,
   * the episode would be named after an incident it does not hold, and stay
   * as severe as it: the adds only ever raise its severity. So it is written
   * again as if the first incident that joined had opened it - its title
   * and description at the count its adds left it at, as
   * countIncidentsAdded writes them - and its severity is the most severe of
   * the incidents it holds: those the rule added, raised to once by their
   * add (addIncidentsGroupedByRule), and any added on its own meanwhile,
   * which its own create raised it to (#13623). It is set as the severity
   * the episode starts at, not announced as a change. Only what differs is
   * written, so an episode
   * the first that joined names the same (a rule that groups by title, say)
   * keeps its name. Once templated texts are written, they are rendered again
   * at the count the episode holds then (refreshEpisodeTextsForCount,
   * #13665). Once a severity is written, the episode is raised again
   * to the incidents it holds (raiseEpisodeToIncidentsItHolds, #13647).
   * Called holding its membership lock, which its create's paging reads it
   * under (IncidentEpisodeService), so it never pages as the incident it
   * does not hold. Nothing changes when the incident it was opened with
   * joined it, nor when none did (takeOutEpisodeNoIncidentJoined). Never
   * throws: one that cannot be written again is logged, and keeps the name
   * and severity it was opened with.
   */
  @CaptureSpan()
  private async nameEpisodeAfterIncidentsThatJoined(data: {
    episodeId: ObjectID;
    rule: IncidentGroupingRule;
    openingIncident: Incident;
    // As they were added: the first is the oldest that joined.
    incidentsAdded: Array<Incident>;
  }): Promise<void> {
    const firstIncidentAdded: Incident | undefined = data.incidentsAdded[0];

    if (
      !firstIncidentAdded ||
      firstIncidentAdded.id?.toString() === data.openingIncident.id?.toString()
    ) {
      return;
    }

    const logAttributes: LogAttributes = {
      projectId: firstIncidentAdded.projectId?.toString(),
      incidentEpisodeId: data.episodeId.toString(),
    };

    // Whether templated texts were written (refreshEpisodeTextsForCount).
    let isTemplatedTextWritten: boolean = false;
    // Whether its severity was written (raiseEpisodeToIncidentsItHolds).
    let isSeverityWritten: boolean = false;

    try {
      const episode: IncidentEpisode | null =
        await IncidentEpisodeService.findOneById({
          id: data.episodeId,
          select: {
            title: true,
            description: true,
            titleTemplate: true,
            descriptionTemplate: true,
            incidentSeverityId: true,
            incidentCount: true,
          },
          props: {
            isRoot: true,
          },
        });

      // Deleted meanwhile: nothing is left to name.
      if (!episode) {
        return;
      }

      /*
       * At its count as its adds left it - as many as joined, should their
       * count not have been written.
       */
      const texts: EpisodeTexts = this.getEpisodeTexts({
        incident: firstIncidentAdded,
        rule: data.rule,
        incidentCount: episode.incidentCount || data.incidentsAdded.length,
      });

      /*
       * As severe as the incidents it holds: the ones the rule added, and
       * any put in it on its own meanwhile - by a person or a workflow -
       * whose own add raised it to theirs (#13623). Not the incident it was
       * opened with, which is not in it.
       */
      const incidentSeverityId: ObjectID | null =
        await this.getMostSevereSeverityOfIncidentsIn({
          projectId: firstIncidentAdded.projectId!,
          episodeId: data.episodeId,
        });

      const changes: QueryDeepPartialEntity<IncidentEpisode> = {};

      if (episode.title !== texts.title) {
        changes.title = texts.title;
      }

      // The rule writes a description only from a template of its own.
      if (
        data.rule.episodeDescriptionTemplate &&
        (episode.description || undefined) !== texts.description
      ) {
        changes.description = texts.description || null;
      }

      if (
        texts.titleTemplate !== undefined &&
        episode.titleTemplate !== texts.titleTemplate
      ) {
        changes.titleTemplate = texts.titleTemplate;
      }

      if (
        texts.descriptionTemplate !== undefined &&
        episode.descriptionTemplate !== texts.descriptionTemplate
      ) {
        changes.descriptionTemplate = texts.descriptionTemplate;
      }

      if (
        incidentSeverityId &&
        episode.incidentSeverityId?.toString() !== incidentSeverityId.toString()
      ) {
        changes.incidentSeverityId = incidentSeverityId;
      }

      if (Object.keys(changes).length === 0) {
        return;
      }

      await IncidentEpisodeService.updateOneById({
        id: data.episodeId,
        data: changes,
        props: {
          isRoot: true,
        },
      });

      isTemplatedTextWritten = Boolean(
        (texts.titleTemplate !== undefined &&
          (changes.title !== undefined ||
            changes.titleTemplate !== undefined)) ||
          (texts.descriptionTemplate !== undefined &&
            (changes.description !== undefined ||
              changes.descriptionTemplate !== undefined)),
      );
      isSeverityWritten = Boolean(changes.incidentSeverityId);

      logger.debug(
        `Episode ${data.episodeId.toString()} was opened with incident ${data.openingIncident.id?.toString()}, which went into another episode meanwhile: named after incident ${firstIncidentAdded.id?.toString()}, and as severe as the incidents that joined it`,
        logAttributes,
      );
    } catch (error) {
      logger.error(
        `Error naming episode ${data.episodeId.toString()} after the incidents that joined it, rather than incident ${data.openingIncident.id?.toString()}, which went into another episode: ${error}`,
        logAttributes,
      );
    }

    if (isTemplatedTextWritten) {
      await this.refreshEpisodeTextsForCount({
        projectId: firstIncidentAdded.projectId!,
        episodeId: data.episodeId,
      });
    }

    if (isSeverityWritten) {
      await this.raiseEpisodeToIncidentsItHolds({
        projectId: firstIncidentAdded.projectId!,
        episodeId: data.episodeId,
      });
    }
  }

  /*
   * A NEW EPISODE WHOSE TEMPLATED TITLE OR DESCRIPTION ITS RENAME WROTE IS
   * RENDERED AGAIN AT THE COUNT IT HOLDS THEN (#13665). The rename reads the
   * episode's count, renders the title and description from the first joined
   * incident's templates at that count, and writes them through
   * updateOneById. An incident put in the episode on its own in between -
   * through the API or a workflow - incremented the count and wrote the title
   * from the opening incident's template, which the rename then overwrote
   * with the stale count it had read. Once the rename's write is in,
   * syncTextsToIncidentCount re-renders any stale title or description from
   * the new templates at whatever count the episode holds then,
   * compare-and-set on the count and templates so concurrent joins settle
   * accurately. Still holding the membership lock, so before the episode's
   * paging reads it. Never throws: one that fails is logged.
   */
  @CaptureSpan()
  private async refreshEpisodeTextsForCount(data: {
    projectId: ObjectID;
    episodeId: ObjectID;
  }): Promise<void> {
    try {
      await IncidentEpisodeService.syncTextsToIncidentCount(data.episodeId);
    } catch (error) {
      logger.error(
        `Error refreshing title and description of episode ${data.episodeId.toString()} for its incident count, once it was named after the incidents that joined it: ${error}`,
        {
          projectId: data.projectId.toString(),
          incidentEpisodeId: data.episodeId.toString(),
        } as LogAttributes,
      );
    }
  }

  /*
   * A NEW EPISODE WHOSE SEVERITY ITS RENAME WROTE IS RAISED AGAIN TO THE
   * INCIDENTS IT HOLDS (#13647). The rename reads the incidents the episode
   * holds, then writes the most severe of their severities
   * (nameEpisodeAfterIncidentsThatJoined), often lower than the one it was
   * opened with. An incident put in it on its own once they were read - by a
   * person or a workflow - is not among them, and its own raise compared
   * with the severity the rename then replaced: it found the episode as
   * severe as itself and wrote nothing, or was written over. Holding the
   * rename's write to what it read would not help: an incident's raise that
   * wrote nothing leaves nothing to compare. So once the rename's write is
   * in, the episode is raised to the most severe of the incidents it holds
   * then: every incident whose raise compared with the severity replaced is
   * in it by that read. Only where that is the more severe, and held to what
   * it compared with (IncidentEpisodeService.updateEpisodeSeverity), so an
   * incident's own raise at the same moment writes it once - with its
   * "Episode severity changed" entry, as any raise. Still holding the
   * membership lock, so before the episode's paging reads it. Never throws:
   * one that fails is logged.
   */
  @CaptureSpan()
  private async raiseEpisodeToIncidentsItHolds(data: {
    projectId: ObjectID;
    episodeId: ObjectID;
  }): Promise<void> {
    try {
      const incidentSeverityId: ObjectID | null =
        await this.getMostSevereSeverityOfIncidentsIn({
          projectId: data.projectId,
          episodeId: data.episodeId,
        });

      if (!incidentSeverityId) {
        return;
      }

      await IncidentEpisodeService.updateEpisodeSeverity(
        data.episodeId,
        incidentSeverityId,
        true, // onlyIfHigher
      );
    } catch (error) {
      logger.error(
        `Error raising episode ${data.episodeId.toString()} to the incidents it holds, once it was named after the incidents that joined it: ${error}`,
        {
          projectId: data.projectId.toString(),
          incidentEpisodeId: data.episodeId.toString(),
        } as LogAttributes,
      );
    }
  }

  /*
   * The most severe of the severities of the incidents an episode holds, as
   * its member rows say: every add raises an episode's severity to its
   * incident's when that is the more severe - a grouping rule's, Add
   * Incidents', and a member created on its own (IncidentEpisodeMemberService,
   * #13623) - so this is the severity an episode holding them has. Null when
   * none is known.
   */
  @CaptureSpan()
  private async getMostSevereSeverityOfIncidentsIn(data: {
    projectId: ObjectID;
    episodeId: ObjectID;
  }): Promise<ObjectID | null> {
    const incidentIds: Array<ObjectID> =
      await IncidentEpisodeMemberService.getIncidentsInEpisode(data.episodeId);

    if (incidentIds.length === 0) {
      return null;
    }

    const incidents: Array<Incident> = await IncidentService.findBy({
      query: {
        _id: QueryHelper.any(incidentIds),
        projectId: data.projectId,
      },
      select: {
        incidentSeverityId: true,
      },
      limit: incidentIds.length,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    return await IncidentEpisodeMemberService.getMostSevereSeverityId(
      incidents
        .map((incident: Incident): ObjectID | undefined => {
          return incident.incidentSeverityId;
        })
        .filter((id: ObjectID | undefined): id is ObjectID => {
          return Boolean(id);
        }),
    );
  }

  /*
   * THE EPISODE A RULE OPENS FOR AN INCIDENT, AS IT IS CREATED - READ ONLY
   * (#12124): its title and description from the rule's templates, with the
   * incident's count of 1 - the title held to the length a title holds - and
   * the incident's severity. What createNewEpisode starts from, and what
   * "When this goes down" and Setup health (WhoIsToldService) match the
   * episode's on-call rules on, as its create's chain matches them. The
   * rule's episode labels and on-call policies are the episode's too, kept
   * to the project's own as createNewEpisode copies them. Nothing is
   * created.
   */
  public planNewEpisode(data: {
    incident: Incident;
    rule: IncidentGroupingRule;
  }): IncidentEpisode {
    const texts: EpisodeTexts = this.getEpisodeTexts({
      incident: data.incident,
      rule: data.rule,
      incidentCount: 1, // Initial incident count
    });

    const episode: IncidentEpisode = new IncidentEpisode();
    episode.projectId = data.incident.projectId!;
    episode.title = texts.title;

    if (texts.description) {
      episode.description = texts.description;
    }

    // Its severity is the incident's.
    if (data.incident.incidentSeverityId) {
      episode.incidentSeverityId = data.incident.incidentSeverityId;
    }

    return episode;
  }

  @CaptureSpan()
  private async createNewEpisode(
    incident: Incident,
    rule: IncidentGroupingRule,
    groupingKey: string,
    /*
     * Its id, picked before it exists, so the rule holds its membership
     * lock as it is opened and filled (groupIncidentWithRule, #13596).
     */
    episodeId?: ObjectID | undefined,
  ): Promise<IncidentEpisode | null> {
    // Its title, description and severity, as planNewEpisode works them out.
    const newEpisode: IncidentEpisode = this.planNewEpisode({
      incident: incident,
      rule: rule,
    });

    if (episodeId) {
      newEpisode.id = episodeId;
    }

    /*
     * The templates it keeps, to write its title and description again as
     * incidents join (IncidentEpisodeService.countIncidentsAdded): the
     * rule's, with the incident's values filled in and {{incidentCount}}
     * left to fill.
     */
    const texts: EpisodeTexts = this.getEpisodeTexts({
      incident: incident,
      rule: rule,
      incidentCount: 1, // Initial incident count
    });

    if (texts.titleTemplate !== undefined) {
      newEpisode.titleTemplate = texts.titleTemplate;
    }
    if (texts.descriptionTemplate !== undefined) {
      newEpisode.descriptionTemplate = texts.descriptionTemplate;
    }
    newEpisode.incidentGroupingRuleId = rule.id!;
    newEpisode.groupingKey = this.getGroupingKeyToStore(
      incident,
      rule,
      groupingKey,
    );
    newEpisode.isManuallyCreated = false;
    newEpisode.lastIncidentAddedAt = OneUptimeDate.getCurrentDate();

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
          projectId: incident.projectId!,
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
      projectId: incident.projectId?.toString(),
    };
    const ruleDescription: string = `grouping rule ${rule.name || rule.id?.toString() || ""}`;

    const onCallDutyPolicies: Array<OnCallDutyPolicy> =
      await RuleRecordScope.keepRecordsInProject({
        projectId: incident.projectId!,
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
        projectId: incident.projectId!,
        records: rule.episodeLabels,
        modelType: Label,
        description: `episode labels of ${ruleDescription}`,
        logAttributes: ruleLogAttributes,
      });

    if (episodeLabels.length > 0) {
      newEpisode.labels = episodeLabels;
    }

    /*
     * What the rule gives the episode beyond its row - its Episode Owners,
     * its member role assignments and the "Episode Created by grouping
     * rule" entry - is handed over with its create (#12693). The episode's
     * own first steps add them, in this server or in its follow-up job when
     * this server stops right after the create (RecordCreatedFollowUp).
     * Added once the create had returned, a stop then lost them for good.
     * The owners, told they were added as any owner is, are in before its
     * owner and notification rules run (GroupingRuleEpisodeOwners).
     */
    const owners: OwnersToAssign =
      await GroupingRuleEpisodeOwners.getOwnersToHandOver({
        projectId: incident.projectId!,
        users: rule.episodeOwnerUsers,
        teams: rule.episodeOwnerTeams,
        ruleName: rule.name || rule.id?.toString(),
      });

    const createBy: CreateBy<IncidentEpisode> = {
      data: newEpisode,
      miscDataProps: {
        ...HandedOverOwners.toMiscDataProps({
          userIds: owners.userIds,
          teamIds: owners.teamIds,
        }),
        ...GroupingRuleEpisodeAdditionsUtil.toMiscDataProps({
          memberRoles: GroupingRuleEpisodeAdditionsUtil.memberRolesOf(
            rule.episodeMemberRoleAssignments,
          ),
          createdEntry: this.getCreatedByRuleEntry(incident, rule, groupingKey),
        }),
      },
      props: {
        isRoot: true,
      },
    };

    try {
      return await IncidentEpisodeService.create(createBy);
    } catch (error) {
      logger.error(
        `Error creating new episode for incident ${incident.id?.toString()} by grouping rule ${rule.id?.toString()}: ${error}`,
        {
          projectId: incident.projectId?.toString(),
        } as LogAttributes,
      );

      await this.announceEpisodeNotOpened({
        incident: incident,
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
    incident: Incident,
    rule: IncidentGroupingRule,
    groupingKey: string,
  ): GroupingRuleEpisodeCreatedEntry {
    const groupByParts: Array<string> = [];

    if (rule.groupByMonitor) {
      groupByParts.push("Monitor");
    }
    if (rule.groupBySeverity) {
      groupByParts.push("Severity");
    }
    if (rule.groupByIncidentTitle) {
      groupByParts.push("Incident Title");
    }
    if (rule.groupByIncidentLabels) {
      groupByParts.push("Incident Labels");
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

    const groupByDescription: string =
      groupByParts.length > 0
        ? `Grouping by: ${groupByParts.join(", ")}`
        : "Grouping all matching incidents together";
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
    moreInfo += mdText`**Grouping Key:** ${this.getGroupingKeyToShow(incident, rule, groupingKey)}\n\n`;
    moreInfo += mdText`**${groupByDescription}**`;

    if (rule.enableTimeWindow && rule.timeWindowMinutes) {
      moreInfo += mdText`\n\n**Time Window:** ${rule.timeWindowMinutes} minutes`;
    }

    const incidentsToOpenEpisode: number = getRecordsToOpenEpisode({
      enabled: rule.enableMinimumIncidentCount,
      count: rule.minimumIncidentCount,
    });

    if (incidentsToOpenEpisode > 1) {
      moreInfo += mdText`\n\n**Opened once:** ${incidentsToOpenEpisode} matching incidents were ongoing`;
    }

    return {
      feedInfoInMarkdown:
        mdText`**Episode Created** by grouping rule **${rule.name || "Unnamed Rule"}**`.toString(),
      moreInformationInMarkdown: moreInfo,
    };
  }

  /*
   * The incident's feed says its rule could not open an episode for it, and
   * why (GroupingRuleEpisodeNotOpened): a failure here was only logged,
   * and a rule that opened no episode looked like one that worked (#12125).
   * Never throws: the incident is grouped, or left alone, as before.
   */
  private async announceEpisodeNotOpened(data: {
    incident: Incident;
    rule: IncidentGroupingRule;
    error: unknown;
  }): Promise<void> {
    try {
      if (!data.incident.id || !data.incident.projectId) {
        return;
      }

      await IncidentFeedService.createIncidentFeedItem({
        incidentId: data.incident.id,
        projectId: data.incident.projectId,
        incidentFeedEventType: IncidentFeedEventType.EpisodeNotOpened,
        displayColor: Red500,
        feedInfoInMarkdown: getEpisodeNotOpenedFeedMarkdown({
          recordNoun: "incident",
          ruleName: data.rule.name,
          error: data.error,
        }),
      });
    } catch (feedError) {
      logger.error(
        `Error recording that grouping rule ${data.rule.id?.toString()} opened no episode for incident ${data.incident.id?.toString()}: ${feedError}`,
        { projectId: data.incident.projectId?.toString() } as LogAttributes,
      );
    }
  }

  /*
   * What the episode's title and description templates are filled with, from
   * the incident that opens it.
   *
   * A private incident is seen only by its owners and the project's owners
   * and admins (IncidentPrivacyFilter), and the episode it opens is not
   * private: whoever can see the episode reads its title and description - in
   * the dashboard, in its Slack / Microsoft Teams channels and in every
   * notification about it. So a private incident's title and description
   * never go into the episode: both read "Private incident", in the title and
   * description written now and in the templates stored to write them again
   * as incidents join - as IncidentAlertService and
   * IncidentEpisodeMemberService leave a private incident's title out of
   * entries others read. Its monitor's name and its severity are the
   * project's, not the incident's, and are used as for any incident.
   *
   * The episode is not made private instead: it gathers every incident the
   * rule matches, and the first one to arrive should not decide who sees the
   * rest - nor would it keep the title from the rule's owners and on-call,
   * who need not be able to see the incident.
   */
  private getEpisodeTemplateValues(incident: Incident): EpisodeTemplateValues {
    const isPrivate: boolean = incident.isPrivate === true;

    return {
      incidentTitle: isPrivate
        ? PRIVATE_INCIDENT_TEMPLATE_VALUE
        : incident.title,
      incidentDescription: isPrivate
        ? PRIVATE_INCIDENT_TEMPLATE_VALUE
        : incident.description,
      monitorName: incident.monitors?.[0]?.name,
      incidentSeverity: incident.incidentSeverity?.name,
    };
  }

  /*
   * What an episode of the rule takes from the incident it is named after:
   * its title - held to the length a title holds (fitEpisodeTitle) - and its
   * description at a count of its incidents, and the templates it keeps to
   * write them again as incidents join. The templates are the rule's,
   * preprocessed: the incident's values filled in, {{incidentCount}} left
   * to fill. Written once as the episode is created, with the count of 1
   * (createNewEpisode), and again for the incidents that joined it when the
   * one it was opened with did not (nameEpisodeAfterIncidentsThatJoined,
   * #13624).
   */
  private getEpisodeTexts(data: {
    incident: Incident;
    rule: IncidentGroupingRule;
    incidentCount: number;
  }): EpisodeTexts {
    const values: EpisodeTemplateValues = this.getEpisodeTemplateValues(
      data.incident,
    );

    return {
      title: fitEpisodeTitle(
        this.generateEpisodeTitle(
          data.incident,
          data.rule,
          values,
          data.incidentCount,
        ),
      ),
      description: this.generateEpisodeDescription(
        values,
        data.rule.episodeDescriptionTemplate,
        data.incidentCount,
      ),
      titleTemplate: data.rule.episodeTitleTemplate
        ? this.preprocessTemplate(values, data.rule.episodeTitleTemplate)
        : undefined,
      descriptionTemplate: data.rule.episodeDescriptionTemplate
        ? this.preprocessTemplate(values, data.rule.episodeDescriptionTemplate)
        : undefined,
    };
  }

  /*
   * The grouping key as the new episode's feed shows it. A rule that groups
   * by title puts the incident's title in the key
   * (EpisodeGroupingKey.getTitlePart); a private incident's is shown as
   * private, as everywhere else in the episode (getEpisodeTemplateValues),
   * and stored hashed (getGroupingKeyToStore).
   */
  private getGroupingKeyToShow(
    incident: Incident,
    rule: IncidentGroupingRule,
    groupingKey: string,
  ): string {
    if (
      incident.isPrivate !== true ||
      !rule.groupByIncidentTitle ||
      !incident.title
    ) {
      return groupingKey;
    }

    return groupingKey
      .split(EpisodeGroupingKey.getTitlePart(incident.title))
      .join(PRIVATE_INCIDENT_TITLE_GROUPING_KEY_PART);
  }

  /*
   * The grouping key the new episode is stored with. It is read with the
   * episode - through the API, by everyone who can see it - so a private
   * incident's title is in it only hashed (EpisodeGroupingKey), as it is not
   * the episode's to show (getEpisodeTemplateValues); the incidents that
   * come later find the episode by that form too (getGroupingKeysToMatch).
   * Any other incident's key is stored as built, as before.
   * Either is fitted to the key's column (EpisodeGroupingKey.fitToColumn),
   * as every key the incidents that come later match it by is: a key that
   * fits is stored as it is.
   */
  private getGroupingKeyToStore(
    incident: Incident,
    rule: IncidentGroupingRule,
    groupingKey: string,
  ): string {
    if (incident.isPrivate !== true) {
      return EpisodeGroupingKey.fitToColumn(groupingKey);
    }

    return EpisodeGroupingKey.fitToColumn(
      this.getGroupingKeyWithTitleHashed(incident, rule, groupingKey),
    );
  }

  /*
   * Every key an episode of the incident's group can be stored with
   * (getGroupingKeyToStore): as built - opened by an incident that is not
   * private, or by any incident before titles were hashed - and with the
   * title hashed - opened by a private one. The incident is matched against
   * both, so it joins its group's episode whether it is private or not and
   * whoever opened it.
   */
  private getGroupingKeysToMatch(
    incident: Incident,
    rule: IncidentGroupingRule,
    groupingKey: string,
  ): Array<string> {
    const keyWithTitleHashed: string = this.getGroupingKeyWithTitleHashed(
      incident,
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

  // The key as built, with the incident's title in it hashed.
  private getGroupingKeyWithTitleHashed(
    incident: Incident,
    rule: IncidentGroupingRule,
    groupingKey: string,
  ): string {
    if (!rule.groupByIncidentTitle || !incident.title || !incident.projectId) {
      return groupingKey;
    }

    return EpisodeGroupingKey.hashTitle({
      groupingKey: groupingKey,
      projectId: incident.projectId,
      title: incident.title,
    });
  }

  private generateEpisodeTitle(
    incident: Incident,
    rule: IncidentGroupingRule,
    values: EpisodeTemplateValues,
    incidentCount: number = 1,
  ): string {
    if (!rule.episodeTitleTemplate) {
      // Default title based on incident
      if (values.monitorName) {
        return values.monitorName;
      }
      /*
       * A private incident's title is not the episode's to show
       * (getEpisodeTemplateValues): the episode is named after its rule.
       */
      if (incident.isPrivate === true) {
        return rule.name || "Untitled Episode";
      }
      if (incident.title) {
        return incident.title.substring(0, 50);
      }
      return "Untitled Episode";
    }

    return (
      this.replaceTemplatePlaceholders(
        values,
        rule.episodeTitleTemplate,
        incidentCount,
      ) || "Untitled Episode"
    );
  }

  private generateEpisodeDescription(
    values: EpisodeTemplateValues,
    template: string | undefined,
    incidentCount: number = 1,
  ): string | undefined {
    if (!template) {
      return undefined;
    }

    return (
      this.replaceTemplatePlaceholders(values, template, incidentCount) ||
      undefined
    );
  }

  private replaceTemplatePlaceholders(
    values: EpisodeTemplateValues,
    template: string,
    incidentCount: number = 1,
  ): string {
    /*
     * The template as the episode stores it, with the count filled in - just
     * as IncidentEpisodeService writes the title and description again as
     * incidents join (countIncidentsAdded) or leave (updateIncidentCount). So
     * they only ever change by their count.
     */
    let result: string = this.preprocessTemplate(values, template);

    /*
     * Dynamic variables (updated when incidents are added/removed)
     * {{incidentCount}}
     */
    result = result.replace(/\{\{incidentCount\}\}/g, incidentCount.toString());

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
     * Replace static variables (from first incident)
     * {{incidentTitle}}
     */
    if (values.incidentTitle) {
      result = replaceAllLiterally(
        result,
        /\{\{incidentTitle\}\}/g,
        values.incidentTitle,
      );
    }

    // {{incidentDescription}}
    if (values.incidentDescription) {
      result = replaceAllLiterally(
        result,
        /\{\{incidentDescription\}\}/g,
        values.incidentDescription,
      );
    }

    // {{monitorName}} - use first monitor's name
    if (values.monitorName) {
      result = replaceAllLiterally(
        result,
        /\{\{monitorName\}\}/g,
        values.monitorName,
      );
    }

    // {{incidentSeverity}}
    if (values.incidentSeverity) {
      result = replaceAllLiterally(
        result,
        /\{\{incidentSeverity\}\}/g,
        values.incidentSeverity,
      );
    }

    /*
     * Keep dynamic variables as placeholders (e.g., {{incidentCount}})
     * They will be replaced when title/description is re-rendered - and
     * nothing else is: a variable this incident has no value for (no
     * monitor, say), or one no incident has, is cleared now, as the title
     * and description written from this template clear it.
     */
    return clearPlaceholdersExcept(result, "{{incidentCount}}");
  }

  /*
   * Puts the incident in the episode, as its rule groups it. True when this
   * add put it there: false when the add was refused - the incident is in
   * the episode already, put there by a person, an API key or a workflow,
   * or, in a project that allows an incident in only one episode, it is in
   * another (RecordInAnotherEpisodeException). It stays where it is then,
   * the rule grouped it into no episode, and the episode is left as it was
   * - not raised to the incident's severity, a resolved one not reopened,
   * and a new one no incident joined taken out again
   * (groupIncidentWithRule, #13596). One put in the very episode by a
   * person, an API key or a workflow counts toward it as their add counts
   * it: their add raised the episode's severity to the incident's - Add
   * Incidents and a member created on its own alike
   * (IncidentEpisodeMemberService, #13623) - and the rule adds nothing to
   * it.
   */
  @CaptureSpan()
  private async addIncidentToEpisode(
    incident: Incident,
    episodeId: ObjectID,
    addedBy: IncidentEpisodeMemberAddedBy,
    ruleId?: ObjectID,
    postWorkspaceNotificationLater?: FeedPostLater | undefined,
  ): Promise<boolean> {
    const member: IncidentEpisodeMember = new IncidentEpisodeMember();
    member.projectId = incident.projectId!;
    member.incidentEpisodeId = episodeId;
    member.incidentId = incident.id!;
    member.addedBy = addedBy;

    if (ruleId) {
      member.matchedRuleId = ruleId;
    }

    try {
      /*
       * The member's hook writes the incident's side - its episode, its
       * "added to episode" entry - and leaves the episode's side to this
       * add, as it does for incidents added together (EpisodeMembersBatch).
       */
      await IncidentEpisodeMemberService.create({
        data: member,
        props: {
          isRoot: true,
        },
        miscDataProps: EpisodeMembersBatch.getMiscDataProps(),
      });
    } catch (error) {
      // Check if it's a duplicate error (incident already in episode)
      if (
        error instanceof Error &&
        error.message.includes("already a member")
      ) {
        logger.debug(
          `Incident ${incident.id} is already in episode ${episodeId}`,
          { projectId: incident.projectId?.toString() } as LogAttributes,
        );
        return false;
      }

      /*
       * Put in another episode a moment ago, in a project that allows an
       * incident in only one (EpisodeSingleMembership): it stays there.
       */
      if (error instanceof RecordInAnotherEpisodeException) {
        logger.debug(
          `Incident ${incident.id} is in another episode, and its project allows an incident in only one episode: not added to episode ${episodeId}`,
          { projectId: incident.projectId?.toString() } as LogAttributes,
        );
        return false;
      }

      throw error;
    }

    /*
     * Its "incident added" entry waits in the episode's line, with the
     * others the rule adds this window: one entry names them all, posted
     * once (EpisodeMembersAddedPost, #12325). Filed when the first of them
     * was added, so the feed still reads "added", then the severity it
     * raised. False when it is to be written here instead.
     */
    const isNamedLater: boolean = await EpisodeMembersAddedPost.queue({
      memberType: CreatedRecordType.Incident,
      projectId: incident.projectId!,
      episodeId: episodeId,
      recordIds: [incident.id!],
    });

    /*
     * The episode's side, as the member's hook wrote it for one incident
     * added alone: its count, its last-added time and - when it is not
     * named later - its "incident added" entry, in that order, the entry's
     * Slack and Microsoft Teams post handed to the caller, which sends it
     * once the group's lock is given back (FeedPostLater). Never throws.
     */
    await IncidentEpisodeMemberService.updateEpisodeAfterAddingTogether({
      projectId: incident.projectId!,
      incidentEpisodeId: episodeId,
      addedIncidentIds: [incident.id!],
      addedByUserId: undefined,
      raiseSeverity: false,
      writeFeedItem: !isNamedLater,
      postWorkspaceNotificationLater: postWorkspaceNotificationLater,
    });

    return true;
  }

  /*
   * Puts the incident in the episode by hand. Its member is one added on
   * its own: the member's own create writes the episode's side - its count,
   * its "incident added" entry, and its severity raised to the incident's
   * when that is the more severe (IncidentEpisodeMemberService
   * .onCreateSuccess, #13623) - so nothing here raises it a second time.
   */
  @CaptureSpan()
  public async addIncidentToEpisodeManually(
    incident: Incident,
    episodeId: ObjectID,
    addedByUserId?: ObjectID,
  ): Promise<void> {
    const member: IncidentEpisodeMember = new IncidentEpisodeMember();
    member.projectId = incident.projectId!;
    member.incidentEpisodeId = episodeId;
    member.incidentId = incident.id!;
    member.addedBy = IncidentEpisodeMemberAddedBy.Manual;

    if (addedByUserId) {
      member.addedByUserId = addedByUserId;
    }

    await IncidentEpisodeMemberService.create({
      data: member,
      props: {
        isRoot: true,
      },
    });
  }
}

export default new IncidentGroupingEngineServiceClass();
