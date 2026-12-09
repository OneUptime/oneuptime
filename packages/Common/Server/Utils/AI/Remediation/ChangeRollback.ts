import ChangeEvent from "../../../../Models/AnalyticsModels/ChangeEvent";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import AutoRemediationSuggestion from "../../../../Models/DatabaseModels/AutoRemediationSuggestion";
import AIRunCodeFixRecommendation from "../../../../Types/AI/AIRunCodeFixRecommendation";
import AIRunStatus from "../../../../Types/AI/AIRunStatus";
import AIRunType from "../../../../Types/AI/AIRunType";
import {
  AiRemediationCommand,
  AiRemediationCommandPlan,
  AiRemediationCommandPlanUtil,
  AiRemediationCommandPolicyVerdict,
  AiRemediationPlanExecutionStatus,
} from "../../../../Types/AutoRemediation/AiRemediationCommandPlan";
import { AiRemediationCommandGitOps } from "../../../../Types/AutoRemediation/AiRemediationGitOps";
import AutoRemediationExecutionMode from "../../../../Types/AutoRemediation/AutoRemediationExecutionMode";
import AutoRemediationSuggestionStatus from "../../../../Types/AutoRemediation/AutoRemediationSuggestionStatus";
import AutoRemediationSuggestionType from "../../../../Types/AutoRemediation/AutoRemediationSuggestionType";
import InBetween from "../../../../Types/BaseDatabase/InBetween";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../../Types/Date";
import {
  KUBERNETES_AI_AGENT_DISPLAY_NAME,
  KubectlCommandTier,
  KubernetesClusterAiAccessStatus,
} from "../../../../Types/Kubernetes/KubernetesClusterAiAccess";
import ObjectID from "../../../../Types/ObjectID";
import RunbookStepType from "../../../../Types/Runbook/RunbookStepType";
import KubectlPolicy, {
  KubectlPolicyResult,
} from "../../../../Utils/AiRemediation/KubectlPolicy";
import { ChangeEventStatus } from "../../../../Utils/Telemetry/ChangeEventFields";
import AIRunService from "../../../Services/AIRunService";
import AutoRemediationSuggestionService from "../../../Services/AutoRemediationSuggestionService";
import ChangeEventService from "../../../Services/ChangeEventService";
import KubernetesClusterAiAccessService from "../../../Services/KubernetesClusterAiAccessService";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import {
  CHANGE_GROUP_WINDOW_MINUTES,
  RecordedChange,
  toRecordedChange,
} from "../SRE/RecentChangesContext";
import { quotedUntrustedLine, untrustedLine } from "../SRE/UntrustedText";
import GitOpsInspector, {
  GitOpsCommandInspection,
  GitOpsReadCluster,
} from "./GitOpsInspector";
import RemediationCommandToolkit from "./RemediationCommandTools";

/*
 * Rollback first: the kubectl rollback of a change OneUptime recorded.
 *
 * When a deploy is what broke a service, rolling it back is usually the
 * fastest safe fix. The remediation round's roll_back_change tool builds
 * that rollback from the RECORDED change - the Deployment, its namespace
 * and its cluster as the change event says them - never from words the
 * model writes, and hands it to the same policy, modes and approvals as
 * every other kubectl command.
 *
 * It refuses rather than guess:
 *   - a change that names no Deployment, namespace or cluster;
 *   - a name that is not a Kubernetes name: the names come from telemetry,
 *     and a command is built from them;
 *   - a Deployment that changed again after the change (another rollout,
 *     or a command OneUptime ran on it): `kubectl rollout undo` goes back
 *     ONE revision, which would then undo the later change, not this one.
 */

// A namespace is a DNS-1123 label.
const NAMESPACE_NAME: RegExp = /^[a-z0-9](?:[-a-z0-9]{0,61}[a-z0-9])?$/;

// A Deployment's name is a DNS-1123 subdomain.
const DEPLOYMENT_NAME: RegExp = /^[a-z0-9](?:[-a-z0-9.]{0,251}[a-z0-9])?$/;

// The most later changes read to find one of the same Deployment.
export const MAX_LATER_CHANGES_READ: number = 500;

// The longest text from a change a rollback's description quotes.
const MAX_QUOTED_TEXT_LENGTH: number = 200;

export interface KubernetesRollbackTarget {
  // The recorded change the rollback undoes: the Deployment's rollout.
  change: RecordedChange;
  kubernetesClusterId: string;
  namespace: string;
  deploymentName: string;
}

export type KubernetesRollbackResolution =
  | { target: KubernetesRollbackTarget; refusal?: undefined }
  | { refusal: string; target?: undefined };

export function isKubernetesNamespaceName(value: string): boolean {
  return NAMESPACE_NAME.test(value);
}

export function isKubernetesDeploymentName(value: string): boolean {
  return value.length <= 253 && DEPLOYMENT_NAME.test(value);
}

// The Deployment a recorded change rolled out, or why it names none.
export function readKubernetesRollbackTarget(
  change: RecordedChange,
): KubernetesRollbackResolution {
  const deploymentName: string = change.fields.kubernetesDeployment || "";
  const namespace: string = change.fields.kubernetesNamespace || "";
  const kubernetesClusterId: string = change.fields.kubernetesClusterId || "";

  if (!deploymentName) {
    return {
      refusal:
        "This change names no Kubernetes Deployment, so there is nothing for kubectl to roll back. A deploy is rolled back where it was made: in its pipeline, or with a revert of its commits.",
    };
  }

  if (!namespace || !kubernetesClusterId) {
    return {
      refusal: `This change names Deployment ${quotedUntrustedLine(
        deploymentName,
        MAX_QUOTED_TEXT_LENGTH,
      )} but not ${
        namespace ? "the cluster OneUptime knows it by" : "its namespace"
      }, so the rollback cannot be aimed at it.`,
    };
  }

  if (!isKubernetesDeploymentName(deploymentName)) {
    return {
      refusal: `The Deployment name this change carries, ${quotedUntrustedLine(
        deploymentName,
        MAX_QUOTED_TEXT_LENGTH,
      )}, is not a Kubernetes name, so no command is built from it.`,
    };
  }

  if (!isKubernetesNamespaceName(namespace)) {
    return {
      refusal: `The namespace this change carries, ${quotedUntrustedLine(
        namespace,
        MAX_QUOTED_TEXT_LENGTH,
      )}, is not a Kubernetes name, so no command is built from it.`,
    };
  }

  if (!ObjectID.isValidUUID(kubernetesClusterId)) {
    return {
      refusal:
        "This change does not name a cluster OneUptime knows, so the rollback cannot be aimed at it.",
    };
  }

  return {
    target: { change, kubernetesClusterId, namespace, deploymentName },
  };
}

// `kubectl rollout undo deployment/<name> -n <namespace>`.
export function buildKubernetesRollbackCommand(
  target: KubernetesRollbackTarget,
): string {
  return `kubectl rollout undo deployment/${target.deploymentName} -n ${target.namespace}`;
}

/*
 * The first change of the same Deployment recorded after the target's: a
 * later rollout, or a command OneUptime ran on it. One that failed or was
 * cancelled changed nothing and does not count.
 */
export function findLaterChangeOfDeployment(
  target: KubernetesRollbackTarget,
  changes: Array<RecordedChange>,
): RecordedChange | null {
  const later: Array<RecordedChange> = changes
    .filter((change: RecordedChange): boolean => {
      return (
        change.id !== target.change.id &&
        change.time.getTime() > target.change.time.getTime() &&
        change.fields.kubernetesClusterId === target.kubernetesClusterId &&
        change.fields.kubernetesNamespace === target.namespace &&
        change.fields.kubernetesDeployment === target.deploymentName &&
        change.fields.status !== ChangeEventStatus.Failed &&
        change.fields.status !== ChangeEventStatus.Cancelled
      );
    })
    .sort((a: RecordedChange, b: RecordedChange): number => {
      return a.time.getTime() - b.time.getTime();
    });

  return later[0] || null;
}

/*
 * What a human reads on the approval card: which recorded change the
 * rollback undoes, and what it should do. Text from telemetry is quoted.
 */
export function describeKubernetesRollback(
  target: KubernetesRollbackTarget,
  reason?: string | undefined,
): { rationale: string; expectedEffect: string } {
  const { change } = target;
  const deployment: string = `${target.namespace}/${target.deploymentName}`;
  const versions: string =
    change.fields.previousVersion && change.fields.version
      ? ` (${untrustedLine(change.fields.previousVersion, MAX_QUOTED_TEXT_LENGTH)} → ${untrustedLine(change.fields.version, MAX_QUOTED_TEXT_LENGTH)})`
      : change.fields.version
        ? ` (${untrustedLine(change.fields.version, MAX_QUOTED_TEXT_LENGTH)})`
        : "";
  const why: string = reason ? untrustedLine(reason, 1000) : "";
  const previousReplicaSet: string = change.fields.previousReplicaSet
    ? untrustedLine(change.fields.previousReplicaSet, MAX_QUOTED_TEXT_LENGTH)
    : "";

  return {
    rationale: `Roll back the change OneUptime recorded on Deployment ${deployment} at ${change.time.toISOString()}: ${quotedUntrustedLine(
      change.title || "a rollout",
      MAX_QUOTED_TEXT_LENGTH,
    )}${versions}.${why ? ` ${why}` : ""}`,
    expectedEffect: `Deployment ${deployment} runs the ReplicaSet it ran before the change${
      previousReplicaSet ? ` (${previousReplicaSet})` : ""
    }, and the service recovers.`,
  };
}

// Timeout for a deterministic `kubectl rollout undo` step.
export const KUBECTL_ROLLBACK_TIMEOUT_MS: number = 60_000;

// Verification window (minutes) attached to a proposed deploy rollback.
const DEFAULT_ROLLBACK_VERIFICATION_WINDOW_MINUTES: number = 10;

// Cap on open waiting proposals scanned for duplicate-rollback dedupe.
const OPEN_ROLLBACK_PROPOSALS_TO_READ: number = 50;

export type KubernetesRollbackCommandPlanResult =
  | {
      plan: AiRemediationCommandPlan;
      command: string;
      rationale: string;
      expectedEffect: string;
      refusal?: undefined;
    }
  | {
      refusal: string;
      plan?: undefined;
      command?: undefined;
      rationale?: undefined;
      expectedEffect?: undefined;
    };

export type KubernetesRollbackProposalStatus =
  | "Proposed"
  | "AlreadyProposed"
  | "NotKubernetesRollout"
  | "ClusterNotReady"
  | "Refused";

export interface KubernetesRollbackProposalResult {
  status: KubernetesRollbackProposalStatus;
  suggestionId?: ObjectID | undefined;
  aiRunId?: ObjectID | undefined;
  target?: KubernetesRollbackTarget | undefined;
  clusterName?: string | undefined;
  command?: string | undefined;
  gitOpsWarning?: string | undefined;
  refusal?: string | undefined;
}

type DetailedKubernetesRollbackResolution =
  | {
      target: KubernetesRollbackTarget;
      refusal?: undefined;
      isNotKubernetesRollout?: undefined;
    }
  | {
      refusal: string;
      isNotKubernetesRollout: boolean;
      target?: undefined;
    };

/*
 * Build a deterministic, approval-gated `AiRemediationCommandPlan` for a
 * Kubernetes Deployment rollback (`kubectl rollout undo`). Never auto-executes:
 * policyVerdict is always RequiresApproval and wasAutoExecuted is false.
 */
export function buildKubernetesRollbackCommandPlan(data: {
  target: KubernetesRollbackTarget;
  cluster: KubernetesClusterAiAccessStatus;
  reason?: string | undefined;
  gitOps?: AiRemediationCommandGitOps | undefined;
}): KubernetesRollbackCommandPlanResult {
  const { target, cluster } = data;

  if (!cluster.isRemediationReady || !cluster.runner?.id) {
    return {
      refusal: `Cluster "${cluster.clusterName || target.kubernetesClusterId}" is not ready for Kubernetes remediation.`,
    };
  }

  const command: string = buildKubernetesRollbackCommand(target);
  const policy: KubectlPolicyResult = KubectlPolicy.evaluateCommand(command);

  if (policy.tier === KubectlCommandTier.Denied) {
    return {
      refusal:
        policy.reason ||
        "Kubernetes command policy refused this rollback command.",
    };
  }

  const scopeRefusal: string | null =
    RemediationCommandToolkit.getRunnerScopeRefusal({
      cluster,
      command,
    });

  if (scopeRefusal) {
    return { refusal: scopeRefusal };
  }

  const { rationale, expectedEffect } = describeKubernetesRollback(
    target,
    data.reason,
  );

  const step: AiRemediationCommand = {
    sequence: 1,
    stepType: RunbookStepType.Kubectl,
    runnerId: cluster.runner.id,
    runnerNameSnapshot: cluster.runner.name || KUBERNETES_AI_AGENT_DISPLAY_NAME,
    kubernetesClusterId: cluster.clusterId,
    kubernetesClusterNameSnapshot: cluster.clusterName,
    kubectlTier: policy.tier,
    command,
    timeoutInMs: KUBECTL_ROLLBACK_TIMEOUT_MS,
    rationale,
    expectedEffect,
    policyVerdict: AiRemediationCommandPolicyVerdict.RequiresApproval,
    rolledBackChangeId: target.change.id,
    wasAutoExecuted: false,
    ...(data.gitOps ? { gitOps: data.gitOps } : {}),
  };

  return {
    plan: {
      commands: [step],
      executionStatus: AiRemediationPlanExecutionStatus.NotStarted,
    },
    command,
    rationale,
    expectedEffect,
  };
}

export default class ChangeRollback {
  /*
   * The Deployment to roll back for a recorded change of the project, or
   * why there is none. A deploy's service.version event and its rollout are
   * one change in the Recent changes section; given the version event, the
   * rollout recorded with it is used.
   */
  public static async resolveKubernetesTarget(data: {
    projectId: ObjectID;
    changeId: string;
  }): Promise<KubernetesRollbackResolution> {
    const detailed: DetailedKubernetesRollbackResolution =
      await ChangeRollback.resolveKubernetesTargetDetailed(data);

    if (detailed.target) {
      return { target: detailed.target };
    }

    return { refusal: detailed.refusal };
  }

  /*
   * Deterministically propose a human-approved Kubernetes rollback
   * (`AutoRemediationSuggestion` in `Suggest` mode) for a recorded change
   * without invoking an LLM or paging incident channels.
   *
   * Distinguishes changes that do not correspond to a Kubernetes rollout
   * (`NotKubernetesRollout`) from Kubernetes rollouts that cannot be rolled
   * back right now (`ClusterNotReady` or `Refused`) and dedupes against any
   * already-waiting `Suggested` proposal for the same change or command.
   */
  @CaptureSpan()
  public static async proposeKubernetesRollback(data: {
    projectId: ObjectID;
    changeId: string;
    aiInsightId?: ObjectID | undefined;
    reason?: string | undefined;
    ruleNameSnapshot?: string | undefined;
    inspectGitOps?: boolean | undefined;
  }): Promise<KubernetesRollbackProposalResult> {
    const detailed: DetailedKubernetesRollbackResolution =
      await ChangeRollback.resolveKubernetesTargetDetailed({
        projectId: data.projectId,
        changeId: data.changeId,
      });

    if (!detailed.target) {
      return {
        status: detailed.isNotKubernetesRollout
          ? "NotKubernetesRollout"
          : "Refused",
        refusal: detailed.refusal,
      };
    }

    const target: KubernetesRollbackTarget = detailed.target;
    const clusterId: ObjectID = new ObjectID(target.kubernetesClusterId);
    const cluster: KubernetesClusterAiAccessStatus | null =
      await KubernetesClusterAiAccessService.getStatusForCluster({
        clusterId,
        projectId: data.projectId,
      });

    if (!cluster || !cluster.isRemediationReady || !cluster.runner?.id) {
      return {
        status: "ClusterNotReady",
        target,
        clusterName: cluster?.clusterName,
        command: buildKubernetesRollbackCommand(target),
        refusal: cluster
          ? `Cluster "${cluster.clusterName}" is not ready for Kubernetes remediation.`
          : `Cluster ${target.kubernetesClusterId} is not connected for Kubernetes remediation.`,
      };
    }

    const built: KubernetesRollbackCommandPlanResult =
      buildKubernetesRollbackCommandPlan({
        target,
        cluster,
        reason: data.reason,
      });

    if (!built.plan) {
      return {
        status: "Refused",
        target,
        clusterName: cluster.clusterName,
        command: buildKubernetesRollbackCommand(target),
        refusal: built.refusal,
      };
    }

    const existing: AutoRemediationSuggestion | null =
      await ChangeRollback.findWaitingKubernetesProposal({
        projectId: data.projectId,
        kubernetesClusterId: clusterId,
        changeId: target.change.id,
        command: built.command,
      });

    if (existing?.id) {
      const existingPlan: AiRemediationCommandPlan | null =
        AiRemediationCommandPlanUtil.parse(existing.commandPlan);
      const existingGitOps: AiRemediationCommandGitOps | undefined =
        existingPlan?.commands[0]?.gitOps;

      return {
        status: "AlreadyProposed",
        suggestionId: existing.id,
        aiRunId: existing.aiRunId || undefined,
        target,
        clusterName: cluster.clusterName,
        command: built.command,
        ...(existingGitOps?.summary
          ? { gitOpsWarning: existingGitOps.summary }
          : {}),
      };
    }

    /*
     * CommandPlanExecutor reads suggestion.aiRunId when dispatching an
     * approved kubectl step to a Runner, so every deterministic proposal
     * records a Completed RemediationExecution AIRun (OpenStackWorkflowFix
     * precedent).
     */
    const now: Date = OneUptimeDate.getCurrentDate();
    const run: AIRun = new AIRun();
    run.projectId = data.projectId;
    run.runType = AIRunType.RemediationExecution;
    run.status = AIRunStatus.Completed;
    run.codeFixRecommendation = AIRunCodeFixRecommendation.NotRecommended;
    run.title = `Roll back ${target.namespace}/${target.deploymentName}`;
    run.startedAt = now;
    run.completedAt = now;

    if (data.aiInsightId) {
      run.triggeredByAiInsightId = data.aiInsightId;
    }

    const createdRun: AIRun = await AIRunService.create({
      data: run,
      props: { isRoot: true },
    });

    let gitOps: AiRemediationCommandGitOps | undefined = undefined;
    const readCluster: GitOpsReadCluster | null =
      GitOpsInspector.toReadCluster(cluster);

    if (data.inspectGitOps !== false && readCluster && createdRun.id) {
      const inspection: GitOpsCommandInspection | null =
        await GitOpsInspector.safely("inspect deploy rollback target", () => {
          return GitOpsInspector.inspectCommand({
            projectId: data.projectId,
            aiRunId: createdRun.id!,
            cluster: readCluster,
            command: built.command,
            stepIdPrefix: "deploy-rollback-gitops",
          });
        });

      if (inspection?.gitOps) {
        gitOps = inspection.gitOps;
      }
    }

    const finalPlan: AiRemediationCommandPlan = gitOps
      ? {
          ...built.plan,
          commands: built.plan.commands.map(
            (step: AiRemediationCommand): AiRemediationCommand => {
              return { ...step, gitOps };
            },
          ),
        }
      : built.plan;

    const suggestion: AutoRemediationSuggestion =
      new AutoRemediationSuggestion();
    suggestion.projectId = data.projectId;
    suggestion.kubernetesClusterId = clusterId;
    suggestion.ruleNameSnapshot =
      data.ruleNameSnapshot || "Deploy regression rollback";
    suggestion.status = AutoRemediationSuggestionStatus.Suggested;
    suggestion.suggestionType = AutoRemediationSuggestionType.CommandPlan;
    suggestion.executionMode = AutoRemediationExecutionMode.Suggest;
    suggestion.verificationWindowMinutes =
      DEFAULT_ROLLBACK_VERIFICATION_WINDOW_MINUTES;
    suggestion.autoResolveOnRecovery = false;
    suggestion.aiRunId = createdRun.id!;
    suggestion.rationaleMarkdown = built.rationale;
    suggestion.commandPlan = AiRemediationCommandPlanUtil.toJSON(finalPlan);

    const createdSuggestion: AutoRemediationSuggestion =
      await AutoRemediationSuggestionService.create({
        data: suggestion,
        props: { isRoot: true },
      });

    if (createdRun.id && createdSuggestion.id) {
      try {
        await AIRunService.updateOneById({
          id: createdRun.id,
          data: {
            triggeredByAutoRemediationSuggestionId: createdSuggestion.id,
          },
          props: { isRoot: true },
        });
      } catch (error) {
        logger.error(
          `ChangeRollback: failed to link AIRun ${createdRun.id.toString()} to rollback suggestion ${createdSuggestion.id.toString()}: ${error}`,
        );
      }
    }

    return {
      status: "Proposed",
      suggestionId: createdSuggestion.id || undefined,
      aiRunId: createdRun.id || undefined,
      target,
      clusterName: cluster.clusterName,
      command: built.command,
      ...(gitOps?.summary ? { gitOpsWarning: gitOps.summary } : {}),
    };
  }

  private static async resolveKubernetesTargetDetailed(data: {
    projectId: ObjectID;
    changeId: string;
  }): Promise<DetailedKubernetesRollbackResolution> {
    if (!ObjectID.isValidUUID(data.changeId)) {
      return {
        isNotKubernetesRollout: true,
        refusal:
          "changeId must be the id of a recorded change, as the Recent changes section lists it.",
      };
    }

    const change: RecordedChange | null = await ChangeRollback.readChange({
      projectId: data.projectId,
      changeId: new ObjectID(data.changeId),
    });

    if (!change) {
      return {
        isNotKubernetesRollout: true,
        refusal: `No change with id ${data.changeId} was recorded in this project.`,
      };
    }

    const rollout: RecordedChange =
      change.fields.kubernetesDeployment || !change.serviceId
        ? change
        : (await ChangeRollback.findRolloutRecordedWith({
            projectId: data.projectId,
            change,
          })) || change;

    const resolution: KubernetesRollbackResolution =
      readKubernetesRollbackTarget(rollout);

    if (!resolution.target) {
      return {
        isNotKubernetesRollout: !rollout.fields.kubernetesDeployment,
        refusal: resolution.refusal,
      };
    }

    const later: RecordedChange | null = findLaterChangeOfDeployment(
      resolution.target,
      await ChangeRollback.readChangesSince({
        projectId: data.projectId,
        since: rollout.time,
      }),
    );

    if (later) {
      return {
        isNotKubernetesRollout: false,
        refusal: `Deployment ${resolution.target.namespace}/${resolution.target.deploymentName} changed again after this change: ${quotedUntrustedLine(
          later.title || later.eventType,
          MAX_QUOTED_TEXT_LENGTH,
        )} at ${later.time.toISOString()}. kubectl rollout undo goes back one revision, so it would now undo that change, not this one. Read the rollout history with run_kubectl and, if a rollback is still the fix, propose the revision to go back to.`,
      };
    }

    return { target: resolution.target };
  }

  // A waiting rollback proposal for the same change or exact rollback command on the same cluster.
  private static async findWaitingKubernetesProposal(data: {
    projectId: ObjectID;
    kubernetesClusterId: ObjectID;
    changeId: string;
    command: string;
  }): Promise<AutoRemediationSuggestion | null> {
    const rows: Array<AutoRemediationSuggestion> =
      await AutoRemediationSuggestionService.findBy({
        query: {
          projectId: data.projectId,
          kubernetesClusterId: data.kubernetesClusterId,
          suggestionType: AutoRemediationSuggestionType.CommandPlan,
          status: AutoRemediationSuggestionStatus.Suggested,
        },
        select: { _id: true, aiRunId: true, commandPlan: true },
        limit: OPEN_ROLLBACK_PROPOSALS_TO_READ,
        skip: 0,
        props: { isRoot: true },
      });

    return (
      rows.find((row: AutoRemediationSuggestion): boolean => {
        const plan: AiRemediationCommandPlan | null =
          AiRemediationCommandPlanUtil.parse(row.commandPlan);

        return Boolean(
          plan?.commands.some((planned: AiRemediationCommand): boolean => {
            return (
              planned.rolledBackChangeId === data.changeId ||
              planned.command === data.command
            );
          }),
        );
      }) || null
    );
  }

  private static async readChange(data: {
    projectId: ObjectID;
    changeId: ObjectID;
  }): Promise<RecordedChange | null> {
    const rows: Array<ChangeEvent> = await ChangeEventService.findBy({
      query: { projectId: data.projectId, _id: data.changeId } as never,
      select: ChangeRollback.select(),
      limit: 1,
      skip: 0,
      props: { isRoot: true },
    });

    return rows[0] ? toRecordedChange(rows[0]) : null;
  }

  // The rollout of the same service recorded with a version event.
  private static async findRolloutRecordedWith(data: {
    projectId: ObjectID;
    change: RecordedChange;
  }): Promise<RecordedChange | null> {
    const rows: Array<ChangeEvent> = await ChangeEventService.findBy({
      query: {
        projectId: data.projectId,
        primaryEntityId: new ObjectID(data.change.serviceId!),
        time: new InBetween(
          OneUptimeDate.addRemoveMinutes(
            data.change.time,
            -CHANGE_GROUP_WINDOW_MINUTES,
          ),
          OneUptimeDate.addRemoveMinutes(
            data.change.time,
            CHANGE_GROUP_WINDOW_MINUTES,
          ),
        ),
      } as never,
      select: ChangeRollback.select(),
      sort: { time: SortOrder.Ascending } as never,
      limit: 50,
      skip: 0,
      props: { isRoot: true },
    });

    const rollouts: Array<RecordedChange> = rows
      .map(toRecordedChange)
      .filter((row: RecordedChange | null): row is RecordedChange => {
        return Boolean(row && row.fields.kubernetesDeployment);
      })
      .sort((a: RecordedChange, b: RecordedChange): number => {
        return (
          Math.abs(a.time.getTime() - data.change.time.getTime()) -
          Math.abs(b.time.getTime() - data.change.time.getTime())
        );
      });

    return rollouts[0] || null;
  }

  private static async readChangesSince(data: {
    projectId: ObjectID;
    since: Date;
  }): Promise<Array<RecordedChange>> {
    const now: Date = OneUptimeDate.getCurrentDate();

    if (now.getTime() <= data.since.getTime()) {
      return [];
    }

    const rows: Array<ChangeEvent> = await ChangeEventService.findBy({
      query: {
        projectId: data.projectId,
        time: new InBetween(data.since, now),
      } as never,
      select: ChangeRollback.select(),
      sort: { time: SortOrder.Ascending } as never,
      limit: MAX_LATER_CHANGES_READ,
      skip: 0,
      props: { isRoot: true },
    });

    return rows
      .map(toRecordedChange)
      .filter((row: RecordedChange | null): row is RecordedChange => {
        return row !== null;
      });
  }

  private static select(): never {
    return {
      _id: true,
      time: true,
      eventType: true,
      title: true,
      primaryEntityId: true,
      attributes: true,
    } as never;
  }
}
