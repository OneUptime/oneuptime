import IncidentEpisode from "../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeOnCallRule from "../../Models/DatabaseModels/IncidentEpisodeOnCallRule";
import IncidentSeverity from "../../Models/DatabaseModels/IncidentSeverity";
import Label from "../../Models/DatabaseModels/Label";
import OnCallDutyPolicy from "../../Models/DatabaseModels/OnCallDutyPolicy";
import IncidentEpisodeFeedService from "./IncidentEpisodeFeedService";
import IncidentEpisodeOnCallRuleService from "./IncidentEpisodeOnCallRuleService";
import IncidentEpisodeService from "./IncidentEpisodeService";
import HolidayService from "./HolidayService";
import OnCallDutyPolicyService from "./OnCallDutyPolicyService";
import { IncidentEpisodeFeedEventType } from "../../Models/DatabaseModels/IncidentEpisodeFeed";
import { Indigo500 } from "../../Types/BrandColors";
import ObjectID from "../../Types/ObjectID";
import { MarkdownText, mdText } from "../../Utils/Markdown/FeedMarkdown";
import RuleFeedMarkdown from "../Utils/Rules/RuleFeedMarkdown";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import QueryHelper from "../Types/Database/QueryHelper";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import logger, { LogAttributes } from "../Utils/Logger";
import OnCallRulePolicyScope from "../Utils/Rules/OnCallRulePolicyScope";
import { MAX_RULES_EVALUATED_PER_PROJECT } from "../../Utils/Rules/RuleEngineLimits";
import logIfRuleReadWasTruncated from "../Utils/Rules/RuleEngineRuleRead";
import { RuleCriteriaMatcher } from "../../Utils/Rules/RuleCriteriaMatcher";
import RulePatternMatchUtil from "../../Utils/Rules/RulePatternMatchUtil";
import { RuleEvaluation } from "../Utils/PatternWorkScope";
import OnCallRulePagingHoldUtil, {
  ON_CALL_RULE_WHEN_TO_PAGE_SELECT,
  OnCallRuleHolidays,
  OnCallRulePagingHolds,
} from "../Utils/OnCall/OnCallRulePagingHold";
import {
  ON_CALL_RULE_PAGE_AS_SELECT,
  OnCallRulePageRoles,
  OnCallRulesPaging,
  getNoOnCallRulesPaging,
  splitOnCallRulePolicies,
} from "../Utils/OnCall/OnCallRulePageAs";

class IncidentEpisodeOnCallRuleEngineServiceClass {
  /**
   * Evaluates IncidentEpisodeOnCallRule rows for the given episode and merges
   * matched rules' on-call policies into the episode's onCallDutyPolicies
   * array (deduped). The episode service's existing on-call fan-out then runs
   * the merged list, so each policy executes at most once per episode.
   *
   * Hands back the holds of the policies it added that may not page yet: a
   * rule that pages only during working hours, matched outside them, holds
   * its policies until they begin (OnCallRulePagingHold). The fan-out passes
   * each to executePolicy. A policy with no hold pages right away.
   */
  @CaptureSpan()
  @RuleEvaluation()
  public async applyRulesToEpisode(
    episode: IncidentEpisode,
  ): Promise<OnCallRulesPaging> {
    const noHolds: OnCallRulesPaging = getNoOnCallRulesPaging();

    if (!episode.id || !episode.projectId) {
      return noHolds;
    }

    try {
      const rules: Array<IncidentEpisodeOnCallRule> =
        await this.findEnabledRules(episode.projectId);

      if (rules.length === 0) {
        return noHolds;
      }

      const matchedPolicies: Map<string, OnCallDutyPolicy> = new Map();
      const matchedRules: Array<IncidentEpisodeOnCallRule> = [];
      /*
       * When each matched rule lets its policies page: right away wins. A
       * working-hours rule leaves out the holidays of its calendar (#12639).
       */
      const pagingHolds: OnCallRulePagingHolds = new OnCallRulePagingHolds(
        undefined,
        await HolidayService.getHolidaysOfRules(rules),
      );
      // What each matched rule pages its policies as: responders win.
      const pageRoles: OnCallRulePageRoles = new OnCallRulePageRoles();

      // The rules it matches, as getMatchingRules reads them.
      for (const rule of this.matchRules(episode, rules)) {
        pagingHolds.addRule(
          rule,
          (rule.onCallDutyPolicies || []).map(
            (policy: OnCallDutyPolicy): string => {
              return policy.id?.toString() || "";
            },
          ),
        );
        pageRoles.addRule(
          rule,
          (rule.onCallDutyPolicies || []).map(
            (policy: OnCallDutyPolicy): string => {
              return policy.id?.toString() || "";
            },
          ),
        );

        let ruleAddedAny: boolean = false;
        for (const policy of rule.onCallDutyPolicies || []) {
          const policyId: string | undefined = policy.id?.toString();
          if (policyId && !matchedPolicies.has(policyId)) {
            matchedPolicies.set(policyId, policy);
            ruleAddedAny = true;
          }
        }
        if (ruleAddedAny) {
          matchedRules.push(rule);
        }
      }

      // Only the project's own policies are ever paged (see OnCallRulePolicyScope).
      await OnCallRulePolicyScope.keepPoliciesInProject({
        projectId: episode.projectId,
        matchedPolicies: matchedPolicies,
        matchedRules: matchedRules,
        ruleKind: "Incident episode on-call",
        logAttributes: {
          projectId: episode.projectId.toString(),
          incidentEpisodeId: episode.id.toString(),
        } as LogAttributes,
      });

      if (matchedPolicies.size === 0) {
        return noHolds;
      }

      const existingIds: Set<string> = new Set(
        (episode.onCallDutyPolicies || [])
          .map((p: OnCallDutyPolicy) => {
            return p.id?.toString() || (p as { _id?: string })._id || "";
          })
          .filter((id: string) => {
            return id !== "";
          }),
      );

      const merged: Array<OnCallDutyPolicy> = [
        ...(episode.onCallDutyPolicies || []),
      ];

      /*
       * The responder policies are added to the episode; the observer
       * policies are paged beside it (OnCallRulePageAs).
       */
      const { toAddPolicyIds: toAddIds, observerPolicyIds } =
        splitOnCallRulePolicies({
          matchedPolicyIds: Array.from(matchedPolicies.keys()),
          existingPolicyIds: existingIds,
          roles: pageRoles,
        });

      for (const policyId of toAddIds) {
        merged.push(matchedPolicies.get(policyId)!);
      }
      // Update in-memory list so the existing fan-out runs the merged set.
      episode.onCallDutyPolicies = merged;

      // Persist new join rows so the episode detail UI shows them.
      if (toAddIds.length > 0) {
        try {
          await IncidentEpisodeService.getRepository()
            .createQueryBuilder()
            .relation(IncidentEpisode, "onCallDutyPolicies")
            .of(episode.id.toString())
            .add(toAddIds);
        } catch (err) {
          logger.warn(
            `IncidentEpisodeOnCallRuleEngine: failed to persist join rows for episode ${episode.id}: ${
              err instanceof Error ? err.message : String(err)
            }`,
          );
        }
      }

      logger.debug(
        `IncidentEpisodeOnCallRuleEngine merged ${matchedPolicies.size} matched policies into episode ${episode.id}`,
        { projectId: episode.projectId.toString() } as LogAttributes,
      );

      if (toAddIds.length > 0 || observerPolicyIds.length > 0) {
        await this.createRuleExecutedFeedItem({
          episode,
          matchedRules,
          addedPolicyIds: toAddIds,
          observerPolicyIds: observerPolicyIds,
        });
      }

      // A policy the episode had already pages as it always has: right away.
      return {
        addedPolicyIds: toAddIds,
        observerPolicyIds: observerPolicyIds,
        holds: pagingHolds.getHolds([...toAddIds, ...observerPolicyIds]),
      };
    } catch (error) {
      logger.error(`Error applying incident episode on-call rules: ${error}`, {
        projectId: episode.projectId?.toString(),
        incidentEpisodeId: episode.id?.toString(),
      } as LogAttributes);

      return noHolds;
    }
  }

  /*
   * The policies the incident episode's matching rules page now, each with the
   * names of the rules that do: a rule that pages right away, or a
   * working-hours rule inside its hours (OnCallRulePagingHoldUtil.getHold).
   * Reads only: it adds no policy to the incident episode. For one that changed
   * while some of its runs wait for working hours (WaitingRunsOnRecordChange).
   */
  @CaptureSpan()
  @RuleEvaluation()
  public async getPoliciesPagingNow(
    episode: IncidentEpisode,
    now: Date,
  ): Promise<Map<string, Array<string>>> {
    const pagingNow: Map<string, Array<string>> = new Map<
      string,
      Array<string>
    >();

    if (!episode.id || !episode.projectId) {
      return pagingNow;
    }

    const rules: Array<IncidentEpisodeOnCallRule> = await this.findEnabledRules(
      episode.projectId,
    );

    // The holidays the rules' working hours leave out (#12639).
    const holidays: OnCallRuleHolidays =
      await HolidayService.getHolidaysOfRules(rules);

    for (const rule of rules) {
      if (
        !rule.onCallDutyPolicies ||
        rule.onCallDutyPolicies.length === 0 ||
        OnCallRulePagingHoldUtil.getHold(rule, now, undefined, holidays) !==
          null
      ) {
        continue;
      }

      if (!this.doesEpisodeMatchRule(episode, rule)) {
        continue;
      }

      for (const policy of rule.onCallDutyPolicies) {
        const policyId: string | undefined = policy.id?.toString();

        if (!policyId) {
          continue;
        }

        pagingNow.set(policyId, [
          ...(pagingNow.get(policyId) || []),
          rule.name?.toString() || "",
        ]);
      }
    }

    return pagingNow;
  }

  /*
   * WHAT A NEW EPISODE'S ON-CALL RULES PAGE, READ ONLY (#12124). An incident
   * that pages nobody itself is still paged through the episode a grouping
   * rule opens for it, when the episode's rules page a policy: "When this
   * goes down" and Setup health (WhoIsToldService) ask which of the
   * project's enabled rules match the episode it would open - by the very
   * matching applyRulesToEpisode runs - and keep the rules that page a
   * policy. Nothing is added to any episode.
   */
  @CaptureSpan()
  public async getEnabledRules(
    projectId: ObjectID,
  ): Promise<Array<IncidentEpisodeOnCallRule>> {
    return await this.findEnabledRules(projectId);
  }

  @RuleEvaluation()
  public getMatchingRules(data: {
    episode: IncidentEpisode;
    rules: ReadonlyArray<IncidentEpisodeOnCallRule>;
  }): Array<IncidentEpisodeOnCallRule> {
    return this.matchRules(data.episode, data.rules).filter(
      (rule: IncidentEpisodeOnCallRule): boolean => {
        return (rule.onCallDutyPolicies || []).length > 0;
      },
    );
  }

  // The rules an episode matches, in the order they were read.
  private matchRules(
    episode: IncidentEpisode,
    rules: ReadonlyArray<IncidentEpisodeOnCallRule>,
  ): Array<IncidentEpisodeOnCallRule> {
    return rules.filter((rule: IncidentEpisodeOnCallRule): boolean => {
      return this.doesEpisodeMatchRule(episode, rule);
    });
  }

  // The project's enabled rules of this kind, with what matching them needs.
  private async findEnabledRules(
    projectId: ObjectID,
  ): Promise<Array<IncidentEpisodeOnCallRule>> {
    const rules: Array<IncidentEpisodeOnCallRule> =
      await IncidentEpisodeOnCallRuleService.findBy({
        query: {
          projectId: projectId,
          isEnabled: true,
        },
        props: { isRoot: true },
        select: {
          _id: true,
          name: true,
          criteria: true,
          incidentSeverities: { _id: true },
          episodeLabels: { _id: true },
          episodeTitlePattern: true,
          episodeDescriptionPattern: true,
          onCallDutyPolicies: { _id: true },
          ...ON_CALL_RULE_WHEN_TO_PAGE_SELECT,
          ...ON_CALL_RULE_PAGE_AS_SELECT,
        },
        limit: MAX_RULES_EVALUATED_PER_PROJECT,
        skip: 0,
      });

    logIfRuleReadWasTruncated({
      ruleKind: "IncidentEpisodeOnCallRule",
      projectId: projectId,
      rulesRead: rules.length,
    });

    return rules;
  }

  @CaptureSpan()
  private async createRuleExecutedFeedItem(data: {
    episode: IncidentEpisode;
    matchedRules: Array<IncidentEpisodeOnCallRule>;
    addedPolicyIds: Array<string>;
    // The policies paged as observers (OnCallRulePageAs), not attached.
    observerPolicyIds: Array<string>;
  }): Promise<void> {
    const { episode, matchedRules, addedPolicyIds, observerPolicyIds } = data;
    if (
      !episode.id ||
      !episode.projectId ||
      matchedRules.length === 0 ||
      (addedPolicyIds.length === 0 && observerPolicyIds.length === 0)
    ) {
      return;
    }

    try {
      const policyObjectIds: Array<ObjectID> = [
        ...addedPolicyIds,
        ...observerPolicyIds,
      ].map((id: string) => {
        return new ObjectID(id);
      });

      const policies: Array<OnCallDutyPolicy> =
        await OnCallDutyPolicyService.findBy({
          query: {
            _id: QueryHelper.any(policyObjectIds),
          },
          select: { _id: true, name: true },
          props: { isRoot: true },
          limit: LIMIT_MAX,
          skip: 0,
        });

      const policyNameById: Map<string, string> = new Map<string, string>();

      for (const policy of policies) {
        const name: string = policy.name?.toString() || "";

        if (policy.id && name) {
          policyNameById.set(policy.id.toString(), name);
        }
      }

      const namesOf: (ids: Array<string>) => Array<string> = (
        ids: Array<string>,
      ): Array<string> => {
        return ids
          .map((id: string): string => {
            return policyNameById.get(id) || "";
          })
          .filter((name: string): boolean => {
            return name !== "";
          });
      };

      const ruleNames: Array<string> = matchedRules
        .map((r: IncidentEpisodeOnCallRule) => {
          return r.name?.toString() || "Unnamed Rule";
        })
        .filter((n: string) => {
          return n !== "";
        });

      const feedInfoInMarkdown: MarkdownText = mdText`${RuleFeedMarkdown.executedLine(
        {
          emoji: "📞",
          ruleKind: "Incident Episode On-Call Rule",
          ruleNames: ruleNames,
        },
      )}\n\n${RuleFeedMarkdown.onCallRulePolicies({
        recordNoun: "episode",
        attachedPolicyNames: namesOf(addedPolicyIds),
        observerPolicyNames: namesOf(observerPolicyIds),
      })}`;

      await IncidentEpisodeFeedService.createIncidentEpisodeFeedItem({
        incidentEpisodeId: episode.id,
        projectId: episode.projectId,
        incidentEpisodeFeedEventType:
          IncidentEpisodeFeedEventType.OnCallRuleExecuted,
        displayColor: Indigo500,
        feedInfoInMarkdown: feedInfoInMarkdown.toString(),
      });
    } catch (error) {
      logger.error(
        `IncidentEpisodeOnCallRuleEngine: failed to create rule-executed feed item: ${
          error instanceof Error ? error.message : String(error)
        }`,
        {
          projectId: episode.projectId?.toString(),
          incidentEpisodeId: episode.id?.toString(),
        } as LogAttributes,
      );
    }
  }

  private doesEpisodeMatchRule(
    episode: IncidentEpisode,
    rule: IncidentEpisodeOnCallRule,
  ): boolean {
    return RuleCriteriaMatcher.matchesWithLegacySync({
      rule,
      legacyFields: [
        "incidentSeverities",
        "episodeLabels",
        "episodeTitlePattern",
        "episodeDescriptionPattern",
      ],
      emptyResult: true,
      matchesLegacyRule: (legacyRule: IncidentEpisodeOnCallRule): boolean => {
        return this.doesEpisodeMatchLegacyRule(episode, legacyRule);
      },
    });
  }

  private doesEpisodeMatchLegacyRule(
    episode: IncidentEpisode,
    rule: IncidentEpisodeOnCallRule,
  ): boolean {
    if (rule.incidentSeverities && rule.incidentSeverities.length > 0) {
      if (!episode.incidentSeverityId) {
        return false;
      }
      const severityIds: Array<string> = rule.incidentSeverities.map(
        (s: IncidentSeverity) => {
          return s.id?.toString() || "";
        },
      );
      if (!severityIds.includes(episode.incidentSeverityId.toString())) {
        return false;
      }
    }

    if (rule.episodeLabels && rule.episodeLabels.length > 0) {
      if (!episode.labels || episode.labels.length === 0) {
        return false;
      }
      const ruleLabelIds: Array<string> = rule.episodeLabels.map((l: Label) => {
        return l.id?.toString() || "";
      });
      const episodeLabelIds: Array<string> = episode.labels.map((l: Label) => {
        return l.id?.toString() || "";
      });
      if (
        !ruleLabelIds.some((id: string) => {
          return episodeLabelIds.includes(id);
        })
      ) {
        return false;
      }
    }

    if (
      rule.episodeTitlePattern &&
      (!episode.title ||
        !this.testRegex(rule.episodeTitlePattern, episode.title, rule))
    ) {
      return false;
    }

    if (
      rule.episodeDescriptionPattern &&
      (!episode.description ||
        !this.testRegex(
          rule.episodeDescriptionPattern,
          episode.description,
          rule,
        ))
    ) {
      return false;
    }

    return true;
  }

  private testRegex(
    pattern: string,
    value: string,
    rule: IncidentEpisodeOnCallRule,
  ): boolean {
    try {
      return RulePatternMatchUtil.testRegex(pattern, value);
    } catch {
      logger.warn(
        `Invalid regex in incident episode on-call rule ${rule.id}: ${pattern}`,
      );
      return false;
    }
  }
}

export default new IncidentEpisodeOnCallRuleEngineServiceClass();
