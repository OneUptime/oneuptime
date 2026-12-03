import RuleAddedLabels from "../Utils/Rules/RuleAddedLabels";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import RuleRecordScope from "../Utils/Rules/RuleRecordScope";
import AlertEpisode from "../../Models/DatabaseModels/AlertEpisode";
import AlertEpisodeLabelRule from "../../Models/DatabaseModels/AlertEpisodeLabelRule";
import AlertSeverity from "../../Models/DatabaseModels/AlertSeverity";
import Label from "../../Models/DatabaseModels/Label";
import AlertEpisodeFeedService from "./AlertEpisodeFeedService";
import AlertEpisodeLabelRuleService from "./AlertEpisodeLabelRuleService";
import AlertEpisodeService from "./AlertEpisodeService";
import LabelService from "./LabelService";
import { AlertEpisodeFeedEventType } from "../../Models/DatabaseModels/AlertEpisodeFeed";
import { Indigo500 } from "../../Types/BrandColors";
import ObjectID from "../../Types/ObjectID";
import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../Utils/Markdown/FeedMarkdown";
import RuleFeedMarkdown from "../Utils/Rules/RuleFeedMarkdown";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import Select from "../Types/Database/Select";
import QueryHelper from "../Types/Database/QueryHelper";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import logger, { LogAttributes } from "../Utils/Logger";
import { MAX_RULES_EVALUATED_PER_PROJECT } from "../../Utils/Rules/RuleEngineLimits";
import logIfRuleReadWasTruncated from "../Utils/Rules/RuleEngineRuleRead";
import { RuleCriteriaMatcher } from "../../Utils/Rules/RuleCriteriaMatcher";
import {
  ApplyRulesToExistingResourceData,
  RuleApplicationResult,
  RuleApplicationResultUtil,
  RuleRunEngine,
} from "../Utils/Rules/RuleRun/RuleApplication";
import RulePatternMatchUtil from "../../Utils/Rules/RulePatternMatchUtil";
import { RuleEvaluation } from "../Utils/PatternWorkScope";

class AlertEpisodeLabelRuleEngineServiceClass
  implements RuleRunEngine<AlertEpisode, AlertEpisodeLabelRule>
{
  public readonly ruleSelect: Select<AlertEpisodeLabelRule> = {
    _id: true,
    name: true,
    criteria: true,
    alertSeverities: { _id: true },
    episodeLabels: { _id: true },
    episodeTitlePattern: true,
    episodeDescriptionPattern: true,
    labelsToAdd: { _id: true },
  };

  /*
   * Evaluation matches on these straight off the episode it is handed - only
   * the existing-label check re-reads it - so a run has to carry every one.
   */
  public readonly resourceSelectForRuleRun: Select<AlertEpisode> = {
    _id: true,
    projectId: true,
    title: true,
    description: true,
    alertSeverityId: true,
    labels: { _id: true },
  };

  /**
   * Evaluates AlertEpisodeLabelRule rows for the given episode and attaches
   * matched labels via the AlertEpisodeLabel join table. The union is
   * deduped against the episode's existing labels first to avoid PK
   * conflicts on insert.
   */
  @CaptureSpan()
  public async applyRulesToEpisode(episode: AlertEpisode): Promise<void> {
    if (!episode.id || !episode.projectId) {
      return;
    }

    try {
      const rules: Array<AlertEpisodeLabelRule> = await this.getEnabledRules(
        episode.projectId,
      );

      if (rules.length === 0) {
        return;
      }

      await this.applyRules({ episode: episode, rules: rules });
    } catch (error) {
      logger.error(`Error applying alert episode label rules: ${error}`, {
        projectId: episode.projectId?.toString(),
        alertEpisodeId: episode.id?.toString(),
      } as LogAttributes);
    }
  }

  // The project's enabled rules, with what matching them needs.
  @CaptureSpan()
  public async getEnabledRules(
    projectId: ObjectID,
  ): Promise<Array<AlertEpisodeLabelRule>> {
    const rules: Array<AlertEpisodeLabelRule> =
      await AlertEpisodeLabelRuleService.findBy({
        query: {
          projectId: projectId,
          isEnabled: true,
        },
        props: { isRoot: true },
        select: this.ruleSelect,
        limit: MAX_RULES_EVALUATED_PER_PROJECT,
        skip: 0,
      });

    logIfRuleReadWasTruncated({
      ruleKind: "AlertEpisodeLabelRule",
      projectId: projectId,
      rulesRead: rules.length,
    });

    return rules;
  }

  /*
   * WHAT THE RULES WOULD LABEL A NEW EPISODE WITH, READ ONLY (#12124): the
   * rules it matches and the labels they add, as applyRules works them out -
   * what "When this goes down" and Setup health (WhoIsToldService) match
   * the episode's on-call rules on, as its create's chain does. Nothing is
   * written.
   */
  @RuleEvaluation()
  public planLabels(data: {
    episode: AlertEpisode;
    rules: ReadonlyArray<AlertEpisodeLabelRule>;
  }): { matchedRules: Array<AlertEpisodeLabelRule>; labelIds: Array<string> } {
    return this.matchLabels(data.episode, data.rules);
  }

  // The rules an episode matches, and the labels they add, each once.
  private matchLabels(
    episode: AlertEpisode,
    rules: ReadonlyArray<AlertEpisodeLabelRule>,
  ): { matchedRules: Array<AlertEpisodeLabelRule>; labelIds: Array<string> } {
    const labelIds: Set<string> = new Set<string>();
    const matchedRules: Array<AlertEpisodeLabelRule> = [];

    for (const rule of rules) {
      if (!this.doesEpisodeMatchRule(episode, rule)) {
        continue;
      }

      matchedRules.push(rule);

      for (const label of rule.labelsToAdd || []) {
        if (label.id) {
          labelIds.add(label.id.toString());
        }
      }
    }

    return { matchedRules: matchedRules, labelIds: Array.from(labelIds) };
  }

  /*
   * "Run now": the same evaluation, for an episode that already exists and
   * only the rules being run.
   */
  @CaptureSpan()
  public async applyRulesToExistingResource(
    data: ApplyRulesToExistingResourceData<AlertEpisode, AlertEpisodeLabelRule>,
  ): Promise<RuleApplicationResult> {
    try {
      return await this.applyRules({
        episode: data.resource,
        rules: data.rules,
        props: data.props,
      });
    } catch (error) {
      logger.error(`Error running alert episode label rules: ${error}`, {
        projectId: data.resource.projectId?.toString(),
        alertEpisodeId: data.resource.id?.toString(),
      } as LogAttributes);

      return RuleApplicationResultUtil.failed();
    }
  }

  @RuleEvaluation()
  private async applyRules(data: {
    episode: AlertEpisode;
    rules: Array<AlertEpisodeLabelRule>;
    // Who ran the rule (Run now); none for a rule applied on create.
    props?: DatabaseCommonInteractionProps | undefined;
  }): Promise<RuleApplicationResult> {
    const { episode, rules } = data;

    if (!episode.id || !episode.projectId || rules.length === 0) {
      return RuleApplicationResultUtil.noMatch();
    }

    const matched: {
      matchedRules: Array<AlertEpisodeLabelRule>;
      labelIds: Array<string>;
    } = this.matchLabels(episode, rules);
    const matchedRules: Array<AlertEpisodeLabelRule> = matched.matchedRules;
    const labelIdsToAdd: Set<string> = new Set<string>(matched.labelIds);

    if (matchedRules.length === 0) {
      return RuleApplicationResultUtil.noMatch();
    }

    if (labelIdsToAdd.size === 0) {
      return RuleApplicationResultUtil.alreadyApplied();
    }

    const episodeWithLabels: AlertEpisode | null =
      await AlertEpisodeService.findOneById({
        id: episode.id,
        select: { labels: { _id: true } },
        props: { isRoot: true },
      });

    if (!episodeWithLabels) {
      return RuleApplicationResultUtil.noMatch();
    }

    const existingLabelIds: Set<string> = new Set(
      (episodeWithLabels.labels || [])
        .map((l: Label) => {
          return l.id?.toString() || "";
        })
        .filter((id: string) => {
          return id !== "";
        }),
    );

    /*
     * Only the project's own labels. The rules' lists are checked when a
     * rule is saved, but a rule saved before that can still name another
     * project's label, and the labels are attached here as root.
     */
    const newLabelIds: Array<string> = await RuleRecordScope.keepIdsInProject({
      projectId: episode.projectId,
      ids: Array.from(labelIdsToAdd).filter((id: string) => {
        return !existingLabelIds.has(id);
      }),
      modelType: Label,
      description: "labels of alert episode label rules",
      logAttributes: {
        projectId: episode.projectId.toString(),
        episodeId: episode.id.toString(),
      } as LogAttributes,
    });
    if (newLabelIds.length === 0) {
      return RuleApplicationResultUtil.alreadyApplied();
    }

    await RuleAddedLabels.add({
      service: AlertEpisodeService,
      resourceId: episode.id,
      labelIds: newLabelIds,
      props: data.props,
    });

    /*
     * The episode in hand has its labels as they are now (#12124): its
     * on-call rules are matched on it next in its create's chain
     * (AlertEpisodeService.onCreateSuccess), so a rule that asks for a label
     * one of these rules adds pages for it - as an alert's on-call rules see
     * the labels its label rules add (AlertLabelRuleEngineService).
     */
    episode.labels = Array.from(
      new Set<string>([...existingLabelIds, ...newLabelIds]),
    ).map((id: string): Label => {
      const label: Label = new Label();
      label.id = new ObjectID(id);
      return label;
    });

    logger.debug(
      `AlertEpisodeLabelRuleEngine attached ${newLabelIds.length} labels to episode ${episode.id}`,
      { projectId: episode.projectId.toString() } as LogAttributes,
    );

    await this.createRuleExecutedFeedItem({
      episode,
      matchedRules,
      addedLabelIds: newLabelIds,
    });

    return RuleApplicationResultUtil.updated(newLabelIds.length);
  }

  @CaptureSpan()
  private async createRuleExecutedFeedItem(data: {
    episode: AlertEpisode;
    matchedRules: Array<AlertEpisodeLabelRule>;
    addedLabelIds: Array<string>;
  }): Promise<void> {
    const { episode, matchedRules, addedLabelIds } = data;
    if (
      !episode.id ||
      !episode.projectId ||
      matchedRules.length === 0 ||
      addedLabelIds.length === 0
    ) {
      return;
    }

    try {
      const labelObjectIds: Array<ObjectID> = addedLabelIds.map(
        (id: string) => {
          return new ObjectID(id);
        },
      );

      const labels: Array<Label> = await LabelService.findBy({
        query: {
          _id: QueryHelper.any(labelObjectIds),
        },
        select: { name: true },
        props: { isRoot: true },
        limit: LIMIT_MAX,
        skip: 0,
      });

      const labelNames: Array<string> = labels
        .map((l: Label) => {
          return l.name?.toString() || "";
        })
        .filter((n: string) => {
          return n !== "";
        });

      const ruleNames: Array<string> = matchedRules
        .map((r: AlertEpisodeLabelRule) => {
          return r.name?.toString() || "Unnamed Rule";
        })
        .filter((n: string) => {
          return n !== "";
        });

      const feedInfoInMarkdown: MarkdownText = mdText`${RuleFeedMarkdown.executedLine(
        {
          emoji: "🏷️",
          ruleKind: "Alert Episode Label Rule",
          ruleNames: ruleNames,
        },
      )}\n\nAdded the following label${
        labelNames.length === 1 ? "" : "s"
      } to the episode:\n${FeedMarkdown.bulletList(labelNames, {
        whenEmpty: "(no named labels)",
      })}`;

      await AlertEpisodeFeedService.createAlertEpisodeFeedItem({
        alertEpisodeId: episode.id,
        projectId: episode.projectId,
        alertEpisodeFeedEventType: AlertEpisodeFeedEventType.LabelRuleExecuted,
        displayColor: Indigo500,
        feedInfoInMarkdown: feedInfoInMarkdown.toString(),
      });
    } catch (error) {
      logger.error(
        `AlertEpisodeLabelRuleEngine: failed to create rule-executed feed item: ${
          error instanceof Error ? error.message : String(error)
        }`,
        {
          projectId: episode.projectId?.toString(),
          alertEpisodeId: episode.id?.toString(),
        } as LogAttributes,
      );
    }
  }

  private doesEpisodeMatchRule(
    episode: AlertEpisode,
    rule: AlertEpisodeLabelRule,
  ): boolean {
    return RuleCriteriaMatcher.matchesWithLegacySync({
      rule,
      legacyFields: [
        "alertSeverities",
        "episodeLabels",
        "episodeTitlePattern",
        "episodeDescriptionPattern",
      ],
      emptyResult: true,
      matchesLegacyRule: (legacyRule: AlertEpisodeLabelRule): boolean => {
        return this.doesEpisodeMatchLegacyRule(episode, legacyRule);
      },
    });
  }

  private doesEpisodeMatchLegacyRule(
    episode: AlertEpisode,
    rule: AlertEpisodeLabelRule,
  ): boolean {
    if (rule.alertSeverities && rule.alertSeverities.length > 0) {
      if (!episode.alertSeverityId) {
        return false;
      }
      const severityIds: Array<string> = rule.alertSeverities.map(
        (s: AlertSeverity) => {
          return s.id?.toString() || "";
        },
      );
      if (!severityIds.includes(episode.alertSeverityId.toString())) {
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
    rule: AlertEpisodeLabelRule,
  ): boolean {
    try {
      return RulePatternMatchUtil.testRegex(pattern, value);
    } catch {
      logger.warn(
        `Invalid regex in alert episode label rule ${rule.id}: ${pattern}`,
      );
      return false;
    }
  }
}

export default new AlertEpisodeLabelRuleEngineServiceClass();
