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
} from "../../../../Types/AutoRemediation/AiRemediationCommandPlan";
import {
  AiRemediationGitOpsLastingFix,
  AiRemediationGitOpsLastingFixStatus,
  AiRemediationGitOpsLastingFixTriggerReason,
  AiRemediationRevertWatch,
} from "../../../../Types/AutoRemediation/AiRemediationGitOps";
import { IncidentOrAlertTriggerEntity } from "../../../../Types/AutoRemediation/AutoRemediationTriggerEntity";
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
import { mdText } from "../../../../Utils/Markdown/FeedMarkdown";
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
import { getCodeTaskPageUrl } from "../../AutoRemediation/DeclaredCodeChanges";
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
 */

const LOCK_NAMESPACE: string = "GitOpsLastingFixTrigger";
const LOCK_TIMEOUT_MS: number = 30_000;
const LOCK_ACQUIRE_TIMEOUT_MS: number = 5_000;
const MAX_EXISTING_TASKS_CHECKED: number = 25;

export enum GitOpsLastingFixOutcomeKind {
  Enqueued = "enqueued",
  Proposed = "proposed",
  Deduped = "deduped",
  Skipped = "skipped",
}

export enum GitOpsLastingFixSkipReason {
  NotEligible = "not-eligible",
  MissingContext = "missing-context",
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
   * Triggered by RemediationVerifier when KubectlRevertWatch observes
   * controller drift (`putBackAt`) on a kubectl fix. Never throws.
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
   * temporary (Argo CD / Flux reconciles it back on its own). Never throws.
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

      const storedPlan: AiRemediationCommandPlan | null =
        await GitOpsLastingFixTrigger.readStoredPlan({
          projectId,
          suggestionId,
          fallback: suggestion.commandPlan,
        });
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

      // 7A. Enqueue lasting GitOps PR Code task directly when automatic PRs are eligible.
      if (enqueueDecision.canAutoEnqueue) {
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
      if (
        existingPlanLink &&
        existingPlanLink.lastingFix.status ===
          AiRemediationGitOpsLastingFixStatus.Proposed
      ) {
        return {
          kind: GitOpsLastingFixOutcomeKind.Deduped,
          proposalReason: enqueueDecision.reason,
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
        proposalReason: enqueueDecision.reason,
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

  private static async readStoredPlan(data: {
    projectId: ObjectID;
    suggestionId: ObjectID;
    fallback: JSONObject | null | undefined;
  }): Promise<AiRemediationCommandPlan | null> {
    try {
      const fresh: AutoRemediationSuggestion | null =
        await AutoRemediationSuggestionService.findOneBy({
          query: {
            _id: data.suggestionId.toString(),
            projectId: data.projectId,
          },
          select: { _id: true, commandPlan: true },
          props: { isRoot: true },
        });

      if (fresh?.commandPlan) {
        return AiRemediationCommandPlanUtil.parse(fresh.commandPlan);
      }
    } catch {
      // Fall back to the in-memory plan carried on the suggestion.
    }

    return AiRemediationCommandPlanUtil.parse(data.fallback);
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
