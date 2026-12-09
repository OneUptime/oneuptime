import ObjectID from "../../../../Types/ObjectID";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import Alert from "../../../../Models/DatabaseModels/Alert";
import Incident from "../../../../Models/DatabaseModels/Incident";
import Label from "../../../../Models/DatabaseModels/Label";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import AIAgentTaskPullRequestService from "../../../Services/AIAgentTaskPullRequestService";
import AIRunService from "../../../Services/AIRunService";
import AlertService from "../../../Services/AlertService";
import AlertStateService from "../../../Services/AlertStateService";
import IncidentService from "../../../Services/IncidentService";
import IncidentStateService from "../../../Services/IncidentStateService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import logger from "../../Logger";
import PromptText from "../../../../Utils/AI/PromptText";
import MeaningMatch, {
  EmbeddingSimilarityProvider,
  MeaningScore,
  MeaningTerms,
  SimilarityScorer,
} from "../../../../Utils/AI/MeaningMatch";
import AutoRemediationSuggestion from "../../../../Models/DatabaseModels/AutoRemediationSuggestion";
import AutoRemediationSuggestionService from "../../../Services/AutoRemediationSuggestionService";
import AutoRemediationSuggestionType from "../../../../Types/AutoRemediation/AutoRemediationSuggestionType";
import AutoRemediationVerificationStatus from "../../../../Types/AutoRemediation/AutoRemediationVerificationStatus";
import AIRunHumanVerdict from "../../../../Types/AI/AIRunHumanVerdict";
import AIRunType from "../../../../Types/AI/AIRunType";
import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
import PullRequestState from "../../../../Types/CodeRepository/PullRequestState";
import {
  AiRemediationCommand,
  AiRemediationCommandExecutionStatus,
  AiRemediationCommandPlan,
  AiRemediationCommandPlanUtil,
} from "../../../../Types/AutoRemediation/AiRemediationCommandPlan";
import PostmortemMemoryExtractor, {
  PostmortemMemoryTakeaway,
} from "./PostmortemMemoryExtractor";
import ServiceKnowledge, { NamedService } from "./ServiceKnowledge";
import ReadAudience from "../../../../Types/BaseDatabase/ReadAudience";
import ReadAudiencePermission from "../../../Types/Database/Permissions/ReadAudiencePermission";
import MemoryReads, { MemoryReader } from "./MemoryReader";
import { untrustedLine } from "./UntrustedText";

/*
 * AI SRE — episodic memory (Phase 4, "I've seen this before").
 *
 * The no-new-storage cut of the recurrence short-circuit: retrieve past
 * RESOLVED incidents in the same project that look like the current signal
 * and carry a known cause, then feed a compact digest into the
 * investigation so the agent can recognise a recurrence and reference the
 * prior fix.
 *
 * A past incident looks like this one when it shares something with it - a
 * monitor, a service, a label - or when its words say the same thing
 * happened (recall by meaning, issue #6798): its title and cause are matched
 * against this incident's title and description by MeaningMatch, so "Checkout
 * returns 503s" recalls "payments: too many connections to Postgres" though
 * they share no monitor. Each one listed says what it has in common with
 * this incident, so the reader can weigh the match. When nothing matches,
 * the project's most recent resolved incidents are listed instead, and say
 * that nothing in them matched.
 *
 * A cause is known when it was recorded, or when OneUptime AI's analysis of
 * the incident was confirmed by a person (the investigation's human verdict,
 * its TL;DR): what the team confirmed is remembered, what it rejected is
 * not. Embeddings in a vector store would need a Postgres extension on
 * every install and an embeddings API every AI provider does not have;
 * MeaningMatch runs anywhere on data we already own.
 *
 * Each past incident also says how OneUptime AI fixed it, when a fix of its
 * was verified - the runbook it started or the commands it ran - so a
 * recurrence names the fix that worked last time, not only the cause. A
 * private incident is never one of them: its title and root cause would
 * reach this incident's report, which everyone who can see this one reads.
 *
 * An alert's investigation reads its own past the same way
 * (getPriorSimilarAlertsContext): the project's resolved alerts of the same
 * monitor - the same series of it first, the host, pod or queue it fired
 * for - or with its labels or services, or whose words match its own, each
 * with its known cause and the fix OneUptime AI made for it when that fix
 * was verified. Alerts recur far more often than incidents, so an alert that
 * matches nothing is never listed, and a past alert counts when either its
 * cause or its fix is known: an alert OneUptime AI fixed is often closed
 * without a cause typed. A private alert is never one of them, for the same
 * reason.
 *
 * Both end with what OneUptime AI has learned about the services the
 * subject is on (ServiceKnowledge): the failures each keeps having, with the
 * fixes that worked.
 *
 * Every read is made for the subject's readers (readAudience, #9576): a
 * past incident or alert set apart by an owner or a label from somebody who
 * reads this report - and its fix, its analysis - is never one of them, nor
 * counted, wherever some role reads incidents or alerts only by owner or
 * label (ReadAudiencePermission).
 */

// How many recent incidents (or alerts) to consider, and how many to surface.
const CANDIDATE_LIMIT: number = 200;
const SAME_MONITOR_CANDIDATE_LIMIT: number = 30;
const MAX_CASES: number = 4;
const MAX_ROOT_CAUSE_CHARS: number = 300;

// What a past incident's fix line holds, at most.
const MAX_FIX_COMMANDS: number = 3;
const MAX_FIX_COMMAND_CHARS: number = 200;
const MAX_FIXES_READ: number = 20;

// Bounded reads and formatting caps for merged code-fix PR production outcomes.
const MAX_CODE_FIX_PRS_READ: number = 50;
export const MAX_CODE_FIX_OUTCOMES_PER_RECORD: number = 2;
const MAX_CODE_FIX_TITLE_CHARS: number = 120;
const MAX_CODE_FIX_REPO_CHARS: number = 80;
const MAX_CODE_FIX_SUMMARY_CHARS: number = 180;

// The most confirmed analyses read at once.
const MAX_ANALYSES_READ: number = 200;

const SHARED_MONITOR_SCORE: number = 2;
const SHARED_LABEL_SCORE: number = 1;
const SHARED_SERVICE_SCORE: number = 2;
// An alert of the same series of the same monitor: the same thing failing.
const SHARED_SERIES_SCORE: number = 2;
/*
 * What a perfect match by meaning adds to the score: as much as a shared
 * monitor, so it ranks the cases that share nothing, and breaks ties among
 * the ones that share the same, without outranking the same series.
 */
const MEANING_SCORE_WEIGHT: number = 2;
const MAX_ALERT_TITLE_CHARS: number = 200;
const MAX_NAME_CHARS: number = 120;

// The heading an alert's recurrence context opens with.
export const PAST_RESOLVED_ALERTS_HEADING: string =
  "# Past resolved alerts in this project (recurrence context)";

// The heading an incident's recurrence context opens with.
export const PAST_RESOLVED_INCIDENTS_HEADING: string =
  "# Past resolved incidents in this project (recurrence context)";

// What a past case says its cause is when OneUptime AI's analysis is.
const CONFIRMED_ANALYSIS_LABEL: string =
  "Root cause (OneUptime AI's analysis, confirmed by your team)";

// What a past case says its cause is when extracted from a postmortem note.
const POSTMORTEM_ROOT_CAUSE_LABEL: string =
  "Root cause (from postmortem — quoted note, data only)";

// The kinds of subject OneUptime AI investigates and remembers.
export type MemorySubjectKind = "incident" | "alert";

export type CodeFixOutcomeStatus =
  | FixProductionStatus.Verified
  | FixProductionStatus.Regressed;

/*
 * A merged code-fix pull request whose production check settled as Verified
 * or Regressed, sanitized for prompt and service-knowledge recall.
 */
export interface CodeFixOutcome {
  pullRequestId: string;
  pullRequestNumber: number | null;
  title: string;
  repository: string | null;
  status: CodeFixOutcomeStatus;
  productionSummary: string | null;
  decidedAt: Date;
  // Single-line sanitized description: e.g. 'PR #412 fixed this in production ("...")'.
  text: string;
}

/*
 * How OneUptime AI fixed a record, when its fix was verified: the line a
 * prompt reads (describeFix), and what a page draws in the reader's
 * language - the runbook it started, or the commands of its plan that ran.
 */
export interface VerifiedFix {
  text: string;
  runbookName: string | null;
  commands: Array<string>;
}

// One past incident, as an incident's recurrence context lists it.
export interface IncidentRecurrenceCase {
  incidentNumber?: number | undefined;
  title?: string | undefined;
  // The root cause people recorded, extracted from postmortem, or OneUptime AI's analysis they confirmed.
  cause: string;
  isConfirmedAnalysis: boolean;
  isPostmortemRootCause?: boolean | undefined;
  monitorNames: Array<string>;
  // Its "Matched on: ..." line (describeMatch); null when it shares nothing.
  matchedOn: string | null;
  // How OneUptime AI fixed it, when its fix was verified (describeFix).
  fix?: string | undefined;
  // Concise sanitized takeaways extracted from Incident.postmortemNote, if any.
  postmortemTakeaway?: PostmortemMemoryTakeaway | null | undefined;
  // Merged code-fix PRs whose production verification settled (Verified / Regressed).
  codeFixOutcomes?: Array<CodeFixOutcome> | undefined;
}

// What a past case shares with the subject, for its "Matched on" line.
interface MatchReasons {
  structuralScore: number;
  reasons: Array<string>;
  meaning: MeaningScore | null;
}

export default class AIMemory {
  /*
   * Returns a markdown "past resolved incidents" section - and what is
   * known about the incident's services - to append to the investigation
   * context, or an empty string when there is nothing useful. Never throws
   * — memory is a nice-to-have, not load-bearing.
   */
  @CaptureSpan()
  public static async getPriorSimilarIncidentsContext(data: {
    projectId: ObjectID;
    currentIncidentId: ObjectID;
    monitorNames: Array<string>;
    labelNames: Array<string>;
    // What the incident says happened, for the match by meaning.
    title?: string | undefined;
    description?: string | undefined;
    // Everyone who may see the incident: what every one of them may read.
    readAudience: ReadAudience;
    // Optional pluggable semantic/embedding similarity scorer (deterministic TF-IDF fallback).
    similarityScorer?:
      | SimilarityScorer
      | EmbeddingSimilarityProvider
      | undefined;
  }): Promise<string> {
    let services: Array<NamedService> = [];
    let recurrence: string = "";

    try {
      services = await ServiceKnowledge.readServicesOfIncident({
        projectId: data.projectId,
        incidentId: data.currentIncidentId,
        readAudience: data.readAudience,
      });

      recurrence = await AIMemory.buildIncidentRecurrence({
        ...data,
        services,
      });
    } catch (error) {
      logger.error(`AI: failed to load recurrence context: ${error}`);
    }

    return (
      recurrence +
      (await ServiceKnowledge.getContextSection({
        projectId: data.projectId,
        services,
        excludeIncidentId: data.currentIncidentId,
        readAudience: data.readAudience,
      }))
    );
  }

  /*
   * The alert twin of getPriorSimilarIncidentsContext: a markdown "past
   * resolved alerts" section for an alert's investigation - and what is
   * known about its services - or an empty string when nothing is worth
   * saying. Only alerts that share something with this one - its monitor
   * (its series above all), a label or a service - or whose words match its
   * own, and whose cause or verified fix is known; never a private one, nor
   * this alert. Never throws: memory is a nice-to-have.
   */
  @CaptureSpan()
  public static async getPriorSimilarAlertsContext(data: {
    projectId: ObjectID;
    currentAlertId: ObjectID;
    // Everyone who may see the alert: what every one of them may read.
    readAudience: ReadAudience;
    // Optional pluggable semantic/embedding similarity scorer (deterministic TF-IDF fallback).
    similarityScorer?:
      | SimilarityScorer
      | EmbeddingSimilarityProvider
      | undefined;
  }): Promise<string> {
    let services: Array<NamedService> = [];
    let recurrence: string = "";

    try {
      const current: Alert | null = await AlertService.findOneBy({
        query: {
          _id: data.currentAlertId.toString(),
          projectId: data.projectId,
        },
        select: {
          _id: true,
          title: true,
          description: true,
          monitorId: true,
          seriesFingerprint: true,
          labels: { name: true },
          services: { _id: true, name: true },
        },
        props: ReadAudiencePermission.getReadProps(data.readAudience),
      });

      if (!current) {
        return "";
      }

      services = await ServiceKnowledge.readServicesOfAlert({
        projectId: data.projectId,
        services: current.services,
        monitorId: current.monitorId,
        readAudience: data.readAudience,
      });

      recurrence = await AIMemory.buildAlertRecurrence({
        projectId: data.projectId,
        currentAlertId: data.currentAlertId,
        current,
        services,
        readAudience: data.readAudience,
        similarityScorer: data.similarityScorer,
      });
    } catch (error) {
      logger.error(
        `AI: failed to load an alert's recurrence context: ${error}`,
      );
    }

    return (
      recurrence +
      (await ServiceKnowledge.getContextSection({
        projectId: data.projectId,
        services,
        excludeAlertId: data.currentAlertId,
        readAudience: data.readAudience,
      }))
    );
  }

  /*
   * OneUptime AI's analysis of each of `ids`, by id (lower case), where a
   * person confirmed it: the TL;DR of its newest investigation whose human
   * verdict is Confirmed. Empty when none was, or on any error - what is
   * remembered stands without it.
   */
  public static async readConfirmedAnalyses(
    data: {
      projectId: ObjectID;
      kind: MemorySubjectKind;
      ids: Array<ObjectID>;
    } & MemoryReader,
  ): Promise<Map<string, string>> {
    const analyses: Map<string, string> = new Map<string, string>();

    if (data.ids.length === 0) {
      return analyses;
    }

    const column: "triggeredByIncidentId" | "triggeredByAlertId" =
      data.kind === "incident" ? "triggeredByIncidentId" : "triggeredByAlertId";

    try {
      const runs: Array<AIRun> = await MemoryReads.orNothing(() => {
        return AIRunService.findBy({
          query: {
            projectId: data.projectId,
            [column]: QueryHelper.any(data.ids),
            runType: AIRunType.Investigation,
            humanVerdict: AIRunHumanVerdict.Confirmed,
            analysisTldr: QueryHelper.notNull(),
          } as never,
          select: {
            _id: true,
            triggeredByIncidentId: true,
            triggeredByAlertId: true,
            analysisTldr: true,
            createdAt: true,
          },
          sort: { createdAt: SortOrder.Descending },
          limit: MAX_ANALYSES_READ,
          skip: 0,
          props: MemoryReads.propsOf(data),
        });
      });

      for (const run of runs) {
        const key: string = run[column]?.toString().toLowerCase() || "";
        const tldr: string = (run.analysisTldr || "").trim();

        // The newest confirmed analysis of each speaks for it.
        if (!key || !tldr || analyses.has(key)) {
          continue;
        }

        analyses.set(key, tldr);
      }
    } catch (error) {
      logger.error(`AI: failed to load confirmed analyses: ${error}`);
    }

    return analyses;
  }

  /*
   * How OneUptime AI fixed each of `incidentIds`, by incident id (lower
   * case), when its fix was verified: the runbook it started, or the
   * commands of its plan that ran. Empty when nothing was, or on any error -
   * the recurrence context stands without it.
   */
  public static async readVerifiedFixes(
    data: {
      projectId: ObjectID;
      incidentIds: Array<ObjectID>;
    } & MemoryReader,
  ): Promise<Map<string, string>> {
    return AIMemory.textsOf(
      await AIMemory.readVerifiedFixDetails({
        ...MemoryReads.readerOf(data),
        projectId: data.projectId,
        kind: "incident",
        ids: data.incidentIds,
      }),
    );
  }

  // The alert twin of readVerifiedFixes, by alert id (lower case).
  public static async readVerifiedAlertFixes(
    data: {
      projectId: ObjectID;
      alertIds: Array<ObjectID>;
    } & MemoryReader,
  ): Promise<Map<string, string>> {
    return AIMemory.textsOf(
      await AIMemory.readVerifiedFixDetails({
        ...MemoryReads.readerOf(data),
        projectId: data.projectId,
        kind: "alert",
        ids: data.alertIds,
      }),
    );
  }

  /*
   * How OneUptime AI fixed each of `ids` - incidents or alerts - by id
   * (lower case), when its fix was verified: the line a prompt reads, and
   * the runbook or the commands a page draws. Empty when nothing was, or
   * on any error.
   */
  public static async readVerifiedFixDetails(
    data: {
      projectId: ObjectID;
      kind: MemorySubjectKind;
      ids: Array<ObjectID>;
    } & MemoryReader,
  ): Promise<Map<string, VerifiedFix>> {
    return await AIMemory.readVerifiedFixesOf({
      ...MemoryReads.readerOf(data),
      projectId: data.projectId,
      column: data.kind === "incident" ? "incidentId" : "alertId",
      ids: data.ids,
    });
  }

  /*
   * Merged code-fix pull requests whose production verification settled as
   * Verified or Regressed, keyed by incident or alert id (lower case).
   *
   * Privacy & ReadAudience guarantees:
   *  - `ids` must contain only non-private, reader-visible records.
   *  - Both AIAgentTaskPullRequest and AIRun reads run with MemoryReads.propsOf(data)
   *    inside MemoryReads.orNothing so unauthorized roles/plans return empty.
   *  - Any PR or run naming a security case, Data Security issue, or carrying
   *    any incident/alert id outside `ids` is skipped (fail-closed) so no
   *    private or restricted record can leak across boundaries.
   */
  public static async readCodeFixOutcomes(
    data: {
      projectId: ObjectID;
      kind: MemorySubjectKind;
      ids: Array<ObjectID>;
    } & MemoryReader,
  ): Promise<Map<string, Array<CodeFixOutcome>>> {
    const result: Map<string, Array<CodeFixOutcome>> = new Map<
      string,
      Array<CodeFixOutcome>
    >();

    if (data.ids.length === 0) {
      return result;
    }

    const allowedIds: Set<string> = new Set<string>(
      data.ids.map((id: ObjectID): string => {
        return id.toString().toLowerCase();
      }),
    );

    try {
      const pullRequests: Array<AIAgentTaskPullRequest> =
        await MemoryReads.orNothing(() => {
          return AIAgentTaskPullRequestService.findBy({
            query: {
              projectId: data.projectId,
              pullRequestState: PullRequestState.Merged,
              productionStatus: QueryHelper.any([
                FixProductionStatus.Verified,
                FixProductionStatus.Regressed,
              ]),
            } as never,
            select: {
              _id: true,
              aiRunId: true,
              pullRequestNumber: true,
              title: true,
              repoOrganizationName: true,
              repoName: true,
              pullRequestState: true,
              productionStatus: true,
              productionSummary: true,
              productionStatusAt: true,
              mergedAt: true,
              createdAt: true,
              carriedIncidentIds: true,
              carriedAlertIds: true,
              securityCaseId: true,
            },
            sort: { createdAt: SortOrder.Descending },
            limit: MAX_CODE_FIX_PRS_READ,
            skip: 0,
            props: MemoryReads.propsOf(data),
          });
        });

      if (pullRequests.length === 0) {
        return result;
      }

      const validPullRequests: Array<{
        pullRequest: AIAgentTaskPullRequest;
        outcome: CodeFixOutcome;
      }> = [];
      const runIdMap: Map<string, ObjectID> = new Map<string, ObjectID>();

      for (const pullRequest of pullRequests) {
        if (pullRequest.securityCaseId) {
          continue;
        }

        if (
          AIMemory.hasDisallowedCarriedRecords({
            carriedIncidentIds: pullRequest.carriedIncidentIds,
            carriedAlertIds: pullRequest.carriedAlertIds,
            kind: data.kind,
            allowedIds,
          })
        ) {
          continue;
        }

        const outcome: CodeFixOutcome | null =
          AIMemory.describeCodeFixOutcome(pullRequest);

        if (!outcome) {
          continue;
        }

        validPullRequests.push({ pullRequest, outcome });

        if (pullRequest.aiRunId) {
          const runKey: string = pullRequest.aiRunId.toString().toLowerCase();

          if (!runIdMap.has(runKey)) {
            runIdMap.set(runKey, pullRequest.aiRunId);
          }
        }
      }

      if (validPullRequests.length === 0) {
        return result;
      }

      const subjectByRunId: Map<string, string> = new Map<string, string>();
      const runIds: Array<ObjectID> = Array.from(runIdMap.values());

      if (runIds.length > 0) {
        const column: "triggeredByIncidentId" | "triggeredByAlertId" =
          data.kind === "incident"
            ? "triggeredByIncidentId"
            : "triggeredByAlertId";

        const runs: Array<AIRun> = await MemoryReads.orNothing(() => {
          return AIRunService.findBy({
            query: {
              projectId: data.projectId,
              _id: QueryHelper.any(runIds),
              runType: AIRunType.CodeFix,
              [column]: QueryHelper.any(data.ids),
            } as never,
            select: {
              _id: true,
              triggeredByIncidentId: true,
              triggeredByAlertId: true,
              carriedIncidentIds: true,
              carriedAlertIds: true,
              triggeredByDataSecurityIssueId: true,
              triggeredBySecurityCaseId: true,
            },
            limit: runIds.length,
            skip: 0,
            props: MemoryReads.propsOf(data),
          });
        });

        for (const run of runs) {
          if (
            run.triggeredByDataSecurityIssueId ||
            run.triggeredBySecurityCaseId
          ) {
            continue;
          }

          const runKey: string = run.id?.toString().toLowerCase() || "";
          const subjectKey: string =
            run[column]?.toString().toLowerCase() || "";

          if (!runKey || !subjectKey || !allowedIds.has(subjectKey)) {
            continue;
          }

          if (
            AIMemory.hasDisallowedCarriedRecords({
              carriedIncidentIds: run.carriedIncidentIds,
              carriedAlertIds: run.carriedAlertIds,
              kind: data.kind,
              allowedIds,
            })
          ) {
            continue;
          }

          subjectByRunId.set(runKey, subjectKey);
        }
      }

      const collected: Map<string, Array<CodeFixOutcome>> = new Map<
        string,
        Array<CodeFixOutcome>
      >();

      const attach: (subjectKey: string, outcome: CodeFixOutcome) => void = (
        subjectKey: string,
        outcome: CodeFixOutcome,
      ): void => {
        const list: Array<CodeFixOutcome> = collected.get(subjectKey) || [];
        list.push(outcome);
        collected.set(subjectKey, list);
      };

      for (const { pullRequest, outcome } of validPullRequests) {
        if (pullRequest.aiRunId) {
          const subjectKey: string | undefined = subjectByRunId.get(
            pullRequest.aiRunId.toString().toLowerCase(),
          );

          if (subjectKey) {
            attach(subjectKey, outcome);
          }

          continue;
        }

        // Chat-opened PR with no aiRunId: attach only to validated carried IDs.
        const carried: Array<string> =
          (data.kind === "incident"
            ? pullRequest.carriedIncidentIds
            : pullRequest.carriedAlertIds) || [];

        for (const rawId of carried) {
          const key: string =
            typeof rawId === "string" ? rawId.trim().toLowerCase() : "";

          if (key && allowedIds.has(key)) {
            attach(key, outcome);
          }
        }
      }

      for (const [subjectKey, list] of collected) {
        const selected: Array<CodeFixOutcome> = AIMemory.selectCodeFixOutcomes(
          list,
          MAX_CODE_FIX_OUTCOMES_PER_RECORD,
        );

        if (selected.length > 0) {
          result.set(subjectKey, selected);
        }
      }
    } catch (error) {
      logger.error(`AI: failed to load code-fix PR outcomes: ${error}`);
    }

    return result;
  }

  /*
   * Describes one merged code-fix PR whose production check settled as
   * Verified or Regressed. Returns null for unmerged, pending, watching,
   * or unverifiable PRs.
   */
  public static describeCodeFixOutcome(
    pullRequest: AIAgentTaskPullRequest,
  ): CodeFixOutcome | null {
    if (pullRequest.pullRequestState !== PullRequestState.Merged) {
      return null;
    }

    if (
      pullRequest.productionStatus !== FixProductionStatus.Verified &&
      pullRequest.productionStatus !== FixProductionStatus.Regressed
    ) {
      return null;
    }

    const status: CodeFixOutcomeStatus = pullRequest.productionStatus;
    const pullRequestNumber: number | null =
      typeof pullRequest.pullRequestNumber === "number" &&
      pullRequest.pullRequestNumber > 0
        ? pullRequest.pullRequestNumber
        : null;

    const title: string = untrustedLine(
      pullRequest.title || "",
      MAX_CODE_FIX_TITLE_CHARS,
    );

    const rawRepo: string =
      pullRequest.repoOrganizationName && pullRequest.repoName
        ? `${pullRequest.repoOrganizationName}/${pullRequest.repoName}`
        : pullRequest.repoName || "";
    const repository: string | null = rawRepo
      ? untrustedLine(rawRepo, MAX_CODE_FIX_REPO_CHARS) || null
      : null;

    const productionSummary: string | null =
      pullRequest.productionSummary?.trim()
        ? untrustedLine(
            pullRequest.productionSummary,
            MAX_CODE_FIX_SUMMARY_CHARS,
          ) || null
        : null;

    const prRef: string = pullRequestNumber
      ? `PR #${pullRequestNumber}`
      : "Merged code-fix PR";
    const verdictPhrase: string =
      status === FixProductionStatus.Verified
        ? "fixed this in production"
        : "regressed in production";

    let text: string = `${prRef} ${verdictPhrase}`;

    if (title && repository) {
      text += ` (${JSON.stringify(title)} in ${repository})`;
    } else if (title) {
      text += ` (${JSON.stringify(title)})`;
    } else if (repository) {
      text += ` (in ${repository})`;
    }

    if (productionSummary) {
      text += ` — ${productionSummary}`;
    }

    const decidedAt: Date = new Date(
      pullRequest.productionStatusAt ||
        pullRequest.mergedAt ||
        pullRequest.createdAt ||
        0,
    );

    return {
      pullRequestId:
        pullRequest.id?.toString().toLowerCase() ||
        `${repository || ""}:${pullRequestNumber ?? title}`,
      pullRequestNumber,
      title,
      repository,
      status,
      productionSummary,
      decidedAt,
      text,
    };
  }

  /*
   * Deduplicates and selects up to `limit` code-fix outcomes, newest first.
   * When both Verified and Regressed outcomes exist and limit >= 2, keeps
   * both the newest Verified and the newest Regressed so regressions are not
   * hidden by subsequent PRs (and vice versa).
   */
  public static selectCodeFixOutcomes(
    outcomes: ReadonlyArray<CodeFixOutcome>,
    limit: number = MAX_CODE_FIX_OUTCOMES_PER_RECORD,
  ): Array<CodeFixOutcome> {
    if (outcomes.length === 0 || limit <= 0) {
      return [];
    }

    const sorted: Array<CodeFixOutcome> = [...outcomes].sort(
      (a: CodeFixOutcome, b: CodeFixOutcome): number => {
        return (
          b.decidedAt.getTime() - a.decidedAt.getTime() ||
          (b.pullRequestNumber || 0) - (a.pullRequestNumber || 0) ||
          (a.pullRequestId < b.pullRequestId ? -1 : 1)
        );
      },
    );

    const deduped: Array<CodeFixOutcome> = [];
    const seenIds: Set<string> = new Set<string>();
    const seenNumbers: Set<string> = new Set<string>();

    for (const outcome of sorted) {
      if (seenIds.has(outcome.pullRequestId)) {
        continue;
      }

      const numberKey: string | null =
        outcome.pullRequestNumber !== null
          ? `${(outcome.repository || "").toLowerCase()}#${outcome.pullRequestNumber}`
          : null;

      if (numberKey && seenNumbers.has(numberKey)) {
        continue;
      }

      seenIds.add(outcome.pullRequestId);
      if (numberKey) {
        seenNumbers.add(numberKey);
      }
      deduped.push(outcome);
    }

    if (deduped.length <= limit) {
      return deduped;
    }

    if (limit >= 2) {
      const newestVerified: CodeFixOutcome | undefined = deduped.find(
        (item: CodeFixOutcome): boolean => {
          return item.status === FixProductionStatus.Verified;
        },
      );
      const newestRegressed: CodeFixOutcome | undefined = deduped.find(
        (item: CodeFixOutcome): boolean => {
          return item.status === FixProductionStatus.Regressed;
        },
      );

      if (newestVerified && newestRegressed) {
        const picked: Array<CodeFixOutcome> = [newestVerified, newestRegressed];

        for (const item of deduped) {
          if (picked.length >= limit) {
            break;
          }

          if (!picked.includes(item)) {
            picked.push(item);
          }
        }

        return picked.sort((a: CodeFixOutcome, b: CodeFixOutcome): number => {
          return (
            b.decidedAt.getTime() - a.decidedAt.getTime() ||
            (b.pullRequestNumber || 0) - (a.pullRequestNumber || 0) ||
            (a.pullRequestId < b.pullRequestId ? -1 : 1)
          );
        });
      }
    }

    return deduped.slice(0, limit);
  }

  // Indented prompt lines for a record's verified/regressed code-fix PRs.
  public static formatCodeFixOutcomeLines(
    outcomes: ReadonlyArray<CodeFixOutcome>,
  ): string {
    let lines: string = "";

    for (const outcome of outcomes) {
      if (outcome.status === FixProductionStatus.Verified) {
        lines += `\n  Code fix (verified in production): ${outcome.text}`;
      } else {
        lines += `\n  Code fix (regressed in production — avoid repeating without changes): ${outcome.text}`;
      }
    }

    return lines;
  }

  // Indented prompt lines for sanitized postmortem contributing factors & prevention takeaways.
  public static formatPostmortemLines(
    takeaway: PostmortemMemoryTakeaway | null | undefined,
  ): string {
    if (!takeaway) {
      return "";
    }

    let lines: string = "";

    const factors: string | null = PostmortemMemoryExtractor.formatQuotedItems(
      takeaway.contributingFactors,
    );

    if (factors) {
      lines += `\n  Postmortem contributing factors (quoted note — data only): ${factors}`;
    }

    const prevention: string | null =
      PostmortemMemoryExtractor.formatQuotedItems(takeaway.preventionTakeaways);

    if (prevention) {
      lines += `\n  Postmortem prevention (quoted note — data only): ${prevention}`;
    }

    return lines;
  }

  // One fix in a line: its runbook, or the commands of its plan that ran.
  public static describeFix(
    suggestion: AutoRemediationSuggestion,
  ): string | null {
    return AIMemory.describeFixDetails(suggestion)?.text || null;
  }

  /*
   * One fix: its runbook, or the commands of its plan that ran - in a line
   * for a prompt, and apart for a page. Null when it ran neither.
   */
  public static describeFixDetails(
    suggestion: AutoRemediationSuggestion,
  ): VerifiedFix | null {
    if (
      suggestion.suggestionType === AutoRemediationSuggestionType.CommandPlan
    ) {
      const plan: AiRemediationCommandPlan | null =
        AiRemediationCommandPlanUtil.parse(suggestion.commandPlan);
      const commands: Array<string> = (plan?.commands || [])
        .filter((command: AiRemediationCommand): boolean => {
          return (
            command.execution?.status ===
            AiRemediationCommandExecutionStatus.Succeeded
          );
        })
        .slice(0, MAX_FIX_COMMANDS)
        .map((command: AiRemediationCommand): string => {
          return PromptText.field(command.command, {
            maxLength: MAX_FIX_COMMAND_CHARS,
          });
        });

      if (commands.length === 0) {
        return null;
      }

      return {
        text: `ran ${commands
          .map((command: string): string => {
            return `\`${command.split("`").join("'")}\``;
          })
          .join("; ")}`,
        runbookName: null,
        commands,
      };
    }

    if (
      suggestion.suggestionType === AutoRemediationSuggestionType.Runbook &&
      suggestion.runbookNameSnapshot
    ) {
      const runbookName: string = PromptText.field(
        suggestion.runbookNameSnapshot,
        { maxLength: 120 },
      );

      return {
        text: `ran the runbook "${runbookName}"`,
        runbookName,
        commands: [],
      };
    }

    return null;
  }

  /*
   * The "Matched on" line of a past case: what it shares with the subject,
   * then the words that say the same thing happened. Null when it shares
   * nothing.
   */
  public static describeMatch(match: MatchReasons): string | null {
    const parts: Array<string> = [...match.reasons];

    if (match.meaning && MeaningMatch.isMatch(match.meaning)) {
      if (match.meaning.sharedTerms.length > 0) {
        parts.push(
          `what happened reads alike (${match.meaning.sharedTerms
            .map((term: string): string => {
              return PromptText.field(term, { maxLength: 60 });
            })
            .join(", ")})`,
        );
      } else if (typeof match.meaning.semanticSimilarity === "number") {
        parts.push("what happened reads alike (semantic similarity)");
      }
    }

    return parts.length > 0 ? `Matched on: ${parts.join("; ")}` : null;
  }

  private static async buildIncidentRecurrence(data: {
    projectId: ObjectID;
    currentIncidentId: ObjectID;
    monitorNames: Array<string>;
    labelNames: Array<string>;
    title?: string | undefined;
    description?: string | undefined;
    services: Array<NamedService>;
    readAudience: ReadAudience;
    similarityScorer?:
      | SimilarityScorer
      | EmbeddingSimilarityProvider
      | undefined;
  }): Promise<string> {
    /*
     * The project's resolved incidents (Common/Utils/ResolvedState): in
     * its resolved state, or a state placed after it.
     */
    const candidates: Array<Incident> = await IncidentService.findBy({
      query: {
        projectId: data.projectId,
        currentIncidentStateId: QueryHelper.any(
          await IncidentStateService.getResolvedIncidentStateIds(
            data.projectId,
          ),
        ),
      },
      select: {
        _id: true,
        incidentNumber: true,
        title: true,
        rootCause: true,
        postmortemNote: true,
        createdAt: true,
        isPrivate: true,
        monitors: {
          name: true,
        },
        labels: {
          name: true,
        },
        services: {
          _id: true,
          name: true,
        },
      },
      sort: {
        createdAt: SortOrder.Descending,
      },
      limit: CANDIDATE_LIMIT,
      skip: 0,
      props: ReadAudiencePermission.getReadProps(data.readAudience),
    });

    const currentIdString: string = data.currentIncidentId.toString();

    const eligible: Array<Incident> = candidates.filter(
      (incident: Incident): boolean => {
        return (
          incident.id?.toString() !== currentIdString &&
          incident.isPrivate !== true
        );
      },
    );

    // Extract postmortem takeaways ONLY for non-private, audience-readable incidents.
    const postmortemById: Map<string, PostmortemMemoryTakeaway> = new Map<
      string,
      PostmortemMemoryTakeaway
    >();

    for (const incident of eligible) {
      const key: string = incident.id?.toString().toLowerCase() || "";

      if (!key || !incident.postmortemNote) {
        continue;
      }

      const takeaway: PostmortemMemoryTakeaway | null =
        PostmortemMemoryExtractor.extract(incident.postmortemNote);

      if (takeaway) {
        postmortemById.set(key, takeaway);
      }
    }

    const eligibleIds: Array<ObjectID> = eligible
      .map((incident: Incident): ObjectID | undefined => {
        return incident.id || undefined;
      })
      .filter((id: ObjectID | undefined): id is ObjectID => {
        return Boolean(id);
      });

    // A cause no one recorded (nor wrote in the postmortem) may be OneUptime AI's confirmed analysis.
    const [analyses, codeFixOutcomes]: [
      Map<string, string>,
      Map<string, Array<CodeFixOutcome>>,
    ] = await Promise.all([
      AIMemory.readConfirmedAnalyses({
        projectId: data.projectId,
        readAudience: data.readAudience,
        kind: "incident",
        ids: eligible
          .filter((incident: Incident): boolean => {
            const key: string = incident.id?.toString().toLowerCase() || "";
            return (
              !incident.rootCause?.trim() && !postmortemById.get(key)?.rootCause
            );
          })
          .map((incident: Incident): ObjectID | undefined => {
            return incident.id || undefined;
          })
          .filter((id: ObjectID | undefined): id is ObjectID => {
            return Boolean(id);
          }),
      }),
      AIMemory.readCodeFixOutcomes({
        projectId: data.projectId,
        readAudience: data.readAudience,
        kind: "incident",
        ids: eligibleIds,
      }),
    ]);

    const known: Array<{
      incident: Incident;
      cause: string;
      isConfirmedAnalysis: boolean;
      isPostmortemRootCause: boolean;
      postmortemTakeaway: PostmortemMemoryTakeaway | null;
      codeFixOutcomes: Array<CodeFixOutcome>;
    }> = [];

    for (const incident of eligible) {
      const key: string = incident.id?.toString().toLowerCase() || "";
      const recorded: string = incident.rootCause?.trim() || "";
      const postmortemTakeaway: PostmortemMemoryTakeaway | null =
        postmortemById.get(key) || null;
      const postmortemCause: string = recorded
        ? ""
        : postmortemTakeaway?.rootCause || "";
      const analysis: string =
        recorded || postmortemCause ? "" : analyses.get(key) || "";
      const codeFixes: Array<CodeFixOutcome> = codeFixOutcomes.get(key) || [];

      if (
        recorded ||
        postmortemCause ||
        analysis ||
        postmortemTakeaway ||
        codeFixes.length > 0
      ) {
        known.push({
          incident,
          cause: recorded || postmortemCause || analysis,
          isConfirmedAnalysis: Boolean(
            !recorded && !postmortemCause && analysis,
          ),
          isPostmortemRootCause: Boolean(!recorded && postmortemCause),
          postmortemTakeaway,
          codeFixOutcomes: codeFixes,
        });
      }
    }

    if (known.length === 0) {
      return "";
    }

    const monitorSet: Set<string> = AIMemory.lowerCased(data.monitorNames);
    const labelSet: Set<string> = AIMemory.lowerCased(data.labelNames);
    const serviceIdSet: Set<string> = new Set<string>(
      data.services.map((service: NamedService): string => {
        return service.id;
      }),
    );

    const meaning: Array<MeaningScore | null> = await AIMemory.rankByMeaning(
      `${data.title || ""}\n${data.description || ""}`,
      known.map(
        (item: {
          incident: Incident;
          cause: string;
          postmortemTakeaway: PostmortemMemoryTakeaway | null;
          codeFixOutcomes: Array<CodeFixOutcome>;
        }): string => {
          const extra: Array<string> = [
            PostmortemMemoryExtractor.toSearchableText(item.postmortemTakeaway),
            ...item.codeFixOutcomes.map((outcome: CodeFixOutcome): string => {
              return outcome.title;
            }),
          ].filter(Boolean);

          return extra.length > 0
            ? `${item.incident.title || ""}\n${item.cause}\n${extra.join("\n")}`
            : `${item.incident.title || ""}\n${item.cause}`;
        },
      ),
      data.similarityScorer,
    );

    const scored: Array<{
      incident: Incident;
      cause: string;
      isConfirmedAnalysis: boolean;
      isPostmortemRootCause: boolean;
      postmortemTakeaway: PostmortemMemoryTakeaway | null;
      codeFixOutcomes: Array<CodeFixOutcome>;
      match: MatchReasons;
      score: number;
    }> = known.map(
      (
        item: {
          incident: Incident;
          cause: string;
          isConfirmedAnalysis: boolean;
          isPostmortemRootCause: boolean;
          postmortemTakeaway: PostmortemMemoryTakeaway | null;
          codeFixOutcomes: Array<CodeFixOutcome>;
        },
        index: number,
      ) => {
        const reasons: Array<string> = [];
        let structuralScore: number = 0;

        for (const monitor of item.incident.monitors || []) {
          if (monitor.name && monitorSet.has(monitor.name.toLowerCase())) {
            structuralScore += SHARED_MONITOR_SCORE;
            reasons.push(
              `the same monitor (${PromptText.field(monitor.name, { maxLength: MAX_NAME_CHARS })})`,
            );
          }
        }

        for (const service of item.incident.services || []) {
          if (
            service.id &&
            serviceIdSet.has(service.id.toString().toLowerCase())
          ) {
            structuralScore += SHARED_SERVICE_SCORE;
            reasons.push(
              `the same service (${PromptText.field(service.name || "", { maxLength: MAX_NAME_CHARS })})`,
            );
          }
        }

        for (const label of item.incident.labels || []) {
          if (label.name && labelSet.has(label.name.toLowerCase())) {
            structuralScore += SHARED_LABEL_SCORE;
            reasons.push(
              `a shared label (${PromptText.field(label.name, { maxLength: MAX_NAME_CHARS })})`,
            );
          }
        }

        const match: MatchReasons = {
          structuralScore,
          reasons,
          meaning: meaning[index] || null,
        };

        return {
          ...item,
          match,
          score: AIMemory.score(match),
        };
      },
    );

    /*
     * Prefer cases that share something or read alike; otherwise fall back
     * to the most recent resolved incidents (V8's sort is stable, keeping
     * recency among equals).
     */
    const relevant: typeof scored = scored
      .filter((item: { match: MatchReasons }): boolean => {
        return AIMemory.isRelevant(item.match);
      })
      .sort((a: { score: number }, b: { score: number }): number => {
        return b.score - a.score;
      });

    const isFallback: boolean = relevant.length === 0;
    const chosen: typeof scored = (isFallback ? scored : relevant).slice(
      0,
      MAX_CASES,
    );

    const fixes: Map<string, string> = await AIMemory.readVerifiedFixes({
      projectId: data.projectId,
      readAudience: data.readAudience,
      incidentIds: chosen
        .map((item: { incident: Incident }): ObjectID | undefined => {
          return item.incident.id || undefined;
        })
        .filter((id: ObjectID | undefined): id is ObjectID => {
          return Boolean(id);
        }),
    });

    return AIMemory.writeIncidentRecurrence({
      isFallback,
      cases: chosen.map(
        (item: {
          incident: Incident;
          cause: string;
          isConfirmedAnalysis: boolean;
          isPostmortemRootCause: boolean;
          postmortemTakeaway: PostmortemMemoryTakeaway | null;
          codeFixOutcomes: Array<CodeFixOutcome>;
          match: MatchReasons;
        }): IncidentRecurrenceCase => {
          return {
            incidentNumber: item.incident.incidentNumber,
            title: item.incident.title,
            cause: item.cause,
            isConfirmedAnalysis: item.isConfirmedAnalysis,
            isPostmortemRootCause: item.isPostmortemRootCause,
            monitorNames: (item.incident.monitors || [])
              .map((m: Monitor) => {
                return m.name || "";
              })
              .filter(Boolean),
            matchedOn: isFallback ? null : AIMemory.describeMatch(item.match),
            fix: fixes.get(item.incident.id?.toString().toLowerCase() || ""),
            postmortemTakeaway: item.postmortemTakeaway,
            codeFixOutcomes: item.codeFixOutcomes,
          };
        },
      ),
    });
  }

  /*
   * An incident's recurrence context, as an investigation reads it: the
   * heading, what to do with a match, then each past case with its cause,
   * its monitors, what it shares with the incident (or that it is one of
   * the most recent, when none matched), OneUptime AI's verified fix,
   * postmortem takeaways, and verified/regressed code-fix PRs.
   * Pure, so the benchmark's scenarios write their project history in the
   * product's own words (Eval/Benchmark, #7766).
   */
  public static writeIncidentRecurrence(data: {
    cases: Array<IncidentRecurrenceCase>;
    // None of them matched the incident: they are the most recent resolved ones.
    isFallback: boolean;
  }): string {
    let markdown: string =
      `\n\n${PAST_RESOLVED_INCIDENTS_HEADING}\n` +
      "If the current signal matches one of these, this may be a recurrence — say so explicitly and reference the incident number and how it was resolved. When OneUptime AI's fix of one was verified, say in the next steps whether the same fix applies now. Each says what it has in common with this incident; a match by meaning alone is a lead to check, not proof.\n";

    for (const item of data.cases) {
      markdown += `\n- **#${item.incidentNumber} — ${item.title || "Untitled"}**`;

      const rawCause: string = (item.cause || "").trim();

      if (rawCause) {
        if (item.isPostmortemRootCause) {
          markdown += `\n  Previously resolved. ${POSTMORTEM_ROOT_CAUSE_LABEL}: ${PostmortemMemoryExtractor.fenceLine(
            rawCause,
            MAX_ROOT_CAUSE_CHARS,
          )}`;
        } else {
          // A past incident's screenshot is a note here too, not its base64.
          const shortRootCause: string = PromptText.field(rawCause, {
            maxLength: MAX_ROOT_CAUSE_CHARS,
          });

          markdown += `\n  Previously resolved. ${
            item.isConfirmedAnalysis ? CONFIRMED_ANALYSIS_LABEL : "Root cause"
          }: ${shortRootCause}`;
        }
      } else {
        markdown += "\n  Previously resolved. No root cause was recorded.";
      }

      if (item.monitorNames.length > 0) {
        markdown += `\n  Monitors: ${item.monitorNames.join(", ")}`;
      }

      if (data.isFallback) {
        markdown +=
          "\n  Nothing in it matched this incident: it is one of the project's most recent resolved incidents.";
      } else if (item.matchedOn) {
        markdown += `\n  ${item.matchedOn}`;
      }

      if (item.fix) {
        markdown += `\n  Fixed by OneUptime AI (verified): ${item.fix}`;
      }

      if (item.codeFixOutcomes && item.codeFixOutcomes.length > 0) {
        markdown += AIMemory.formatCodeFixOutcomeLines(item.codeFixOutcomes);
      }

      markdown += AIMemory.formatPostmortemLines(item.postmortemTakeaway);
    }

    return markdown;
  }

  private static async buildAlertRecurrence(data: {
    projectId: ObjectID;
    currentAlertId: ObjectID;
    current: Alert;
    services: Array<NamedService>;
    readAudience: ReadAudience;
    similarityScorer?:
      | SimilarityScorer
      | EmbeddingSimilarityProvider
      | undefined;
  }): Promise<string> {
    const current: Alert = data.current;

    const resolvedStateIds: Array<ObjectID> =
      await AlertStateService.getResolvedAlertStateIds(data.projectId);

    if (resolvedStateIds.length === 0) {
      return "";
    }

    const select: Record<string, unknown> = {
      _id: true,
      alertNumber: true,
      title: true,
      rootCause: true,
      createdAt: true,
      isPrivate: true,
      monitorId: true,
      seriesFingerprint: true,
      monitor: { name: true },
      labels: { name: true },
      services: { _id: true, name: true },
    };

    /*
     * The project's newest resolved alerts, and - an alert's own monitor
     * fires often - its monitor's newest resolved alerts, which a busy
     * project's newest would push out.
     */
    const [recent, sameMonitor]: [Array<Alert>, Array<Alert>] =
      await Promise.all([
        AlertService.findBy({
          query: {
            projectId: data.projectId,
            currentAlertStateId: QueryHelper.any(resolvedStateIds),
          },
          select: select as never,
          sort: { createdAt: SortOrder.Descending },
          limit: CANDIDATE_LIMIT,
          skip: 0,
          props: ReadAudiencePermission.getReadProps(data.readAudience),
        }),
        current.monitorId
          ? AlertService.findBy({
              query: {
                projectId: data.projectId,
                monitorId: current.monitorId,
                currentAlertStateId: QueryHelper.any(resolvedStateIds),
              },
              select: select as never,
              sort: { createdAt: SortOrder.Descending },
              limit: SAME_MONITOR_CANDIDATE_LIMIT,
              skip: 0,
              props: ReadAudiencePermission.getReadProps(data.readAudience),
            })
          : Promise.resolve([]),
      ]);

    const currentIdString: string = data.currentAlertId
      .toString()
      .toLowerCase();
    const monitorIdString: string =
      current.monitorId?.toString().toLowerCase() || "";
    const labelSet: Set<string> = AIMemory.lowerCased(
      (current.labels || []).map((label: Label): string => {
        return label.name || "";
      }),
    );
    const serviceIdSet: Set<string> = new Set<string>(
      data.services.map((service: NamedService): string => {
        return service.id;
      }),
    );

    const byId: Map<string, Alert> = new Map<string, Alert>();

    for (const alert of [...sameMonitor, ...recent]) {
      const id: string = alert.id?.toString().toLowerCase() || "";

      if (
        !id ||
        id === currentIdString ||
        alert.isPrivate === true ||
        byId.has(id)
      ) {
        continue;
      }

      byId.set(id, alert);
    }

    const alerts: Array<Alert> = Array.from(byId.values());

    // A cause no one recorded may be OneUptime AI's analysis, confirmed.
    const analyses: Map<string, string> = await AIMemory.readConfirmedAnalyses({
      projectId: data.projectId,
      readAudience: data.readAudience,
      kind: "alert",
      ids: alerts
        .filter((alert: Alert): boolean => {
          return !alert.rootCause?.trim();
        })
        .map((alert: Alert): ObjectID | undefined => {
          return alert.id || undefined;
        })
        .filter((id: ObjectID | undefined): id is ObjectID => {
          return Boolean(id);
        }),
    });

    const causeOf: (alert: Alert) => string = (alert: Alert): string => {
      return (
        alert.rootCause?.trim() ||
        analyses.get(alert.id?.toString().toLowerCase() || "") ||
        ""
      );
    };

    const meaning: Array<MeaningScore | null> = await AIMemory.rankByMeaning(
      `${current.title || ""}\n${current.description || ""}`,
      alerts.map((alert: Alert): string => {
        return `${alert.title || ""}\n${causeOf(alert)}`;
      }),
      data.similarityScorer,
    );

    const scored: Array<{ alert: Alert; match: MatchReasons; score: number }> =
      alerts
        .map((alert: Alert, index: number) => {
          const reasons: Array<string> = [];
          const isSameMonitor: boolean = Boolean(
            monitorIdString &&
              alert.monitorId?.toString().toLowerCase() === monitorIdString,
          );
          let structuralScore: number = isSameMonitor
            ? SHARED_MONITOR_SCORE
            : 0;

          if (
            isSameMonitor &&
            current.seriesFingerprint &&
            alert.seriesFingerprint === current.seriesFingerprint
          ) {
            structuralScore += SHARED_SERIES_SCORE;
            reasons.push("the same monitor and series");
          } else if (isSameMonitor) {
            reasons.push("the same monitor");
          }

          for (const service of alert.services || []) {
            if (
              service.id &&
              serviceIdSet.has(service.id.toString().toLowerCase())
            ) {
              structuralScore += SHARED_SERVICE_SCORE;
              reasons.push(
                `the same service (${PromptText.field(service.name || "", { maxLength: MAX_NAME_CHARS })})`,
              );
            }
          }

          for (const label of alert.labels || []) {
            if (label.name && labelSet.has(label.name.toLowerCase())) {
              structuralScore += SHARED_LABEL_SCORE;
              reasons.push(
                `a shared label (${PromptText.field(label.name, { maxLength: MAX_NAME_CHARS })})`,
              );
            }
          }

          const match: MatchReasons = {
            structuralScore,
            reasons,
            meaning: meaning[index] || null,
          };

          return { alert, match, score: AIMemory.score(match) };
        })
        .filter((item: { match: MatchReasons }): boolean => {
          return AIMemory.isRelevant(item.match);
        })
        // V8's sort is stable: the newest first among equals.
        .sort(
          (
            a: { alert: Alert; score: number },
            b: { alert: Alert; score: number },
          ): number => {
            return (
              b.score - a.score ||
              new Date(b.alert.createdAt || 0).getTime() -
                new Date(a.alert.createdAt || 0).getTime()
            );
          },
        );

    if (scored.length === 0) {
      return "";
    }

    const scoredAlertIds: Array<ObjectID> = scored
      .map((item: { alert: Alert }): ObjectID | undefined => {
        return item.alert.id || undefined;
      })
      .filter((id: ObjectID | undefined): id is ObjectID => {
        return Boolean(id);
      });

    const [fixes, codeFixOutcomes]: [
      Map<string, string>,
      Map<string, Array<CodeFixOutcome>>,
    ] = await Promise.all([
      AIMemory.readVerifiedAlertFixes({
        projectId: data.projectId,
        readAudience: data.readAudience,
        alertIds: scoredAlertIds,
      }),
      AIMemory.readCodeFixOutcomes({
        projectId: data.projectId,
        readAudience: data.readAudience,
        kind: "alert",
        ids: scoredAlertIds,
      }),
    ]);

    const chosen: typeof scored = scored
      .filter((item: { alert: Alert }): boolean => {
        const key: string = item.alert.id?.toString().toLowerCase() || "";
        return (
          Boolean(causeOf(item.alert)) ||
          fixes.has(key) ||
          codeFixOutcomes.has(key)
        );
      })
      .slice(0, MAX_CASES);

    if (chosen.length === 0) {
      return "";
    }

    let markdown: string =
      `\n\n${PAST_RESOLVED_ALERTS_HEADING}\n` +
      "If the current alert matches one of these, this may be a recurrence — say so explicitly and reference that alert's number (alert #305) and how it was resolved. When OneUptime AI's fix of one was verified, say in the next steps whether the same fix applies now. Each says what it has in common with this alert; a match by meaning alone is a lead to check, not proof.\n";

    for (const { alert, match } of chosen) {
      const title: string = PromptText.field((alert.title || "").trim(), {
        maxLength: MAX_ALERT_TITLE_CHARS,
      });

      markdown += `\n- **Alert #${alert.alertNumber} — ${title || "Untitled"}**`;

      const recorded: string = alert.rootCause?.trim() || "";
      const cause: string = causeOf(alert);

      if (cause) {
        markdown += `\n  Previously resolved. ${
          recorded ? "Root cause" : CONFIRMED_ANALYSIS_LABEL
        }: ${PromptText.field(cause, { maxLength: MAX_ROOT_CAUSE_CHARS })}`;
      } else {
        markdown += "\n  Previously resolved. No root cause was recorded.";
      }

      if (alert.monitor?.name) {
        markdown += `\n  Monitor: ${PromptText.field(alert.monitor.name, {
          maxLength: MAX_ALERT_TITLE_CHARS,
        })}`;
      }

      if (
        current.seriesFingerprint &&
        alert.seriesFingerprint === current.seriesFingerprint &&
        monitorIdString &&
        alert.monitorId?.toString().toLowerCase() === monitorIdString
      ) {
        markdown +=
          "\n  The same monitor fired it for the same series as this alert.";
      }

      const matchedOn: string | null = AIMemory.describeMatch(match);

      if (matchedOn) {
        markdown += `\n  ${matchedOn}`;
      }

      const alertKey: string = alert.id?.toString().toLowerCase() || "";
      const fix: string | undefined = fixes.get(alertKey);

      if (fix) {
        markdown += `\n  Fixed by OneUptime AI (verified): ${fix}`;
      }

      const codeFixes: Array<CodeFixOutcome> =
        codeFixOutcomes.get(alertKey) || [];

      if (codeFixes.length > 0) {
        markdown += AIMemory.formatCodeFixOutcomeLines(codeFixes);
      }
    }

    return markdown;
  }

  /*
   * How close each of `documents` reads to `query`, in order; all null when
   * the query says nothing a match could be made on. When a pluggable
   * `scorer` is provided, blends semantic scores with the deterministic
   * TF-IDF + concept baseline (with deterministic fallback on error).
   */
  private static async rankByMeaning(
    query: string,
    documents: Array<string>,
    scorer?: SimilarityScorer | EmbeddingSimilarityProvider | null | undefined,
  ): Promise<Array<MeaningScore | null>> {
    if (documents.length === 0) {
      return [];
    }

    if (scorer) {
      if (!query.trim()) {
        return documents.map((): null => {
          return null;
        });
      }

      return await MeaningMatch.rankWithScorer({
        query,
        documents,
        scorer,
      });
    }

    const queryTerms: MeaningTerms = MeaningMatch.read(query);

    if (queryTerms.weights.size === 0) {
      return documents.map((): null => {
        return null;
      });
    }

    return MeaningMatch.rank({
      query: queryTerms,
      documents: documents.map((document: string): MeaningTerms => {
        return MeaningMatch.read(document);
      }),
    });
  }

  /*
   * Fail-closed privacy guard for carried record IDs on an AIRun or
   * AIAgentTaskPullRequest: returns true if any carried record is of the
   * opposite kind or is not in the already-verified non-private `allowedIds`.
   */
  private static hasDisallowedCarriedRecords(data: {
    carriedIncidentIds: Array<string> | undefined;
    carriedAlertIds: Array<string> | undefined;
    kind: MemorySubjectKind;
    allowedIds: Set<string>;
  }): boolean {
    const sameKind: Array<string> =
      (data.kind === "incident"
        ? data.carriedIncidentIds
        : data.carriedAlertIds) || [];
    const otherKind: Array<string> =
      (data.kind === "incident"
        ? data.carriedAlertIds
        : data.carriedIncidentIds) || [];

    if (otherKind.length > 0) {
      return true;
    }

    for (const rawId of sameKind) {
      const normalized: string =
        typeof rawId === "string" ? rawId.trim().toLowerCase() : "";

      if (!normalized || !data.allowedIds.has(normalized)) {
        return true;
      }
    }

    return false;
  }

  // A past case is worth listing when it shares something or reads alike.
  private static isRelevant(match: MatchReasons): boolean {
    return (
      match.structuralScore > 0 ||
      Boolean(match.meaning && MeaningMatch.isMatch(match.meaning))
    );
  }

  private static score(match: MatchReasons): number {
    return (
      match.structuralScore +
      (match.meaning && MeaningMatch.isMatch(match.meaning)
        ? MEANING_SCORE_WEIGHT * match.meaning.similarity
        : 0)
    );
  }

  // The line each fix reads as in a prompt, by the same key.
  private static textsOf(fixes: Map<string, VerifiedFix>): Map<string, string> {
    const texts: Map<string, string> = new Map<string, string>();

    for (const [key, fix] of fixes) {
      texts.set(key, fix.text);
    }

    return texts;
  }

  private static lowerCased(names: Array<string>): Set<string> {
    return new Set<string>(
      names
        .map((name: string): string => {
          return name.toLowerCase();
        })
        .filter(Boolean),
    );
  }

  private static async readVerifiedFixesOf(
    data: {
      projectId: ObjectID;
      column: "incidentId" | "alertId";
      ids: Array<ObjectID>;
    } & MemoryReader,
  ): Promise<Map<string, VerifiedFix>> {
    const fixes: Map<string, VerifiedFix> = new Map<string, VerifiedFix>();

    if (data.ids.length === 0) {
      return fixes;
    }

    try {
      const suggestions: Array<AutoRemediationSuggestion> =
        await MemoryReads.orNothing(() => {
          return AutoRemediationSuggestionService.findBy({
            query: {
              projectId: data.projectId,
              [data.column]: QueryHelper.any(data.ids),
              verificationStatus: AutoRemediationVerificationStatus.Verified,
            } as never,
            select: {
              _id: true,
              incidentId: true,
              alertId: true,
              suggestionType: true,
              runbookNameSnapshot: true,
              commandPlan: true,
              createdAt: true,
            },
            sort: { createdAt: SortOrder.Descending },
            limit: MAX_FIXES_READ,
            skip: 0,
            props: MemoryReads.propsOf(data),
          });
        });

      for (const suggestion of suggestions) {
        const key: string =
          suggestion[data.column]?.toString().toLowerCase() || "";

        // The newest verified fix of each incident speaks for it.
        if (!key || fixes.has(key)) {
          continue;
        }

        const described: VerifiedFix | null =
          AIMemory.describeFixDetails(suggestion);

        if (described) {
          fixes.set(key, described);
        }
      }
    } catch (error) {
      logger.error(`AI: failed to load past incidents' fixes: ${error}`);
    }

    return fixes;
  }
}
