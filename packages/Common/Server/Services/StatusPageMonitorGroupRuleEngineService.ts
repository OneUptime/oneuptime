import Label from "../../Models/DatabaseModels/Label";
import MonitorGroup from "../../Models/DatabaseModels/MonitorGroup";
import StatusPageMonitorGroupRule from "../../Models/DatabaseModels/StatusPageMonitorGroupRule";
import StatusPageResource from "../../Models/DatabaseModels/StatusPageResource";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import ObjectID from "../../Types/ObjectID";
import UptimePrecision from "../../Types/StatusPage/UptimePrecision";
import RuleCriteriaMatcher from "../../Utils/Rules/RuleCriteriaMatcher";
import RulePatternMatchUtil from "../../Utils/Rules/RulePatternMatchUtil";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import logger, { LogAttributes } from "../Utils/Logger";
import MonitorGroupService from "./MonitorGroupService";
import StatusPageMonitorGroupRuleService from "./StatusPageMonitorGroupRuleService";
import StatusPageResourceService from "./StatusPageResourceService";
import logIfRuleReadWasTruncated from "../Utils/Rules/RuleEngineRuleRead";
import { RuleRunWriteProps } from "../Utils/Rules/RuleRun/RuleApplication";
import { RuleEvaluation } from "../Utils/PatternWorkScope";

/**
 * What a sync did, so callers (and tests) can assert on the outcome without
 * re-reading the status page.
 */
export interface StatusPageMonitorGroupRuleSyncResult {
  monitorGroupIdsAdded: Array<string>;
  statusPageResourceIdsRemoved: Array<string>;
  statusPageResourceIdsUpdated: Array<string>;
  /*
   * The monitor groups whose resources this pass removed: the same event as
   * statusPageResourceIdsRemoved, keyed by monitor group, because the next
   * question is "does another rule still want this group", asked by its id.
   */
  monitorGroupIdsReleased: Array<string>;
}

function emptyResult(): StatusPageMonitorGroupRuleSyncResult {
  return {
    monitorGroupIdsAdded: [],
    statusPageResourceIdsRemoved: [],
    statusPageResourceIdsUpdated: [],
    monitorGroupIdsReleased: [],
  };
}

function toIdSet(
  items: Array<{ id?: ObjectID | null }> | undefined,
): Set<string> {
  const ids: Set<string> = new Set<string>();

  for (const item of items || []) {
    const id: string = item?.id?.toString() || "";

    if (id) {
      ids.add(id);
    }
  }

  return ids;
}

// Everything the engine reads of a rule to decide membership.
const RULE_SELECT: {
  [key: string]: boolean | { [key: string]: boolean };
} = {
  _id: true,
  projectId: true,
  statusPageId: true,
  statusPageGroupId: true,
  isEnabled: true,
  monitorGroupLabels: { _id: true },
  monitorGroupNamePattern: true,
  criteria: true,
  showCurrentStatus: true,
  showUptimePercent: true,
  uptimePercentPrecision: true,
  showStatusHistoryChart: true,
};

// Everything the engine reads of a monitor group to match it.
const MONITOR_GROUP_SELECT: {
  [key: string]: boolean | { [key: string]: boolean };
} = {
  _id: true,
  projectId: true,
  name: true,
  labels: {
    _id: true,
  },
};

/**
 * Keeps a status page's monitor group rows in step with its monitor group
 * rules (#13167), exactly as StatusPageMonitorRuleEngineService keeps its
 * monitor rows in step with its monitor rules:
 *
 *   - a monitor group that starts matching is added, as one row, to the
 *     group the rule names, and one that stops matching is removed again;
 *
 *   - a row a person added by hand is never touched - not adopted by a rule
 *     when it matches, and never removed when it stops matching or when the
 *     rule is deleted - and a monitor group already on the page, by hand or
 *     by another rule, is never added a second time.
 *
 * StatusPageResource.statusPageMonitorGroupRuleId records which rule owns a
 * row, and only owned rows are ever removed or changed.
 *
 * Two entry points, one per side that can change:
 *
 *   - the rule was created, edited or run -> syncResourcesForRule
 *   - a monitor group was created, or its name or labels changed
 *                                          -> syncRulesForMonitorGroup
 *
 * Every write is root, as the monitor rules' are; a rule's Run now names who
 * ran it (RuleRunWriteProps), so the audit log records the page's changes as
 * theirs.
 */
export class StatusPageMonitorGroupRuleEngineServiceClass {
  /**
   * Re-evaluates one rule against every monitor group in its project, and
   * re-homes and re-styles the rows it already owns. The authoritative,
   * self-healing path: it repairs any drift it finds.
   */
  @CaptureSpan()
  @RuleEvaluation()
  public async syncResourcesForRule(data: {
    statusPageMonitorGroupRuleId: ObjectID;
    props?: DatabaseCommonInteractionProps | undefined;
  }): Promise<StatusPageMonitorGroupRuleSyncResult> {
    const rule: StatusPageMonitorGroupRule | null =
      await StatusPageMonitorGroupRuleService.findOneById({
        id: data.statusPageMonitorGroupRuleId,
        select: RULE_SELECT as any,
        props: {
          isRoot: true,
        },
      });

    if (!rule || !rule.id || !rule.projectId || !rule.statusPageId) {
      return emptyResult();
    }

    // A disabled rule matches nothing, which takes off what it had added.
    const matchedMonitorGroups: Array<MonitorGroup> = rule.isEnabled
      ? await this.findMatchingMonitorGroups({ rule: rule })
      : [];

    const result: StatusPageMonitorGroupRuleSyncResult =
      await this.writeMembership({
        rule: rule,
        matchedMonitorGroups: matchedMonitorGroups,
        reconcileOwnedResources: true,
        props: data.props,
      });

    /*
     * A monitor group this rule just let go may still be claimed by another
     * rule on the same page: offer it to the others. Bounded:
     * syncRulesForMonitorGroup never calls back into this method.
     */
    for (const monitorGroupId of result.monitorGroupIdsReleased) {
      try {
        await this.syncRulesForMonitorGroup({
          monitorGroupId: new ObjectID(monitorGroupId),
          projectId: rule.projectId,
          props: data.props,
        });
      } catch (error) {
        logger.error(
          `Error re-homing monitor group ${monitorGroupId} after status page monitor group rule ${rule.id.toString()} released it: ${error}`,
          { projectId: rule.projectId.toString() } as LogAttributes,
        );
      }
    }

    return result;
  }

  /**
   * Re-evaluates every enabled rule in the project against one monitor
   * group: when the group is created, or its name or labels change.
   */
  @CaptureSpan()
  @RuleEvaluation()
  public async syncRulesForMonitorGroup(data: {
    monitorGroupId: ObjectID;
    projectId?: ObjectID | undefined;
    props?: DatabaseCommonInteractionProps | undefined;
  }): Promise<Array<StatusPageMonitorGroupRuleSyncResult>> {
    const monitorGroup: MonitorGroup | null =
      await MonitorGroupService.findOneById({
        id: data.monitorGroupId,
        select: MONITOR_GROUP_SELECT as any,
        props: {
          isRoot: true,
        },
      });

    if (!monitorGroup || !monitorGroup.id) {
      return [];
    }

    const projectId: ObjectID | undefined =
      monitorGroup.projectId || data.projectId || undefined;

    if (!projectId) {
      return [];
    }

    const rules: Array<StatusPageMonitorGroupRule> =
      await StatusPageMonitorGroupRuleService.findBy({
        query: {
          projectId: projectId,
          isEnabled: true,
        },
        select: RULE_SELECT as any,
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    logIfRuleReadWasTruncated({
      ruleKind: "StatusPageMonitorGroupRule",
      projectId: projectId,
      rulesRead: rules.length,
    });

    const results: Array<StatusPageMonitorGroupRuleSyncResult> = [];

    /*
     * Removals before additions, as the monitor rules do: when the group
     * stops matching the rule that owns its row but still matches another
     * rule on the same page, the other rule must see the page without the
     * row to pick it up, whatever order the rules are read in.
     */
    for (const skipAdds of [true, false]) {
      for (const rule of rules) {
        if (!rule.id || !rule.statusPageId) {
          continue;
        }

        const doesMatch: boolean = this.doesMonitorGroupMatchRule({
          monitorGroup: monitorGroup,
          rule: rule,
        });

        try {
          const result: StatusPageMonitorGroupRuleSyncResult =
            await this.writeMembership({
              rule: rule,
              matchedMonitorGroups: doesMatch ? [monitorGroup] : [],
              restrictToMonitorGroupId: monitorGroup.id,
              skipAdds: skipAdds,
              skipRemoves: !skipAdds,
              props: data.props,
            });

          if (
            result.monitorGroupIdsAdded.length > 0 ||
            result.statusPageResourceIdsRemoved.length > 0
          ) {
            results.push(result);
          }
        } catch (error) {
          // One rule failing must not stop the others.
          logger.error(
            `Error syncing status page monitor group rule ${rule.id.toString()} for monitor group ${monitorGroup.id.toString()}: ${error}`,
            {
              projectId: projectId.toString(),
            } as LogAttributes,
          );
        }
      }
    }

    return results;
  }

  /**
   * Removes every row a rule added and nothing else. Called after the rule
   * is deleted, so deleting a rule undoes it.
   */
  @CaptureSpan()
  public async removeResourcesAddedByRule(data: {
    statusPageMonitorGroupRuleId: ObjectID;
  }): Promise<Array<string>> {
    const ownedResources: Array<StatusPageResource> =
      await StatusPageResourceService.findBy({
        query: {
          statusPageMonitorGroupRuleId: data.statusPageMonitorGroupRuleId,
        },
        select: {
          _id: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    const removedIds: Array<string> = [];

    for (const resource of ownedResources) {
      if (!resource.id) {
        continue;
      }

      await StatusPageResourceService.deleteOneById({
        id: resource.id,
        props: {
          isRoot: true,
        },
      });

      removedIds.push(resource.id.toString());
    }

    return removedIds;
  }

  /**
   * Does this monitor group satisfy every condition the rule has?
   *
   * Conditions are ANDed and empty ones skipped; a rule with none matches
   * nothing, so an empty form never puts every monitor group of the project
   * on a public page (`.*` as the name pattern matches them all). Patterns
   * go through RulePatternMatchUtil, so a pattern means here what it means
   * on a monitor rule: a case-insensitive regex, or a `*` wildcard.
   */
  public doesMonitorGroupMatchRule(data: {
    monitorGroup: MonitorGroup;
    rule: StatusPageMonitorGroupRule;
  }): boolean {
    return RuleCriteriaMatcher.matchesWithLegacySync({
      rule: data.rule,
      legacyFields: ["monitorGroupLabels", "monitorGroupNamePattern"],
      emptyResult: false,
      matchesLegacyRule: (legacyRule: StatusPageMonitorGroupRule): boolean => {
        return this.doesMonitorGroupMatchLegacyRule({
          monitorGroup: data.monitorGroup,
          rule: legacyRule,
        });
      },
    });
  }

  private doesMonitorGroupMatchLegacyRule(data: {
    monitorGroup: MonitorGroup;
    rule: StatusPageMonitorGroupRule;
  }): boolean {
    const { monitorGroup, rule } = data;

    const hasLabelCriteria: boolean = Boolean(
      rule.monitorGroupLabels && rule.monitorGroupLabels.length > 0,
    );
    const hasNameCriteria: boolean = Boolean(rule.monitorGroupNamePattern);

    if (!hasLabelCriteria && !hasNameCriteria) {
      return false;
    }

    if (hasLabelCriteria) {
      const ruleLabelIds: Set<string> = toIdSet(rule.monitorGroupLabels);
      const groupLabelIds: Set<string> = toIdSet(monitorGroup.labels);

      let hasAnyLabel: boolean = false;

      for (const labelId of groupLabelIds) {
        if (ruleLabelIds.has(labelId)) {
          hasAnyLabel = true;
          break;
        }
      }

      if (!hasAnyLabel) {
        return false;
      }
    }

    if (
      hasNameCriteria &&
      !RulePatternMatchUtil.matches(
        monitorGroup.name,
        rule.monitorGroupNamePattern,
      )
    ) {
      return false;
    }

    return true;
  }

  /**
   * Every monitor group in the rule's project that the rule matches. The
   * label filter goes into the query when it is the rule's only kind of
   * condition list; patterns are matched in memory, in JavaScript's dialect,
   * as everywhere else in the product.
   */
  @CaptureSpan()
  private async findMatchingMonitorGroups(data: {
    rule: StatusPageMonitorGroupRule;
  }): Promise<Array<MonitorGroup>> {
    const { rule } = data;

    if (!rule.projectId) {
      return [];
    }

    const hasLabelCriteria: boolean = Boolean(
      rule.monitorGroupLabels && rule.monitorGroupLabels.length > 0,
    );
    const hasNameCriteria: boolean = Boolean(rule.monitorGroupNamePattern);
    const hasConfiguredCriteria: boolean = Boolean(rule.criteria);

    if (!hasConfiguredCriteria && !hasLabelCriteria && !hasNameCriteria) {
      return [];
    }

    const query: {
      projectId: ObjectID;
      labels?: Array<ObjectID>;
    } = {
      projectId: rule.projectId,
    };

    if (!hasConfiguredCriteria && hasLabelCriteria) {
      query.labels = (rule.monitorGroupLabels || [])
        .filter((label: Label) => {
          return Boolean(label.id);
        })
        .map((label: Label) => {
          return label.id!;
        });
    }

    const monitorGroups: Array<MonitorGroup> = await MonitorGroupService.findBy(
      {
        query: query as any,
        select: MONITOR_GROUP_SELECT as any,
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      },
    );

    return monitorGroups.filter((monitorGroup: MonitorGroup) => {
      return this.doesMonitorGroupMatchRule({
        monitorGroup: monitorGroup,
        rule: rule,
      });
    });
  }

  /**
   * Applies a computed match set to one rule and writes the difference: a
   * matched monitor group with no row on the page gets one, and a row the
   * rule owns whose group it no longer matches is deleted. Rows the rule
   * does not own are never written.
   *
   * `restrictToMonitorGroupId` narrows both halves to one monitor group, for
   * the monitor group side. `reconcileOwnedResources` brings the rows the
   * rule owns back into line with it (reconcileResource): the rule side
   * only, so an unrelated edit of a monitor group never reverts a row.
   */
  private async writeMembership(data: {
    rule: StatusPageMonitorGroupRule;
    matchedMonitorGroups: Array<MonitorGroup>;
    restrictToMonitorGroupId?: ObjectID | undefined;
    reconcileOwnedResources?: boolean | undefined;
    skipAdds?: boolean | undefined;
    skipRemoves?: boolean | undefined;
    props?: DatabaseCommonInteractionProps | undefined;
  }): Promise<StatusPageMonitorGroupRuleSyncResult> {
    const { rule, matchedMonitorGroups, restrictToMonitorGroupId } = data;

    if (!rule.id || !rule.statusPageId || !rule.projectId) {
      return emptyResult();
    }

    // The page's rows in the rule's own project only.
    const existingResources: Array<StatusPageResource> =
      await StatusPageResourceService.findBy({
        query: {
          statusPageId: rule.statusPageId,
          projectId: rule.projectId,
        },
        select: {
          _id: true,
          monitorGroupId: true,
          statusPageMonitorGroupRuleId: true,
          statusPageGroupId: true,
          showCurrentStatus: true,
          showUptimePercent: true,
          uptimePercentPrecision: true,
          showStatusHistoryChart: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    const monitorGroupIdsOnPage: Set<string> = new Set<string>();
    const ownedResourcesByMonitorGroupId: Map<string, StatusPageResource> =
      new Map<string, StatusPageResource>();

    for (const resource of existingResources) {
      const monitorGroupId: string = resource.monitorGroupId?.toString() || "";

      if (!monitorGroupId) {
        continue;
      }

      monitorGroupIdsOnPage.add(monitorGroupId);

      if (
        resource.statusPageMonitorGroupRuleId?.toString() === rule.id.toString()
      ) {
        ownedResourcesByMonitorGroupId.set(monitorGroupId, resource);
      }
    }

    const matchedMonitorGroupIds: Set<string> = toIdSet(matchedMonitorGroups);

    const monitorGroupIdsAdded: Array<string> = [];
    const statusPageResourceIdsRemoved: Array<string> = [];
    const statusPageResourceIdsUpdated: Array<string> = [];
    const monitorGroupIdsReleased: Array<string> = [];

    // Remove: rows this rule owns whose monitor group it no longer matches.
    if (!data.skipRemoves) {
      for (const [monitorGroupId, resource] of ownedResourcesByMonitorGroupId) {
        if (matchedMonitorGroupIds.has(monitorGroupId)) {
          continue;
        }

        if (
          restrictToMonitorGroupId &&
          restrictToMonitorGroupId.toString() !== monitorGroupId
        ) {
          continue;
        }

        if (!resource.id) {
          continue;
        }

        await StatusPageResourceService.deleteOneById({
          id: resource.id,
          props: RuleRunWriteProps.get(data.props),
        });

        statusPageResourceIdsRemoved.push(resource.id.toString());
        monitorGroupIdsReleased.push(monitorGroupId);
        monitorGroupIdsOnPage.delete(monitorGroupId);
      }
    }

    // Add: matched monitor groups that are not on the page at all yet.
    if (!data.skipAdds) {
      for (const monitorGroup of matchedMonitorGroups) {
        const monitorGroupId: string = monitorGroup.id?.toString() || "";

        if (!monitorGroupId || monitorGroupIdsOnPage.has(monitorGroupId)) {
          continue;
        }

        await this.createResource({
          rule: rule,
          monitorGroup: monitorGroup,
          props: data.props,
        });
        monitorGroupIdsAdded.push(monitorGroupId);
        monitorGroupIdsOnPage.add(monitorGroupId);
      }
    }

    // Reconcile: owned rows still matched follow the rule's group and options.
    if (data.reconcileOwnedResources) {
      for (const [monitorGroupId, resource] of ownedResourcesByMonitorGroupId) {
        if (!matchedMonitorGroupIds.has(monitorGroupId) || !resource.id) {
          continue;
        }

        if (
          await this.reconcileResource({
            rule: rule,
            resource: resource,
            props: data.props,
          })
        ) {
          statusPageResourceIdsUpdated.push(resource.id.toString());
        }
      }
    }

    if (
      monitorGroupIdsAdded.length > 0 ||
      statusPageResourceIdsRemoved.length > 0 ||
      statusPageResourceIdsUpdated.length > 0
    ) {
      logger.debug(
        `Status page monitor group rule ${rule.id.toString()} synced status page ${rule.statusPageId.toString()}: +${monitorGroupIdsAdded.length} / -${statusPageResourceIdsRemoved.length} / ~${statusPageResourceIdsUpdated.length} resources`,
        { projectId: rule.projectId.toString() } as LogAttributes,
      );
    }

    return {
      monitorGroupIdsAdded: monitorGroupIdsAdded,
      statusPageResourceIdsRemoved: statusPageResourceIdsRemoved,
      statusPageResourceIdsUpdated: statusPageResourceIdsUpdated,
      monitorGroupIdsReleased: monitorGroupIdsReleased,
    };
  }

  /**
   * Brings one owned row back into line with its rule - its group and its
   * display options - and says whether anything changed. displayName is not
   * among them: it is seeded from the monitor group's name and then belongs
   * to the status page, as on a monitor rule's rows.
   */
  private async reconcileResource(data: {
    rule: StatusPageMonitorGroupRule;
    resource: StatusPageResource;
    props?: DatabaseCommonInteractionProps | undefined;
  }): Promise<boolean> {
    const { rule, resource } = data;

    if (!resource.id) {
      return false;
    }

    const desiredGroupId: string = rule.statusPageGroupId?.toString() || "";
    const currentGroupId: string = resource.statusPageGroupId?.toString() || "";

    const desired: {
      statusPageGroupId: ObjectID | null;
      showCurrentStatus: boolean;
      showUptimePercent: boolean;
      showStatusHistoryChart: boolean;
      uptimePercentPrecision: UptimePrecision | null;
    } = {
      statusPageGroupId: rule.statusPageGroupId || null,
      showCurrentStatus: rule.showCurrentStatus ?? true,
      showUptimePercent: rule.showUptimePercent ?? true,
      showStatusHistoryChart: rule.showStatusHistoryChart ?? true,
      uptimePercentPrecision: rule.uptimePercentPrecision || null,
    };

    const isSame: boolean =
      desiredGroupId === currentGroupId &&
      desired.showCurrentStatus === (resource.showCurrentStatus ?? true) &&
      desired.showUptimePercent === (resource.showUptimePercent ?? true) &&
      desired.showStatusHistoryChart ===
        (resource.showStatusHistoryChart ?? true) &&
      desired.uptimePercentPrecision ===
        (resource.uptimePercentPrecision || null);

    if (isSame) {
      return false;
    }

    await StatusPageResourceService.updateOneById({
      id: resource.id,
      data: desired as never,
      props: RuleRunWriteProps.get(data.props),
    });

    return true;
  }

  private async createResource(data: {
    rule: StatusPageMonitorGroupRule;
    monitorGroup: MonitorGroup;
    props?: DatabaseCommonInteractionProps | undefined;
  }): Promise<void> {
    const { rule, monitorGroup } = data;

    const resource: StatusPageResource = new StatusPageResource();

    resource.projectId = rule.projectId!;
    resource.statusPageId = rule.statusPageId!;
    resource.monitorGroupId = monitorGroup.id!;
    resource.statusPageMonitorGroupRuleId = rule.id!;

    if (rule.statusPageGroupId) {
      resource.statusPageGroupId = rule.statusPageGroupId;
    }

    // The row is named after the monitor group, as a monitor rule's after its monitor.
    resource.displayName = monitorGroup.name || "";

    resource.showCurrentStatus = rule.showCurrentStatus ?? true;
    resource.showUptimePercent = rule.showUptimePercent ?? true;
    resource.showStatusHistoryChart = rule.showStatusHistoryChart ?? true;

    if (rule.uptimePercentPrecision) {
      resource.uptimePercentPrecision = rule.uptimePercentPrecision;
    }

    await StatusPageResourceService.create({
      data: resource,
      props: RuleRunWriteProps.get(data.props),
    });
  }
}

export default new StatusPageMonitorGroupRuleEngineServiceClass();
