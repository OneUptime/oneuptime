import ObjectID from "../../../Types/ObjectID";
import { truncateLongText } from "../Database/TruncateColumnValue";
import OneUptimeDate from "../../../Types/Date";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertStateTimeline from "../../../Models/DatabaseModels/AlertStateTimeline";
import AutoRemediationSuggestion from "../../../Models/DatabaseModels/AutoRemediationSuggestion";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentStateTimeline from "../../../Models/DatabaseModels/IncidentStateTimeline";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import RunbookExecution from "../../../Models/DatabaseModels/RunbookExecution";
import { AlertFeedEventType } from "../../../Models/DatabaseModels/AlertFeed";
import { IncidentFeedEventType } from "../../../Models/DatabaseModels/IncidentFeed";
import AutoRemediationSuggestionStatus from "../../../Types/AutoRemediation/AutoRemediationSuggestionStatus";
import AutoRemediationSuggestionType from "../../../Types/AutoRemediation/AutoRemediationSuggestionType";
import AutoRemediationVerificationStatus from "../../../Types/AutoRemediation/AutoRemediationVerificationStatus";
import {
  AiRemediationCommand,
  AiRemediationCommandExecutionStatus,
  AiRemediationCommandPlan,
  AiRemediationCommandPlanUtil,
  AiRemediationPlanExecutionStatus,
  AiRemediationRollbackStatus,
} from "../../../Types/AutoRemediation/AiRemediationCommandPlan";
import { AiRemediationRevertWatch } from "../../../Types/AutoRemediation/AiRemediationGitOps";
import RunbookStepType from "../../../Types/Runbook/RunbookStepType";
import {
  describeGitOpsOwner,
  describeLastingFix,
} from "../../../Utils/AiRemediation/GitOpsOwnership";
import { describePutBackFields } from "../../../Utils/AiRemediation/KubectlRevertWatch";
import GitOpsInspector from "../AI/Remediation/GitOpsInspector";
import GitOpsLastingFixTrigger from "../AI/Remediation/GitOpsLastingFixTrigger";
import BadDataException from "../../../Types/Exception/BadDataException";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import Text from "../../../Types/Text";
import RunbookExecutionStatus from "../../../Types/Runbook/RunbookExecutionStatus";
import { Green500, Red500 } from "../../../Types/BrandColors";
import Color from "../../../Types/Color";
import QueryHelper from "../../Types/Database/QueryHelper";
import AlertFeedService from "../../Services/AlertFeedService";
import AlertService from "../../Services/AlertService";
import AlertStateService from "../../Services/AlertStateService";
import AlertStateTimelineService from "../../Services/AlertStateTimelineService";
import AutoRemediationSuggestionService from "../../Services/AutoRemediationSuggestionService";
import IncidentFeedService from "../../Services/IncidentFeedService";
import IncidentService from "../../Services/IncidentService";
import IncidentStateService from "../../Services/IncidentStateService";
import IncidentStateTimelineService from "../../Services/IncidentStateTimelineService";
import MonitorService from "../../Services/MonitorService";
import MonitorStatusService from "../../Services/MonitorStatusService";
import RunbookExecutionService from "../../Services/RunbookExecutionService";
import CommandPlanExecutor, {
  CommandPlanRollbackOutcome,
} from "./CommandPlanExecutor";
import TelemetryRemediationVerifier, {
  TelemetryVerificationEvaluation,
  TelemetryVerificationVerdictStatus,
} from "./TelemetryRemediationVerifier";
import {
  TelemetryVerificationBaseline,
  TelemetryVerificationSignalKind,
} from "../../../Types/AutoRemediation/TelemetryVerificationBaseline";
import {
  ExternalMcpToolCallPlan,
  ExternalMcpToolCallPlanUtil,
} from "../../../Types/AutoRemediation/ExternalMcpToolCallPlan";
import {
  CompensatingRollbackOutcome,
  CompensatingRollbackStatus,
  RunbookRollbackConfig,
  RunbookRollbackTargetValidation,
  isRunbookRollbackAlreadyAttempted,
  mergeRunbookRollbackIntoTrackRecord,
  parseRunbookRollbackConfig,
  validateRunbookRollbackTarget,
} from "../../../Types/AutoRemediation/CompensatingAction";
import { JSONObject } from "../../../Types/JSON";
import RunbookTriggerType from "../../../Types/Runbook/RunbookTriggerType";
import AutoRemediationRuleEngineService from "../../Services/AutoRemediationRuleEngineService";
import AiCommandKillSwitch, {
  AI_COMMANDS_OFF_ENQUEUE_MESSAGE,
} from "../AI/AiCommandKillSwitch";
import McpRemediationRunner, {
  McpCompensatingRollbackExecutionResult,
} from "../AI/Remediation/McpRemediationRunner";
import ToolResultSerializer from "../AI/Toolbox/Serializer";
import RunbookStarter, {
  RunbookStartRefusal,
  RunbookStartResult,
} from "../Runbook/RunbookStarter";
import Semaphore, { SemaphoreMutex } from "../../Infrastructure/Semaphore";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import { FindOperator, Raw } from "typeorm";
import { mdText } from "../../../Utils/Markdown/FeedMarkdown";

/*
 * A rollback refreshes its heartbeat before every step, and no single step
 * (a claim wait plus the longest command timeout) takes this long — so a
 * heartbeat older than this means the rollback is no longer running.
 */
const ROLLBACK_HEARTBEAT_STALE_MINUTES: number = 10;

// How far back the recovery sweep looks for an interrupted rollback.
const ROLLBACK_RESUME_LOOKBACK_HOURS: number = 24;

const ROLLBACK_RESUME_LOCK_NAMESPACE: string = "AutoRemediationRollbackResume";

// How many interrupted-rollback candidates one sweep reads.
const ROLLBACK_RESUME_BATCH_SIZE: number = 50;

/*
 * How often a fix's object is read while its verification window is open,
 * to notice the fix put back (KubectlRevertWatch). Argo CD with self-heal
 * puts a change back within seconds and Flux at its interval; a read every
 * couple of sweeps notices either well inside the window without reading
 * the cluster every minute. A conclusion always reads first.
 */
const REVERT_CHECK_INTERVAL_MINUTES: number = 2;

// A watched fix verification found put back.
interface PutBackFinding {
  command: AiRemediationCommand;
  watch: AiRemediationRevertWatch;
}

/*
 * The resume sweep's candidates are only plans whose rollback has NOT
 * settled: commandPlan->>'rollbackStatus' absent, null or NotAttempted.
 * Filtering settled rollbacks in the query — not after it — is what keeps
 * the batch for rows that may still need resuming: every failed command
 * plan stays a Failed verification for the whole lookback window, and
 * without this a day's worth of settled ones would fill every batch ahead
 * of an interrupted rollback. Key and value go in as parameters.
 */
function rollbackNotSettled(): FindOperator<unknown> {
  const keyParameter: string = `rollbackKey_${Text.generateRandomText(10)}`;
  const valueParameter: string = `rollbackOpen_${Text.generateRandomText(10)}`;

  return Raw(
    (alias: string): string => {
      return `((${alias} ->> CAST(:${keyParameter} AS text)) IS NULL OR (${alias} ->> CAST(:${keyParameter} AS text)) = CAST(:${valueParameter} AS text))`;
    },
    {
      [keyParameter]: "rollbackStatus",
      [valueParameter]: AiRemediationRollbackStatus.NotAttempted,
    },
  );
}

/*
 * Auto-remediation — the outcome verifier.
 *
 * A remediation is not done when the runbook exits 0 — it is done when the
 * subject's monitors are back to an operational state (or a human resolved
 * the incident/alert) within the verification window. This every-minute
 * sweep closes that loop for every Approved/AutoExecuted suggestion:
 *
 *   runbook failed/cancelled        -> verification Failed
 *   runbook overran the window      -> verification Failed
 *   monitors recovered in time      -> verification Verified
 *                                      (+ optional system auto-resolve)
 *   subject already resolved        -> verification Verified
 *   window elapsed, still unhealthy -> verification Failed
 *   nothing to verify against       -> verification Skipped
 *
 * A failed command plan is rolled back, and a cluster round may get a
 * follow-up round — only once the rollback has settled, and asking first
 * when it did not complete. The same sweep resumes a rollback that a
 * Worker restart cut short.
 *
 * Verification NEVER touches paging: escalation continues (or stops on
 * ack/resolve) exactly as it always did. Every conclusion goes through a
 * verification-status CAS, so concurrent Workers replicas settle each
 * verification exactly once. The Verified/Failed columns are the
 * measurement layer: per-rule verified-fixed rate is what earns (or
 * revokes) FullAuto trust.
 */

type VerificationOutcome = {
  status: AutoRemediationVerificationStatus;
  note: string;
  pingWorkspace: boolean;
  displayColor: Color;
  // Set only on Verified outcomes where the rule opted into auto-resolve.
  shouldAutoResolve: boolean;
  // Set only when verified via service telemetry or SLOs (undefined for monitors / manual resolve).
  verifiedVia?: TelemetryVerificationSignalKind | undefined;
  // Loaded RunbookExecution for Runbook suggestions (avoids a second read on rollback).
  runbookExecution?: RunbookExecution | undefined;
};

export interface RunbookCompensatingRollbackExecutionResult {
  outcome: CompensatingRollbackOutcome;
  rollbackConfig?: RunbookRollbackConfig | undefined;
  rollbackExecutionId?: string | undefined;
  summary: string;
}

const MAX_RUNBOOK_ROLLBACK_ERROR_CHARS: number = 2000;

function stripNothingWasUndoneSuffix(note: string | undefined): string {
  if (!note) {
    return "";
  }

  return note
    .replace(
      /\s*Nothing was undone(?:: review the changes that were made)?\.?\s*$/i,
      "",
    )
    .trim();
}

function describeRunbookRollbackRefusal(refusal: RunbookStartRefusal): string {
  switch (refusal) {
    case RunbookStartRefusal.NotFound:
      return "The configured rollback runbook was not found in this project.";
    case RunbookStartRefusal.TurnedOff:
      return "The configured rollback runbook is disabled.";
    case RunbookStartRefusal.NoSteps:
      return "The configured rollback runbook has no steps.";
    case RunbookStartRefusal.ProjectBlocked:
      return "This project is blocked from starting unattended runbooks.";
    case RunbookStartRefusal.ProductSwitchedOff:
      return "Runbooks are currently switched off on this server.";
    case RunbookStartRefusal.NotQueued:
      return "The rollback runbook execution could not be queued.";
    default:
      return "The rollback runbook could not be started.";
  }
}

export default class RemediationVerifier {
  @CaptureSpan()
  public static async verifyPendingRemediations(): Promise<void> {
    const pending: Array<AutoRemediationSuggestion> =
      await AutoRemediationSuggestionService.findBy({
        query: {
          verificationStatus: AutoRemediationVerificationStatus.Pending,
          /*
           * Only executions-in-flight verify. A rolled-back approval
           * (status back to Suggested) or a dismissal can leave a stale
           * Pending marker behind — re-approving stamps a fresh one.
           */
          status: QueryHelper.any([
            AutoRemediationSuggestionStatus.Approved,
            AutoRemediationSuggestionStatus.AutoExecuted,
          ]),
        },
        select: {
          _id: true,
          projectId: true,
          incidentId: true,
          alertId: true,
          autoRemediationRuleId: true,
          runbookId: true,
          runbookExecutionId: true,
          runbookTrackRecord: true,
          suggestionType: true,
          commandPlan: true,
          mcpToolCallPlan: true,
          aiRunId: true,
          createdAt: true,
          approvedAt: true,
          verificationWindowMinutes: true,
          verificationDeadlineAt: true,
          autoResolveOnRecovery: true,
          ruleNameSnapshot: true,
          runbookNameSnapshot: true,
          kubernetesClusterId: true,
          resourceType: true,
          resourceId: true,
        },
        limit: 100,
        skip: 0,
        props: { isRoot: true },
      });

    for (const suggestion of pending) {
      try {
        const outcome: VerificationOutcome | null =
          await this.evaluate(suggestion);

        if (!outcome) {
          continue; // Still inside the window — check again next tick.
        }

        const transitioned: number =
          await AutoRemediationSuggestionService.attemptVerificationTransition({
            suggestionId: suggestion.id!,
            fromVerificationStatus: AutoRemediationVerificationStatus.Pending,
            set: {
              verificationStatus: outcome.status,
              verificationCompletedAt: OneUptimeDate.getCurrentDate(),
              verificationNote: outcome.note,
            },
          });

        if (transitioned === 0) {
          continue; // Another sweep settled it first.
        }

        if (outcome.shouldAutoResolve) {
          await this.systemResolveSubject(suggestion, outcome.verifiedVia);
        }

        if (outcome.status !== AutoRemediationVerificationStatus.Skipped) {
          await this.postFeedItem({
            suggestion,
            outcome,
          });
        }

        /*
         * G2's undo arm: a FAILED remediation triggers compensating rollback
         * and eligible Round-2 follow-up across CommandPlan, McpToolCalls, and
         * Runbook suggestions. Fired only after this sweep WON the verification
         * CAS, and further guarded by single-shot rollback CAS claims.
         */
        if (outcome.status === AutoRemediationVerificationStatus.Failed) {
          if (
            suggestion.suggestionType ===
            AutoRemediationSuggestionType.CommandPlan
          ) {
            // Its lasting GitOps pull request waits for its rollback (#13500).
            await this.rollBackAndFollowUp({
              suggestion,
              verificationNote: outcome.note,
            });
          } else if (
            suggestion.suggestionType ===
            AutoRemediationSuggestionType.McpToolCalls
          ) {
            await this.rollBackMcpAndFollowUp({
              suggestion,
              verificationNote: outcome.note,
            });
          } else {
            await this.rollBackRunbookAndFollowUp({
              suggestion,
              runbookExecution: outcome.runbookExecution,
              verificationNote: outcome.note,
            });
          }
        } else if (
          suggestion.suggestionType ===
          AutoRemediationSuggestionType.CommandPlan
        ) {
          // Verified, or nothing to verify against: nothing is rolled back.
          await this.triggerLastingGitOpsFix(suggestion);
        }
      } catch (error) {
        logger.error(
          `RemediationVerifier: failed to verify suggestion ${suggestion.id?.toString()}: ${error}`,
        );
      }
    }

    /*
     * Rollbacks a Worker restart cut short. Never lets the sweep fail — the
     * verifications above have already been settled either way.
     */
    try {
      await this.resumeInterruptedRollbacks();
    } catch (error) {
      logger.error(
        `RemediationVerifier: failed to resume interrupted rollbacks: ${error}`,
      );
    }
  }

  /*
   * Captures a pre-remediation telemetry / SLO baseline for a monitor-less
   * suggestion when scheduling verification. Returns null if monitors are
   * attached or no linked services/SLOs exist.
   */
  @CaptureSpan()
  public static async captureTelemetryBaseline(
    suggestion: AutoRemediationSuggestion,
  ): Promise<TelemetryVerificationBaseline | null> {
    const monitorsOperational: boolean | null =
      await this.areSubjectMonitorsOperational(suggestion);

    if (monitorsOperational !== null) {
      return null;
    }

    return await TelemetryRemediationVerifier.captureBaselineForSuggestion({
      suggestion,
    });
  }

  /*
   * A kubectl fix's lasting GitOps pull request, once its verification has
   * ended and, for one that failed it, its rollback settled (#13500): for
   * the step verification found put back, or a change Argo CD or Flux
   * reconciles back on its own - never for a fix that was rolled back
   * (GitOpsLastingFixTrigger.triggerAfterVerification). It used to be
   * opened before the rollback ran, and nothing withdrew it after. Only
   * after this sweep won the verification CAS, so at most one replica
   * triggers it, and isolated so it never blocks the rollback, the
   * follow-up round or the rest of the sweep.
   */
  private static async triggerLastingGitOpsFix(
    suggestion: AutoRemediationSuggestion,
  ): Promise<void> {
    try {
      await GitOpsLastingFixTrigger.triggerAfterVerification({ suggestion });
    } catch (error) {
      logger.error(
        `RemediationVerifier: failed to trigger lasting GitOps fix for suggestion ${suggestion.id?.toString()}: ${error}`,
      );
    }
  }

  /*
   * Roll a failed command plan back, record what the rollback actually did
   * on the verification note, and only THEN decide on the follow-up round.
   *
   * A cluster whose AI page enabled remediation gets another try: after the
   * rollback, OneUptime AI composes a NEW plan unless the round cap is
   * spent. The follow-up round is Suggest (a human approves it) — except on
   * a BypassApproval cluster, where it runs unattended again (see
   * startFollowUpClusterRemediation). But it may only start from a known
   * baseline:
   *   - rollback completed, or nothing to roll back: as above;
   *   - rollback settled Failed (a rollback failed, or was left for a human
   *     to undo by hand): the follow-up asks first even on a Bypass cluster
   *     — round 1's change may still be applied, and an unattended round on
   *     top of a state humans were just told to fix by hand is exactly the
   *     wrong move;
   *   - rollback did not settle at all: no follow-up now. The recovery
   *     sweep resumes the rollback and starts the follow-up once it has.
   * Never blocks verification — a failure here only means no retry.
   */
  private static async rollBackAndFollowUp(data: {
    suggestion: AutoRemediationSuggestion;
    verificationNote?: string | undefined;
  }): Promise<void> {
    const { suggestion } = data;

    const rollback: CommandPlanRollbackOutcome | undefined =
      await CommandPlanExecutor.executeRollback({ suggestion });

    /*
     * Only now may the fix's change get its lasting GitOps pull request
     * (#13500): not if the rollback undid it, is still undoing it, or
     * could not undo all of it; and one its owner had put back, with
     * nothing else to undo, gets it now. A resumed rollback comes here too.
     */
    await this.triggerLastingGitOpsFix(suggestion);

    if (!rollback) {
      return;
    }

    /*
     * The note was written before the rollback ran; it now says what the
     * rollback did, so the card — and the next round's context — never
     * read a rollback that did not happen as one that did.
     */
    if (suggestion.id && rollback.rollbackStatus) {
      try {
        await AutoRemediationSuggestionService.updateOneById({
          id: suggestion.id,
          data: {
            // The note and the rollback's summary, held to the column.
            verificationNote: truncateLongText(
              [data.verificationNote, rollback.summary]
                .filter((part: string | undefined) => {
                  return Boolean(part);
                })
                .join(" "),
            ),
          } as never,
          props: { isRoot: true },
        });
      } catch (error) {
        logger.error(
          `RemediationVerifier: could not record the rollback outcome on suggestion ${suggestion.id.toString()}: ${error}`,
        );
      }
    }

    /*
     * A resource round (its suggestion names a resource, never a cluster)
     * gets the same follow-up on its resource, on the same terms.
     */
    const isResourceRound: boolean =
      !suggestion.kubernetesClusterId &&
      Boolean(suggestion.resourceType) &&
      Boolean(suggestion.resourceId);

    if (
      (!suggestion.kubernetesClusterId && !isResourceRound) ||
      !suggestion.projectId
    ) {
      return;
    }

    if (!rollback.rollbackStatus) {
      logger.warn(
        `RemediationVerifier: the rollback of suggestion ${suggestion.id?.toString()} did not settle; the follow-up round waits for it to be resumed.`,
      );
      return;
    }

    const rollbackIncomplete: boolean =
      rollback.rollbackStatus === AiRemediationRollbackStatus.Failed;

    if (isResourceRound) {
      await AutoRemediationRuleEngineService.startFollowUpResourceRemediation({
        projectId: suggestion.projectId,
        resourceType: suggestion.resourceType!,
        resourceId: suggestion.resourceId!,
        incidentId: suggestion.incidentId,
        alertId: suggestion.alertId,
        forceSuggest: rollbackIncomplete ? true : undefined,
        forceSuggestReason: rollbackIncomplete
          ? "the previous fix's rollback did not complete, so its change may still be applied"
          : undefined,
      });
      return;
    }

    await AutoRemediationRuleEngineService.startFollowUpClusterRemediation({
      projectId: suggestion.projectId,
      kubernetesClusterId: suggestion.kubernetesClusterId!,
      incidentId: suggestion.incidentId,
      alertId: suggestion.alertId,
      forceSuggest: rollbackIncomplete ? true : undefined,
      forceSuggestReason: rollbackIncomplete
        ? "the previous fix's rollback did not complete, so its change may still be applied"
        : undefined,
    });
  }

  /*
   * Compensating rollback & eligible Round-2 follow-up for a failed Runbook
   * remediation: runs the configured `rollbackRunbookId` (with CAS single-shot
   * guard, tenant scoping, cycle guard, and kill-switch check), updates the
   * verification note, posts a sanitized feed note, and starts a follow-up
   * round when eligible. Never throws.
   */
  private static async rollBackRunbookAndFollowUp(data: {
    suggestion: AutoRemediationSuggestion;
    runbookExecution?: RunbookExecution | null | undefined;
    verificationNote?: string | undefined;
  }): Promise<void> {
    const { suggestion } = data;

    const rollback: RunbookCompensatingRollbackExecutionResult =
      await this.executeRunbookCompensatingRollback({
        suggestion,
        runbookExecution: data.runbookExecution,
      });

    if (rollback.outcome === CompensatingRollbackOutcome.AlreadyAttempted) {
      return;
    }

    if (
      suggestion.id &&
      rollback.outcome !== CompensatingRollbackOutcome.NoRollbackConfigured
    ) {
      try {
        await AutoRemediationSuggestionService.updateOneById({
          id: suggestion.id,
          data: {
            verificationNote: truncateLongText(
              [data.verificationNote, rollback.summary]
                .filter((part: string | undefined) => {
                  return Boolean(part);
                })
                .join(" "),
            ),
          } as never,
          props: { isRoot: true },
        });
      } catch (error) {
        logger.error(
          `RemediationVerifier: could not record runbook rollback outcome on suggestion ${suggestion.id.toString()}: ${error}`,
        );
      }
    }

    await this.triggerCompensatingFollowUp({
      suggestion,
      rollbackOutcome: rollback.outcome,
    });
  }

  /*
   * Executes the optional `rollbackRunbookId` configured for a failed Runbook
   * auto-remediation suggestion. Enforces:
   *   - Single-shot DB CAS (`attemptRunbookCompensatingRollbackClaim`) so
   *     concurrent verifier sweeps never double-launch a rollback runbook.
   *   - Cycle guard rejecting `rollbackRunbookId === forwardRunbookId`.
   *   - Project AI kill switch (`AiCommandKillSwitch`, fail closed).
   *   - Strict tenant scoping via `RunbookStarter.start({ projectId, ... })`.
   *   - Secret-redacted, Markdown-escaped feed reporting.
   * Never throws.
   */
  @CaptureSpan()
  public static async executeRunbookCompensatingRollback(data: {
    suggestion: AutoRemediationSuggestion;
    runbookExecution?: RunbookExecution | null | undefined;
  }): Promise<RunbookCompensatingRollbackExecutionResult> {
    const { suggestion } = data;

    if (!suggestion.id || !suggestion.projectId) {
      return {
        outcome: CompensatingRollbackOutcome.NoRollbackConfigured,
        summary: "Missing suggestion or project context for runbook rollback.",
      };
    }

    try {
      let execution: RunbookExecution | null | undefined =
        data.runbookExecution;
      let rollbackConfig: RunbookRollbackConfig | null =
        parseRunbookRollbackConfig(suggestion.runbookTrackRecord) ||
        parseRunbookRollbackConfig(execution?.triggerDetails);

      if (
        !rollbackConfig &&
        execution === undefined &&
        suggestion.runbookExecutionId
      ) {
        execution = await RunbookExecutionService.findOneById({
          id: suggestion.runbookExecutionId,
          select: {
            _id: true,
            runbookId: true,
            triggerDetails: true,
          },
          props: { isRoot: true },
        });
        rollbackConfig = parseRunbookRollbackConfig(execution?.triggerDetails);
      }

      if (!rollbackConfig) {
        return {
          outcome: CompensatingRollbackOutcome.NoRollbackConfigured,
          summary: "No rollback runbook is configured for this remediation.",
        };
      }

      if (isRunbookRollbackAlreadyAttempted(rollbackConfig)) {
        return {
          outcome: CompensatingRollbackOutcome.AlreadyAttempted,
          rollbackConfig,
          rollbackExecutionId: rollbackConfig.rollbackExecutionId,
          summary:
            "Compensating rollback was already attempted for this runbook remediation.",
        };
      }

      const forwardRunbookId: string | undefined =
        suggestion.runbookId?.toString() || execution?.runbookId?.toString();
      const forwardRunbookName: string =
        suggestion.runbookNameSnapshot || "Runbook";

      const validation: RunbookRollbackTargetValidation =
        validateRunbookRollbackTarget({
          forwardRunbookId,
          rollbackRunbookId: rollbackConfig.rollbackRunbookId,
        });

      if (!validation.valid) {
        const redactedReason: string = ToolResultSerializer.redact(
          validation.reason,
        ).text.slice(0, MAX_RUNBOOK_ROLLBACK_ERROR_CHARS);
        const failedConfig: RunbookRollbackConfig = {
          ...rollbackConfig,
          rollbackStatus: CompensatingRollbackStatus.Failed,
          rolledBackAt: OneUptimeDate.getCurrentDate().toISOString(),
          rollbackError: redactedReason,
        };
        const claimed: number =
          await AutoRemediationSuggestionService.attemptRunbookCompensatingRollbackClaim(
            {
              suggestionId: suggestion.id,
              updatedRunbookTrackRecord: mergeRunbookRollbackIntoTrackRecord(
                suggestion.runbookTrackRecord,
                failedConfig,
              ),
            },
          );

        if (claimed === 0) {
          return {
            outcome: CompensatingRollbackOutcome.AlreadyAttempted,
            summary:
              "Compensating rollback was already claimed by another worker.",
          };
        }

        await this.postRollbackFeedItem({
          suggestion,
          markdown:
            mdText`⚠️ **Auto-remediation runbook rollback rejected** — ${redactedReason} Manual intervention may be needed.`.toString(),
          displayColor: Red500,
        });

        return {
          outcome: CompensatingRollbackOutcome.Failed,
          rollbackConfig: failedConfig,
          summary: `Runbook rollback rejected: ${redactedReason}`,
        };
      }

      const runningConfig: RunbookRollbackConfig = {
        ...rollbackConfig,
        rollbackRunbookId: validation.rollbackRunbookId,
        rollbackStatus: CompensatingRollbackStatus.Running,
      };
      const claimedTrackRecord: JSONObject =
        mergeRunbookRollbackIntoTrackRecord(
          suggestion.runbookTrackRecord,
          runningConfig,
        );

      const claimed: number =
        await AutoRemediationSuggestionService.attemptRunbookCompensatingRollbackClaim(
          {
            suggestionId: suggestion.id,
            updatedRunbookTrackRecord: claimedTrackRecord,
          },
        );

      if (claimed === 0) {
        return {
          outcome: CompensatingRollbackOutcome.AlreadyAttempted,
          summary:
            "Compensating rollback was already claimed by another worker.",
        };
      }

      // Re-check project AI kill switch live before launching unattended rollback (fail closed).
      let aiOffReason: string | null = null;

      try {
        if (await AiCommandKillSwitch.isAiOff(suggestion.projectId)) {
          aiOffReason = AI_COMMANDS_OFF_ENQUEUE_MESSAGE;
        }
      } catch (error) {
        logger.error(
          `RemediationVerifier: could not read Enable AI for project ${suggestion.projectId.toString()}; refusing runbook rollback: ${error}`,
        );
        aiOffReason =
          "OneUptime could not confirm that OneUptime AI is enabled for this project, so the rollback runbook was not started.";
      }

      if (aiOffReason) {
        const redactedReason: string = ToolResultSerializer.redact(
          aiOffReason,
        ).text.slice(0, MAX_RUNBOOK_ROLLBACK_ERROR_CHARS);
        const failedConfig: RunbookRollbackConfig = {
          ...runningConfig,
          rollbackStatus: CompensatingRollbackStatus.Failed,
          rolledBackAt: OneUptimeDate.getCurrentDate().toISOString(),
          rollbackError: redactedReason,
        };

        await this.persistRunbookRollbackState({
          suggestionId: suggestion.id,
          existingTrackRecord: claimedTrackRecord,
          config: failedConfig,
        });

        await this.postRollbackFeedItem({
          suggestion,
          markdown:
            mdText`⚠️ **Auto-remediation runbook rollback did not run** — ${redactedReason} Manual intervention may be needed.`.toString(),
          displayColor: Red500,
        });

        return {
          outcome: CompensatingRollbackOutcome.Failed,
          rollbackConfig: failedConfig,
          summary: `Runbook rollback did not run: ${redactedReason}`,
        };
      }

      const startResult: RunbookStartResult = await RunbookStarter.start({
        projectId: suggestion.projectId,
        runbookId: new ObjectID(validation.rollbackRunbookId),
        trigger: RunbookTriggerType.AutoRemediation,
        linkage: {
          incidentId: suggestion.incidentId,
          alertId: suggestion.alertId,
        },
        ...(rollbackConfig.rollbackInputOverrides &&
        Object.keys(rollbackConfig.rollbackInputOverrides).length > 0
          ? { inputs: rollbackConfig.rollbackInputOverrides }
          : {}),
        /*
         * Explicitly omit `rollbackRunbookId` here so a rollback execution
         * can never trigger another chained rollback.
         */
        triggerDetails: {
          compensatingRollbackForSuggestionId: suggestion.id.toString(),
          ...(forwardRunbookId ? { originalRunbookId: forwardRunbookId } : {}),
          ...(suggestion.runbookExecutionId
            ? {
                originalRunbookExecutionId:
                  suggestion.runbookExecutionId.toString(),
              }
            : {}),
        },
      });

      if (startResult.isStarted) {
        const rollbackExecutionId: string | undefined =
          startResult.execution.id?.toString() ||
          startResult.execution._id?.toString();
        const rollbackRunbookName: string =
          startResult.execution.runbookNameSnapshot ||
          validation.rollbackRunbookId;
        const settledConfig: RunbookRollbackConfig = {
          ...runningConfig,
          rollbackStatus: CompensatingRollbackStatus.Succeeded,
          ...(rollbackExecutionId ? { rollbackExecutionId } : {}),
          rolledBackAt: OneUptimeDate.getCurrentDate().toISOString(),
          rollbackError: undefined,
        };

        await this.persistRunbookRollbackState({
          suggestionId: suggestion.id,
          existingTrackRecord: claimedTrackRecord,
          config: settledConfig,
        });

        await this.postRollbackFeedItem({
          suggestion,
          markdown:
            mdText`↩️ **Auto-remediation runbook rollback started** — started rollback runbook "${rollbackRunbookName}" after "${forwardRunbookName}" failed verification. Escalation continues as normal.`.toString(),
          displayColor: Green500,
        });

        return {
          outcome: CompensatingRollbackOutcome.Succeeded,
          rollbackConfig: settledConfig,
          rollbackExecutionId,
          summary: `Compensating rollback started runbook "${rollbackRunbookName}".`,
        };
      }

      const refusalReason: string = ToolResultSerializer.redact(
        describeRunbookRollbackRefusal(startResult.refusal),
      ).text.slice(0, MAX_RUNBOOK_ROLLBACK_ERROR_CHARS);
      const failedExecutionId: string | undefined =
        startResult.execution?.id?.toString() ||
        startResult.execution?._id?.toString();
      const failedConfig: RunbookRollbackConfig = {
        ...runningConfig,
        rollbackStatus: CompensatingRollbackStatus.Failed,
        ...(failedExecutionId
          ? { rollbackExecutionId: failedExecutionId }
          : {}),
        rolledBackAt: OneUptimeDate.getCurrentDate().toISOString(),
        rollbackError: refusalReason,
      };

      await this.persistRunbookRollbackState({
        suggestionId: suggestion.id,
        existingTrackRecord: claimedTrackRecord,
        config: failedConfig,
      });

      await this.postRollbackFeedItem({
        suggestion,
        markdown:
          mdText`⚠️ **Auto-remediation runbook rollback failed** — ${refusalReason} Manual intervention may be needed.`.toString(),
        displayColor: Red500,
      });

      return {
        outcome: CompensatingRollbackOutcome.Failed,
        rollbackConfig: failedConfig,
        rollbackExecutionId: failedExecutionId,
        summary: `Runbook rollback failed: ${refusalReason}`,
      };
    } catch (error) {
      const redactedError: string = ToolResultSerializer.redact(
        error instanceof Error ? error.message : String(error),
      ).text.slice(0, MAX_RUNBOOK_ROLLBACK_ERROR_CHARS);

      logger.error(
        `RemediationVerifier: runbook compensating rollback failed for suggestion ${suggestion.id.toString()}: ${redactedError}`,
      );

      const existingConfig: RunbookRollbackConfig | null =
        parseRunbookRollbackConfig(suggestion.runbookTrackRecord);

      if (existingConfig) {
        const failedConfig: RunbookRollbackConfig = {
          ...existingConfig,
          rollbackStatus: CompensatingRollbackStatus.Failed,
          rolledBackAt: OneUptimeDate.getCurrentDate().toISOString(),
          rollbackError: redactedError,
        };

        await this.persistRunbookRollbackState({
          suggestionId: suggestion.id,
          existingTrackRecord: suggestion.runbookTrackRecord,
          config: failedConfig,
        });
      }

      await this.postRollbackFeedItem({
        suggestion,
        markdown:
          mdText`⚠️ **Auto-remediation runbook rollback failed** — ${redactedError} Manual intervention may be needed.`.toString(),
        displayColor: Red500,
      });

      return {
        outcome: CompensatingRollbackOutcome.Failed,
        summary: `Runbook rollback failed: ${redactedError}`,
      };
    }
  }

  /*
   * Compensating rollback & eligible Round-2 follow-up for a failed External
   * MCP remediation: executes reverse-order undo tool calls via
   * `McpRemediationRunner.executeCompensatingRollback`, updates the
   * verification note when undo calls ran, and triggers a follow-up round
   * when eligible. Never throws.
   */
  private static async rollBackMcpAndFollowUp(data: {
    suggestion: AutoRemediationSuggestion;
    verificationNote?: string | undefined;
  }): Promise<void> {
    const { suggestion } = data;

    const rollback: McpCompensatingRollbackExecutionResult =
      await McpRemediationRunner.executeCompensatingRollback({ suggestion });

    if (rollback.outcome === CompensatingRollbackOutcome.AlreadyAttempted) {
      return;
    }

    if (
      suggestion.id &&
      rollback.outcome !== CompensatingRollbackOutcome.NoRollbackConfigured
    ) {
      try {
        const baseNote: string = stripNothingWasUndoneSuffix(
          data.verificationNote,
        );

        await AutoRemediationSuggestionService.updateOneById({
          id: suggestion.id,
          data: {
            verificationNote: truncateLongText(
              [baseNote, rollback.summary]
                .filter((part: string) => {
                  return Boolean(part);
                })
                .join(" "),
            ),
          } as never,
          props: { isRoot: true },
        });
      } catch (error) {
        logger.error(
          `RemediationVerifier: could not record MCP rollback outcome on suggestion ${suggestion.id.toString()}: ${error}`,
        );
      }
    }

    await this.triggerCompensatingFollowUp({
      suggestion,
      rollbackOutcome: rollback.outcome,
    });
  }

  /*
   * Starts an eligible Round-2 follow-up after compensating rollback settles
   * for a failed Runbook or External MCP remediation. Always forces Suggest
   * mode when rollback was incomplete or unconfigured so unattended Round-2
   * actions never layer on top of unrolled-back state.
   */
  private static async triggerCompensatingFollowUp(data: {
    suggestion: AutoRemediationSuggestion;
    rollbackOutcome: CompensatingRollbackOutcome;
  }): Promise<void> {
    const { suggestion, rollbackOutcome } = data;

    if (
      !suggestion.projectId ||
      rollbackOutcome === CompensatingRollbackOutcome.AlreadyAttempted
    ) {
      return;
    }

    const rollbackIncomplete: boolean =
      rollbackOutcome !== CompensatingRollbackOutcome.Succeeded;
    const forceSuggestReason: string | undefined =
      rollbackOutcome === CompensatingRollbackOutcome.NoRollbackConfigured
        ? "no compensating rollback was configured for the previous fix, so its change may still be applied"
        : rollbackIncomplete
          ? "the previous fix's rollback did not complete, so its change may still be applied"
          : undefined;

    const isResourceRound: boolean =
      !suggestion.kubernetesClusterId &&
      Boolean(suggestion.resourceType) &&
      Boolean(suggestion.resourceId);

    if (isResourceRound) {
      await AutoRemediationRuleEngineService.startFollowUpResourceRemediation({
        projectId: suggestion.projectId,
        resourceType: suggestion.resourceType!,
        resourceId: suggestion.resourceId!,
        incidentId: suggestion.incidentId,
        alertId: suggestion.alertId,
        forceSuggest: rollbackIncomplete ? true : undefined,
        forceSuggestReason,
      });
      return;
    }

    if (suggestion.kubernetesClusterId) {
      await AutoRemediationRuleEngineService.startFollowUpClusterRemediation({
        projectId: suggestion.projectId,
        kubernetesClusterId: suggestion.kubernetesClusterId,
        incidentId: suggestion.incidentId,
        alertId: suggestion.alertId,
        forceSuggest: rollbackIncomplete ? true : undefined,
        forceSuggestReason,
      });
      return;
    }

    if (
      suggestion.suggestionType === AutoRemediationSuggestionType.McpToolCalls
    ) {
      await AutoRemediationRuleEngineService.startFollowUpMcpRemediation({
        projectId: suggestion.projectId,
        autoRemediationRuleId: suggestion.autoRemediationRuleId,
        incidentId: suggestion.incidentId,
        alertId: suggestion.alertId,
        forceSuggest: true,
        forceSuggestReason,
      });
    }
  }

  private static async persistRunbookRollbackState(data: {
    suggestionId: ObjectID;
    existingTrackRecord: JSONObject | null | undefined;
    config: RunbookRollbackConfig;
  }): Promise<void> {
    try {
      await AutoRemediationSuggestionService.updateOneById({
        id: data.suggestionId,
        data: {
          runbookTrackRecord: mergeRunbookRollbackIntoTrackRecord(
            data.existingTrackRecord,
            data.config,
          ),
        } as never,
        props: { isRoot: true },
      });
    } catch (error) {
      logger.error(
        `RemediationVerifier: could not persist runbook rollback state on suggestion ${data.suggestionId.toString()}: ${error}`,
      );
    }
  }

  private static async postRollbackFeedItem(data: {
    suggestion: AutoRemediationSuggestion;
    markdown: string;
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
          workspaceNotification: {
            sendWorkspaceNotification: true,
          },
        });
      } else if (data.suggestion.alertId && data.suggestion.projectId) {
        await AlertFeedService.createAlertFeedItem({
          alertId: data.suggestion.alertId,
          projectId: data.suggestion.projectId,
          alertFeedEventType: AlertFeedEventType.AutoRemediation,
          displayColor: data.displayColor,
          feedInfoInMarkdown: data.markdown,
          workspaceNotification: {
            sendWorkspaceNotification: true,
          },
        });
      }
    } catch (error) {
      logger.error(
        `RemediationVerifier: failed to create rollback feed item: ${error}`,
      );
    }
  }

  /*
   * Resume rollbacks a Worker restart interrupted. The verifier rolls a
   * failed plan back inline, right after winning the verification
   * transition; a pod that dies mid-rollback leaves verification Failed
   * with the plan's rollbackStatus unset, and nothing else ever looks at a
   * Failed verification again. So: a Failed CommandPlan verification of the
   * last day whose rollback never settled, and whose rollback heartbeat
   * (or, before the first beat, verification time) is older than any single
   * rollback step can take, was interrupted. It is claimed under a lock —
   * re-checked there, and re-stamped before the lock is released, so a
   * second replica sees a live heartbeat and leaves it alone — then
   * resumed: executeRollback settles undos already handed to a Runner from
   * their jobs, runs the rest, and the follow-up round follows as usual.
   * Without the lock, nothing is resumed this tick: two replicas rolling
   * back one plan could run an undo twice.
   *
   * The read only returns rollbacks that have not settled, oldest
   * verification first, so neither settled plans nor newer failures can
   * keep an interrupted rollback out of the batch until it ages out of the
   * window. The in-memory check still decides (a heartbeat can be fresh).
   */
  @CaptureSpan()
  public static async resumeInterruptedRollbacks(): Promise<void> {
    const now: number = OneUptimeDate.getCurrentDate().getTime();

    const candidates: Array<AutoRemediationSuggestion> =
      await AutoRemediationSuggestionService.findBy({
        query: {
          suggestionType: AutoRemediationSuggestionType.CommandPlan,
          verificationStatus: AutoRemediationVerificationStatus.Failed,
          status: QueryHelper.any([
            AutoRemediationSuggestionStatus.Approved,
            AutoRemediationSuggestionStatus.AutoExecuted,
          ]),
          verificationCompletedAt: QueryHelper.inBetween(
            OneUptimeDate.getSomeHoursAgo(ROLLBACK_RESUME_LOOKBACK_HOURS),
            OneUptimeDate.getSomeMinutesAgo(ROLLBACK_HEARTBEAT_STALE_MINUTES),
          ),
          commandPlan: rollbackNotSettled() as never,
        },
        select: {
          _id: true,
          projectId: true,
          incidentId: true,
          alertId: true,
          suggestionType: true,
          commandPlan: true,
          aiRunId: true,
          verificationStatus: true,
          verificationCompletedAt: true,
          verificationNote: true,
          ruleNameSnapshot: true,
          kubernetesClusterId: true,
          resourceType: true,
          resourceId: true,
        },
        sort: { verificationCompletedAt: SortOrder.Ascending },
        limit: ROLLBACK_RESUME_BATCH_SIZE,
        skip: 0,
        props: { isRoot: true },
      });

    for (const candidate of candidates) {
      try {
        if (
          candidate.verificationStatus !==
            AutoRemediationVerificationStatus.Failed ||
          !this.isInterruptedRollback(candidate, now)
        ) {
          continue;
        }

        const claimed: AutoRemediationSuggestion | null =
          await this.claimInterruptedRollback(candidate);

        if (!claimed) {
          continue;
        }

        logger.warn(
          `RemediationVerifier: resuming the interrupted rollback of suggestion ${claimed.id?.toString()}.`,
        );

        await this.rollBackAndFollowUp({
          suggestion: claimed,
          verificationNote: claimed.verificationNote,
        });
      } catch (error) {
        logger.error(
          `RemediationVerifier: failed to resume the rollback of suggestion ${candidate.id?.toString()}: ${error}`,
        );
      }
    }
  }

  // A Failed verification whose rollback never settled and went quiet.
  private static isInterruptedRollback(
    suggestion: AutoRemediationSuggestion,
    now: number,
  ): boolean {
    const plan: AiRemediationCommandPlan | null =
      AiRemediationCommandPlanUtil.parse(suggestion.commandPlan);

    if (!plan) {
      return false;
    }

    if (
      plan.rollbackStatus &&
      plan.rollbackStatus !== AiRemediationRollbackStatus.NotAttempted
    ) {
      return false;
    }

    const lastSignOfLife: number | null = plan.rollbackHeartbeatAt
      ? new Date(plan.rollbackHeartbeatAt).getTime()
      : suggestion.verificationCompletedAt
        ? new Date(suggestion.verificationCompletedAt).getTime()
        : null;

    if (lastSignOfLife === null || Number.isNaN(lastSignOfLife)) {
      return false;
    }

    return lastSignOfLife < now - ROLLBACK_HEARTBEAT_STALE_MINUTES * 60 * 1000;
  }

  /*
   * Claim an interrupted rollback for this replica: under a lock, re-read
   * the plan, re-check that it is still interrupted, and stamp a fresh
   * heartbeat before letting go. Null when another replica got there
   * first, or the lock cannot be had.
   */
  private static async claimInterruptedRollback(
    candidate: AutoRemediationSuggestion,
  ): Promise<AutoRemediationSuggestion | null> {
    let mutex: SemaphoreMutex;

    try {
      mutex = await Semaphore.lock({
        key: candidate.id!.toString(),
        namespace: ROLLBACK_RESUME_LOCK_NAMESPACE,
        lockTimeout: 30_000,
        acquireTimeout: 5_000,
      });
    } catch (error) {
      logger.warn(
        `RemediationVerifier: could not take the rollback-resume lock of suggestion ${candidate.id?.toString()}; not resuming it this tick: ${error}`,
      );
      return null;
    }

    try {
      const current: AutoRemediationSuggestion | null =
        await AutoRemediationSuggestionService.findOneById({
          id: candidate.id!,
          select: {
            _id: true,
            projectId: true,
            incidentId: true,
            alertId: true,
            suggestionType: true,
            commandPlan: true,
            aiRunId: true,
            verificationStatus: true,
            verificationCompletedAt: true,
            verificationNote: true,
            ruleNameSnapshot: true,
            kubernetesClusterId: true,
            resourceType: true,
            resourceId: true,
          },
          props: { isRoot: true },
        });

      if (
        !current ||
        current.verificationStatus !==
          AutoRemediationVerificationStatus.Failed ||
        !this.isInterruptedRollback(
          current,
          OneUptimeDate.getCurrentDate().getTime(),
        )
      ) {
        return null;
      }

      const plan: AiRemediationCommandPlan | null =
        AiRemediationCommandPlanUtil.parse(current.commandPlan);

      if (!plan) {
        return null;
      }

      plan.rollbackHeartbeatAt = OneUptimeDate.getCurrentDate().toISOString();

      await AutoRemediationSuggestionService.updateOneById({
        id: current.id!,
        data: {
          commandPlan: AiRemediationCommandPlanUtil.toJSON(plan),
        } as never,
        props: { isRoot: true },
      });

      current.commandPlan = AiRemediationCommandPlanUtil.toJSON(plan);

      return current;
    } finally {
      try {
        await Semaphore.release(mutex);
      } catch (error) {
        logger.error(
          `RemediationVerifier: failed to release the rollback-resume lock: ${error}`,
        );
      }
    }
  }

  /*
   * Decide the verification outcome, or null while the window is still
   * open and nothing has concluded yet.
   */
  private static async evaluate(
    suggestion: AutoRemediationSuggestion,
  ): Promise<VerificationOutcome | null> {
    /*
     * Command-plan suggestions have no runbook execution — their execution
     * record IS the plan persisted on the suggestion.
     */
    if (
      suggestion.suggestionType === AutoRemediationSuggestionType.CommandPlan
    ) {
      return this.evaluateCommandPlan(suggestion);
    }

    // A fix through MCP servers: its record is the plan on the suggestion too.
    if (
      suggestion.suggestionType === AutoRemediationSuggestionType.McpToolCalls
    ) {
      return this.evaluateMcpToolCalls(suggestion);
    }

    const runbookName: string = suggestion.runbookNameSnapshot || "Runbook";

    if (!suggestion.runbookExecutionId) {
      return {
        status: AutoRemediationVerificationStatus.Skipped,
        note: "No runbook execution was recorded for this suggestion.",
        pingWorkspace: false,
        displayColor: Red500,
        shouldAutoResolve: false,
      };
    }

    const execution: RunbookExecution | null =
      await RunbookExecutionService.findOneById({
        id: suggestion.runbookExecutionId,
        select: {
          _id: true,
          status: true,
          startedAt: true,
          completedAt: true,
          runbookId: true,
          triggerDetails: true,
        },
        props: { isRoot: true },
      });

    if (!execution) {
      return {
        status: AutoRemediationVerificationStatus.Skipped,
        note: "The runbook execution no longer exists.",
        pingWorkspace: false,
        displayColor: Red500,
        shouldAutoResolve: false,
      };
    }

    const deadlinePassed: boolean = suggestion.verificationDeadlineAt
      ? suggestion.verificationDeadlineAt.getTime() <
        OneUptimeDate.getCurrentDate().getTime()
      : false;

    if (execution.status === RunbookExecutionStatus.Failed) {
      return {
        status: AutoRemediationVerificationStatus.Failed,
        note: `Runbook "${runbookName}" failed — remediation was not verified.`,
        pingWorkspace: true,
        displayColor: Red500,
        shouldAutoResolve: false,
        runbookExecution: execution,
      };
    }

    if (execution.status === RunbookExecutionStatus.Cancelled) {
      return {
        status: AutoRemediationVerificationStatus.Failed,
        note: `Runbook "${runbookName}" was cancelled — remediation was not verified.`,
        pingWorkspace: false,
        displayColor: Red500,
        shouldAutoResolve: false,
        runbookExecution: execution,
      };
    }

    if (execution.status !== RunbookExecutionStatus.Completed) {
      // Scheduled / Running / WaitingForManualStep.
      if (deadlinePassed) {
        return {
          status: AutoRemediationVerificationStatus.Failed,
          note: `Runbook "${runbookName}" did not complete within the verification window.`,
          pingWorkspace: true,
          displayColor: Red500,
          shouldAutoResolve: false,
          runbookExecution: execution,
        };
      }
      return null;
    }

    // The runbook completed — did the subject actually recover?
    if (await this.isSubjectResolved(suggestion)) {
      return {
        status: AutoRemediationVerificationStatus.Verified,
        note: `The ${suggestion.incidentId ? "incident" : "alert"} was resolved within the verification window.`,
        pingWorkspace: false,
        displayColor: Green500,
        shouldAutoResolve: false,
      };
    }

    const monitorsOperational: boolean | null =
      await this.areSubjectMonitorsOperational(suggestion);

    if (monitorsOperational === null) {
      const telemetryEvaluation: TelemetryVerificationEvaluation | null =
        await TelemetryRemediationVerifier.evaluateForSuggestion({
          suggestion,
          runbookExecution: execution,
        });

      const telemetryOutcome: VerificationOutcome | null =
        await this.settleTelemetryOrSloOutcome({
          suggestion,
          deadlinePassed,
          remediationLabel: `Runbook "${runbookName}"`,
          completedPhrase: "completed",
          trailingFailedNote: "",
          trailingVerifiedNote: "",
          holdsUntilDeadline: false,
          evaluation: telemetryEvaluation,
        });

      if (
        telemetryOutcome &&
        telemetryOutcome.status === AutoRemediationVerificationStatus.Failed
      ) {
        return {
          ...telemetryOutcome,
          runbookExecution: execution,
        };
      }

      return telemetryOutcome;
    }

    if (monitorsOperational) {
      return {
        status: AutoRemediationVerificationStatus.Verified,
        note: `Runbook "${runbookName}" completed and the monitor(s) returned to an operational state within the verification window.`,
        pingWorkspace: true,
        displayColor: Green500,
        shouldAutoResolve: suggestion.autoResolveOnRecovery === true,
      };
    }

    if (deadlinePassed) {
      return {
        status: AutoRemediationVerificationStatus.Failed,
        note: `Runbook "${runbookName}" completed but the service did not recover within the verification window — escalation continues as normal.`,
        pingWorkspace: true,
        displayColor: Red500,
        shouldAutoResolve: false,
        runbookExecution: execution,
      };
    }

    return null;
  }

  /*
   * The command-plan twin of the runbook evaluation. Same decision shape:
   * the plan's execution state plays the role of the runbook execution
   * status, and recovery is judged by the same subject-resolved /
   * monitors-operational checks. A Failed outcome triggers the rollback
   * arm in the caller.
   */
  private static async evaluateCommandPlan(
    suggestion: AutoRemediationSuggestion,
  ): Promise<VerificationOutcome | null> {
    const plan: AiRemediationCommandPlan | null =
      AiRemediationCommandPlanUtil.parse(suggestion.commandPlan);

    if (!plan) {
      return {
        status: AutoRemediationVerificationStatus.Skipped,
        note: "No command plan was recorded for this suggestion.",
        pingWorkspace: false,
        displayColor: Red500,
        shouldAutoResolve: false,
      };
    }

    const deadlinePassed: boolean = suggestion.verificationDeadlineAt
      ? suggestion.verificationDeadlineAt.getTime() <
        OneUptimeDate.getCurrentDate().getTime()
      : false;

    /*
     * The notes below are written BEFORE the rollback runs, so they never
     * claim anything about it: what the rollback actually did is appended
     * once it has settled (rollBackAndFollowUp).
     */
    if (plan.executionStatus === AiRemediationPlanExecutionStatus.Failed) {
      return {
        status: AutoRemediationVerificationStatus.Failed,
        note: "The AI command plan did not complete — a command failed.",
        pingWorkspace: true,
        displayColor: Red500,
        shouldAutoResolve: false,
      };
    }

    if (plan.executionStatus !== AiRemediationPlanExecutionStatus.Completed) {
      // NotStarted / Running — the executor may have died mid-plan.
      if (deadlinePassed) {
        return {
          status: AutoRemediationVerificationStatus.Failed,
          note: "The AI command plan did not complete within the verification window.",
          pingWorkspace: true,
          displayColor: Red500,
          shouldAutoResolve: false,
        };
      }
      return null;
    }

    // The plan completed — did the subject actually recover?
    if (await this.isSubjectResolved(suggestion)) {
      return {
        status: AutoRemediationVerificationStatus.Verified,
        note: `The ${suggestion.incidentId ? "incident" : "alert"} was resolved within the verification window.`,
        pingWorkspace: false,
        displayColor: Green500,
        shouldAutoResolve: false,
      };
    }

    const monitorsOperational: boolean | null =
      await this.areSubjectMonitorsOperational(suggestion);

    const telemetryEvaluation: TelemetryVerificationEvaluation | null =
      monitorsOperational === null
        ? await TelemetryRemediationVerifier.evaluateForSuggestion({
            suggestion,
            commandPlan: plan,
          })
        : null;

    /*
     * A change Argo CD or Flux puts back can be put back at any moment of
     * the window — Argo CD within seconds, Flux at its next reconciliation,
     * minutes away — so monitors (or telemetry/SLOs) that recovered right
     * after it prove nothing yet: such a fix is judged at the end of its
     * window. A change they do not put back (a restart) needs no wait: the
     * read before the conclusion still catches one they did put back after
     * all.
     */
    const holdsUntilDeadline: boolean = this.getWatchedCommands(plan).some(
      (command: AiRemediationCommand): boolean => {
        return (
          command.gitOps?.reconcilesOnItsOwn === true && command.gitOps.putsBack
        );
      },
    );

    const telemetryConcluding: boolean =
      monitorsOperational === null &&
      (!telemetryEvaluation ||
        (telemetryEvaluation.status ===
          TelemetryVerificationVerdictStatus.Recovered &&
          !holdsUntilDeadline) ||
        (telemetryEvaluation.status ===
          TelemetryVerificationVerdictStatus.InsufficientSignal &&
          !telemetryEvaluation.canWait));

    const concluding: boolean =
      deadlinePassed ||
      telemetryConcluding ||
      (monitorsOperational === true && !holdsUntilDeadline);

    /*
     * Was the fix put back? Read every few sweeps while the window is
     * open, and always before a conclusion: a fix that no longer stands
     * is never verified, whatever the monitors or telemetry say.
     */
    const putBack: PutBackFinding | null = await this.findPutBackFix({
      suggestion,
      plan,
      force: concluding,
    });

    if (putBack) {
      return {
        status: AutoRemediationVerificationStatus.Failed,
        note: this.describePutBackFix(putBack),
        pingWorkspace: true,
        displayColor: Red500,
        shouldAutoResolve: false,
      };
    }

    if (monitorsOperational === null) {
      return await this.settleTelemetryOrSloOutcome({
        suggestion,
        deadlinePassed,
        remediationLabel: "The AI command remediation",
        completedPhrase: "completed",
        trailingFailedNote: "",
        trailingVerifiedNote: this.describeFixThatWillBePutBack(plan),
        holdsUntilDeadline,
        evaluation: telemetryEvaluation,
      });
    }

    if (monitorsOperational) {
      if (holdsUntilDeadline && !deadlinePassed) {
        return null;
      }

      return {
        status: AutoRemediationVerificationStatus.Verified,
        note: `The AI command remediation completed and the monitor(s) returned to an operational state within the verification window.${this.describeFixThatWillBePutBack(
          plan,
        )}`,
        pingWorkspace: true,
        displayColor: Green500,
        shouldAutoResolve: suggestion.autoResolveOnRecovery === true,
      };
    }

    if (deadlinePassed) {
      return {
        status: AutoRemediationVerificationStatus.Failed,
        note: "The AI command remediation completed but the service did not recover within the verification window — escalation continues as normal.",
        pingWorkspace: true,
        displayColor: Red500,
        shouldAutoResolve: false,
      };
    }

    return null;
  }

  /*
   * The twin for a fix through the project's external MCP servers: a change
   * that failed fails the fix, changes still being made wait (until the
   * window ends), and once every change was made, recovery is judged by the
   * same subject-resolved / monitors-operational checks. Nothing is rolled
   * back: an MCP tool has no undo OneUptime can know of, so a failed fix is
   * for a person to look at.
   */
  private static async evaluateMcpToolCalls(
    suggestion: AutoRemediationSuggestion,
  ): Promise<VerificationOutcome | null> {
    const plan: ExternalMcpToolCallPlan | null =
      ExternalMcpToolCallPlanUtil.parse(suggestion.mcpToolCallPlan);

    if (!plan || plan.calls.length === 0) {
      return {
        status: AutoRemediationVerificationStatus.Skipped,
        note: "No change through an MCP server was recorded for this fix.",
        pingWorkspace: false,
        displayColor: Red500,
        shouldAutoResolve: false,
      };
    }

    const deadlinePassed: boolean = suggestion.verificationDeadlineAt
      ? suggestion.verificationDeadlineAt.getTime() <
        OneUptimeDate.getCurrentDate().getTime()
      : false;

    if (ExternalMcpToolCallPlanUtil.hasFailed(plan)) {
      return {
        status: AutoRemediationVerificationStatus.Failed,
        note: "The fix through MCP servers did not complete — a change failed. Nothing was undone: review the changes that were made.",
        pingWorkspace: true,
        displayColor: Red500,
        shouldAutoResolve: false,
      };
    }

    const isStillMaking: boolean =
      ExternalMcpToolCallPlanUtil.isInFlight(plan) ||
      ExternalMcpToolCallPlanUtil.getProposedCalls(plan).length > 0;

    if (isStillMaking) {
      if (deadlinePassed) {
        return {
          status: AutoRemediationVerificationStatus.Failed,
          note: "The fix through MCP servers did not complete within the verification window.",
          pingWorkspace: true,
          displayColor: Red500,
          shouldAutoResolve: false,
        };
      }

      return null;
    }

    // Every change skipped (the fix was settled first): nothing was made.
    if (ExternalMcpToolCallPlanUtil.getSentCalls(plan).length === 0) {
      return {
        status: AutoRemediationVerificationStatus.Skipped,
        note: "No change through an MCP server was made for this fix.",
        pingWorkspace: false,
        displayColor: Red500,
        shouldAutoResolve: false,
      };
    }

    if (await this.isSubjectResolved(suggestion)) {
      return {
        status: AutoRemediationVerificationStatus.Verified,
        note: `The ${suggestion.incidentId ? "incident" : "alert"} was resolved within the verification window.`,
        pingWorkspace: false,
        displayColor: Green500,
        shouldAutoResolve: false,
      };
    }

    const monitorsOperational: boolean | null =
      await this.areSubjectMonitorsOperational(suggestion);

    if (monitorsOperational === null) {
      const telemetryEvaluation: TelemetryVerificationEvaluation | null =
        await TelemetryRemediationVerifier.evaluateForSuggestion({
          suggestion,
          mcpToolCallPlan: plan,
        });

      return await this.settleTelemetryOrSloOutcome({
        suggestion,
        deadlinePassed,
        remediationLabel: "The fix through MCP servers",
        completedPhrase: "was made",
        trailingFailedNote: " Nothing was undone.",
        trailingVerifiedNote: "",
        holdsUntilDeadline: false,
        evaluation: telemetryEvaluation,
      });
    }

    if (monitorsOperational) {
      return {
        status: AutoRemediationVerificationStatus.Verified,
        note: "The fix through MCP servers was made and the monitor(s) returned to an operational state within the verification window.",
        pingWorkspace: true,
        displayColor: Green500,
        shouldAutoResolve: suggestion.autoResolveOnRecovery === true,
      };
    }

    if (deadlinePassed) {
      return {
        status: AutoRemediationVerificationStatus.Failed,
        note: "The fix through MCP servers was made but the service did not recover within the verification window — escalation continues as normal. Nothing was undone.",
        pingWorkspace: true,
        displayColor: Red500,
        shouldAutoResolve: false,
      };
    }

    return null;
  }

  /*
   * Translates a TelemetryRemediationVerifier evaluation into a
   * VerificationOutcome (or null to keep waiting inside the window) across
   * Runbook, CommandPlan, and McpToolCalls remediations. Persists a newly
   * captured baseline best-effort whenever verification stays Pending so
   * later ticks compare against one immutable baseline.
   */
  private static async settleTelemetryOrSloOutcome(data: {
    suggestion: AutoRemediationSuggestion;
    deadlinePassed: boolean;
    remediationLabel: string;
    completedPhrase: string;
    trailingFailedNote: string;
    trailingVerifiedNote: string;
    holdsUntilDeadline: boolean;
    evaluation: TelemetryVerificationEvaluation | null;
  }): Promise<VerificationOutcome | null> {
    const { suggestion, deadlinePassed, evaluation } = data;

    if (!evaluation) {
      return {
        status: AutoRemediationVerificationStatus.Skipped,
        note: "There are no monitors, linked services, or SLOs to verify recovery against.",
        pingWorkspace: false,
        displayColor: Green500,
        shouldAutoResolve: false,
      };
    }

    if (evaluation.status === TelemetryVerificationVerdictStatus.Recovered) {
      if (data.holdsUntilDeadline && !deadlinePassed) {
        if (evaluation.capturedBaseline) {
          await TelemetryRemediationVerifier.persistBaselineOnSuggestion({
            suggestion,
            baseline: evaluation.capturedBaseline,
          });
        }
        return null;
      }

      return {
        status: AutoRemediationVerificationStatus.Verified,
        note: `${data.remediationLabel} ${data.completedPhrase} and recovery was verified within the verification window. ${evaluation.summary}${data.trailingVerifiedNote}`,
        pingWorkspace: true,
        displayColor: Green500,
        shouldAutoResolve: suggestion.autoResolveOnRecovery === true,
        verifiedVia: evaluation.signalKind,
      };
    }

    if (
      evaluation.status === TelemetryVerificationVerdictStatus.StillDegraded
    ) {
      if (deadlinePassed) {
        return {
          status: AutoRemediationVerificationStatus.Failed,
          note: `${data.remediationLabel} ${data.completedPhrase} but the service did not recover within the verification window — ${evaluation.summary} Escalation continues as normal.${data.trailingFailedNote}`,
          pingWorkspace: true,
          displayColor: Red500,
          shouldAutoResolve: false,
        };
      }

      if (evaluation.capturedBaseline) {
        await TelemetryRemediationVerifier.persistBaselineOnSuggestion({
          suggestion,
          baseline: evaluation.capturedBaseline,
        });
      }

      return null;
    }

    // InsufficientSignal
    if (evaluation.canWait && !deadlinePassed) {
      if (evaluation.capturedBaseline) {
        await TelemetryRemediationVerifier.persistBaselineOnSuggestion({
          suggestion,
          baseline: evaluation.capturedBaseline,
        });
      }

      return null;
    }

    return {
      status: AutoRemediationVerificationStatus.Skipped,
      note: evaluation.summary,
      pingWorkspace: false,
      displayColor: Green500,
      shouldAutoResolve: false,
    };
  }

  // The kubectl changes that ran and whose object is watched.
  private static getWatchedCommands(
    plan: AiRemediationCommandPlan,
  ): Array<AiRemediationCommand> {
    return plan.commands.filter((command: AiRemediationCommand): boolean => {
      return (
        command.stepType === RunbookStepType.Kubectl &&
        command.execution?.status ===
          AiRemediationCommandExecutionStatus.Succeeded &&
        command.revertWatch !== undefined
      );
    });
  }

  /*
   * Reads each watched fix's object when a read is due (forced, or none in
   * the last REVERT_CHECK_INTERVAL_MINUTES), records what it found on the
   * plan, and returns the first fix found put back. A read that fails
   * finds nothing: the monitors still decide.
   */
  private static async findPutBackFix(data: {
    suggestion: AutoRemediationSuggestion;
    plan: AiRemediationCommandPlan;
    force: boolean;
  }): Promise<PutBackFinding | null> {
    const { suggestion } = data;
    const watched: Array<AiRemediationCommand> = this.getWatchedCommands(
      data.plan,
    );

    if (watched.length === 0) {
      return null;
    }

    const now: Date = OneUptimeDate.getCurrentDate();
    const updates: Map<number, AiRemediationRevertWatch> = new Map<
      number,
      AiRemediationRevertWatch
    >();
    let finding: PutBackFinding | null = null;

    for (const command of watched) {
      const watch: AiRemediationRevertWatch = command.revertWatch!;

      if (watch.putBackAt) {
        finding = finding || { command, watch };
        continue;
      }

      const lastCheckedAt: number = watch.lastCheckedAt
        ? new Date(watch.lastCheckedAt).getTime()
        : Number.NaN;
      const due: boolean =
        data.force ||
        Number.isNaN(lastCheckedAt) ||
        now.getTime() - lastCheckedAt >=
          REVERT_CHECK_INTERVAL_MINUTES * 60 * 1000;

      if (!due || !suggestion.projectId || !suggestion.aiRunId) {
        continue;
      }

      const projectId: ObjectID = suggestion.projectId;
      const aiRunId: ObjectID = suggestion.aiRunId;

      const putBackFields: Array<string> | null = await GitOpsInspector.safely(
        "reading a watched fix's object",
        () => {
          return GitOpsInspector.checkRevertWatchOnCluster({
            projectId,
            aiRunId,
            kubernetesClusterId: command.kubernetesClusterId,
            watch,
            stepId: `ai-gitops-verify-${command.sequence}`,
          });
        },
      );

      const checked: AiRemediationRevertWatch = {
        ...watch,
        lastCheckedAt: now.toISOString(),
      };

      if (putBackFields && putBackFields.length > 0) {
        checked.putBackAt = now.toISOString();
        checked.putBackFields = putBackFields;
        finding = finding || { command, watch: checked };
      }

      command.revertWatch = checked;
      updates.set(command.sequence, checked);
    }

    if (updates.size > 0 && suggestion.id) {
      await CommandPlanExecutor.recordRevertChecks({
        suggestionId: suggestion.id,
        watches: updates,
      });
    }

    return finding;
  }

  /*
   * The verification note of a fix found put back: who put it back, what,
   * and where the lasting change goes. Text from the cluster is quoted
   * as values (the note is placed into feed Markdown with mdText).
   */
  private static describePutBackFix(finding: PutBackFinding): string {
    const { command, watch } = finding;
    const object: string = `${watch.kind}/${watch.name}`;
    const what: string = describePutBackFields(
      watch,
      watch.putBackFields || [],
    );
    const minutes: number = Math.max(
      0,
      Math.round(
        ((watch.putBackAt ? new Date(watch.putBackAt).getTime() : 0) -
          new Date(watch.capturedAt).getTime()) /
          60000,
      ),
    );
    // When verification found it, which is after the owner put it back.
    const when: string =
      minutes <= 1 ? "within a minute or two" : `about ${minutes} minutes`;

    if (command.gitOps) {
      return `The fix did not hold: ${describeGitOpsOwner(command.gitOps)} declares ${command.gitOps.objectKind}/${command.gitOps.objectName} and put back what "${command.command}" changed (${what}); verification found it back ${when} after the fix ran. A kubectl change of what it declares cannot last there: ${describeLastingFix(command.gitOps)}. Escalation continues as normal.`;
    }

    return `The fix did not hold: something on the cluster put back what "${command.command}" changed on ${object} (${what}) — a GitOps controller, a Helm upgrade, an operator or an autoscaler; verification found it back ${when} after the fix ran. Make the change where ${object} is declared. Escalation continues as normal.`;
  }

  /*
   * For a fix verified while its GitOps owner had not put it back yet: it
   * still will (Argo CD at its next sync, Flux at its next
   * reconciliation, a Helm release at its next upgrade).
   */
  private static describeFixThatWillBePutBack(
    plan: AiRemediationCommandPlan,
  ): string {
    const command: AiRemediationCommand | undefined = this.getWatchedCommands(
      plan,
    ).find((candidate: AiRemediationCommand): boolean => {
      return candidate.gitOps?.putsBack === true;
    });

    if (!command?.gitOps) {
      return "";
    }

    return ` ${describeGitOpsOwner(command.gitOps)} declares ${command.gitOps.objectKind}/${command.gitOps.objectName} and had not put the change back by the end of the window, but its next sync or upgrade will: make the same change where it is declared, so it lasts.`;
  }

  private static async isSubjectResolved(
    suggestion: AutoRemediationSuggestion,
  ): Promise<boolean> {
    // Resolved by the one rule (Common/Utils/ResolvedState).
    if (suggestion.incidentId) {
      const incident: Incident | null = await IncidentService.findOneById({
        id: suggestion.incidentId,
        select: { _id: true, projectId: true, currentIncidentStateId: true },
        props: { isRoot: true },
      });

      if (!incident?.currentIncidentStateId || !incident.projectId) {
        return false;
      }

      return await IncidentStateService.isResolvedIncidentState({
        projectId: incident.projectId,
        incidentStateId: incident.currentIncidentStateId,
      });
    }

    if (suggestion.alertId) {
      const alert: Alert | null = await AlertService.findOneById({
        id: suggestion.alertId,
        select: { _id: true, projectId: true, currentAlertStateId: true },
        props: { isRoot: true },
      });

      if (!alert?.currentAlertStateId || !alert.projectId) {
        return false;
      }

      return await AlertStateService.isResolvedAlertState({
        projectId: alert.projectId,
        alertStateId: alert.currentAlertStateId,
      });
    }

    return false;
  }

  /*
   * All of the subject's monitors must be in an operational state.
   * Returns null when there are no monitors to check (manual incidents).
   */
  private static async areSubjectMonitorsOperational(
    suggestion: AutoRemediationSuggestion,
  ): Promise<boolean | null> {
    const monitorIds: Array<ObjectID> = [];

    if (suggestion.incidentId) {
      const incident: Incident | null = await IncidentService.findOneById({
        id: suggestion.incidentId,
        select: { _id: true, monitors: { _id: true } },
        props: { isRoot: true },
      });

      for (const monitor of incident?.monitors || []) {
        if (monitor.id) {
          monitorIds.push(monitor.id);
        }
      }
    } else if (suggestion.alertId) {
      const alert: Alert | null = await AlertService.findOneById({
        id: suggestion.alertId,
        select: { _id: true, monitorId: true },
        props: { isRoot: true },
      });

      if (alert?.monitorId) {
        monitorIds.push(alert.monitorId);
      }
    }

    if (monitorIds.length === 0) {
      return null;
    }

    for (const monitorId of monitorIds) {
      const monitor: Monitor | null = await MonitorService.findOneById({
        id: monitorId,
        select: { _id: true, currentMonitorStatusId: true },
        props: { isRoot: true },
      });

      if (!monitor?.currentMonitorStatusId) {
        return false; // Unknown state counts as not recovered.
      }

      const status: MonitorStatus | null =
        await MonitorStatusService.findOneById({
          id: monitor.currentMonitorStatusId,
          select: { _id: true, isOperationalState: true },
          props: { isRoot: true },
        });

      if (status?.isOperationalState !== true) {
        return false;
      }
    }

    return true;
  }

  /*
   * System auto-resolve on verified recovery: write the resolved
   * state-timeline row directly with no user, exactly like monitor-criteria
   * auto-resolve does. The state-dedupe race (someone resolved concurrently)
   * is treated as a no-op.
   */
  private static async systemResolveSubject(
    suggestion: AutoRemediationSuggestion,
    verifiedVia?: TelemetryVerificationSignalKind | undefined,
  ): Promise<void> {
    const remediationDescription: string =
      suggestion.suggestionType === AutoRemediationSuggestionType.CommandPlan
        ? "the AI command remediation"
        : suggestion.suggestionType ===
            AutoRemediationSuggestionType.McpToolCalls
          ? "the fix through MCP servers"
          : `runbook "${suggestion.runbookNameSnapshot || "Runbook"}"`;

    const rootCause: string =
      verifiedVia === TelemetryVerificationSignalKind.ServiceTelemetry
        ? mdText`Auto-resolved by auto-remediation: ${remediationDescription} (rule "${suggestion.ruleNameSnapshot || "AI rule"}") completed and the service telemetry recovered within the verification window.`.toString()
        : verifiedVia === TelemetryVerificationSignalKind.ServiceLevelObjective
          ? mdText`Auto-resolved by auto-remediation: ${remediationDescription} (rule "${suggestion.ruleNameSnapshot || "AI rule"}") completed and the SLO recovered within the verification window.`.toString()
          : mdText`Auto-resolved by auto-remediation: ${remediationDescription} (rule "${suggestion.ruleNameSnapshot || "AI rule"}") completed and the monitor(s) recovered within the verification window.`.toString();

    try {
      if (suggestion.incidentId && suggestion.projectId) {
        const resolvedStateId: ObjectID =
          await IncidentStateTimelineService.getResolvedStateIdForProject(
            suggestion.projectId,
          );

        const timeline: IncidentStateTimeline = new IncidentStateTimeline();
        timeline.incidentId = suggestion.incidentId;
        timeline.incidentStateId = resolvedStateId;
        timeline.projectId = suggestion.projectId;
        timeline.rootCause = rootCause;

        await IncidentStateTimelineService.create({
          data: timeline,
          props: { isRoot: true },
        });
      } else if (suggestion.alertId && suggestion.projectId) {
        const resolvedStateId: ObjectID =
          await AlertStateTimelineService.getResolvedStateIdForProject(
            suggestion.projectId,
          );

        const timeline: AlertStateTimeline = new AlertStateTimeline();
        timeline.alertId = suggestion.alertId;
        timeline.alertStateId = resolvedStateId;
        timeline.projectId = suggestion.projectId;
        timeline.rootCause = rootCause;

        await AlertStateTimelineService.create({
          data: timeline,
          props: { isRoot: true },
        });
      }
    } catch (err) {
      if (
        err instanceof BadDataException &&
        (err.message === "Incident state cannot be same as previous state." ||
          err.message === "Alert state cannot be same as previous state.")
      ) {
        // Someone resolved it concurrently — exactly the outcome we wanted.
        logger.debug(
          `RemediationVerifier: subject of suggestion ${suggestion.id?.toString()} already resolved; skipping duplicate resolve.`,
        );
      } else {
        logger.error(
          `RemediationVerifier: failed to auto-resolve subject of suggestion ${suggestion.id?.toString()}: ${err}`,
        );
      }
    }
  }

  private static async postFeedItem(data: {
    suggestion: AutoRemediationSuggestion;
    outcome: VerificationOutcome;
  }): Promise<void> {
    const emoji: string =
      data.outcome.status === AutoRemediationVerificationStatus.Verified
        ? "✅"
        : "⚠️";
    // The note names the runbook, as typed: text in the feed item.
    const markdown: string =
      mdText`${emoji} **Auto-remediation verification:** ${data.outcome.note}`.toString();

    try {
      if (data.suggestion.incidentId && data.suggestion.projectId) {
        await IncidentFeedService.createIncidentFeedItem({
          incidentId: data.suggestion.incidentId,
          projectId: data.suggestion.projectId,
          incidentFeedEventType: IncidentFeedEventType.AutoRemediation,
          displayColor: data.outcome.displayColor,
          feedInfoInMarkdown: markdown,
          workspaceNotification: {
            sendWorkspaceNotification: data.outcome.pingWorkspace,
          },
        });
      } else if (data.suggestion.alertId && data.suggestion.projectId) {
        await AlertFeedService.createAlertFeedItem({
          alertId: data.suggestion.alertId,
          projectId: data.suggestion.projectId,
          alertFeedEventType: AlertFeedEventType.AutoRemediation,
          displayColor: data.outcome.displayColor,
          feedInfoInMarkdown: markdown,
          workspaceNotification: {
            sendWorkspaceNotification: data.outcome.pingWorkspace,
          },
        });
      }
    } catch (error) {
      logger.error(`RemediationVerifier: failed to create feed item: ${error}`);
    }
  }
}
