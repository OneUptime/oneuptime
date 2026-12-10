import AIRun from "../../../../Models/DatabaseModels/AIRun";
import Alert from "../../../../Models/DatabaseModels/Alert";
import { AlertFeedEventType } from "../../../../Models/DatabaseModels/AlertFeed";
import AutoRemediationSuggestion from "../../../../Models/DatabaseModels/AutoRemediationSuggestion";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import Incident from "../../../../Models/DatabaseModels/Incident";
import { IncidentFeedEventType } from "../../../../Models/DatabaseModels/IncidentFeed";
import Project from "../../../../Models/DatabaseModels/Project";
import AIRunStatus from "../../../../Types/AI/AIRunStatus";
import AIRunType from "../../../../Types/AI/AIRunType";
import {
  AutomaticFixPullRequest,
  AutomaticFixPullRequestDecision,
  AutomaticFixPullRequestRules,
  decideAutomaticFixPullRequest,
  describeAutomaticFixPullRequestBlocker,
  getAutomaticFixSignal,
  getAutomaticFixSwitchSelect,
} from "../../../../Types/AI/AutomaticFixPullRequests";
import {
  CodeTaskBlocker,
  CodeTaskContextInput,
  CodeTaskContextItem,
  CodeTaskContextType,
} from "../../../../Types/AI/CodeTask";
import {
  AiRemediationCommand,
  AiRemediationCommandExecutionStatus,
  AiRemediationCommandPlan,
  AiRemediationCommandPlanUtil,
  AiRemediationRollbackStatus,
  isFixRolledBack,
} from "../../../../Types/AutoRemediation/AiRemediationCommandPlan";
import {
  AiRemediationGitOpsLastingFix,
  AiRemediationGitOpsLastingFixStatus,
  AiRemediationGitOpsLastingFixTriggerReason,
  AiRemediationRevertWatch,
} from "../../../../Types/AutoRemediation/AiRemediationGitOps";
import { IncidentOrAlertTriggerEntity } from "../../../../Types/AutoRemediation/AutoRemediationTriggerEntity";
import AutoRemediationVerificationStatus from "../../../../Types/AutoRemediation/AutoRemediationVerificationStatus";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { Indigo500 } from "../../../../Types/BrandColors";
import {
  CodeRepositoryAllowance,
  EVERY_CODE_REPOSITORY,
} from "../../../../Types/CodeRepository/CodeRepositoryAllowance";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import ProductKey from "../../../../Types/Product/ProductKey";
import RunbookStepType from "../../../../Types/Runbook/RunbookStepType";
import {
  DeclaredCodeChangeTaskContext,
  DeclaredCodePrivateRecord,
  LastingGitOpsChange,
  getGitOpsDeclaredCodeChangeRequest,
  getLastingGitOpsChange,
  readDeclaredCodeChangeTaskContext,
} from "../../../../Utils/AiRemediation/DeclaredCodeChange";
import { describeGitOpsOwner } from "../../../../Utils/AiRemediation/GitOpsOwnership";
import { MarkdownText, mdText } from "../../../../Utils/Markdown/FeedMarkdown";
import Semaphore, { SemaphoreMutex } from "../../../Infrastructure/Semaphore";
import AIRunService from "../../../Services/AIRunService";
import AlertFeedService from "../../../Services/AlertFeedService";
import AlertService from "../../../Services/AlertService";
import AutoRemediationSuggestionService from "../../../Services/AutoRemediationSuggestionService";
import CodeRepositoryService from "../../../Services/CodeRepositoryService";
import IncidentFeedService from "../../../Services/IncidentFeedService";
import IncidentService from "../../../Services/IncidentService";
import ProjectService, { CurrentPlan } from "../../../Services/ProjectService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import CommandPlanExecutor from "../../AutoRemediation/CommandPlanExecutor";
import {
  DECLARED_CODE_ROLLED_BACK_MESSAGE,
  getCodeTaskPageUrl,
} from "../../AutoRemediation/DeclaredCodeChanges";
import logger from "../../Logger";
import ProductBrandingText from "../../ProductBrandingText";
import ServerProducts from "../../ServerProducts/ServerProducts";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import OpenPullRequestCap, {
  OpenPullRequestCapDecision,
} from "../CodeFix/OpenPullRequestCap";
import CodeTaskContextBuilder from "../CodeTask/CodeTaskContextBuilder";
import CodeTaskGate from "../CodeTask/CodeTaskGate";
import CodeTaskRuns from "../CodeTask/CodeTaskRuns";
import RemediationRulePullRequests from "../SRE/RemediationRulePullRequests";
import DeclaredCodeOwner, {
  DeclaredCodeOwnerCandidate,
  GitOpsOwnerResolution,
  getRepositoryFullName,
} from "./DeclaredCodeOwner";
import GitOpsInspector from "./GitOpsInspector";
import RemediationCodeRepositories from "./RemediationCodeRepositories";

/*
 * LASTING GITOPS PULL REQUEST TRIGGER (Argo CD / Flux / Helm).
 *
 * When GitOpsInspector flags a kubectl declared-field mutation as temporary
 * (Argo CD or Flux reconciles it back on its own) OR RemediationVerifier
 * observes controller drift (KubectlRevertWatch recorded `putBackAt`), this
 * trigger automatically:
 *
 *   1. Deduplicates across the remediation suggestion (per-suggestion lock +
 *      DB check of active/completed CodeFix tasks + persisted plan link), so
 *      at most 1 lasting GitOps PR is ever created per remediation suggestion.
 *   2. Resolves the owning GitOps repository via DeclaredCodeOwner (honoring
 *      rule repository allowances) and fails closed whenever no repository
 *      matches with GitOps evidence or two repositories tie ambiguously.
 *   3. Checks private-record status (fail-closed as private if the incident or
 *      alert cannot be read) and redacts private incident/alert context from
 *      the Code task and prompt so private details never leak into a git PR.
 *   4. Enqueues the lasting GitOps manifest/Helm/Kustomize PR via
 *      CodeTaskRuns.startForDeclaredCodeChange when automatic fix PRs are
 *      enabled and CodeTaskGate + OpenPullRequestCap pass — OR records a
 *      Proposed lasting GitOps PR link on the Remediation suggestion for
 *      one-click approval on the Remediation card when automatic PRs are off
 *      or soft-gated.
 *
 * WAITING FOR VERIFICATION (#13500). A lasting pull request keeps the fix's
 * change, and nothing withdraws one once it is open: no code host client
 * here can close a pull request. So it is enqueued only once the fix's
 * verification has ended - verified, with nothing to verify against, or
 * failed with its rollback settled (hasVerificationEnded) - which
 * RemediationVerifier says by calling triggerAfterVerification then. Before
 * that - a fix proposed, running, or still watched - it is only proposed,
 * whatever the automatic PR policy says: a person opens it from the fix's
 * card. A fix that was rolled back (isFixRolledBack) gets neither: its card
 * offers no pull request, and the server refuses one
 * (DeclaredCodeChanges.start).
 *
 * WITHDRAWN WITH ITS FIX (#13507). A pull request proposed while the fix ran
 * is withdrawn once its rollback settled (triggerAfterVerification): the
 * plan marks the proposal withdrawn, so it is withdrawn once, and the feed
 * says so in a note of its own. Not by editing the proposal's note: a feed
 * is a log nobody edits, and that note went to the incident's or alert's
 * Slack and Microsoft Teams channels too, which only another message
 * reaches.
 */

const LOCK_NAMESPACE: string = "GitOpsLastingFixTrigger";
const LOCK_TIMEOUT_MS: number = 30_000;
const LOCK_ACQUIRE_TIMEOUT_MS: number = 5_000;
const MAX_EXISTING_TASKS_CHECKED: number = 25;

export enum GitOpsLastingFixOutcomeKind {
  Enqueued = "enqueued",
  Proposed = "proposed",
  // A proposal withdrawn: its fix was rolled back (#13507).
  Withdrawn = "withdrawn",
  Deduped = "deduped",
  Skipped = "skipped",
}

export enum GitOpsLastingFixSkipReason {
  NotEligible = "not-eligible",
  MissingContext = "missing-context",
  // The fix did not work and was rolled back: its change is not one to keep.
  RolledBack = "rolled-back",
  AiDisabled = "ai-disabled",
  CodeProductDisabled = "code-product-disabled",
  NoRepositories = "no-repositories",
  NoMatchingRepository = "no-matching-repository",
  AmbiguousRepository = "ambiguous-repository",
  RepositoryNotFound = "repository-not-found",
  Error = "error",
}

export interface GitOpsLastingFixTriggerResult {
  kind: GitOpsLastingFixOutcomeKind;
  skipReason?: GitOpsLastingFixSkipReason | undefined;
  proposalReason?: string | undefined;
  taskId?: string | undefined;
  repositoryId?: string | undefined;
  repositoryFullName?: string | undefined;
  sequence?: number | undefined;
  redactedPrivateRecord?: boolean | undefined;
}

export interface AutoEnqueueEligibilityDecision {
  canAutoEnqueue: boolean;
  reason: string;
  llmProviderId?: string | undefined;
}

// Why a lasting pull request OneUptime could open on its own was proposed instead.
export const LASTING_FIX_WAITS_FOR_VERIFICATION_REASON: string =
  "The fix's verification has not ended: its lasting GitOps pull request is opened on its own only once it has, and never for a fix that was rolled back.";

// The suggestion as it is stored when the trigger runs.
interface StoredLastingFixSuggestion {
  // As stored, or the plan the trigger was handed when it cannot be read.
  plan: AiRemediationCommandPlan | null;
  // Only a read says it: undefined when the suggestion could not be read.
  verificationStatus: AutoRemediationVerificationStatus | undefined;
}

export default class GitOpsLastingFixTrigger {
  /*
   * Pure selection of the first eligible kubectl step in a plan for a given
   * trigger reason (temporary mutation vs controller putBackAt).
   */
  public static selectTriggerCommand(data: {
    plan: AiRemediationCommandPlan;
    triggerReason: AiRemediationGitOpsLastingFixTriggerReason;
    preferredSequence?: number | undefined;
  }): AiRemediationCommand | null {
    const isEligible: (command: AiRemediationCommand) => boolean = (
      command: AiRemediationCommand,
    ): boolean => {
      if (command.stepType !== RunbookStepType.Kubectl) {
        return false;
      }

      if (
        data.triggerReason ===
        AiRemediationGitOpsLastingFixTriggerReason.ControllerPutBack
      ) {
        return Boolean(command.revertWatch?.putBackAt);
      }

      return GitOpsInspector.isTemporaryGitOpsMutation(command.gitOps);
    };

    if (data.preferredSequence !== undefined) {
      const preferred: AiRemediationCommand | undefined =
        data.plan.commands.find((command: AiRemediationCommand): boolean => {
          return (
            command.sequence === data.preferredSequence && isEligible(command)
          );
        });

      if (preferred) {
        return preferred;
      }
    }

    return data.plan.commands.find(isEligible) || null;
  }

  /*
   * Pure conversion of a CodeRepositoryAllowance into a lower-cased Set of
   * allowed repository IDs, null when every repository is allowed, or an empty
   * Set when no repository is allowed.
   */
  public static resolveAllowedRepositoryIds(
    allowance: CodeRepositoryAllowance,
  ): ReadonlySet<string> | null {
    if (allowance.isEveryRepository) {
      return null;
    }

    return new Set<string>(
      allowance.repositoryIds.map((id: string): string => {
        return id.trim().toLowerCase();
      }),
    );
  }

  /*
   * Pure gate deciding whether a resolved GitOps lasting fix may be enqueued
   * automatically right now or should instead be proposed on the Remediation
   * card for one-click approval.
   */
  public static evaluateAutoEnqueueEligibility(data: {
    project: Project | null;
    incidentId?: ObjectID | undefined;
    alertId?: ObjectID | undefined;
    rules: AutomaticFixPullRequestRules | null;
    codeTaskBlocker: CodeTaskBlocker | null;
    openPullRequestCapAllowed: boolean;
  }): AutoEnqueueEligibilityDecision {
    if (!data.project || data.project.enableAi === false) {
      return {
        canAutoEnqueue: false,
        reason: "AI is disabled for this project.",
      };
    }

    const signal: IncidentOrAlertTriggerEntity | null = getAutomaticFixSignal({
      incidentId: data.incidentId,
      alertId: data.alertId,
    });

    if (!signal) {
      return {
        canAutoEnqueue: false,
        reason:
          "No incident or alert signal is linked to this remediation suggestion.",
      };
    }

    const decision: AutomaticFixPullRequestDecision =
      decideAutomaticFixPullRequest({
        project: data.project,
        signal,
        pullRequest: AutomaticFixPullRequest.CodeFix,
        rules: data.rules,
      });

    if (decision.blocker) {
      return {
        canAutoEnqueue: false,
        reason: describeAutomaticFixPullRequestBlocker({
          blocker: decision.blocker,
          signal,
          pullRequest: AutomaticFixPullRequest.CodeFix,
        }),
      };
    }

    if (data.codeTaskBlocker) {
      return {
        canAutoEnqueue: false,
        reason: data.codeTaskBlocker.message,
      };
    }

    if (!data.openPullRequestCapAllowed) {
      return {
        canAutoEnqueue: false,
        reason:
          "The owning GitOps repository has reached its open AI fix pull request cap.",
      };
    }

    return {
      canAutoEnqueue: true,
      reason: "",
      ...(decision.llmProviderId
        ? { llmProviderId: decision.llmProviderId }
        : {}),
    };
  }

  /*
   * Finds any existing non-failed declared-code / GitOps CodeFix task already
   * linked to this remediation suggestion (at most 1 GitOps PR per suggestion).
   */
  public static findActiveSuggestionTask(
    tasks: ReadonlyArray<AIRun>,
  ): AIRun | null {
    for (const task of tasks) {
      if (
        task.status === AIRunStatus.Error ||
        task.status === AIRunStatus.Stale ||
        task.status === AIRunStatus.Cancelled
      ) {
        continue;
      }

      const context: DeclaredCodeChangeTaskContext | null =
        readDeclaredCodeChangeTaskContext(task.taskContext?.declaredCodeChange);

      if (context && task.id) {
        return task;
      }
    }

    return null;
  }

  // Finds any existing gitOpsLastingFix recorded on any command of the plan.
  public static findExistingPlanLastingFix(
    plan: AiRemediationCommandPlan | null,
  ): {
    sequence: number;
    lastingFix: AiRemediationGitOpsLastingFix;
  } | null {
    if (!plan) {
      return null;
    }

    for (const command of plan.commands) {
      if (command.gitOpsLastingFix) {
        return {
          sequence: command.sequence,
          lastingFix: command.gitOpsLastingFix,
        };
      }
    }

    return null;
  }

  /*
   * Whether a fix's verification has ended, so OneUptime may open its
   * lasting pull request on its own (#13500): verified, with nothing to
   * verify against, or failed with its rollback settled. Not while the fix
   * is proposed, runs or is watched, nor while a failed one's rollback has
   * not settled - and not when the verification could not be read.
   */
  public static hasVerificationEnded(data: {
    verificationStatus: AutoRemediationVerificationStatus | undefined;
    plan: AiRemediationCommandPlan | null;
  }): boolean {
    switch (data.verificationStatus) {
      case AutoRemediationVerificationStatus.Verified:
      case AutoRemediationVerificationStatus.Skipped:
        return true;
      case AutoRemediationVerificationStatus.Failed:
        return Boolean(
          data.plan?.rollbackStatus &&
            data.plan.rollbackStatus !==
              AiRemediationRollbackStatus.NotAttempted,
        );
      default:
        return false;
    }
  }

  /*
   * For a kubectl fix KubectlRevertWatch observed controller drift
   * (`putBackAt`) on: RemediationVerifier calls it through
   * triggerAfterVerification, once the fix's rollback settled. Never
   * throws.
   */
  @CaptureSpan()
  public static async triggerForPutBack(data: {
    suggestion: AutoRemediationSuggestion;
    command: AiRemediationCommand;
    watch: AiRemediationRevertWatch;
  }): Promise<GitOpsLastingFixTriggerResult> {
    try {
      if (
        data.command.stepType !== RunbookStepType.Kubectl ||
        !data.watch.putBackAt
      ) {
        return {
          kind: GitOpsLastingFixOutcomeKind.Skipped,
          skipReason: GitOpsLastingFixSkipReason.NotEligible,
        };
      }

      return await GitOpsLastingFixTrigger.trigger({
        suggestion: data.suggestion,
        command: data.command,
        watch: data.watch,
        triggerReason:
          AiRemediationGitOpsLastingFixTriggerReason.ControllerPutBack,
      });
    } catch (error) {
      logger.error(
        `GitOpsLastingFixTrigger: failed on putBackAt for suggestion ${data.suggestion.id?.toString()}: ${error}`,
      );
      return {
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.Error,
      };
    }
  }

  /*
   * Triggered when GitOpsInspector flags a declared-field kubectl mutation as
   * temporary (Argo CD / Flux reconciles it back on its own): as a fix with
   * one is proposed or runs, when it only proposes the lasting pull request
   * (#13500), and through triggerAfterVerification once the fix's
   * verification ended. Never throws.
   */
  @CaptureSpan()
  public static async triggerForTemporaryMutation(data: {
    suggestion: AutoRemediationSuggestion;
    plan?: AiRemediationCommandPlan | undefined;
    command?: AiRemediationCommand | undefined;
  }): Promise<GitOpsLastingFixTriggerResult> {
    try {
      const command: AiRemediationCommand | null = data.command
        ? data.command.stepType === RunbookStepType.Kubectl &&
          GitOpsInspector.isTemporaryGitOpsMutation(data.command.gitOps)
          ? data.command
          : null
        : data.plan
          ? GitOpsLastingFixTrigger.selectTriggerCommand({
              plan: data.plan,
              triggerReason:
                AiRemediationGitOpsLastingFixTriggerReason.TemporaryMutation,
            })
          : null;

      if (!command) {
        return {
          kind: GitOpsLastingFixOutcomeKind.Skipped,
          skipReason: GitOpsLastingFixSkipReason.NotEligible,
        };
      }

      return await GitOpsLastingFixTrigger.trigger({
        suggestion: data.suggestion,
        command,
        watch: command.revertWatch,
        triggerReason:
          AiRemediationGitOpsLastingFixTriggerReason.TemporaryMutation,
      });
    } catch (error) {
      logger.error(
        `GitOpsLastingFixTrigger: failed on temporary mutation for suggestion ${data.suggestion.id?.toString()}: ${error}`,
      );
      return {
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.Error,
      };
    }
  }

  /*
   * Triggered by RemediationVerifier once a kubectl fix's verification has
   * ended - and, for one that failed it, once its rollback settled
   * (#13500) - when OneUptime may open the lasting pull request it held
   * back until then. For the first step that ran which verification found
   * put back (read from the plan as stored, where verification recorded
   * it), else the first that ran which Argo CD or Flux reconciles back on
   * its own. A change that never ran has nothing to keep, and a fix that
   * was rolled back gets nothing: the pull request proposed for it while it
   * ran is withdrawn instead (#13507). Never throws.
   */
  @CaptureSpan()
  public static async triggerAfterVerification(data: {
    suggestion: AutoRemediationSuggestion;
  }): Promise<GitOpsLastingFixTriggerResult> {
    const { suggestion } = data;

    try {
      /*
       * No step a GitOps owner declares, or that verification watched: none
       * to make last, and nothing to read again.
       */
      const handed: AiRemediationCommandPlan | null =
        AiRemediationCommandPlanUtil.parse(suggestion.commandPlan);
      const mayLast: boolean = Boolean(
        handed?.commands.some((command: AiRemediationCommand): boolean => {
          return (
            command.stepType === RunbookStepType.Kubectl &&
            Boolean(command.gitOps || command.revertWatch)
          );
        }),
      );

      if (!mayLast) {
        return {
          kind: GitOpsLastingFixOutcomeKind.Skipped,
          skipReason: GitOpsLastingFixSkipReason.NotEligible,
        };
      }

      if (!suggestion.id || !suggestion.projectId) {
        return {
          kind: GitOpsLastingFixOutcomeKind.Skipped,
          skipReason: GitOpsLastingFixSkipReason.MissingContext,
        };
      }

      const stored: StoredLastingFixSuggestion =
        await GitOpsLastingFixTrigger.readStoredSuggestion({
          projectId: suggestion.projectId,
          suggestionId: suggestion.id,
          fallback: suggestion.commandPlan,
        });

      /*
       * A fix that was rolled back has no change to keep (#13500): what was
       * proposed for it is withdrawn, whichever step it was proposed for,
       * whether or not that step ran (#13507).
       */
      if (stored.plan && isFixRolledBack(stored.plan)) {
        return await GitOpsLastingFixTrigger.withdrawProposal({
          suggestion,
          projectId: suggestion.projectId,
          suggestionId: suggestion.id,
        });
      }

      // Only a change that ran has anything to keep.
      const ran: AiRemediationCommandPlan = {
        commands: (stored.plan?.commands || []).filter(
          (command: AiRemediationCommand): boolean => {
            return (
              command.execution?.status ===
              AiRemediationCommandExecutionStatus.Succeeded
            );
          },
        ),
      };
      const putBack: AiRemediationCommand | null =
        GitOpsLastingFixTrigger.selectTriggerCommand({
          plan: ran,
          triggerReason:
            AiRemediationGitOpsLastingFixTriggerReason.ControllerPutBack,
        });

      if (putBack?.revertWatch) {
        return await GitOpsLastingFixTrigger.triggerForPutBack({
          suggestion,
          command: putBack,
          watch: putBack.revertWatch,
        });
      }

      return await GitOpsLastingFixTrigger.triggerForTemporaryMutation({
        suggestion,
        plan: ran,
      });
    } catch (error) {
      logger.error(
        `GitOpsLastingFixTrigger: failed after the verification of suggestion ${suggestion.id?.toString()}: ${error}`,
      );
      return {
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.Error,
      };
    }
  }

  /*
   * The lasting pull request proposed for a fix that was then rolled back
   * (#13507): its card no longer offers it and the server refuses it
   * (#13500), but its note on the feed still asked for it. Marked withdrawn
   * on the plan, and the feed says so - once: a proposal withdrawn already
   * is left as it is. Read again under the lock a proposal is recorded
   * under, so one recorded while the fix was being rolled back is withdrawn
   * too, and none is recorded once the rollback shows (trigger, step 0).
   */
  private static async withdrawProposal(data: {
    suggestion: AutoRemediationSuggestion;
    projectId: ObjectID;
    suggestionId: ObjectID;
  }): Promise<GitOpsLastingFixTriggerResult> {
    const mutex: SemaphoreMutex | null =
      await GitOpsLastingFixTrigger.lockSuggestion(data.suggestionId);

    try {
      const plan: AiRemediationCommandPlan | null = (
        await GitOpsLastingFixTrigger.readStoredSuggestion({
          projectId: data.projectId,
          suggestionId: data.suggestionId,
          fallback: data.suggestion.commandPlan,
        })
      ).plan;
      const proposal: {
        sequence: number;
        lastingFix: AiRemediationGitOpsLastingFix;
      } | null = GitOpsLastingFixTrigger.findExistingPlanLastingFix(plan);

      if (
        !plan ||
        !isFixRolledBack(plan) ||
        proposal?.lastingFix.status !==
          AiRemediationGitOpsLastingFixStatus.Proposed
      ) {
        return {
          kind: GitOpsLastingFixOutcomeKind.Skipped,
          skipReason: GitOpsLastingFixSkipReason.RolledBack,
        };
      }

      await CommandPlanExecutor.recordGitOpsLastingFix({
        suggestionId: data.suggestionId,
        sequence: proposal.sequence,
        lastingFix: {
          ...proposal.lastingFix,
          status: AiRemediationGitOpsLastingFixStatus.Withdrawn,
        },
      });

      const command: AiRemediationCommand | undefined = plan.commands.find(
        (candidate: AiRemediationCommand): boolean => {
          return candidate.sequence === proposal.sequence;
        },
      );

      await GitOpsLastingFixTrigger.postFeedNote({
        suggestion: data.suggestion,
        markdown: GitOpsLastingFixTrigger.buildWithdrawnFeedMarkdown({
          repositoryFullName: proposal.lastingFix.repositoryFullName,
          change: command
            ? getLastingGitOpsChange({
                command: command.command,
                gitOps: command.gitOps,
                revertWatch: command.revertWatch,
              })
            : null,
        }),
      });

      return {
        kind: GitOpsLastingFixOutcomeKind.Withdrawn,
        repositoryId: proposal.lastingFix.repositoryId,
        repositoryFullName: proposal.lastingFix.repositoryFullName,
        sequence: proposal.sequence,
      };
    } finally {
      await GitOpsLastingFixTrigger.unlockSuggestion(mutex);
    }
  }

  private static async trigger(data: {
    suggestion: AutoRemediationSuggestion;
    command: AiRemediationCommand;
    watch?: AiRemediationRevertWatch | undefined;
    triggerReason: AiRemediationGitOpsLastingFixTriggerReason;
  }): Promise<GitOpsLastingFixTriggerResult> {
    const { suggestion, command, triggerReason } = data;
    const suggestionId: ObjectID | null | undefined = suggestion.id;
    const projectId: ObjectID | undefined = suggestion.projectId;

    if (!suggestionId || !projectId) {
      return {
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.MissingContext,
      };
    }

    const effectiveWatch: AiRemediationRevertWatch | undefined =
      data.watch || command.revertWatch;
    const change: LastingGitOpsChange | null = getLastingGitOpsChange({
      command: command.command,
      gitOps: command.gitOps,
      revertWatch: effectiveWatch,
    });

    if (!change) {
      return {
        kind: GitOpsLastingFixOutcomeKind.Skipped,
        skipReason: GitOpsLastingFixSkipReason.NotEligible,
      };
    }

    const mutex: SemaphoreMutex | null =
      await GitOpsLastingFixTrigger.lockSuggestion(suggestionId);

    try {
      /*
       * 0. The fix as it stands now, not as the caller read it (#13500): a
       * fix that did not work and was rolled back has no change to keep -
       * its card offers no pull request, and the server refuses one
       * (isFixRolledBack) - so it gets neither a pull request nor a
       * proposal.
       */
      const stored: StoredLastingFixSuggestion =
        await GitOpsLastingFixTrigger.readStoredSuggestion({
          projectId,
          suggestionId,
          fallback: suggestion.commandPlan,
        });
      const storedPlan: AiRemediationCommandPlan | null = stored.plan;

      if (storedPlan && isFixRolledBack(storedPlan)) {
        return {
          kind: GitOpsLastingFixOutcomeKind.Skipped,
          skipReason: GitOpsLastingFixSkipReason.RolledBack,
        };
      }

      // 1. Dedupe: at most 1 GitOps lasting-fix PR per remediation suggestion.
      const existingTasks: Array<AIRun> = await AIRunService.findBy({
        query: {
          projectId,
          runType: AIRunType.CodeFix,
          triggeredByAutoRemediationSuggestionId: suggestionId,
          codeTaskId: QueryHelper.isNull(),
        },
        select: {
          _id: true,
          status: true,
          codeRepositoryId: true,
          taskContext: true,
        },
        sort: { createdAt: SortOrder.Descending },
        limit: MAX_EXISTING_TASKS_CHECKED,
        skip: 0,
        props: { isRoot: true },
      });

      const activeTask: AIRun | null =
        GitOpsLastingFixTrigger.findActiveSuggestionTask(existingTasks);

      if (activeTask && activeTask.id) {
        return {
          kind: GitOpsLastingFixOutcomeKind.Deduped,
          taskId: activeTask.id.toString(),
          repositoryId: activeTask.codeRepositoryId?.toString(),
          sequence: command.sequence,
        };
      }

      const existingPlanLink: {
        sequence: number;
        lastingFix: AiRemediationGitOpsLastingFix;
      } | null = GitOpsLastingFixTrigger.findExistingPlanLastingFix(storedPlan);

      if (
        existingPlanLink &&
        existingPlanLink.lastingFix.status ===
          AiRemediationGitOpsLastingFixStatus.Enqueued &&
        existingPlanLink.lastingFix.taskId
      ) {
        return {
          kind: GitOpsLastingFixOutcomeKind.Deduped,
          taskId: existingPlanLink.lastingFix.taskId,
          repositoryId: existingPlanLink.lastingFix.repositoryId,
          repositoryFullName: existingPlanLink.lastingFix.repositoryFullName,
          sequence: existingPlanLink.sequence,
        };
      }

      // 2. Fail-closed checks: Code product on and project AI enabled.
      const codeProductOff: unknown =
        await ServerProducts.getOffReasonOfServerWork(ProductKey.Code);

      if (codeProductOff) {
        return {
          kind: GitOpsLastingFixOutcomeKind.Skipped,
          skipReason: GitOpsLastingFixSkipReason.CodeProductDisabled,
        };
      }

      const signal: IncidentOrAlertTriggerEntity | null = getAutomaticFixSignal(
        {
          incidentId: suggestion.incidentId,
          alertId: suggestion.alertId,
        },
      );

      const project: Project | null = await ProjectService.findOneById({
        id: projectId,
        select: {
          _id: true,
          enableAi: true,
          ...(signal ? getAutomaticFixSwitchSelect(signal) : {}),
        },
        props: { isRoot: true },
      });

      if (!project || project.enableAi === false) {
        return {
          kind: GitOpsLastingFixOutcomeKind.Skipped,
          skipReason: GitOpsLastingFixSkipReason.AiDisabled,
        };
      }

      // 3. Automatic PR policy + rule repository scope.
      const rules: AutomaticFixPullRequestRules | null = signal
        ? await RemediationRulePullRequests.getRulesForSignal({
            projectId,
            incidentId: suggestion.incidentId,
            alertId: suggestion.alertId,
          })
        : null;
      const policyDecision: AutomaticFixPullRequestDecision | null = signal
        ? decideAutomaticFixPullRequest({
            project,
            signal,
            pullRequest: AutomaticFixPullRequest.CodeFix,
            rules,
          })
        : null;

      let repositoryAllowance: CodeRepositoryAllowance = EVERY_CODE_REPOSITORY;

      if (policyDecision && !policyDecision.blocker) {
        repositoryAllowance = policyDecision.repositories;
      } else if (suggestion.autoRemediationRuleId) {
        repositoryAllowance = await RemediationCodeRepositories.forRule({
          projectId,
          autoRemediationRuleId: suggestion.autoRemediationRuleId,
        });
      }

      const allowedRepositoryIds: ReadonlySet<string> | null =
        GitOpsLastingFixTrigger.resolveAllowedRepositoryIds(
          repositoryAllowance,
        );

      if (allowedRepositoryIds && allowedRepositoryIds.size === 0) {
        return {
          kind: GitOpsLastingFixOutcomeKind.Skipped,
          skipReason: GitOpsLastingFixSkipReason.NoMatchingRepository,
        };
      }

      // 4. Resolve owning GitOps repository via DeclaredCodeOwner (fail closed!).
      const candidates: Array<DeclaredCodeOwnerCandidate> =
        await DeclaredCodeOwner.findGitOpsCandidates({
          projectId,
          gitOps: command.gitOps,
          watch: effectiveWatch,
          allowedRepositoryIds,
        });

      const resolution: GitOpsOwnerResolution =
        DeclaredCodeOwner.selectAutomaticGitOpsOwner({
          candidates,
          hasKnownGitOpsController: Boolean(command.gitOps),
        });

      if (!resolution.matched) {
        const skipReason: GitOpsLastingFixSkipReason =
          resolution.reason === "no-repositories"
            ? GitOpsLastingFixSkipReason.NoRepositories
            : resolution.reason === "ambiguous-repository"
              ? GitOpsLastingFixSkipReason.AmbiguousRepository
              : GitOpsLastingFixSkipReason.NoMatchingRepository;

        return {
          kind: GitOpsLastingFixOutcomeKind.Skipped,
          skipReason,
        };
      }

      const resolvedCandidate: DeclaredCodeOwnerCandidate =
        resolution.candidate;
      const repositoryFullName: string = getRepositoryFullName(
        resolvedCandidate.repository,
      );

      // 5. Privacy check: fail closed as private if the incident/alert cannot be read.
      const privateRecord: DeclaredCodePrivateRecord | null =
        await GitOpsLastingFixTrigger.getPrivateRecordFailClosed(suggestion);
      const isPrivateRecord: boolean = privateRecord !== null;

      // 6. Load full repository row and check CodeTaskGate + OpenPullRequestCap.
      const repository: CodeRepository | null =
        await CodeRepositoryService.findOneBy({
          query: {
            _id: resolvedCandidate.repository.id,
            projectId,
          },
          select: {
            _id: true,
            name: true,
            organizationName: true,
            repositoryName: true,
            maxOpenFixPullRequests: true,
          },
          props: { isRoot: true },
        });

      if (!repository || !repository.id) {
        return {
          kind: GitOpsLastingFixOutcomeKind.Skipped,
          skipReason: GitOpsLastingFixSkipReason.RepositoryNotFound,
        };
      }

      let codeTaskBlocker: CodeTaskBlocker | null = null;
      let openPullRequestCapAllowed: boolean = true;

      if (policyDecision && !policyDecision.blocker) {
        const currentPlan: CurrentPlan =
          await ProjectService.getCurrentPlan(projectId);
        const gateProps: DatabaseCommonInteractionProps = {
          isRoot: true,
          ...(currentPlan.plan ? { currentPlan: currentPlan.plan } : {}),
          isSubscriptionUnpaid: currentPlan.isSubscriptionUnpaid,
        };

        codeTaskBlocker = await CodeTaskGate.getBlocker({
          props: gateProps,
          projectId,
          repository,
          canAsk: true,
        });

        if (!codeTaskBlocker) {
          const capDecision: OpenPullRequestCapDecision =
            await OpenPullRequestCap.checkForRepository({
              codeRepositoryId: repository.id,
              configuredLimit: repository.maxOpenFixPullRequests ?? null,
            });
          openPullRequestCapAllowed = capDecision.allowed;
        }
      }

      const enqueueDecision: AutoEnqueueEligibilityDecision =
        GitOpsLastingFixTrigger.evaluateAutoEnqueueEligibility({
          project,
          incidentId: suggestion.incidentId,
          alertId: suggestion.alertId,
          rules,
          codeTaskBlocker,
          openPullRequestCapAllowed,
        });

      const triggeredAt: string = OneUptimeDate.getCurrentDate().toISOString();

      /*
       * Opened on its own only once the fix's verification has ended
       * (#13500): until then the fix may still be rolled back, and a pull
       * request opened for it could not be closed. Proposed instead.
       */
      const hasVerificationEnded: boolean =
        GitOpsLastingFixTrigger.hasVerificationEnded(stored);

      // 7A. Enqueue lasting GitOps PR Code task directly when automatic PRs are eligible.
      if (enqueueDecision.canAutoEnqueue && hasVerificationEnded) {
        const message: string = getGitOpsDeclaredCodeChangeRequest({
          change,
          gitOps: command.gitOps,
          revertWatch: effectiveWatch,
          triggerReason,
          hasLiveChangeRun:
            command.execution?.status ===
            AiRemediationCommandExecutionStatus.Succeeded,
          matchedPaths: resolvedCandidate.matchedPaths,
          isPrivateRecord,
        });

        /*
         * Privacy redaction (#9165): a private incident or alert is NEVER added
         * to the Code task's context because the resulting pull request is
         * visible to everyone with access to the GitOps repository.
         */
        const inputs: Array<CodeTaskContextInput> = [];

        if (!privateRecord && suggestion.incidentId) {
          inputs.push({
            type: CodeTaskContextType.Incident,
            id: suggestion.incidentId.toString(),
          });
        } else if (!privateRecord && suggestion.alertId) {
          inputs.push({
            type: CodeTaskContextType.Alert,
            id: suggestion.alertId.toString(),
          });
        }

        let context: Array<CodeTaskContextItem> = [];

        if (inputs.length > 0) {
          try {
            context = await CodeTaskContextBuilder.build({
              inputs,
              projectId,
              props: { isRoot: true },
            });
          } catch (error) {
            logger.debug(
              `GitOpsLastingFixTrigger: could not attach public record context to task: ${
                error instanceof Error ? error.message : String(error)
              }`,
            );
          }
        }

        const managedAsCode: string = command.gitOps
          ? describeGitOpsOwner(command.gitOps)
          : "GitOps";
        const declaredCodeChange: DeclaredCodeChangeTaskContext = {
          suggestionId: suggestionId.toString(),
          sequence: command.sequence,
          resourceType: "KubernetesCluster",
          resourceId: command.kubernetesClusterId || "",
          command: command.command,
          managedAsCode,
        };

        const task: AIRun = await CodeTaskRuns.startForDeclaredCodeChange({
          projectId,
          repository,
          message,
          context,
          declaredCodeChange,
          ...(enqueueDecision.llmProviderId &&
          ObjectID.isValidUUID(enqueueDecision.llmProviderId)
            ? { llmProviderId: new ObjectID(enqueueDecision.llmProviderId) }
            : {}),
        });

        const taskId: string = task.id!.toString();
        const lastingFix: AiRemediationGitOpsLastingFix = {
          status: AiRemediationGitOpsLastingFixStatus.Enqueued,
          triggerReason,
          repositoryId: repository.id.toString(),
          repositoryFullName,
          taskId,
          ...(resolvedCandidate.matchedPaths.length > 0
            ? { matchedPaths: resolvedCandidate.matchedPaths }
            : {}),
          triggeredAt,
          ...(isPrivateRecord ? { redactedPrivateRecord: true } : {}),
        };

        command.gitOpsLastingFix = lastingFix;
        await CommandPlanExecutor.recordGitOpsLastingFix({
          suggestionId,
          sequence: command.sequence,
          lastingFix,
        });

        await GitOpsLastingFixTrigger.postFeedNote({
          suggestion,
          markdown: GitOpsLastingFixTrigger.buildEnqueuedFeedMarkdown({
            projectId,
            taskId: task.id!,
            repositoryFullName,
            change,
            triggerReason,
          }),
        });

        return {
          kind: GitOpsLastingFixOutcomeKind.Enqueued,
          taskId,
          repositoryId: repository.id.toString(),
          repositoryFullName,
          sequence: command.sequence,
          redactedPrivateRecord: isPrivateRecord,
        };
      }

      // 7B. Otherwise, propose the lasting GitOps PR on the Remediation card for one-click approval.
      const proposalReason: string = enqueueDecision.canAutoEnqueue
        ? LASTING_FIX_WAITS_FOR_VERIFICATION_REASON
        : enqueueDecision.reason;

      if (
        existingPlanLink &&
        existingPlanLink.lastingFix.status ===
          AiRemediationGitOpsLastingFixStatus.Proposed
      ) {
        return {
          kind: GitOpsLastingFixOutcomeKind.Deduped,
          proposalReason,
          repositoryId: existingPlanLink.lastingFix.repositoryId,
          repositoryFullName: existingPlanLink.lastingFix.repositoryFullName,
          sequence: existingPlanLink.sequence,
          redactedPrivateRecord: isPrivateRecord,
        };
      }

      const proposedFix: AiRemediationGitOpsLastingFix = {
        status: AiRemediationGitOpsLastingFixStatus.Proposed,
        triggerReason,
        repositoryId: repository.id.toString(),
        repositoryFullName,
        ...(resolvedCandidate.matchedPaths.length > 0
          ? { matchedPaths: resolvedCandidate.matchedPaths }
          : {}),
        triggeredAt,
        ...(isPrivateRecord ? { redactedPrivateRecord: true } : {}),
      };

      command.gitOpsLastingFix = proposedFix;
      await CommandPlanExecutor.recordGitOpsLastingFix({
        suggestionId,
        sequence: command.sequence,
        lastingFix: proposedFix,
      });

      await GitOpsLastingFixTrigger.postFeedNote({
        suggestion,
        markdown: GitOpsLastingFixTrigger.buildProposedFeedMarkdown({
          repositoryFullName,
          change,
          triggerReason,
        }),
      });

      return {
        kind: GitOpsLastingFixOutcomeKind.Proposed,
        proposalReason,
        repositoryId: repository.id.toString(),
        repositoryFullName,
        sequence: command.sequence,
        redactedPrivateRecord: isPrivateRecord,
      };
    } finally {
      await GitOpsLastingFixTrigger.unlockSuggestion(mutex);
    }
  }

  /*
   * Checks whether the suggestion's incident or alert is private. Fails CLOSED
   * as private if the record is missing or unreadable so private details can
   * never leak into a repository pull request.
   */
  private static async getPrivateRecordFailClosed(
    suggestion: AutoRemediationSuggestion,
  ): Promise<DeclaredCodePrivateRecord | null> {
    if (suggestion.incidentId) {
      try {
        const incident: Incident | null = await IncidentService.findOneById({
          id: suggestion.incidentId,
          select: { _id: true, isPrivate: true },
          props: { isRoot: true },
        });

        if (!incident || incident.isPrivate === true) {
          return "incident";
        }

        return null;
      } catch (error) {
        logger.warn(
          `GitOpsLastingFixTrigger: could not read incident privacy for ${suggestion.incidentId.toString()}; treating as private: ${error}`,
        );
        return "incident";
      }
    }

    if (suggestion.alertId) {
      try {
        const alert: Alert | null = await AlertService.findOneById({
          id: suggestion.alertId,
          select: { _id: true, isPrivate: true },
          props: { isRoot: true },
        });

        if (!alert || alert.isPrivate === true) {
          return "alert";
        }

        return null;
      } catch (error) {
        logger.warn(
          `GitOpsLastingFixTrigger: could not read alert privacy for ${suggestion.alertId.toString()}; treating as private: ${error}`,
        );
        return "alert";
      }
    }

    return null;
  }

  /*
   * The suggestion as it is stored now: its plan - what verification
   * recorded, and how its rollback stands - and its verification. When it
   * cannot be read, the plan the caller handed in, and a verification
   * nobody can say has ended (#13500).
   */
  private static async readStoredSuggestion(data: {
    projectId: ObjectID;
    suggestionId: ObjectID;
    fallback: JSONObject | null | undefined;
  }): Promise<StoredLastingFixSuggestion> {
    try {
      const fresh: AutoRemediationSuggestion | null =
        await AutoRemediationSuggestionService.findOneBy({
          query: {
            _id: data.suggestionId.toString(),
            projectId: data.projectId,
          },
          select: { _id: true, commandPlan: true, verificationStatus: true },
          props: { isRoot: true },
        });

      if (fresh) {
        return {
          plan: AiRemediationCommandPlanUtil.parse(
            fresh.commandPlan || data.fallback,
          ),
          verificationStatus: fresh.verificationStatus || undefined,
        };
      }
    } catch (error) {
      logger.debug(
        `GitOpsLastingFixTrigger: could not read suggestion ${data.suggestionId.toString()}; using the plan it was handed: ${error}`,
      );
    }

    // Fall back to the in-memory plan carried on the suggestion.
    return {
      plan: AiRemediationCommandPlanUtil.parse(data.fallback),
      verificationStatus: undefined,
    };
  }

  private static buildEnqueuedFeedMarkdown(data: {
    projectId: ObjectID;
    taskId: ObjectID;
    repositoryFullName: string;
    change: LastingGitOpsChange;
    triggerReason: AiRemediationGitOpsLastingFixTriggerReason;
  }): string {
    const product: string = ProductBrandingText.getProductName();
    const taskUrl: string = getCodeTaskPageUrl({
      projectId: data.projectId,
      taskId: data.taskId,
    });
    const why: string =
      data.triggerReason ===
      AiRemediationGitOpsLastingFixTriggerReason.ControllerPutBack
        ? "because the GitOps controller reverted the live kubectl change"
        : "because the live kubectl change is temporary under GitOps reconciliation";

    return mdText`${product} AI queued a lasting GitOps pull request in ${data.repositoryFullName} ${why}: ${data.change.sentence}. [View the task](${taskUrl})`.toString();
  }

  private static buildProposedFeedMarkdown(data: {
    repositoryFullName: string;
    change: LastingGitOpsChange;
    triggerReason: AiRemediationGitOpsLastingFixTriggerReason;
  }): string {
    const product: string = ProductBrandingText.getProductName();
    const why: string =
      data.triggerReason ===
      AiRemediationGitOpsLastingFixTriggerReason.ControllerPutBack
        ? "the GitOps controller reverted the live kubectl change"
        : "the live kubectl change is temporary under GitOps reconciliation";

    return mdText`${product} AI matched ${data.repositoryFullName} as the owning GitOps repository (${why}). Open the remediation card to approve the lasting GitOps pull request with one click: ${data.change.sentence}.`.toString();
  }

  /*
   * The proposal's withdrawal (#13507), in the words the server refuses
   * its pull request with (DeclaredCodeChanges.start), naming what was
   * proposed as the proposal's note named it.
   */
  private static buildWithdrawnFeedMarkdown(data: {
    repositoryFullName: string;
    change: LastingGitOpsChange | null;
  }): string {
    const product: string = ProductBrandingText.getProductName();
    const what: MarkdownText | string = data.change
      ? mdText`: ${data.change.sentence}`
      : "";

    return mdText`${product} AI withdrew the lasting GitOps pull request it proposed in ${data.repositoryFullName}${what}. ${DECLARED_CODE_ROLLED_BACK_MESSAGE}`.toString();
  }

  private static async postFeedNote(data: {
    suggestion: AutoRemediationSuggestion;
    markdown: string;
  }): Promise<void> {
    try {
      if (data.suggestion.incidentId && data.suggestion.projectId) {
        const incidentProductOff: unknown =
          await ServerProducts.getOffReasonOfServerWork(ProductKey.Incidents);

        if (incidentProductOff) {
          return;
        }

        await IncidentFeedService.createIncidentFeedItem({
          incidentId: data.suggestion.incidentId,
          projectId: data.suggestion.projectId,
          incidentFeedEventType: IncidentFeedEventType.AutoRemediation,
          displayColor: Indigo500,
          feedInfoInMarkdown: data.markdown,
          workspaceNotification: {
            sendWorkspaceNotification: true,
            leadWithAuthor: false,
          },
        });
      } else if (data.suggestion.alertId && data.suggestion.projectId) {
        const alertProductOff: unknown =
          await ServerProducts.getOffReasonOfServerWork(ProductKey.Alerts);

        if (alertProductOff) {
          return;
        }

        await AlertFeedService.createAlertFeedItem({
          alertId: data.suggestion.alertId,
          projectId: data.suggestion.projectId,
          alertFeedEventType: AlertFeedEventType.AutoRemediation,
          displayColor: Indigo500,
          feedInfoInMarkdown: data.markdown,
          workspaceNotification: {
            sendWorkspaceNotification: true,
            leadWithAuthor: false,
          },
        });
      }
    } catch (error) {
      logger.error(
        `GitOpsLastingFixTrigger: could not post feed note for suggestion ${data.suggestion.id?.toString()}: ${error}`,
      );
    }
  }

  private static async lockSuggestion(
    suggestionId: ObjectID,
  ): Promise<SemaphoreMutex | null> {
    try {
      return await Semaphore.lock({
        key: suggestionId.toString(),
        namespace: LOCK_NAMESPACE,
        lockTimeout: LOCK_TIMEOUT_MS,
        acquireTimeout: LOCK_ACQUIRE_TIMEOUT_MS,
      });
    } catch (error) {
      logger.debug(
        `GitOpsLastingFixTrigger: could not lock suggestion ${suggestionId.toString()}; continuing without lock: ${error}`,
      );
      return null;
    }
  }

  private static async unlockSuggestion(
    mutex: SemaphoreMutex | null,
  ): Promise<void> {
    if (!mutex) {
      return;
    }

    try {
      await Semaphore.release(mutex);
    } catch (error) {
      logger.debug(
        `GitOpsLastingFixTrigger: failed to release suggestion lock: ${error}`,
      );
    }
  }
}
