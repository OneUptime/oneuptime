import RuleAddedLabels from "../Utils/Rules/RuleAddedLabels";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import RuleRecordScope from "../Utils/Rules/RuleRecordScope";
import IncidentEpisode from "../../Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeLabelRule from "../../Models/DatabaseModels/IncidentEpisodeLabelRule";
import IncidentSeverity from "../../Models/DatabaseModels/IncidentSeverity";
import Label from "../../Models/DatabaseModels/Label";
import IncidentEpisodeFeedService from "./IncidentEpisodeFeedService";
import IncidentEpisodeLabelRuleService from "./IncidentEpisodeLabelRuleService";
import IncidentEpisodeService from "./IncidentEpisodeService";
import LabelService from "./LabelService";
import { IncidentEpisodeFeedEventType } from "../../Models/DatabaseModels/IncidentEpisodeFeed";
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

class IncidentEpisodeLabelRuleEngineServiceClass
  implements RuleRunEngine<IncidentEpisode, IncidentEpisodeLabelRule>
{
  public readonly ruleSelect: Select<IncidentEpisodeLabelRule> = {
    _id: true,
    name: true,
    criteria: true,
    incidentSeverities: { _id: true },
    episodeLabels: { _id: true },
    episodeTitlePattern: true,
    episodeDescriptionPattern: true,
    labelsToAdd: { _id: true },
  };

  /*
   * Evaluation matches on these straight off the episode it is handed - only
   * the existing-label check re-reads it - so a run has to carry every one.
   */
  public readonly resourceSelectForRuleRun: Select<IncidentEpisode> = {
    _id: true,
    projectId: true,
    title: true,
    description: true,
    incidentSeverityId: true,
    labels: { _id: true },
  };

  /**
   * Evaluates IncidentEpisodeLabelRule rows for the given episode and
   * attaches matched labels via the IncidentEpisodeLabel join table.
   * The union is deduped against the episode's existing labels first to
   * avoid PK conflicts on insert.
   */
  @CaptureSpan()
  public async applyRulesToEpisode(episode: IncidentEpisode): Promise<void> {
    if (!episode.id || !episode.projectId) {
      return;
    }

    try {
      const rules: Array<IncidentEpisodeLabelRule> = await this.getEnabledRules(
        episode.projectId,
      );

      if (rules.length === 0) {
        return;
      }

      await this.applyRules({ episode: episode, rules: rules });
    } catch (error) {
      logger.error(`Error applying incident episode label rules: ${error}`, {
        projectId: episode.projectId?.toString(),
        incidentEpisodeId: episode.id?.toString(),
      } as LogAttributes);
    }
  }

  // The project's enabled rules, with what matching them needs.
  @CaptureSpan()
  public async getEnabledRules(
    projectId: ObjectID,
  ): Promise<Array<IncidentEpisodeLabelRule>> {
    const rules: Array<IncidentEpisodeLabelRule> =
      await IncidentEpisodeLabelRuleService.findBy({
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
      ruleKind: "IncidentEpisodeLabelRule",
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
    episode: IncidentEpisode;
    rules: ReadonlyArray<IncidentEpisodeLabelRule>;
  }): {
    matchedRules: Array<IncidentEpisodeLabelRule>;
    labelIds: Array<string>;
  } {
    return this.matchLabels(data.episode, data.rules);
  }

  // The rules an episode matches, and the labels they add, each once.
  private matchLabels(
    episode: IncidentEpisode,
    rules: ReadonlyArray<IncidentEpisodeLabelRule>,
  ): {
    matchedRules: Array<IncidentEpisodeLabelRule>;
    labelIds: Array<string>;
  } {
    const labelIds: Set<string> = new Set<string>();
    const matchedRules: Array<IncidentEpisodeLabelRule> = [];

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
    data: ApplyRulesToExistingResourceData<
      IncidentEpisode,
      IncidentEpisodeLabelRule
    >,
  ): Promise<RuleApplicationResult> {
    try {
      return await this.applyRules({
        episode: data.resource,
        rules: data.rules,
        props: data.props,
      });
    } catch (error) {
      logger.error(`Error running incident episode label rules: ${error}`, {
        projectId: data.resource.projectId?.toString(),
        incidentEpisodeId: data.resource.id?.toString(),
      } as LogAttributes);

      return RuleApplicationResultUtil.failed();
    }
  }

  @RuleEvaluation()
  private async applyRules(data: {
    episode: IncidentEpisode;
    rules: Array<IncidentEpisodeLabelRule>;
    // Who ran the rule (Run now); none for a rule applied on create.
    props?: DatabaseCommonInteractionProps | undefined;
  }): Promise<RuleApplicationResult> {
    const { episode, rules } = data;

    if (!episode.id || !episode.projectId || rules.length === 0) {
      return RuleApplicationResultUtil.noMatch();
    }

    const matched: {
      matchedRules: Array<IncidentEpisodeLabelRule>;
      labelIds: Array<string>;
    } = this.matchLabels(episode, rules);
    const matchedRules: Array<IncidentEpisodeLabelRule> = matched.matchedRules;
    const labelIdsToAdd: Set<string> = new Set<string>(matched.labelIds);

    if (matchedRules.length === 0) {
      return RuleApplicationResultUtil.noMatch();
    }

    if (labelIdsToAdd.size === 0) {
      return RuleApplicationResultUtil.alreadyApplied();
    }

    const episodeWithLabels: IncidentEpisode | null =
      await IncidentEpisodeService.findOneById({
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
      description: "labels of incident episode label rules",
      logAttributes: {
        projectId: episode.projectId.toString(),
        episodeId: episode.id.toString(),
      } as LogAttributes,
    });
    if (newLabelIds.length === 0) {
      return RuleApplicationResultUtil.alreadyApplied();
    }

    await RuleAddedLabels.add({
      service: IncidentEpisodeService,
      resourceId: episode.id,
      labelIds: newLabelIds,
      props: data.props,
    });

    /*
     * The episode in hand has its labels as they are now (#12124): its
     * on-call rules are matched on it next in its create's chain
     * (IncidentEpisodeService.onCreateSuccess), so a rule that asks for a label
     * one of these rules adds pages for it - as an incident's on-call rules see
     * the labels its label rules add (IncidentLabelRuleEngineService).
     */
    episode.labels = Array.from(
      new Set<string>([...existingLabelIds, ...newLabelIds]),
    ).map((id: string): Label => {
      const label: Label = new Label();
      label.id = new ObjectID(id);
      return label;
    });

    logger.debug(
      `IncidentEpisodeLabelRuleEngine attached ${newLabelIds.length} labels to episode ${episode.id}`,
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
    episode: IncidentEpisode;
    matchedRules: Array<IncidentEpisodeLabelRule>;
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
        .map((r: IncidentEpisodeLabelRule) => {
          return r.name?.toString() || "Unnamed Rule";
        })
        .filter((n: string) => {
          return n !== "";
        });

      const feedInfoInMarkdown: MarkdownText = mdText`${RuleFeedMarkdown.executedLine(
        {
          emoji: "🏷️",
          ruleKind: "Incident Episode Label Rule",
          ruleNames: ruleNames,
        },
      )}\n\nAdded the following label${
        labelNames.length === 1 ? "" : "s"
      } to the episode:\n${FeedMarkdown.bulletList(labelNames, {
        whenEmpty: "(no named labels)",
      })}`;

      await IncidentEpisodeFeedService.createIncidentEpisodeFeedItem({
        incidentEpisodeId: episode.id,
        projectId: episode.projectId,
        incidentEpisodeFeedEventType:
          IncidentEpisodeFeedEventType.LabelRuleExecuted,
        displayColor: Indigo500,
        feedInfoInMarkdown: feedInfoInMarkdown.toString(),
      });
    } catch (error) {
      logger.error(
        `IncidentEpisodeLabelRuleEngine: failed to create rule-executed feed item: ${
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
    rule: IncidentEpisodeLabelRule,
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
      matchesLegacyRule: (legacyRule: IncidentEpisodeLabelRule): boolean => {
        return this.doesEpisodeMatchLegacyRule(episode, legacyRule);
      },
    });
  }

  private doesEpisodeMatchLegacyRule(
    episode: IncidentEpisode,
    rule: IncidentEpisodeLabelRule,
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
    rule: IncidentEpisodeLabelRule,
  ): boolean {
    try {
      return RulePatternMatchUtil.testRegex(pattern, value);
    } catch {
      logger.warn(
        `Invalid regex in incident episode label rule ${rule.id}: ${pattern}`,
      );
      return false;
    }
  }
}

export default new IncidentEpisodeLabelRuleEngineServiceClass();
