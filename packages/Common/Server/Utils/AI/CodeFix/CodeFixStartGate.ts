import ProjectService, { CurrentPlan } from "../../../Services/ProjectService";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import CodeTaskGate from "../CodeTask/CodeTaskGate";
import CodeFixRunRepository from "./CodeFixRunRepository";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import CodeFixTaskContext from "../../../../Types/AI/CodeFixTaskContext";
import CodeFixTaskType from "../../../../Types/AI/CodeFixTaskType";
import {
  CodeTaskBlocker,
  CodeTaskBlockerType,
  CodeTaskContextItem,
  CodeTaskContextType,
} from "../../../../Types/AI/CodeTask";
import { CodeRepositoryAllowance } from "../../../../Types/CodeRepository/CodeRepositoryAllowance";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import ObjectID from "../../../../Types/ObjectID";
import {
  PolicyActionCategory,
  PolicyExecutionPlane,
  PolicyGatewayEvaluationResult,
  PolicyRiskTier,
  PolicyTarget,
} from "../../../../Types/Policy/PolicyGateway";
import PolicyGatewayService from "../../Policy/PolicyGatewayService";

/*
 * WHETHER A CODE-FIX RUN A PERSON ASKS FOR OUTSIDE CODE COULD DO ITS WORK
 * NOW, AND IF NOT, WHY.
 *
 * A trace's "Fix performance with AI", an incident's or alert's "Open fix
 * pull request" and a service's "Improve logging / tracing with AI" queue a
 * code-fix run (SubjectCodeFixRun) that finds its repository from the facts
 * it carries (CodeFixRunRepository) and is taken by the Runner that
 * repository picks. Those buttons used to ask only for a connected
 * repository, so a project on a plan without AI in Code, out of AI
 * credits, past its daily AI limit or with no Runner online queued runs
 * that failed at their first model call, or waited for a Runner that never
 * came.
 *
 * Now they ask what Code's own request box asks (CodeTaskGate): about the
 * repository the run will be queued on, or - when none resolves yet -
 * about everything that does not depend on one. The plan and the bill are
 * the project's, read for it (nobody's request carries them here). The
 * person's own permission to use the repository in Code is the caller's to
 * weigh, before it asks: every one of those fixes is held to the
 * repositories the person may read and ask OneUptime AI to work in - the
 * allowance below (CodeFixPersonRepository, #11075, #11209). The runs no
 * person started keep the repositories their AI rules allow.
 *
 * The suggestion routes ask this before they offer the button, and the
 * create routes ask it again and refuse in the same words, so the page
 * never offers a fix the server then refuses - and a SetUp offer says
 * what is missing in Code's words, with the step that clears it.
 */
export interface CodeFixStart {
  // The repository the run will be queued on, or null when none resolves.
  codeRepositoryId: ObjectID | null;
  // What stops the run doing its work now, in Code's words, or null.
  blocker: CodeTaskBlocker | null;
}

const RELIABILITY_FIX_TASK_TYPES: ReadonlySet<CodeFixTaskType> =
  new Set<CodeFixTaskType>([
    CodeFixTaskType.FixFromIncident,
    CodeFixTaskType.FixException,
    CodeFixTaskType.WriteRegressionTest,
    CodeFixTaskType.ImproveExceptionHandling,
    CodeFixTaskType.ImproveInstrumentation,
  ]);

const SECURITY_FIX_TASK_TYPES: ReadonlySet<CodeFixTaskType> =
  new Set<CodeFixTaskType>([
    CodeFixTaskType.FixInfrastructureCode,
    CodeFixTaskType.FixSensitiveDataInTelemetry,
  ]);

const READ_ONLY_TASK_TYPES: ReadonlySet<CodeFixTaskType> =
  new Set<CodeFixTaskType>([
    CodeFixTaskType.GitHubPullRequestReview,
    CodeFixTaskType.GitHubPullRequestProductionReview,
  ]);

function extractTargetFilePaths(
  taskContext: CodeFixTaskContext,
): Array<string> {
  const paths: Array<string> = [];
  const seen: Set<string> = new Set<string>();

  const pushPath: (candidate: string | undefined) => void = (
    candidate: string | undefined,
  ): void => {
    if (typeof candidate !== "string") {
      return;
    }
    const trimmed: string = candidate.trim();
    if (!trimmed || seen.has(trimmed)) {
      return;
    }
    seen.add(trimmed);
    paths.push(trimmed);
  };

  for (const location of taskContext.codeLocations || []) {
    pushPath(location.filePath);
  }

  for (const path of taskContext.infrastructureFix?.paths || []) {
    pushPath(path);
  }

  for (const path of taskContext.telemetryLeakFix?.startFiles || []) {
    pushPath(path);
  }

  for (const path of taskContext.llmQualityFix?.targetPaths || []) {
    pushPath(path);
  }

  for (const path of taskContext.rumUxFix?.startFiles || []) {
    pushPath(path);
  }

  for (const item of taskContext.request?.context || []) {
    const contextItem: CodeTaskContextItem = item;
    if (contextItem.type === CodeTaskContextType.File) {
      pushPath(contextItem.path);
    }
  }

  return paths;
}

function buildCodeFixPolicyTarget(data: {
  codeRepositoryId: ObjectID | null;
  taskContext: CodeFixTaskContext;
}): PolicyTarget {
  const filePaths: Array<string> = extractTargetFilePaths(data.taskContext);
  const repository: string | undefined =
    data.taskContext.github?.organizationName &&
    data.taskContext.github?.repositoryName
      ? `${data.taskContext.github.organizationName}/${data.taskContext.github.repositoryName}`
      : data.taskContext.codeHostCommand?.organizationName &&
          data.taskContext.codeHostCommand?.repositoryName
        ? `${data.taskContext.codeHostCommand.organizationName}/${data.taskContext.codeHostCommand.repositoryName}`
        : undefined;
  const branchName: string | undefined =
    data.taskContext.github?.pullRequestHeadRefName ||
    data.taskContext.codeHostCommand?.pullRequestHeadRefName;

  return {
    ...(repository ? { repository } : {}),
    ...(data.codeRepositoryId
      ? { repositoryId: data.codeRepositoryId.toString() }
      : {}),
    ...(branchName ? { branchName } : {}),
    ...(filePaths.length > 0 ? { filePaths } : {}),
    ...(data.taskContext.telemetryServiceId
      ? { serviceId: data.taskContext.telemetryServiceId }
      : {}),
  };
}

export default class CodeFixStartGate {
  /*
   * `billingEnabled` overrides the IsBillingEnabled flag, for tests (as
   * CodeTaskGate's own).
   */
  @CaptureSpan()
  public static async check(data: {
    projectId: ObjectID;
    taskType: CodeFixTaskType;
    taskContext: CodeFixTaskContext;
    /*
     * The repositories the run may be queued on, when fewer than its
     * context allows: a person's fix is held to the ones they may use in
     * Code (CodeFixPersonRepository, #11075, #11209). None of them: asked
     * as for a run whose repository is not known yet.
     */
    allowance?: CodeRepositoryAllowance | undefined;
    /*
     * The incident or alert a FixFromIncident run is about: its monitor's
     * name is what the run's repository is resolved by, as the run itself
     * resolves it (CodeFixRunRepository.getResolutionFacts).
     */
    incidentId?: ObjectID | undefined;
    alertId?: ObjectID | undefined;
    billingEnabled?: boolean | undefined;
  }): Promise<CodeFixStart> {
    /*
     * A run the person picked a repository for is resolved among that one
     * (getRunRepositoryAllowance), so Code's gate is asked about it.
     */
    const [codeRepositoryId, plan]: [ObjectID | null, CurrentPlan] =
      await Promise.all([
        CodeFixRunRepository.resolveForNewRun({
          projectId: data.projectId,
          taskType: data.taskType,
          taskContext: data.taskContext,
          ...(data.incidentId ? { incidentId: data.incidentId } : {}),
          ...(data.alertId && !data.incidentId
            ? { alertId: data.alertId }
            : {}),
          ...(data.allowance ? { allowance: data.allowance } : {}),
        }),
        ProjectService.getCurrentPlan(data.projectId),
      ]);

    let repository: CodeRepository | null = null;

    if (codeRepositoryId) {
      repository = new CodeRepository();
      repository.id = codeRepositoryId;
    }

    const props: DatabaseCommonInteractionProps = {
      isRoot: true,
      ...(plan.plan ? { currentPlan: plan.plan } : {}),
      isSubscriptionUnpaid: plan.isSubscriptionUnpaid,
    };

    const blocker: CodeTaskBlocker | null = await CodeTaskGate.getBlocker({
      props,
      projectId: data.projectId,
      repository,
      canAsk: true,
      billingEnabled: data.billingEnabled,
    });

    if (blocker) {
      return { codeRepositoryId, blocker };
    }

    const isReadOnly: boolean = READ_ONLY_TASK_TYPES.has(data.taskType);
    const isReliabilityFix: boolean = RELIABILITY_FIX_TASK_TYPES.has(
      data.taskType,
    );
    const category: PolicyActionCategory = isReadOnly
      ? PolicyActionCategory.DiagnosticRead
      : isReliabilityFix
        ? PolicyActionCategory.ReliabilityFix
        : SECURITY_FIX_TASK_TYPES.has(data.taskType)
          ? PolicyActionCategory.SecurityFix
          : PolicyActionCategory.FeatureChange;

    const policyResult: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: data.projectId.toString(),
        plane: PolicyExecutionPlane.CodeWrite,
        action: "code_fix_start",
        riskTier: isReadOnly
          ? PolicyRiskTier.Read
          : PolicyRiskTier.StandardWrite,
        category,
        isReliabilityFix,
        isAutomated: false,
        target: buildCodeFixPolicyTarget({
          codeRepositoryId,
          taskContext: data.taskContext,
        }),
        ...(data.incidentId
          ? { correlationId: data.incidentId.toString() }
          : data.alertId
            ? { correlationId: data.alertId.toString() }
            : {}),
      });

    if (!policyResult.decision.allowed) {
      return {
        codeRepositoryId,
        blocker: {
          type: CodeTaskBlockerType.NoPermission,
          message: policyResult.decision.summary,
        },
      };
    }

    return { codeRepositoryId, blocker: null };
  }
}
