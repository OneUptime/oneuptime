import ObjectID from "../../../Types/ObjectID";
import OneUptimeDate from "../../../Types/Date";
import AutoRemediationSuggestion from "../../../Models/DatabaseModels/AutoRemediationSuggestion";
import RunnerJob from "../../../Models/DatabaseModels/RunnerJob";
import { AlertFeedEventType } from "../../../Models/DatabaseModels/AlertFeed";
import { IncidentFeedEventType } from "../../../Models/DatabaseModels/IncidentFeed";
import AutoRemediationSuggestionStatus from "../../../Types/AutoRemediation/AutoRemediationSuggestionStatus";
import AutoRemediationSuggestionType from "../../../Types/AutoRemediation/AutoRemediationSuggestionType";
import AutoRemediationVerificationStatus from "../../../Types/AutoRemediation/AutoRemediationVerificationStatus";
import {
  AiRemediationCommand,
  AiRemediationCommandExecutionState,
  AiRemediationCommandExecutionStatus,
  AiRemediationCommandPlan,
  AiRemediationCommandPlanUtil,
  AiRemediationCommandPolicyVerdict,
  AiRemediationPlanExecutionStatus,
  AiRemediationRollbackStatus,
  REMOVED_SSH_COMMAND_MESSAGE,
  getForwardCommandStepId,
  getRollbackCommandStepId,
  isRemovedSshCommand,
  isSettledCommandExecutionStatus,
} from "../../../Types/AutoRemediation/AiRemediationCommandPlan";
import { TelemetryVerificationBaseline } from "../../../Types/AutoRemediation/TelemetryVerificationBaseline";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import CommandPolicy from "../../../Utils/AiRemediation/CommandPolicy";
import KubectlPolicy, {
  KubectlAutoExecutionVerdict,
  KubectlPolicyResult,
} from "../../../Utils/AiRemediation/KubectlPolicy";
import {
  KUBERNETES_AI_AGENT_DISPLAY_NAME,
  KubectlCommandTier,
  KubernetesAiAccessGap,
  KubernetesAiRemediationMode,
  KubernetesClusterAiAccessStatus,
} from "../../../Types/Kubernetes/KubernetesClusterAiAccess";
import RunbookStepType from "../../../Types/Runbook/RunbookStepType";
import RunnerJobOrigin from "../../../Types/Runbook/RunnerJobOrigin";
import { Green500, Red500 } from "../../../Types/BrandColors";
import Color from "../../../Types/Color";
import AlertFeedService from "../../Services/AlertFeedService";
import AutoRemediationSuggestionService from "../../Services/AutoRemediationSuggestionService";
import IncidentFeedService from "../../Services/IncidentFeedService";
import KubernetesClusterAiAccessService from "../../Services/KubernetesClusterAiAccessService";
import RunnerJobService, {
  isTerminalAgentJobStatus,
} from "../../Services/RunnerJobService";
import RunnerJobStatus from "../../../Types/Runbook/RunnerJobStatus";
import Semaphore, { SemaphoreMutex } from "../../Infrastructure/Semaphore";
import ToolResultSerializer from "../AI/Toolbox/Serializer";
import KubectlJobRunner, {
  KubectlRunState,
  KubectlTerminalJobFacts,
} from "../AI/ClusterAccess/KubectlJobRunner";
import RemediationCommandToolkit from "../AI/Remediation/RemediationCommandTools";
import GitOpsInspector, {
  GitOpsCommandInspection,
} from "../AI/Remediation/GitOpsInspector";
import GitOpsLastingFixTrigger from "../AI/Remediation/GitOpsLastingFixTrigger";
import {
  AiRemediationGitOpsLastingFix,
  AiRemediationRevertWatch,
} from "../../../Types/AutoRemediation/AiRemediationGitOps";
import { describeGitOpsOwner } from "../../../Utils/AiRemediation/GitOpsOwnership";
import ResourceCommandJobRunner, {
  ResourceCommandRunState,
  ResourceCommandTerminalJobFacts,
} from "../AI/ResourceAccess/ResourceCommandJobRunner";
import AiResourceType, {
  AI_RESOURCE_TYPE_INFO,
  isAiResourceType,
  isCloudAiResourceType,
} from "../../../Types/ResourceAiAgent/AiResourceType";
import {
  ResourceAiAccessGap,
  ResourceAiAccessStatus,
  ResourceAiRemediationMode,
  ResourceCommandTier,
} from "../../../Types/ResourceAiAgent/ResourceAiAccess";
import ResourceCommandPolicy from "../../../Utils/AiRemediation/Resource/ResourceCommandPolicy";
import {
  ResourceAutoExecutionVerdict,
  ResourceCommandPolicyResult,
} from "../../../Utils/AiRemediation/Resource/ResourceCommandPolicyCore";
import ResourceAiAccessService, {
  describeResourceNoun,
} from "../../Services/ResourceAiAccessService";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import FeedMarkdown, { mdText } from "../../../Utils/Markdown/FeedMarkdown";

/*
 * Auto-remediation — the approved-command-plan executor and the rollback
 * arm.
 *
 * When a human approves a CommandPlan suggestion, this executes EXACTLY the
 * frozen plan, command by command, through the same RunnerJob claim path
 * runbook steps use (origin AiRemediation, so only canRunAiCommands Runners
 * serve it). Progress is persisted onto the suggestion after every command,
 * so a pod death mid-plan leaves a truthful record — the verifier treats a
 * plan that never completes inside the window as a failed remediation.
 *
 * The rollback arm runs when verification FAILS: every successfully
 * executed command that carried a rollbackCommand is undone, in reverse
 * order. Rollback commands were visible on the approval card (or, for
 * FullAuto, passed the same policy the forward command did) and are
 * re-checked against the hard denylist here anyway. A command that may
 * have run without saying so — its record still Pending, or a kubectl
 * command recorded as failed whose job a Runner took with no result back
 * (KubectlJobRunner's Unknown run state) — is never treated as never run:
 * its undo is not run blind either, a human is told to check and undo it.
 *
 * Kubectl commands — forward and rollback — are additionally re-checked
 * against the cluster's AI page AS IT IS NOW, right before they are
 * enqueued: an approval can be clicked hours after the plan was composed,
 * and a rollback fires at the end of the verification window. The
 * operator's current choice (remediation off, a different Runner bound, a
 * mode that no longer bypasses approvals) wins over the frozen plan.
 *
 * The two arms can overlap: verification fails a plan that overran its
 * window while the executor is still waiting on a command. Three rules keep
 * them from undoing each other:
 *   - the executor starts each command (its stand-down check, the enqueue,
 *     and the write that names the job) under a per-plan lock, and the
 *     rollback arm reads the plan under the same lock — so every forward
 *     job that will ever exist is either on the record the rollback arm
 *     reads, or its command stands down;
 *   - the rollback arm WAITS for a forward job still in flight and rolls it
 *     back once it succeeds, instead of skipping it;
 *   - both write the plan read-modify-write under that lock, each writing
 *     only its own fields (the executor: forward executions and the plan's
 *     execution lifecycle; the rollback arm: rollbacks and rollbackStatus),
 *     so neither erases the other's record.
 *
 * A Worker restart mid-rollback leaves the plan's rollbackStatus unset with
 * a heartbeat that goes stale; the verifier's recovery sweep resumes it
 * (executeRollback settles rollbacks already handed to a Runner from their
 * jobs, and never re-runs one that ran). The resumed rollback's outcome is
 * the WHOLE plan's: an undo the interrupted attempt already settled as
 * failed, or left for a human, keeps the rollback Failed — the verifier
 * forces the follow-up round to ask first on exactly that.
 */

const AI_COMMAND_CLAIM_TIMEOUT_MS: number = 60_000;
const MAX_STORED_OUTPUT_CHARS: number = 6000;
const MAX_FEED_REASON_CHARS: number = 400;

/*
 * The per-plan lock covers database writes and one enqueue — never a wait
 * on a Runner. It expires on its own if the pod dies holding it.
 */
const PLAN_LOCK_NAMESPACE: string = "AutoRemediationCommandPlan";
const PLAN_LOCK_TIMEOUT_MS: number = 30_000;
const PLAN_LOCK_ACQUIRE_TIMEOUT_MS: number = 15_000;

// What the rollback arm needs from a RunnerJob to settle its command.
const RECONCILE_JOB_SELECT: {
  _id: true;
  status: true;
  output: true;
  exitCode: true;
  errorMessage: true;
} = {
  _id: true,
  status: true,
  output: true,
  exitCode: true,
  errorMessage: true,
};

/*
 * What the rollback arm needs from a kubectl RunnerJob to tell whether
 * kubectl ran (KubectlJobRunner.getRunStateOfJobRow): the outcome, and
 * whether a Runner ever claimed or started the job.
 */
const RUN_STATE_JOB_SELECT: {
  _id: true;
  status: true;
  output: true;
  exitCode: true;
  errorMessage: true;
  claimedAt: true;
  startedAt: true;
  assignedAgentId: true;
} = {
  ...RECONCILE_JOB_SELECT,
  claimedAt: true,
  startedAt: true,
  assignedAgentId: true,
};

// Who is writing the plan — each side owns different fields of it.
type PlanWriter = "executor" | "rollback";

/*
 * A refusal set inside a sentence its caller ends: its own closing full
 * stop taken off. The reasons the command policies give end with one
 * ("Requires human approval: ... so a human must approve it."), and an
 * undo left for a person read "... approve it.. Undo it manually: ..."
 * (#6148's follow-up). Every refusal getClusterExecutionRefusal and
 * getResourceExecutionRefusal return goes through this, and so does every
 * caller that ends one.
 */
export function withoutClosingFullStop(text: string): string {
  const trimmed: string = text.trimEnd();

  return trimmed.endsWith(".") ? trimmed.slice(0, -1).trimEnd() : trimmed;
}

/*
 * What the rollback arm did, for the verifier: it gates the follow-up round
 * on it and records it on the verification note. rollbackStatus is
 * undefined when the arm could not settle the rollback (no plan, or the
 * status could not be written).
 */
export interface CommandPlanRollbackOutcome {
  rollbackStatus: AiRemediationRollbackStatus | undefined;
  // Rollbacks that ran and succeeded.
  rolledBack: number;
  // Rollbacks that ran and failed, or that the command policy refused.
  failed: number;
  // Rollbacks left for a human to run by hand (their outcome says why).
  leftForHuman: number;
  // One sentence for the verification note.
  summary: string;
}

interface StartedCommand {
  state: AiRemediationCommandExecutionState;
  // Set when the command reached a Runner; null when it was refused first.
  job: RunnerJob | null;
  /*
   * Whether the cluster's AI page may record this outcome at all (it then
   * records a success, or a failure about the cluster's ACCESS only).
   */
  recordsClusterOutcome: boolean;
}

export default class CommandPlanExecutor {
  /*
   * Execute an Approved plan end-to-end. Detached-callable (the approve API
   * fires it without awaiting): never throws.
   */
  @CaptureSpan()
  public static async executeApprovedPlan(data: {
    suggestionId: ObjectID;
  }): Promise<void> {
    try {
      const suggestion: AutoRemediationSuggestion | null =
        await AutoRemediationSuggestionService.findOneById({
          id: data.suggestionId,
          select: {
            _id: true,
            projectId: true,
            status: true,
            suggestionType: true,
            commandPlan: true,
            aiRunId: true,
            incidentId: true,
            alertId: true,
            ruleNameSnapshot: true,
          },
          props: { isRoot: true },
        });

      if (
        !suggestion ||
        suggestion.status !== AutoRemediationSuggestionStatus.Approved ||
        suggestion.suggestionType !== AutoRemediationSuggestionType.CommandPlan
      ) {
        return;
      }

      const plan: AiRemediationCommandPlan | null =
        AiRemediationCommandPlanUtil.parse(suggestion.commandPlan);

      if (!plan) {
        logger.error(
          `CommandPlanExecutor: suggestion ${data.suggestionId.toString()} is Approved but its command plan is missing or invalid; nothing executed.`,
        );
        return;
      }

      /*
       * Idempotence: only NotStarted plans execute. A re-fired executor (or
       * a second pod racing the same approval) sees Running/terminal and
       * leaves it alone.
       */
      if (
        plan.executionStatus &&
        plan.executionStatus !== AiRemediationPlanExecutionStatus.NotStarted
      ) {
        return;
      }

      plan.executionStatus = AiRemediationPlanExecutionStatus.Running;
      plan.executionStartedAt = OneUptimeDate.getCurrentDate().toISOString();
      await this.persistPlan(suggestion, plan, "executor");

      let failed: boolean = false;
      // What stopped the plan, for the feed: the first non-Succeeded outcome.
      let firstFailure: string | null = null;
      // Verification settled the remediation while the plan was executing.
      let settledMidPlan: boolean = false;

      for (const command of plan.commands) {
        // FullAuto-executed entries never appear in approved Suggest plans.
        if (command.execution) {
          continue;
        }

        if (failed) {
          command.execution = {
            status: AiRemediationCommandExecutionStatus.Skipped,
            errorMessage: "Skipped because an earlier command failed.",
          };
          continue;
        }

        /*
         * A kubectl change's object, read before it runs: who declares it
         * now (the card showed what was read when the plan was composed),
         * and its fields to compare with after it ran — the revert watch.
         * Read outside the plan lock: it takes seconds and changes nothing.
         */
        const inspection: GitOpsCommandInspection | null =
          command.stepType === RunbookStepType.Kubectl
            ? await this.inspectBeforeRun({ suggestion, command })
            : null;

        /*
         * Start the command under the plan lock: the stand-down check, the
         * Pending marker, the enqueue and the write that names the job. The
         * rollback arm reads the plan under the same lock, so it either sees
         * this command's job (and waits for it) or this command sees the
         * settled verification and never starts.
         */
        const mutex: SemaphoreMutex | null = await this.lockPlan(
          suggestion.id!,
        );

        let started: StartedCommand | null = null;

        try {
          /*
           * Abort check between commands. Verification runs on its own
           * sweep and can fail this remediation while the plan is still
           * executing (a slow Runner, a long command); once it does, it
           * rolls the executed commands back. Continuing to push NEW
           * forward commands into a rollback that is already under way is
           * how a plan and its undo end up fighting each other, so the
           * executor stops the moment verification is no longer Pending or
           * a human moved the suggestion off Approved.
           */
          if (!(await this.isStillExecutable(suggestion.id!))) {
            command.execution = {
              status: AiRemediationCommandExecutionStatus.Skipped,
              errorMessage:
                "Skipped: this remediation was settled (verified, failed, or actioned by a human) before the command ran.",
            };
            failed = true;
            settledMidPlan = true;
          } else {
            /*
             * Persist the Pending marker BEFORE the side effect: a pod death
             * mid-command must leave a record that this command may have
             * run.
             */
            command.execution = {
              status: AiRemediationCommandExecutionStatus.Pending,
              startedAt: OneUptimeDate.getCurrentDate().toISOString(),
            };
            await this.persistPlan(suggestion, plan, "executor", {
              planLocked: true,
            });

            started = await this.startOneCommand({ suggestion, plan, command });
          }
        } finally {
          await this.unlockPlan(mutex);
        }

        if (!started) {
          continue;
        }

        const state: AiRemediationCommandExecutionState =
          await this.finishOneCommand({ command, started });

        if (
          inspection &&
          state.status === AiRemediationCommandExecutionStatus.Succeeded
        ) {
          await this.recordRevertWatch({ suggestion, command, inspection });
        }

        command.execution = state;

        if (state.status === AiRemediationCommandExecutionStatus.Succeeded) {
          await this.attachCloudUndo({ suggestion, command });
        }

        await this.persistPlan(suggestion, plan, "executor");

        if (
          state.status === AiRemediationCommandExecutionStatus.Succeeded &&
          GitOpsInspector.isTemporaryGitOpsMutation(command.gitOps)
        ) {
          await GitOpsLastingFixTrigger.triggerForTemporaryMutation({
            suggestion,
            plan,
            command,
          });
        }

        if (state.status !== AiRemediationCommandExecutionStatus.Succeeded) {
          failed = true;
          firstFailure =
            firstFailure ||
            `command ${command.sequence} ${
              state.errorMessage
                ? `failed: ${this.capForFeed(state.errorMessage)}`
                : "failed"
            }`;
        }
      }

      plan.executionStatus = failed
        ? AiRemediationPlanExecutionStatus.Failed
        : AiRemediationPlanExecutionStatus.Completed;
      plan.executionCompletedAt = OneUptimeDate.getCurrentDate().toISOString();
      await this.persistPlan(suggestion, plan, "executor");

      /*
       * The last command can still be running when verification concludes
       * (a plan that overran its window). "Verification is watching" would
       * then contradict the verification and rollback notes already on the
       * feed.
       */
      if (!settledMidPlan && !(await this.isStillExecutable(suggestion.id!))) {
        settledMidPlan = true;
      }

      await this.postFeedItem({
        suggestion,
        markdown: settledMidPlan
          ? mdText`⚠️ **Approved AI command plan finished after its verification had already concluded**${
              firstFailure ? mdText` — ${firstFailure}` : ""
            }. Commands that had not started yet were skipped; the verification and rollback notes on this suggestion say what was judged and what was undone. Review the per-command record.`.toString()
          : failed
            ? mdText`⚠️ **Approved AI command plan did not complete** — ${
                firstFailure || "a command failed"
              }; the remaining commands were skipped. Review the per-command output on the suggestion. Verification will judge (and roll back) what ran.`.toString()
            : mdText`⚡ **Approved AI command plan executed** (${plan.commands.length} command(s)). Verification is watching the monitors for recovery.`.toString(),
        moreInformationInMarkdown: this.describeCommandsRun(plan),
        pingWorkspace: failed || settledMidPlan,
        displayColor: failed || settledMidPlan ? Red500 : Green500,
      });
    } catch (error) {
      logger.error(
        `CommandPlanExecutor: failed to execute approved plan for suggestion ${data.suggestionId.toString()}: ${error}`,
      );
    }
  }

  /*
   * Undo a failed remediation: run the rollbackCommand of every command
   * that executed successfully, in REVERSE order. Called by the verifier
   * after it wins the Failed verification transition, and by its recovery
   * sweep for a rollback a Worker restart interrupted. Never throws.
   */
  @CaptureSpan()
  public static async executeRollback(data: {
    suggestion: AutoRemediationSuggestion;
  }): Promise<CommandPlanRollbackOutcome> {
    const { suggestion } = data;

    let plan: AiRemediationCommandPlan | null = null;

    try {
      /*
       * Read the plan as stored NOW, under the plan lock — not the copy the
       * verifier read before it won the verification transition. An
       * approved plan's executor may have enqueued a command since; the
       * lock guarantees its job is on this read, or that the command stands
       * down and never starts.
       */
      plan = await this.readPlanForRollback(suggestion);

      if (!plan) {
        return this.describeRollbackOutcome(null);
      }

      if (
        plan.rollbackStatus &&
        plan.rollbackStatus !== AiRemediationRollbackStatus.NotAttempted
      ) {
        // Already rolled back (or judged not applicable).
        return this.describeRollbackOutcome(plan);
      }

      plan.rollbackHeartbeatAt = OneUptimeDate.getCurrentDate().toISOString();
      await this.persistPlan(suggestion, plan, "rollback");

      /*
       * A command whose record still says Pending may nonetheless have run:
       * the executor persists Pending, enqueues, and can die before writing
       * the outcome — or it is simply still waiting on the job. The
       * RunnerJob row is the authority on what actually happened, so
       * resolve those first, WAITING for a job still in flight: skipping it
       * would leave a change that is about to land exempt from its undo.
       */
      await this.reconcilePendingExecutions(suggestion, plan, {
        waitForInFlight: true,
      });

      /*
       * A resumed rollback: undos an interrupted attempt already handed to
       * a Runner are settled from their jobs, never run twice.
       */
      await this.reconcilePendingRollbacks(suggestion, plan);

      let anyFailed: boolean = false;
      // Rollbacks nobody may run unattended now — a human undoes them.
      const leftForHuman: Array<AiRemediationCommand> = [];

      /*
       * A resumed rollback reports the WHOLE plan, not just what this
       * attempt does: an undo the interrupted attempt already settled as
       * Failed — or that reconcilePendingRollbacks just settled Failed from
       * its job — keeps the rollback Failed, and one it left for a human is
       * named again on the feed. Otherwise a resumed rollback whose earlier
       * undo failed would report "completed" (or "nothing to roll back"),
       * and the follow-up round would run unattended on top of a change
       * that is still applied.
       */
      for (const command of plan.commands) {
        const earlier: AiRemediationCommandExecutionState | undefined =
          command.rollbackExecution;

        if (earlier?.status === AiRemediationCommandExecutionStatus.Failed) {
          anyFailed = true;
        } else if (
          earlier?.status === AiRemediationCommandExecutionStatus.Skipped
        ) {
          anyFailed = true;
          leftForHuman.push(command);
        }
      }

      /*
       * A forward command whose job could not be resolved even after
       * waiting may or may not have run. Its undo is not run blind; a human
       * is told to check.
       */
      for (const command of plan.commands) {
        const execution: AiRemediationCommandExecutionState | undefined =
          command.execution;

        if (
          execution &&
          !isSettledCommandExecutionStatus(execution.status) &&
          execution.runnerJobId &&
          command.rollbackCommand &&
          !command.rollbackExecution
        ) {
          command.rollbackExecution = {
            status: AiRemediationCommandExecutionStatus.Skipped,
            errorMessage: `Rollback not run: whether the command ran could not be confirmed from its job. If it ran, undo it manually: ${command.rollbackCommand}`,
          };
          leftForHuman.push(command);
          anyFailed = true;
        }
      }

      /*
       * A kubectl command recorded as failed may still have changed the
       * cluster: a Runner took it and no result came back, the wait for it
       * broke while the job ran on, or kubectl was stopped before it
       * finished. Its job is read again: one that succeeded after all is
       * rolled back like any other, and one that may have changed the
       * cluster gets the same answer as an unresolved one above — its undo
       * is not run blind, a human is told to check.
       */
      for (const command of await this.reconcileFailedKubectlExecutions(
        suggestion,
        plan,
      )) {
        command.rollbackExecution = {
          status: AiRemediationCommandExecutionStatus.Skipped,
          errorMessage: `Rollback not run: the command reached the cluster's Runner but kubectl did not report a finished result, so whether it changed the cluster is unknown. If it did, undo it manually: ${command.rollbackCommand}`,
        };
        leftForHuman.push(command);
        anyFailed = true;
      }

      /*
       * The same for a resource command recorded as failed: its job is read
       * the way every resource job is read
       * (ResourceCommandJobRunner.getRunStateOfJobRow), and one that may
       * have changed the resource is left for a human, never undone blind.
       */
      for (const command of await this.reconcileFailedResourceExecutions(
        suggestion,
        plan,
      )) {
        command.rollbackExecution = {
          status: AiRemediationCommandExecutionStatus.Skipped,
          errorMessage: `Rollback not run: the command reached the resource's AI agent but it did not report a finished result, so whether it changed the ${this.describeCommandResourceNoun(
            command,
          )} is unknown. If it did, undo it manually: ${command.rollbackCommand}`,
        };
        leftForHuman.push(command);
        anyFailed = true;
      }

      if (
        plan.commands.some((command: AiRemediationCommand) => {
          return (
            command.rollbackExecution !== undefined &&
            !isSettledCommandExecutionStatus(command.rollbackExecution.status)
          );
        })
      ) {
        // A rollback of an interrupted attempt whose outcome is unknown.
        anyFailed = true;
      }

      /*
       * A change verification saw put back on the cluster — by the GitOps
       * controller or Helm release that declares the object, or anything
       * else — is not undone again: its object is already back at what it
       * was, and an undo now could re-apply the fix (the undo of a rollout
       * undo or a set image is another rollout undo, which goes back to the
       * fix's own revision) and start it flapping. One put back only in
       * part is left for a human, with what is still applied.
       */
      for (const command of plan.commands) {
        const watch: AiRemediationRevertWatch | undefined = command.revertWatch;

        if (
          !watch?.putBackAt ||
          command.execution?.status !==
            AiRemediationCommandExecutionStatus.Succeeded ||
          !command.rollbackCommand ||
          command.rollbackExecution
        ) {
          continue;
        }

        const stillApplied: Array<string> = watch.deleted
          ? []
          : watch.fields
              .map((field: { path: string }): string => {
                return field.path;
              })
              .filter((path: string): boolean => {
                return !(watch.putBackFields || []).includes(path);
              });

        if (stillApplied.length > 0 || watch.moreFields) {
          command.rollbackExecution = {
            status: AiRemediationCommandExecutionStatus.Skipped,
            errorMessage: `Rollback not run: ${this.describeWhoPutItBack(command)} put back part of this change, so its undo would now change more than the change did. ${
              stillApplied.length > 0
                ? `Still applied: ${stillApplied.slice(0, 5).join(", ")}. `
                : ""
            }If that should go too, undo it manually: ${command.rollbackCommand}`,
          };
          leftForHuman.push(command);
          anyFailed = true;
        }
      }

      const rollbackTargets: Array<AiRemediationCommand> = plan.commands
        .filter((command: AiRemediationCommand) => {
          return (
            command.execution?.status ===
              AiRemediationCommandExecutionStatus.Succeeded &&
            Boolean(command.rollbackCommand) &&
            !command.rollbackExecution &&
            !command.revertWatch?.putBackAt
          );
        })
        .reverse();

      /*
       * Nothing to run and nothing that went wrong, now or in an
       * interrupted attempt: Completed when some undo ran, NotApplicable
       * when none was ever needed. Anything else goes through the end of
       * this method, which settles the status from the whole plan and says
       * so on the feed.
       */
      if (rollbackTargets.length === 0 && !anyFailed) {
        plan.rollbackStatus = plan.commands.some(
          (command: AiRemediationCommand) => {
            return (
              command.rollbackExecution?.status ===
              AiRemediationCommandExecutionStatus.Succeeded
            );
          },
        )
          ? AiRemediationRollbackStatus.Completed
          : AiRemediationRollbackStatus.NotApplicable;
        await this.persistPlan(suggestion, plan, "rollback");
        return this.describeRollbackOutcome(plan);
      }

      for (const command of rollbackTargets) {
        const rollbackCommand: string = command.rollbackCommand as string;

        const denyReason: string | null = this.getDenyReason({
          stepType: command.stepType,
          command: rollbackCommand,
          resourceType: command.resourceType,
        });

        if (denyReason) {
          command.rollbackExecution = {
            status: AiRemediationCommandExecutionStatus.Failed,
            errorMessage: `Rollback refused by the command policy: ${denyReason}.`,
          };
          anyFailed = true;
          await this.persistPlan(suggestion, plan, "rollback");
          continue;
        }

        /*
         * A rollback runs with nobody watching, so it has to be allowed
         * unattended by the cluster as it is configured NOW — not as it was
         * when the plan accepted the rollback. A RiskyWrite undo accepted
         * while the operator bypassed approvals must not run once they
         * stopped bypassing them; a cluster whose remediation was turned
         * off must not be changed at all. Left for a human, and said so.
         */
        /*
         * The same for a resource: its AI page as it is NOW, its agent, the
         * agent's write scope, and the resource's CURRENT mode and
         * allowlist (getResourceExecutionRefusal). Null for kubectl and
         * Bash, which the cluster re-check above covers.
         */
        const clusterRefusal: string | null =
          (await this.getClusterExecutionRefusal({
            suggestion,
            command,
            commandText: rollbackCommand,
            purpose: "rollback",
          })) ||
          (await this.getResourceExecutionRefusal({
            suggestion,
            command,
            commandText: rollbackCommand,
            purpose: "rollback",
          }));

        if (clusterRefusal) {
          command.rollbackExecution = {
            status: AiRemediationCommandExecutionStatus.Skipped,
            errorMessage: `Rollback not run: ${withoutClosingFullStop(
              clusterRefusal,
            )}. Undo it manually: ${rollbackCommand}`,
          };
          leftForHuman.push(command);
          anyFailed = true;
          await this.persistPlan(suggestion, plan, "rollback");
          continue;
        }

        command.rollbackExecution = {
          status: AiRemediationCommandExecutionStatus.Pending,
          startedAt: OneUptimeDate.getCurrentDate().toISOString(),
        };
        plan.rollbackHeartbeatAt = OneUptimeDate.getCurrentDate().toISOString();
        await this.persistPlan(suggestion, plan, "rollback");

        try {
          const job: RunnerJob = await this.enqueue({
            suggestion,
            command,
            commandText: rollbackCommand,
            stepId: getRollbackCommandStepId(command),
          });

          // The job id lands before the wait — see startOneCommand.
          command.rollbackExecution.runnerJobId = job.id?.toString();
          await this.persistPlan(suggestion, plan, "rollback");

          const terminalJob: RunnerJob =
            await RunnerJobService.pollUntilTerminal({
              jobId: job.id!,
              claimTimeoutInMs: AI_COMMAND_CLAIM_TIMEOUT_MS,
              executionTimeoutInMs: command.timeoutInMs,
            });

          this.settleFromJob(
            command.rollbackExecution,
            terminalJob,
            "Rollback",
            command,
          );
          if (
            command.rollbackExecution.status !==
            AiRemediationCommandExecutionStatus.Succeeded
          ) {
            anyFailed = true;
          }
        } catch (error) {
          command.rollbackExecution.status =
            AiRemediationCommandExecutionStatus.Failed;
          command.rollbackExecution.errorMessage =
            error instanceof Error ? error.message : String(error);
          anyFailed = true;
        }

        await this.persistPlan(suggestion, plan, "rollback");
      }

      plan.rollbackStatus = anyFailed
        ? AiRemediationRollbackStatus.Failed
        : AiRemediationRollbackStatus.Completed;
      await this.persistPlan(suggestion, plan, "rollback");

      const failedUndos: number = plan.commands.filter(
        (command: AiRemediationCommand) => {
          return (
            command.rollbackExecution?.status ===
            AiRemediationCommandExecutionStatus.Failed
          );
        },
      ).length;

      await this.postFeedItem({
        suggestion,
        markdown:
          leftForHuman.length > 0
            ? mdText`⚠️ **Auto-remediation rollback was not run for ${leftForHuman.length} command(s)** — the ${
                leftForHuman.every((command: AiRemediationCommand): boolean => {
                  return command.stepType === RunbookStepType.ResourceCommand;
                })
                  ? this.describeCommandResourceNoun(leftForHuman[0]!)
                  : "cluster"
              } no longer allows them unattended, or whether they ran could not be confirmed, so a human has to undo them. ${FeedMarkdown.join(
                leftForHuman.map((command: AiRemediationCommand): string => {
                  return this.capForFeed(
                    command.rollbackExecution?.errorMessage || "",
                  );
                }),
                " ",
              )}${
                failedUndos > 0
                  ? mdText` ${failedUndos} other rollback command(s) failed.`
                  : ""
              } Review the suggestion's per-command record; manual intervention is needed.`.toString()
            : anyFailed
              ? `⚠️ **Auto-remediation rollback did not fully complete** — at least one rollback command failed, or its outcome is not known. Review the suggestion's per-command record; manual intervention may be needed.`
              : `↩️ **Auto-remediation rolled back** — the executed commands' rollback commands ran after verification failed. Escalation continues as normal.`,
        moreInformationInMarkdown: this.describeRollbacksRun(plan),
        pingWorkspace: true,
        displayColor: anyFailed ? Red500 : Green500,
      });

      return this.describeRollbackOutcome(plan);
    } catch (error) {
      logger.error(
        `CommandPlanExecutor: rollback failed for suggestion ${suggestion.id?.toString()}: ${error}`,
      );

      /*
       * Settle it as Failed so nobody assumes it was undone — and so the
       * recovery sweep does not retry a rollback that throws every time.
       */
      if (plan) {
        plan.rollbackStatus = AiRemediationRollbackStatus.Failed;
        await this.persistPlan(suggestion, plan, "rollback");
        await this.postFeedItem({
          suggestion,
          markdown: `⚠️ **Auto-remediation rollback could not complete** — an unexpected error stopped it. Review the suggestion's per-command record; manual intervention may be needed.`,
          pingWorkspace: true,
          displayColor: Red500,
        });
      }

      return this.describeRollbackOutcome(plan);
    }
  }

  // ------------------------------------------------------------------

  /*
   * Everything up to and including the enqueue: the execution-time policy
   * floor, the cluster re-check, the enqueue, and the write that names the
   * job. Runs under the plan lock (see executeApprovedPlan).
   */
  private static async startOneCommand(data: {
    suggestion: AutoRemediationSuggestion;
    plan: AiRemediationCommandPlan;
    command: AiRemediationCommand;
  }): Promise<StartedCommand> {
    const { suggestion, plan, command } = data;

    /*
     * Execution-time denylist re-check: the plan was validated when it was
     * composed, but the policy may have been tightened since.
     */
    const denyReason: string | null = this.getDenyReason({
      stepType: command.stepType,
      command: command.command,
      resourceType: command.resourceType,
    });

    if (denyReason) {
      return {
        state: {
          status: AiRemediationCommandExecutionStatus.Failed,
          errorMessage: `Refused by the remediation command policy at execution time: ${denyReason}.`,
        },
        job: null,
        recordsClusterOutcome: false,
      };
    }

    /*
     * Execution-time cluster re-check: the approve API re-checks the
     * project switches, this re-checks the cluster's own AI page. An
     * operator who turned remediation off, or bound a different Runner,
     * after the plan was composed expects that to stop the plan too. A
     * resource command gets the same re-check against its resource's AI
     * page and agent (getResourceExecutionRefusal).
     */
    const clusterRefusal: string | null =
      (await this.getClusterExecutionRefusal({
        suggestion,
        command,
        commandText: command.command,
        purpose: "command",
      })) ||
      (await this.getResourceExecutionRefusal({
        suggestion,
        command,
        commandText: command.command,
        purpose: "command",
      }));

    if (clusterRefusal) {
      return {
        state: {
          status: AiRemediationCommandExecutionStatus.Failed,
          errorMessage: `Refused at execution time: ${withoutClosingFullStop(
            clusterRefusal,
          )}.`,
        },
        job: null,
        recordsClusterOutcome: false,
      };
    }

    const state: AiRemediationCommandExecutionState = {
      status: AiRemediationCommandExecutionStatus.Pending,
      startedAt:
        command.execution?.startedAt ||
        OneUptimeDate.getCurrentDate().toISOString(),
    };

    try {
      const job: RunnerJob = await this.enqueue({
        suggestion,
        command,
        commandText: command.command,
        // Approved plans never hold inline-executed commands (skipped above).
        stepId: getForwardCommandStepId(command),
      });

      /*
       * The job id lands on the record BEFORE the wait: a pod death while
       * polling must leave a Pending command that names its RunnerJob, so
       * the rollback arm can resolve what really happened instead of
       * treating the command as one that never reached the Runner.
       */
      state.runnerJobId = job.id?.toString();
      command.execution = state;
      await this.persistPlan(suggestion, plan, "executor", {
        planLocked: true,
      });

      return { state, job, recordsClusterOutcome: true };
    } catch (error) {
      state.status = AiRemediationCommandExecutionStatus.Failed;
      state.completedAt = OneUptimeDate.getCurrentDate().toISOString();
      state.errorMessage =
        error instanceof Error ? error.message : String(error);

      return { state, job: null, recordsClusterOutcome: true };
    }
  }

  // The wait (outside the plan lock) and the outcome.
  private static async finishOneCommand(data: {
    command: AiRemediationCommand;
    started: StartedCommand;
  }): Promise<AiRemediationCommandExecutionState> {
    const { command, started } = data;
    const state: AiRemediationCommandExecutionState = started.state;

    /*
     * What the job's end says about the cluster's ACCESS. A job that never
     * reached a Runner (the enqueue refused it) is an access failure; a
     * wait that threw says nothing about the cluster.
     */
    let facts: KubectlTerminalJobFacts | null = started.job
      ? null
      : { status: RunnerJobStatus.Failed, errorMessage: state.errorMessage };

    if (started.job) {
      try {
        const terminalJob: RunnerJob = await RunnerJobService.pollUntilTerminal(
          {
            jobId: started.job.id!,
            claimTimeoutInMs: AI_COMMAND_CLAIM_TIMEOUT_MS,
            executionTimeoutInMs: command.timeoutInMs,
          },
        );

        if (!isTerminalAgentJobStatus(terminalJob.status)) {
          throw new Error("Command job did not reach a terminal state.");
        }

        this.settleFromJob(state, terminalJob, "Command", command);
        facts = {
          status: terminalJob.status,
          exitCode: terminalJob.exitCode,
          output: terminalJob.output,
          errorMessage: terminalJob.errorMessage,
        };
      } catch (error) {
        state.status = AiRemediationCommandExecutionStatus.Failed;
        state.completedAt = OneUptimeDate.getCurrentDate().toISOString();
        state.errorMessage =
          error instanceof Error ? error.message : String(error);
      }
    }

    /*
     * The cluster's "Last error" is about its AI ACCESS: a success proves
     * the access works, and a failure is recorded only when it is about
     * the access (never claimed, refused, timed out, unauthorized,
     * unreachable). A deployment the plan named wrong must neither become
     * the cluster's last error nor clear a real one.
     */
    const succeeded: boolean =
      state.status === AiRemediationCommandExecutionStatus.Succeeded;
    const recordsOutcome: boolean =
      succeeded || (facts !== null && KubectlJobRunner.isAccessFailure(facts));

    if (
      started.recordsClusterOutcome &&
      recordsOutcome &&
      command.stepType === RunbookStepType.Kubectl &&
      command.kubernetesClusterId &&
      ObjectID.isValidUUID(command.kubernetesClusterId)
    ) {
      await KubernetesClusterAiAccessService.recordCommandOutcome({
        clusterId: new ObjectID(command.kubernetesClusterId),
        succeeded:
          state.status === AiRemediationCommandExecutionStatus.Succeeded,
        errorMessage: state.errorMessage,
      });
    }

    /*
     * The same rule for a resource's "Last error": a success, or a failure
     * about the resource's ACCESS as its program reports it
     * (ResourceCommandJobRunner.isAccessFailure, with the program's own
     * patterns).
     */
    if (
      started.recordsClusterOutcome &&
      command.stepType === RunbookStepType.ResourceCommand &&
      isAiResourceType(command.resourceType) &&
      command.resourceId &&
      ObjectID.isValidUUID(command.resourceId)
    ) {
      const resourceFacts: ResourceCommandTerminalJobFacts | null = facts
        ? { ...facts, program: this.getCommandProgram(command.command) }
        : null;
      const recordsResourceOutcome: boolean =
        succeeded ||
        (resourceFacts !== null &&
          ResourceCommandJobRunner.isAccessFailure(resourceFacts));

      if (recordsResourceOutcome) {
        await ResourceAiAccessService.recordCommandOutcome({
          resourceType: command.resourceType,
          resourceId: new ObjectID(command.resourceId),
          succeeded,
          errorMessage: state.errorMessage,
        });
      }
    }

    return state;
  }

  // argv[0] of a resource command, for its program's rules.
  private static getCommandProgram(command: string): string {
    return (command || "").trim().split(/\s+/)[0] || "";
  }

  // "Docker host", "host" — the noun of a resource command's resource.
  private static describeCommandResourceNoun(
    command: AiRemediationCommand,
  ): string {
    return isAiResourceType(command.resourceType)
      ? describeResourceNoun(command.resourceType)
      : "resource";
  }

  // Copy a terminal job's outcome onto an execution record.
  private static settleFromJob(
    state: AiRemediationCommandExecutionState,
    job: RunnerJob,
    label: "Command" | "Rollback",
    // The command the job ran: a resource command's output gets its program's redaction.
    command?: AiRemediationCommand | undefined,
  ): void {
    const succeeded: boolean = job.status === RunnerJobStatus.Succeeded;

    state.status = succeeded
      ? AiRemediationCommandExecutionStatus.Succeeded
      : AiRemediationCommandExecutionStatus.Failed;
    state.completedAt = OneUptimeDate.getCurrentDate().toISOString();
    state.exitCode = job.exitCode;
    state.output = this.capCommandOutput(job.output || "", command);
    state.errorMessage = succeeded
      ? undefined
      : job.errorMessage || `${label} ended with status ${job.status}.`;
  }

  /*
   * The stored output of a command's job: a resource command's goes through
   * the resource redaction (its program's rules, then the generic ones) at
   * the stored cap; everything else through capOutput, as before.
   */
  private static capCommandOutput(
    output: string,
    command?: AiRemediationCommand | undefined,
  ): string {
    if (
      command?.stepType === RunbookStepType.ResourceCommand &&
      isAiResourceType(command.resourceType)
    ) {
      return ResourceCommandJobRunner.redactAndCap({
        output,
        resourceType: command.resourceType,
        program: this.getCommandProgram(command.command),
        maxChars: MAX_STORED_OUTPUT_CHARS,
      }).text;
    }

    return this.capOutput(output);
  }

  /*
   * One enqueue for every lane. Bash goes through enqueueAiCommand (the
   * script); Kubectl goes through enqueueAiKubectlCommand (argv + cluster),
   * whose policy is re-run there. An SSH command of a plan composed before
   * runbook credentials were removed never runs (REMOVED_SSH_COMMAND_MESSAGE).
   */
  private static async enqueue(data: {
    suggestion: AutoRemediationSuggestion;
    command: AiRemediationCommand;
    commandText: string;
    stepId: string;
  }): Promise<RunnerJob> {
    const { suggestion, command } = data;

    if (isRemovedSshCommand(command)) {
      throw new Error(REMOVED_SSH_COMMAND_MESSAGE);
    }

    /*
     * A resource command goes through the resource chokepoint
     * (enqueueAiResourceCommand), which re-runs the policy, the binding, the
     * resource's fixes switch and the agent's write scope — and targets the
     * agent the plan names, so a reset or replaced agent never receives a
     * job composed for its predecessor.
     */
    if (command.stepType === RunbookStepType.ResourceCommand) {
      if (
        !isAiResourceType(command.resourceType) ||
        !command.resourceId ||
        !ObjectID.isValidUUID(command.resourceId) ||
        !ObjectID.isValidUUID(command.runnerId)
      ) {
        throw new Error("The resource command names no resource.");
      }

      return RunnerJobService.enqueueAiResourceCommand({
        projectId: suggestion.projectId!,
        aiRunId: suggestion.aiRunId!,
        origin: RunnerJobOrigin.AiRemediation,
        autoRemediationSuggestionId: suggestion.id!,
        resourceType: command.resourceType,
        resourceId: new ObjectID(command.resourceId),
        stepId: data.stepId,
        targetResourceAiAgentId: new ObjectID(command.runnerId),
        command: data.commandText,
        timeoutInMs: command.timeoutInMs,
        claimTimeoutInMs: AI_COMMAND_CLAIM_TIMEOUT_MS,
      });
    }

    if (command.stepType === RunbookStepType.Kubectl) {
      if (
        !command.kubernetesClusterId ||
        !ObjectID.isValidUUID(command.kubernetesClusterId)
      ) {
        throw new Error("The kubectl command names no cluster.");
      }

      return RunnerJobService.enqueueAiKubectlCommand({
        projectId: suggestion.projectId!,
        aiRunId: suggestion.aiRunId!,
        origin: RunnerJobOrigin.AiRemediation,
        autoRemediationSuggestionId: suggestion.id!,
        kubernetesClusterId: new ObjectID(command.kubernetesClusterId),
        stepId: data.stepId,
        targetAgentId: new ObjectID(command.runnerId),
        command: data.commandText,
        timeoutInMs: command.timeoutInMs,
        claimTimeoutInMs: AI_COMMAND_CLAIM_TIMEOUT_MS,
      });
    }

    return RunnerJobService.enqueueAiCommand({
      projectId: suggestion.projectId!,
      aiRunId: suggestion.aiRunId!,
      autoRemediationSuggestionId: suggestion.id!,
      stepId: data.stepId,
      stepType: command.stepType,
      targetAgentId: new ObjectID(command.runnerId),
      command: data.commandText,
      timeoutInMs: command.timeoutInMs,
      claimTimeoutInMs: AI_COMMAND_CLAIM_TIMEOUT_MS,
    });
  }

  /*
   * Why a kubectl command may NOT run on its cluster right now, or null.
   *
   * The plan froze the cluster and what ran its kubectl (its Kubernetes
   * AI agent, or its previous in-cluster Runner) when the plan was
   * composed. Before anything is enqueued the page is read again:
   * remediation must still be enabled and ready (Disabled means "AI never
   * runs a change on this cluster", whatever was approved earlier), and
   * what runs its kubectl must still be the one on the plan — a re-bound
   * cluster never receives a job meant for its previous access path. A rollback must ALSO be allowed
   * unattended under the cluster's CURRENT mode and allowlist: nothing
   * shows a rollback to a human when it fires.
   *
   * Fails closed: a status that cannot be read is a refusal. Bash
   * commands have no cluster and pass through.
   */
  private static async getClusterExecutionRefusal(data: {
    suggestion: AutoRemediationSuggestion;
    command: AiRemediationCommand;
    commandText: string;
    purpose: "command" | "rollback";
  }): Promise<string | null> {
    const { suggestion, command } = data;

    if (command.stepType !== RunbookStepType.Kubectl) {
      return null;
    }

    const clusterLabel: string =
      command.kubernetesClusterNameSnapshot ||
      command.kubernetesClusterId ||
      "(unknown)";

    if (
      !command.kubernetesClusterId ||
      !ObjectID.isValidUUID(command.kubernetesClusterId) ||
      !suggestion.projectId
    ) {
      return `the kubectl command names no valid cluster`;
    }

    let status: KubernetesClusterAiAccessStatus | null;

    try {
      status = await KubernetesClusterAiAccessService.getStatusForCluster({
        clusterId: new ObjectID(command.kubernetesClusterId),
        projectId: suggestion.projectId,
      });
    } catch (error) {
      logger.error(
        `CommandPlanExecutor: could not read the AI access status of cluster ${command.kubernetesClusterId} before a ${data.purpose}: ${error}`,
      );
      return `could not confirm that cluster "${clusterLabel}" still allows AI remediation`;
    }

    if (!status) {
      return `cluster "${clusterLabel}" no longer exists in this project`;
    }

    if (!status.isRemediationReady) {
      const gap: KubernetesAiAccessGap | undefined = status.gaps.find(
        (candidate: KubernetesAiAccessGap) => {
          return candidate.blocks !== "investigation";
        },
      );
      return `cluster "${status.clusterName}" no longer allows AI remediation${
        gap ? ` (${gap.title})` : ""
      }`;
    }

    if (!status.runner || status.runner.id !== command.runnerId) {
      return `cluster "${status.clusterName}" is no longer reached through ${
        command.runnerNameSnapshot === KUBERNETES_AI_AGENT_DISPLAY_NAME
          ? "the Kubernetes AI agent"
          : `Runner "${command.runnerNameSnapshot}"`
      }, which this plan was composed for`;
    }

    /*
     * The Runner's write scope as it reports it now: a write it would
     * refuse is not enqueued (or, for a rollback, is left for a human with
     * the reason) — never sent only to be refused.
     */
    const scopeRefusal: string | null =
      RemediationCommandToolkit.getRunnerScopeRefusal({
        cluster: status,
        command: data.commandText,
      });

    if (scopeRefusal) {
      // The callers end the sentence themselves.
      return `the cluster's Runner would refuse it: ${withoutClosingFullStop(
        scopeRefusal,
      )}`;
    }

    if (data.purpose === "rollback") {
      const verdict: KubectlAutoExecutionVerdict =
        KubectlPolicy.evaluateForAutoExecution({
          command: data.commandText,
          allowlistPatterns: status.kubectlAllowlist,
          bypassApproval:
            status.remediationMode ===
            KubernetesAiRemediationMode.BypassApproval,
        });

      if (verdict.verdict !== AiRemediationCommandPolicyVerdict.AutoApproved) {
        // The policy's reason ends with a full stop; the callers end it.
        return `cluster "${status.clusterName}" no longer allows this change unattended (its AI remediation mode is now ${status.remediationMode}): ${withoutClosingFullStop(
          verdict.reason,
        )}`;
      }
    }

    return null;
  }

  /*
   * Why a resource command may NOT run on its resource right now, or null
   * — getClusterExecutionRefusal for a resource. The plan froze the
   * resource and the AI agent it was composed for; before anything is
   * enqueued the resource's AI page is read again: fixes must still be on
   * and ready, the agent must still be the one on the plan (a reset or
   * replaced agent never receives a job meant for its predecessor), and
   * the agent's reported write scope must let the command run. A rollback
   * must ALSO be allowed unattended under the resource's CURRENT mode and
   * allowlist: nothing shows a rollback to a human when it fires.
   *
   * Fails closed: a status that cannot be read is a refusal. Other step
   * types pass through.
   */
  private static async getResourceExecutionRefusal(data: {
    suggestion: AutoRemediationSuggestion;
    command: AiRemediationCommand;
    commandText: string;
    purpose: "command" | "rollback";
  }): Promise<string | null> {
    const { suggestion, command } = data;

    if (command.stepType !== RunbookStepType.ResourceCommand) {
      return null;
    }

    if (
      !isAiResourceType(command.resourceType) ||
      !command.resourceId ||
      !ObjectID.isValidUUID(command.resourceId) ||
      !suggestion.projectId
    ) {
      return "the resource command names no valid resource";
    }

    const resourceType: AiResourceType = command.resourceType;
    const noun: string = describeResourceNoun(resourceType);
    const label: string = `${noun} "${
      command.resourceNameSnapshot || command.resourceId
    }"`;

    let status: ResourceAiAccessStatus | null;

    try {
      status = await ResourceAiAccessService.getStatusForResource({
        projectId: suggestion.projectId,
        resourceType,
        resourceId: new ObjectID(command.resourceId),
      });
    } catch (error) {
      logger.error(
        `CommandPlanExecutor: could not read the AI access status of ${resourceType} ${command.resourceId} before a ${data.purpose}: ${error}`,
      );
      return `could not confirm that ${label} still allows AI remediation`;
    }

    if (!status) {
      return `${label} no longer exists in this project`;
    }

    const liveLabel: string = `${noun} "${status.resourceName}"`;

    if (!status.isRemediationReady) {
      const gap: ResourceAiAccessGap | undefined = status.gaps.find(
        (candidate: ResourceAiAccessGap): boolean => {
          return candidate.blocksRemediation;
        },
      );
      return `${liveLabel} no longer allows AI remediation${
        gap ? ` (${gap.title})` : ""
      }`;
    }

    const agentName: string =
      AI_RESOURCE_TYPE_INFO[resourceType].agentDisplayName;

    if (!status.agent || status.agent.agentId !== command.runnerId) {
      return `${liveLabel} is no longer reached through the ${agentName} this plan was composed for (the agent was reset or replaced)`;
    }

    const scopeRefusal: string | null =
      RemediationCommandToolkit.getResourceWriteScopeRefusal({
        resource: status,
        command: data.commandText,
      });

    if (scopeRefusal) {
      // The callers end the sentence themselves.
      return `the ${agentName} would refuse it: ${withoutClosingFullStop(
        scopeRefusal,
      )}`;
    }

    if (data.purpose === "rollback") {
      const verdict: ResourceAutoExecutionVerdict =
        ResourceCommandPolicy.evaluateForAutoExecution({
          resourceType,
          command: data.commandText,
          allowlistPatterns: status.aiCommandAllowlist,
          bypassApproval:
            status.aiRemediationMode ===
            ResourceAiRemediationMode.BypassApproval,
        });

      if (verdict.verdict !== AiRemediationCommandPolicyVerdict.AutoApproved) {
        // The policy's reason ends with a full stop; the callers end it.
        return `${liveLabel} no longer allows this change unattended (its AI remediation mode is now ${status.aiRemediationMode}): ${withoutClosingFullStop(
          verdict.reason,
        )}`;
      }
    }

    return null;
  }

  /*
   * An approved cloud change that ran gets its exact undo, as an inline
   * one does (RemediationCommandToolkit.applyCloudUndo): the catalog's
   * inverse with the value the agent reported it replaced, kept only when
   * it may run unattended under the account's settings now. Never throws:
   * a status that cannot be read leaves no rollback.
   */
  private static async attachCloudUndo(data: {
    suggestion: AutoRemediationSuggestion;
    command: AiRemediationCommand;
  }): Promise<void> {
    const { suggestion, command } = data;

    if (
      command.stepType !== RunbookStepType.ResourceCommand ||
      !isCloudAiResourceType(command.resourceType) ||
      !command.resourceId ||
      !ObjectID.isValidUUID(command.resourceId) ||
      !suggestion.projectId
    ) {
      return;
    }

    try {
      const status: ResourceAiAccessStatus | null =
        await ResourceAiAccessService.getStatusForResource({
          projectId: suggestion.projectId,
          resourceType: command.resourceType as AiResourceType,
          resourceId: new ObjectID(command.resourceId),
        });

      if (!status) {
        command.rollbackCommand = undefined;
        return;
      }

      RemediationCommandToolkit.applyCloudUndo({ command, resource: status });
    } catch (error) {
      command.rollbackCommand = undefined;
      logger.error(
        `CommandPlanExecutor: could not write the undo of cloud change ${command.sequence} of suggestion ${suggestion.id?.toString()}: ${error}`,
      );
    }
  }

  /*
   * The job a command's step ran under, when its record never got the job
   * id. The enqueue and the write that names the job are two steps; a pod
   * death or a failed write between them leaves a Pending record for a job
   * the Runner was nonetheless handed. (suggestion, stepId) is unique per
   * forward command — a plan executes at most once and a retried run never
   * re-executes — and per rollback; the newest row wins should that ever
   * change.
   */
  private static async findJobByStepId(data: {
    suggestion: AutoRemediationSuggestion;
    stepId: string;
  }): Promise<RunnerJob | null> {
    if (!data.suggestion.id) {
      return null;
    }

    const jobs: Array<RunnerJob> = await RunnerJobService.findBy({
      query: {
        ...(data.suggestion.projectId
          ? { projectId: data.suggestion.projectId }
          : {}),
        autoRemediationSuggestionId: data.suggestion.id,
        origin: RunnerJobOrigin.AiRemediation,
        stepId: data.stepId,
      },
      select: RECONCILE_JOB_SELECT,
      sort: { createdAt: SortOrder.Descending },
      limit: 1,
      skip: 0,
      props: { isRoot: true },
    });

    return jobs[0] || null;
  }

  /*
   * A command's error as the feed shows it: on one line and capped. It is
   * whatever the resource, the cluster or the command printed - plain text,
   * which the feed item places as text (mdText).
   */
  private static capForFeed(text: string): string {
    const collapsed: string = text.trim().replace(/\s+/g, " ");
    return collapsed.length > MAX_FEED_REASON_CHARS
      ? `${collapsed.slice(0, MAX_FEED_REASON_CHARS)}…`
      : collapsed;
  }

  /*
   * Execution-time policy floor per lane: the bash denylist for Bash, the
   * Denied tier for Kubectl. Null when the command may run.
   */
  private static getDenyReason(data: {
    stepType: RunbookStepType;
    command: string;
    // ResourceCommand only: which resource command policy decides.
    resourceType?: AiResourceType | undefined;
  }): string | null {
    /*
     * A resource command's floor is the Denied tier of its resource's
     * command policy — never the bash denylist, and never a step whose
     * resource type is unknown.
     */
    if (data.stepType === RunbookStepType.ResourceCommand) {
      if (!isAiResourceType(data.resourceType)) {
        return "the resource command names no valid resource type";
      }

      const resourcePolicy: ResourceCommandPolicyResult =
        ResourceCommandPolicy.evaluateCommand({
          resourceType: data.resourceType,
          command: data.command,
        });

      return resourcePolicy.tier === ResourceCommandTier.Denied
        ? resourcePolicy.reason
        : null;
    }

    if (data.stepType === RunbookStepType.Kubectl) {
      const policy: KubectlPolicyResult = KubectlPolicy.evaluateCommand(
        data.command,
      );
      return policy.tier === KubectlCommandTier.Denied ? policy.reason : null;
    }

    return CommandPolicy.getDenyReason(data.command);
  }

  /*
   * Settle commands left in Pending/Running by reading their RunnerJob. A
   * job that reached Succeeded really ran, so the command becomes Succeeded
   * (and therefore rollback-eligible); any other terminal state becomes
   * Failed. A job still in flight is WAITED for when `waitForInFlight` is
   * set (the rollback arm: the change is about to land, and its undo must
   * not be skipped); otherwise it is left alone.
   *
   * The job is found by the id on the record, or — when the record never
   * got one, because the pod died or the write failed between the enqueue
   * and the persist that names the job — by the (suggestion, stepId) pair
   * the lane enqueued it under. A command with neither never reached the
   * Runner and is left alone.
   */
  private static async reconcilePendingExecutions(
    suggestion: AutoRemediationSuggestion,
    plan: AiRemediationCommandPlan,
    options: { waitForInFlight: boolean },
  ): Promise<void> {
    let changed: boolean = false;

    for (const command of plan.commands) {
      const execution: AiRemediationCommandExecutionState | undefined =
        command.execution;

      if (!execution) {
        continue;
      }

      const isUnsettled: boolean =
        execution.status === AiRemediationCommandExecutionStatus.Pending ||
        execution.status === AiRemediationCommandExecutionStatus.Running;

      if (!isUnsettled) {
        continue;
      }

      try {
        let job: RunnerJob | null = execution.runnerJobId
          ? await RunnerJobService.findOneById({
              id: new ObjectID(execution.runnerJobId),
              select: RECONCILE_JOB_SELECT,
              props: { isRoot: true },
            })
          : await this.findJobByStepId({
              suggestion,
              stepId: getForwardCommandStepId(command),
            });

        if (!job) {
          continue;
        }

        // Recovered by stepId: name the job so the record stays resolvable.
        if (!execution.runnerJobId && job.id) {
          execution.runnerJobId = job.id.toString();
          changed = true;
        }

        if (!isTerminalAgentJobStatus(job.status)) {
          if (!options.waitForInFlight || !job.id) {
            continue;
          }

          // Say where the rollback stands before a wait that can take minutes.
          if (changed) {
            await this.persistPlan(suggestion, plan, "rollback");
            changed = false;
          }
          plan.rollbackHeartbeatAt =
            OneUptimeDate.getCurrentDate().toISOString();
          await this.persistPlan(suggestion, plan, "rollback");

          job = await RunnerJobService.pollUntilTerminal({
            jobId: job.id,
            claimTimeoutInMs: AI_COMMAND_CLAIM_TIMEOUT_MS,
            executionTimeoutInMs: command.timeoutInMs,
          });

          if (!isTerminalAgentJobStatus(job.status)) {
            continue;
          }
        }

        const succeeded: boolean = job.status === RunnerJobStatus.Succeeded;

        execution.status = succeeded
          ? AiRemediationCommandExecutionStatus.Succeeded
          : AiRemediationCommandExecutionStatus.Failed;
        execution.exitCode = job.exitCode;
        execution.output = this.capCommandOutput(job.output || "", command);
        execution.errorMessage = succeeded
          ? undefined
          : job.errorMessage ||
            `Command ended with status ${job.status} (recovered from the job record).`;
        changed = true;
      } catch (error) {
        logger.error(
          `CommandPlanExecutor: could not reconcile command ${command.sequence} of suggestion ${suggestion.id?.toString()}: ${error}`,
        );
      }
    }

    if (changed) {
      await this.persistPlan(suggestion, plan, "rollback");
    }
  }

  /*
   * A rollback resumed after a Worker restart: settle the undos the
   * interrupted attempt had already started. One with a job — on the record
   * or found under its rollback step id — is settled from that job
   * (waiting for it when it is still running): it is never run a second
   * time, because running an undo twice (a second `rollout undo`) can put
   * the bad change right back. One that never reached a Runner is cleared,
   * so it runs now. One whose job cannot be looked up stays unsettled, and
   * the rollback is not reported complete.
   */
  private static async reconcilePendingRollbacks(
    suggestion: AutoRemediationSuggestion,
    plan: AiRemediationCommandPlan,
  ): Promise<void> {
    let changed: boolean = false;

    for (const command of plan.commands) {
      const rollback: AiRemediationCommandExecutionState | undefined =
        command.rollbackExecution;

      if (!rollback || isSettledCommandExecutionStatus(rollback.status)) {
        continue;
      }

      try {
        let job: RunnerJob | null = rollback.runnerJobId
          ? await RunnerJobService.findOneById({
              id: new ObjectID(rollback.runnerJobId),
              select: RECONCILE_JOB_SELECT,
              props: { isRoot: true },
            })
          : await this.findJobByStepId({
              suggestion,
              stepId: getRollbackCommandStepId(command),
            });

        if (!job) {
          // Never reached a Runner: run it now.
          command.rollbackExecution = undefined;
          changed = true;
          continue;
        }

        if (!rollback.runnerJobId && job.id) {
          rollback.runnerJobId = job.id.toString();
          changed = true;
        }

        if (!isTerminalAgentJobStatus(job.status) && job.id) {
          plan.rollbackHeartbeatAt =
            OneUptimeDate.getCurrentDate().toISOString();
          await this.persistPlan(suggestion, plan, "rollback");

          job = await RunnerJobService.pollUntilTerminal({
            jobId: job.id,
            claimTimeoutInMs: AI_COMMAND_CLAIM_TIMEOUT_MS,
            executionTimeoutInMs: command.timeoutInMs,
          });
        }

        if (isTerminalAgentJobStatus(job.status)) {
          this.settleFromJob(rollback, job, "Rollback", command);
          changed = true;
        }
      } catch (error) {
        logger.error(
          `CommandPlanExecutor: could not reconcile the rollback of command ${command.sequence} of suggestion ${suggestion.id?.toString()}: ${error}`,
        );
      }
    }

    if (changed) {
      await this.persistPlan(suggestion, plan, "rollback");
    }
  }

  /*
   * The kubectl commands recorded as Failed that may nonetheless have
   * changed the cluster, read from their jobs the way KubectlJobRunner
   * reads every kubectl job (KubectlJobRunner.getRunStateOfJobRow). Only a
   * command that carries a rollbackCommand and has no rollback yet is read
   * — nothing else has an undo to owe.
   *
   *  - A job that Succeeded after all (the wait for it broke, and the
   *    record said Failed) is settled from the job: it becomes Succeeded,
   *    and so a rollback target like any other.
   *  - A job whose run is Unknown — a Runner took it and no result came
   *    back, it is still in flight, or its row cannot be read — is
   *    returned: whether it changed the cluster is not known. So is one
   *    where kubectl ran but never finished (the Runner killed it at its
   *    timeout, or it left output but no exit code): it may have applied
   *    its change before it was stopped.
   *  - A job that certainly never ran, or whose kubectl finished and
   *    reported a failure (an exit code), owes no undo, as before.
   */
  private static async reconcileFailedKubectlExecutions(
    suggestion: AutoRemediationSuggestion,
    plan: AiRemediationCommandPlan,
  ): Promise<Array<AiRemediationCommand>> {
    const mayHaveRun: Array<AiRemediationCommand> = [];
    let changed: boolean = false;

    for (const command of plan.commands) {
      const execution: AiRemediationCommandExecutionState | undefined =
        command.execution;

      if (
        command.stepType !== RunbookStepType.Kubectl ||
        !execution ||
        execution.status !== AiRemediationCommandExecutionStatus.Failed ||
        !execution.runnerJobId ||
        !command.rollbackCommand ||
        command.rollbackExecution
      ) {
        continue;
      }

      let runState: KubectlRunState = KubectlRunState.Unknown;
      let job: RunnerJob | null = null;

      try {
        job = ObjectID.isValidUUID(execution.runnerJobId)
          ? await RunnerJobService.findOneById({
              id: new ObjectID(execution.runnerJobId),
              select: RUN_STATE_JOB_SELECT,
              props: { isRoot: true },
            })
          : null;

        if (job) {
          runState = KubectlJobRunner.getRunStateOfJobRow(job);
        }
      } catch (error) {
        logger.error(
          `CommandPlanExecutor: could not read whether command ${command.sequence} of suggestion ${suggestion.id?.toString()} ran: ${error}`,
        );
      }

      if (job && job.status === RunnerJobStatus.Succeeded) {
        this.settleFromJob(execution, job, "Command", command);
        changed = true;
        continue;
      }

      const kubectlFinished: boolean =
        runState === KubectlRunState.Ran && typeof job?.exitCode === "number";

      if (runState !== KubectlRunState.NotRun && !kubectlFinished) {
        mayHaveRun.push(command);
      }
    }

    if (changed) {
      await this.persistPlan(suggestion, plan, "rollback");
    }

    return mayHaveRun;
  }

  /*
   * reconcileFailedKubectlExecutions for resource commands: the ones
   * recorded as Failed that may nonetheless have changed the resource,
   * read from their jobs the way ResourceCommandJobRunner reads every
   * resource job. A job that Succeeded after all is settled from the job
   * (and so rolled back like any other); one whose run is Unknown, or whose
   * program ran without finishing (the agent killed it at its timeout), is
   * returned — its undo is not run blind; one that certainly never ran, or
   * whose program finished and reported a failure, owes no undo.
   */
  private static async reconcileFailedResourceExecutions(
    suggestion: AutoRemediationSuggestion,
    plan: AiRemediationCommandPlan,
  ): Promise<Array<AiRemediationCommand>> {
    const mayHaveRun: Array<AiRemediationCommand> = [];
    let changed: boolean = false;

    for (const command of plan.commands) {
      const execution: AiRemediationCommandExecutionState | undefined =
        command.execution;

      if (
        command.stepType !== RunbookStepType.ResourceCommand ||
        !execution ||
        execution.status !== AiRemediationCommandExecutionStatus.Failed ||
        !execution.runnerJobId ||
        !command.rollbackCommand ||
        command.rollbackExecution
      ) {
        continue;
      }

      let runState: ResourceCommandRunState = ResourceCommandRunState.Unknown;
      let job: RunnerJob | null = null;

      try {
        job = ObjectID.isValidUUID(execution.runnerJobId)
          ? await RunnerJobService.findOneById({
              id: new ObjectID(execution.runnerJobId),
              select: RUN_STATE_JOB_SELECT,
              props: { isRoot: true },
            })
          : null;

        if (job) {
          runState = ResourceCommandJobRunner.getRunStateOfJobRow(job);
        }
      } catch (error) {
        logger.error(
          `CommandPlanExecutor: could not read whether resource command ${command.sequence} of suggestion ${suggestion.id?.toString()} ran: ${error}`,
        );
      }

      if (job && job.status === RunnerJobStatus.Succeeded) {
        this.settleFromJob(execution, job, "Command", command);
        changed = true;
        continue;
      }

      const programFinished: boolean =
        runState === ResourceCommandRunState.Ran &&
        typeof job?.exitCode === "number";

      if (runState !== ResourceCommandRunState.NotRun && !programFinished) {
        mayHaveRun.push(command);
      }
    }

    if (changed) {
      await this.persistPlan(suggestion, plan, "rollback");
    }

    return mayHaveRun;
  }

  /*
   * Records what verification's reads of watched objects found (each
   * command's revert watch, by sequence) on the stored plan, under the plan
   * lock: only those watches change, so neither the executor's nor the
   * rollback arm's record is erased. Best effort.
   */
  public static async recordRevertChecks(data: {
    suggestionId: ObjectID;
    watches: Map<number, AiRemediationRevertWatch>;
  }): Promise<void> {
    if (data.watches.size === 0) {
      return;
    }

    const mutex: SemaphoreMutex | null = await this.lockPlan(data.suggestionId);

    try {
      const stored: AiRemediationCommandPlan | null = await this.readStoredPlan(
        data.suggestionId,
      );

      if (!stored) {
        return;
      }

      for (const command of stored.commands) {
        const watch: AiRemediationRevertWatch | undefined = data.watches.get(
          command.sequence,
        );

        if (watch) {
          command.revertWatch = watch;
        }
      }

      await AutoRemediationSuggestionService.updateOneById({
        id: data.suggestionId,
        data: {
          commandPlan: AiRemediationCommandPlanUtil.toJSON(stored),
        } as never,
        props: { isRoot: true },
      });
    } catch (error) {
      logger.error(
        `CommandPlanExecutor: could not record verification's revert checks on suggestion ${data.suggestionId.toString()}: ${error}`,
      );
    } finally {
      await this.unlockPlan(mutex);
    }
  }

  /*
   * Records a lasting GitOps PR link or proposal on one command of the stored
   * plan under the plan lock so concurrent executor / rollback / revert-watch
   * writes are never clobbered. Best effort.
   */
  public static async recordGitOpsLastingFix(data: {
    suggestionId: ObjectID;
    sequence: number;
    lastingFix: AiRemediationGitOpsLastingFix;
  }): Promise<void> {
    const mutex: SemaphoreMutex | null = await this.lockPlan(data.suggestionId);

    try {
      const stored: AiRemediationCommandPlan | null = await this.readStoredPlan(
        data.suggestionId,
      );

      if (!stored) {
        return;
      }

      const target: AiRemediationCommand | undefined = stored.commands.find(
        (command: AiRemediationCommand): boolean => {
          return command.sequence === data.sequence;
        },
      );

      if (!target) {
        return;
      }

      target.gitOpsLastingFix = data.lastingFix;

      await AutoRemediationSuggestionService.updateOneById({
        id: data.suggestionId,
        data: {
          commandPlan: AiRemediationCommandPlanUtil.toJSON(stored),
        } as never,
        props: { isRoot: true },
      });
    } catch (error) {
      logger.error(
        `CommandPlanExecutor: could not record GitOps lasting fix on suggestion ${data.suggestionId.toString()}: ${error}`,
      );
    } finally {
      await this.unlockPlan(mutex);
    }
  }

  /*
   * Records the pre-remediation telemetry / SLO baseline on the stored
   * command plan under the plan lock so concurrent executor / rollback /
   * revert-watch writes are never clobbered. Keeps an already-stored baseline
   * immutable. Best effort.
   */
  public static async recordTelemetryVerificationBaseline(data: {
    suggestionId: ObjectID;
    baseline: TelemetryVerificationBaseline;
  }): Promise<void> {
    const mutex: SemaphoreMutex | null = await this.lockPlan(data.suggestionId);

    try {
      const stored: AiRemediationCommandPlan | null = await this.readStoredPlan(
        data.suggestionId,
      );

      if (!stored || stored.telemetryVerificationBaseline) {
        return;
      }

      stored.telemetryVerificationBaseline = data.baseline;

      await AutoRemediationSuggestionService.updateOneById({
        id: data.suggestionId,
        data: {
          commandPlan: AiRemediationCommandPlanUtil.toJSON(stored),
        } as never,
        props: { isRoot: true },
      });
    } catch (error) {
      logger.error(
        `CommandPlanExecutor: could not record telemetry verification baseline on suggestion ${data.suggestionId.toString()}: ${error}`,
      );
    } finally {
      await this.unlockPlan(mutex);
    }
  }

  /*
   * Who put a change back, for a note: its GitOps owner when OneUptime
   * read one, "the cluster" otherwise.
   */
  private static describeWhoPutItBack(command: AiRemediationCommand): string {
    return command.gitOps ? describeGitOpsOwner(command.gitOps) : "the cluster";
  }

  /*
   * Before an approved kubectl command runs: who declares its object now,
   * and the object as it is (for the revert watch). Best effort — a read
   * that fails leaves the command exactly as it was approved.
   */
  private static async inspectBeforeRun(data: {
    suggestion: AutoRemediationSuggestion;
    command: AiRemediationCommand;
  }): Promise<GitOpsCommandInspection | null> {
    const { suggestion, command } = data;
    const aiRunId: ObjectID | undefined = suggestion.aiRunId;

    if (!aiRunId || !suggestion.projectId) {
      return null;
    }

    const projectId: ObjectID = suggestion.projectId;

    const inspection: GitOpsCommandInspection | null =
      await GitOpsInspector.safely(
        "reading an approved kubectl change's object before it ran",
        () => {
          return GitOpsInspector.inspectCommandOnCluster({
            projectId,
            aiRunId,
            kubernetesClusterId: command.kubernetesClusterId,
            command: command.command,
            stepIdPrefix: `ai-gitops-approved-${command.sequence}`,
          });
        },
      );

    if (inspection?.gitOps) {
      command.gitOps = inspection.gitOps;
    }

    return inspection;
  }

  // After an approved kubectl command succeeded: what it did, to watch.
  private static async recordRevertWatch(data: {
    suggestion: AutoRemediationSuggestion;
    command: AiRemediationCommand;
    inspection: GitOpsCommandInspection;
  }): Promise<void> {
    const { suggestion, command } = data;
    const aiRunId: ObjectID | undefined = suggestion.aiRunId;

    if (!aiRunId || !suggestion.projectId) {
      return;
    }

    const projectId: ObjectID = suggestion.projectId;

    const watch: AiRemediationRevertWatch | null = await GitOpsInspector.safely(
      "reading an approved kubectl change's object after it ran",
      () => {
        return GitOpsInspector.captureRevertWatchOnCluster({
          projectId,
          aiRunId,
          kubernetesClusterId: command.kubernetesClusterId,
          inspection: data.inspection,
          stepId: `ai-gitops-approved-${command.sequence}-after`,
        });
      },
    );

    if (watch) {
      command.revertWatch = watch;
    }
  }

  private static describeRollbackOutcome(
    plan: AiRemediationCommandPlan | null,
  ): CommandPlanRollbackOutcome {
    let rolledBack: number = 0;
    let failed: number = 0;
    let leftForHuman: number = 0;
    // Undos not run because the cluster had already put the change back.
    let alreadyPutBack: number = 0;

    for (const command of plan?.commands || []) {
      if (
        command.revertWatch?.putBackAt &&
        command.rollbackCommand &&
        !command.rollbackExecution &&
        command.execution?.status ===
          AiRemediationCommandExecutionStatus.Succeeded
      ) {
        alreadyPutBack += 1;
      }

      switch (command.rollbackExecution?.status) {
        case AiRemediationCommandExecutionStatus.Succeeded:
          rolledBack += 1;
          break;
        case AiRemediationCommandExecutionStatus.Failed:
          failed += 1;
          break;
        case AiRemediationCommandExecutionStatus.Skipped:
          leftForHuman += 1;
          break;
        default:
          break;
      }
    }

    const storedStatus: AiRemediationRollbackStatus | undefined =
      plan?.rollbackStatus &&
      plan.rollbackStatus !== AiRemediationRollbackStatus.NotAttempted
        ? plan.rollbackStatus
        : undefined;

    /*
     * A status and its counts never contradict each other: an undo that
     * failed or was left for a human makes a settled rollback Failed, even
     * one recorded "completed" before resumed rollbacks carried earlier
     * failures forward.
     */
    const rollbackStatus: AiRemediationRollbackStatus | undefined =
      storedStatus !== undefined && failed + leftForHuman > 0
        ? AiRemediationRollbackStatus.Failed
        : storedStatus;

    let summary: string;

    const putBackNote: string =
      alreadyPutBack > 0
        ? ` ${alreadyPutBack} command(s) were not undone: the cluster had already put back what they changed.`
        : "";

    switch (rollbackStatus) {
      case AiRemediationRollbackStatus.Completed:
        summary = `Rollback completed: ${rolledBack} command(s) undone.${putBackNote}`;
        break;
      case AiRemediationRollbackStatus.NotApplicable:
        summary =
          alreadyPutBack > 0
            ? `Nothing was rolled back:${putBackNote}`
            : "Nothing was rolled back: no executed command carried a rollback command.";
        break;
      case AiRemediationRollbackStatus.Failed:
        summary = `Rollback did NOT fully complete: ${rolledBack} command(s) undone, ${failed} rollback(s) failed, ${leftForHuman} left for a human to undo — the change may still be applied.`;
        break;
      default:
        summary =
          "The rollback did not finish; whatever it did not undo may still be applied.";
        break;
    }

    return { rollbackStatus, rolledBack, failed, leftForHuman, summary };
  }

  /*
   * Whether the suggestion is still an Approved remediation whose
   * verification window is open. False means someone (the verifier, or a
   * human) has settled it — or the window has closed — and no further
   * forward command may run.
   *
   * The deadline is checked HERE rather than waiting to be told: the
   * verifier's sweep settles a plan that overran its window and then rolls
   * back what already succeeded, so the executor has to stand down on the
   * same clock instead of pushing new changes into an in-flight rollback.
   */
  private static async isStillExecutable(
    suggestionId: ObjectID,
  ): Promise<boolean> {
    try {
      const current: AutoRemediationSuggestion | null =
        await AutoRemediationSuggestionService.findOneById({
          id: suggestionId,
          select: {
            _id: true,
            status: true,
            verificationStatus: true,
            verificationDeadlineAt: true,
          },
          props: { isRoot: true },
        });

      if (!current) {
        return false;
      }

      if (
        current.verificationDeadlineAt &&
        current.verificationDeadlineAt.getTime() <
          OneUptimeDate.getCurrentDate().getTime()
      ) {
        return false;
      }

      return (
        current.status === AutoRemediationSuggestionStatus.Approved &&
        current.verificationStatus === AutoRemediationVerificationStatus.Pending
      );
    } catch (error) {
      /*
       * Fail OPEN here on purpose: a transient read failure must not turn a
       * half-applied remediation into a permanently half-applied one. The
       * command's own record still lands before it runs.
       */
      logger.error(
        `CommandPlanExecutor: could not re-check suggestion ${suggestionId.toString()} before the next command; continuing: ${error}`,
      );
      return true;
    }
  }

  /*
   * The plan the rollback arm works from: the stored one, read under the
   * plan lock. Falls back to the copy the caller holds when the stored plan
   * cannot be read.
   */
  private static async readPlanForRollback(
    suggestion: AutoRemediationSuggestion,
  ): Promise<AiRemediationCommandPlan | null> {
    const mutex: SemaphoreMutex | null = suggestion.id
      ? await this.lockPlan(suggestion.id)
      : null;

    try {
      const stored: AiRemediationCommandPlan | null = suggestion.id
        ? await this.readStoredPlan(suggestion.id)
        : null;

      return (
        stored || AiRemediationCommandPlanUtil.parse(suggestion.commandPlan)
      );
    } finally {
      await this.unlockPlan(mutex);
    }
  }

  // The plan as stored right now, or null when it cannot be read.
  private static async readStoredPlan(
    suggestionId: ObjectID,
  ): Promise<AiRemediationCommandPlan | null> {
    try {
      /*
       * findOneBy, not findOneById: this is the column read for a merge,
       * not a status re-check, and it must not be mistaken for one.
       */
      const stored: AutoRemediationSuggestion | null =
        await AutoRemediationSuggestionService.findOneBy({
          query: { _id: suggestionId.toString() },
          select: { _id: true, commandPlan: true },
          props: { isRoot: true },
        });

      return AiRemediationCommandPlanUtil.parse(stored?.commandPlan);
    } catch (error) {
      logger.warn(
        `CommandPlanExecutor: could not read the stored plan of suggestion ${suggestionId.toString()} to merge into; writing this writer's copy as is: ${error}`,
      );
      return null;
    }
  }

  /*
   * Persist the plan without erasing what the OTHER arm wrote. The stored
   * plan is re-read (under the plan lock) and only this writer's fields are
   * taken from its copy: the executor owns forward executions and the
   * plan's execution lifecycle; the rollback arm owns rollbacks,
   * rollbackStatus and the rollback heartbeat. A forward execution the
   * rollback arm settled from its job is kept over a stale unsettled copy
   * either way. When the stored plan cannot be read, this writer's copy is
   * written as is — the record must still land.
   */
  private static async persistPlan(
    suggestion: AutoRemediationSuggestion,
    plan: AiRemediationCommandPlan,
    writer: PlanWriter,
    options?: { planLocked?: boolean | undefined },
  ): Promise<void> {
    const mutex: SemaphoreMutex | null =
      options?.planLocked || !suggestion.id
        ? null
        : await this.lockPlan(suggestion.id);

    try {
      const stored: AiRemediationCommandPlan | null = suggestion.id
        ? await this.readStoredPlan(suggestion.id)
        : null;

      const toWrite: AiRemediationCommandPlan = stored
        ? this.mergePlans({ mine: plan, stored, writer })
        : plan;

      await AutoRemediationSuggestionService.updateOneById({
        id: suggestion.id!,
        data: {
          commandPlan: AiRemediationCommandPlanUtil.toJSON(toWrite),
        } as never,
        props: { isRoot: true },
      });
    } catch (error) {
      logger.error(
        `CommandPlanExecutor: failed to persist plan progress for suggestion ${suggestion.id?.toString()}: ${error}`,
      );
    } finally {
      await this.unlockPlan(mutex);
    }
  }

  private static mergePlans(data: {
    mine: AiRemediationCommandPlan;
    stored: AiRemediationCommandPlan;
    writer: PlanWriter;
  }): AiRemediationCommandPlan {
    const { mine, stored } = data;

    if (data.writer === "executor") {
      const storedBySequence: Map<number, AiRemediationCommand> = new Map<
        number,
        AiRemediationCommand
      >(
        stored.commands.map((command: AiRemediationCommand) => {
          return [command.sequence, command];
        }),
      );

      return {
        ...mine,
        commands: mine.commands.map((command: AiRemediationCommand) => {
          const storedCommand: AiRemediationCommand | undefined =
            storedBySequence.get(command.sequence);

          return {
            ...command,
            execution: this.pickExecution(
              command.execution,
              storedCommand?.execution,
            ),
            rollbackExecution: storedCommand?.rollbackExecution,
          };
        }),
        rollbackStatus: stored.rollbackStatus,
        rollbackHeartbeatAt: stored.rollbackHeartbeatAt,
        ...(stored.telemetryVerificationBaseline ||
        mine.telemetryVerificationBaseline
          ? {
              telemetryVerificationBaseline:
                stored.telemetryVerificationBaseline ??
                mine.telemetryVerificationBaseline,
            }
          : {}),
      };
    }

    const mineBySequence: Map<number, AiRemediationCommand> = new Map<
      number,
      AiRemediationCommand
    >(
      mine.commands.map((command: AiRemediationCommand) => {
        return [command.sequence, command];
      }),
    );

    return {
      ...stored,
      commands: stored.commands.map((storedCommand: AiRemediationCommand) => {
        const command: AiRemediationCommand | undefined = mineBySequence.get(
          storedCommand.sequence,
        );

        if (!command) {
          return storedCommand;
        }

        return {
          ...storedCommand,
          execution: this.pickExecution(
            command.execution,
            storedCommand.execution,
          ),
          rollbackExecution: command.rollbackExecution,
        };
      }),
      rollbackStatus: mine.rollbackStatus ?? stored.rollbackStatus,
      rollbackHeartbeatAt:
        mine.rollbackHeartbeatAt ?? stored.rollbackHeartbeatAt,
      ...(stored.telemetryVerificationBaseline ||
      mine.telemetryVerificationBaseline
        ? {
            telemetryVerificationBaseline:
              stored.telemetryVerificationBaseline ??
              mine.telemetryVerificationBaseline,
          }
        : {}),
    };
  }

  /*
   * The more settled of two records of one command's forward execution: a
   * record with an outcome beats one still waiting for it; with both
   * settled (or both not) the writer's own wins, keeping any job id either
   * of them knows.
   */
  private static pickExecution(
    mine: AiRemediationCommandExecutionState | undefined,
    stored: AiRemediationCommandExecutionState | undefined,
  ): AiRemediationCommandExecutionState | undefined {
    if (!mine) {
      return stored;
    }

    if (!stored) {
      return mine;
    }

    if (isSettledCommandExecutionStatus(mine.status)) {
      return mine;
    }

    if (isSettledCommandExecutionStatus(stored.status)) {
      return stored;
    }

    return mine.runnerJobId || !stored.runnerJobId
      ? mine
      : { ...mine, runnerJobId: stored.runnerJobId };
  }

  /*
   * The per-plan lock, or null when it cannot be had (Redis unavailable):
   * the plan's writes then proceed unserialized rather than not at all — a
   * remediation must never be stranded half-recorded for want of a lock.
   */
  private static async lockPlan(
    suggestionId: ObjectID,
  ): Promise<SemaphoreMutex | null> {
    try {
      return await Semaphore.lock({
        key: suggestionId.toString(),
        namespace: PLAN_LOCK_NAMESPACE,
        lockTimeout: PLAN_LOCK_TIMEOUT_MS,
        acquireTimeout: PLAN_LOCK_ACQUIRE_TIMEOUT_MS,
      });
    } catch (error) {
      logger.warn(
        `CommandPlanExecutor: could not take the plan lock of suggestion ${suggestionId.toString()}; continuing unserialized: ${error}`,
      );
      return null;
    }
  }

  private static async unlockPlan(mutex: SemaphoreMutex | null): Promise<void> {
    if (!mutex) {
      return;
    }

    try {
      await Semaphore.release(mutex);
    } catch (error) {
      logger.error(
        `CommandPlanExecutor: failed to release the plan lock: ${error}`,
      );
    }
  }

  private static capOutput(output: string): string {
    const redacted: string = ToolResultSerializer.redact(output).text;
    if (redacted.length <= MAX_STORED_OUTPUT_CHARS) {
      return redacted;
    }
    return `${redacted.slice(0, MAX_STORED_OUTPUT_CHARS)}\n... [output truncated]`;
  }

  /*
   * The timeline's record of what an approved plan ran: every command, in
   * its order, where it ran and how it ended. It is the feed item's More
   * information - kept on the incident or alert, never sent to its chat
   * channels - so the timeline says what changed, not only how many
   * commands did.
   */
  public static describeCommandsRun(plan: AiRemediationCommandPlan): string {
    return mdText`**Commands, in the order they ran**\n\n${FeedMarkdown.numberedList(
      plan.commands.map((command: AiRemediationCommand) => {
        return {
          line: mdText`${FeedMarkdown.code(command.command)} on ${this.describeCommandTarget(
            command,
          )}: ${this.describeOutcome(command.execution, "not run")}`,
        };
      }),
    )}`.toString();
  }

  /*
   * The same for a rollback: each undo, in the order it was tried (the
   * reverse of the plan's), which command it undid and how it ended - a
   * person told to undo one by hand finds it here too.
   */
  public static describeRollbacksRun(plan: AiRemediationCommandPlan): string {
    const undos: Array<AiRemediationCommand> = plan.commands
      .filter((command: AiRemediationCommand): boolean => {
        return Boolean(command.rollbackExecution);
      })
      .sort((first: AiRemediationCommand, second: AiRemediationCommand) => {
        return second.sequence - first.sequence;
      });

    if (undos.length === 0) {
      return mdText`No command of this plan had a rollback to run.`.toString();
    }

    return mdText`**Rollback commands, in the order they were tried**\n\n${FeedMarkdown.numberedList(
      undos.map((command: AiRemediationCommand) => {
        return {
          line: mdText`${FeedMarkdown.code(
            command.rollbackCommand || "",
          )}, undoing command ${String(command.sequence)}, on ${this.describeCommandTarget(
            command,
          )}: ${this.describeOutcome(command.rollbackExecution, "not run")}`,
        };
      }),
    )}`.toString();
  }

  // Where a command runs, as the timeline names it: 'AWS account "prod"'.
  private static describeCommandTarget(command: AiRemediationCommand): string {
    if (command.stepType === RunbookStepType.ResourceCommand) {
      return `${this.describeCommandResourceNoun(command)} "${
        command.resourceNameSnapshot || command.resourceId || "(unknown)"
      }"`;
    }

    if (command.stepType === RunbookStepType.Kubectl) {
      return `cluster "${
        command.kubernetesClusterNameSnapshot ||
        command.kubernetesClusterId ||
        "(unknown)"
      }"`;
    }

    return `Runner "${command.runnerNameSnapshot || command.runnerId}"`;
  }

  // How a command (or its undo) ended, as the timeline says it.
  private static describeOutcome(
    state: AiRemediationCommandExecutionState | undefined,
    whenNone: string,
  ): string {
    if (!state) {
      return whenNone;
    }

    const reason: string = state.errorMessage
      ? `: ${this.capForFeed(state.errorMessage)}`
      : "";

    switch (state.status) {
      case AiRemediationCommandExecutionStatus.Succeeded:
        return state.exitCode !== undefined
          ? `succeeded (exit code ${state.exitCode})`
          : "succeeded";
      case AiRemediationCommandExecutionStatus.Failed:
        return `failed${reason}`;
      case AiRemediationCommandExecutionStatus.Skipped:
        return `skipped${reason}`;
      default:
        return "not finished";
    }
  }

  private static async postFeedItem(data: {
    suggestion: AutoRemediationSuggestion;
    markdown: string;
    // On the timeline alone: never sent to the chat channels.
    moreInformationInMarkdown?: string | undefined;
    pingWorkspace: boolean;
    displayColor: Color;
  }): Promise<void> {
    try {
      if (data.suggestion.incidentId && data.suggestion.projectId) {
        await IncidentFeedService.createIncidentFeedItem({
          incidentId: data.suggestion.incidentId,
          projectId: data.suggestion.projectId,
          incidentFeedEventType: IncidentFeedEventType.AutoRemediation,
          displayColor: data.displayColor,
          feedInfoInMarkdown: data.markdown,
          moreInformationInMarkdown: data.moreInformationInMarkdown,
          workspaceNotification: {
            sendWorkspaceNotification: data.pingWorkspace,
          },
        });
      } else if (data.suggestion.alertId && data.suggestion.projectId) {
        await AlertFeedService.createAlertFeedItem({
          alertId: data.suggestion.alertId,
          projectId: data.suggestion.projectId,
          alertFeedEventType: AlertFeedEventType.AutoRemediation,
          displayColor: data.displayColor,
          feedInfoInMarkdown: data.markdown,
          moreInformationInMarkdown: data.moreInformationInMarkdown,
          workspaceNotification: {
            sendWorkspaceNotification: data.pingWorkspace,
          },
        });
      }
    } catch (error) {
      logger.error(`CommandPlanExecutor: failed to create feed item: ${error}`);
    }
  }
}
