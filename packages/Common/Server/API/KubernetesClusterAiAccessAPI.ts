import ProductKey from "../../Types/Product/ProductKey";
import ServerProductRoutes from "../Utils/ServerProducts/ServerProductRoutes";
import UserMiddleware from "../Middleware/UserAuthorization";
import CommonAPI from "./CommonAPI";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "../Utils/Express";
import Response from "../Utils/Response";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import ServiceUnavailableException from "../../Types/Exception/ServiceUnavailableException";
import TooManyRequestsException from "../../Types/Exception/TooManyRequestsException";
import ObjectID from "../../Types/ObjectID";
import { JSONObject } from "../../Types/JSON";
import Permission from "../../Types/Permission";
import { PermissionHelper } from "../../Types/PermissionHelper";
import RunnerJobOrigin from "../../Types/Runbook/RunnerJobOrigin";
import RunnerJobStatus from "../../Types/Runbook/RunnerJobStatus";
import {
  DEFAULT_KUBECTL_TIMEOUT_MS,
  KubernetesAiAccessGap,
  KubernetesAiAccessGapCode,
  KubernetesClusterAiAccessStatus,
  getKubernetesAiAccessTargetKind,
} from "../../Types/Kubernetes/KubernetesClusterAiAccess";
import {
  KUBERNETES_AI_ACCESS_ADMIN_PERMISSIONS,
  KUBERNETES_AI_ACCESS_TEST_EDIT_REFUSAL,
  KUBERNETES_AI_AGENT_RESET_EDIT_REFUSAL,
} from "../../Types/Kubernetes/KubernetesClusterAiAccessPermissions";
import { AiActivityInsights } from "../../Types/AI/AiActivityInsights";
import {
  KUBERNETES_CLUSTER_AI_ACCESS_INSIGHTS_PATH,
  KUBERNETES_CLUSTER_AI_ACCESS_LOGS_PATH,
  KUBERNETES_CLUSTER_AI_LOGS_COMMAND_WINDOW_IN_DAYS,
  KUBERNETES_CLUSTER_AI_LOGS_LIMIT,
  KUBERNETES_CLUSTER_AI_LOGS_RATIONALE_MAX_LENGTH,
  KubernetesClusterAiLogFix,
  KubernetesClusterAiLogInvestigation,
  KubernetesClusterAiLogs,
} from "../../Types/Kubernetes/KubernetesClusterAiLogs";
import AIRunType from "../../Types/AI/AIRunType";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import RunbookStepType from "../../Types/Runbook/RunbookStepType";
import AIRun from "../../Models/DatabaseModels/AIRun";
import Alert from "../../Models/DatabaseModels/Alert";
import AutoRemediationSuggestion from "../../Models/DatabaseModels/AutoRemediationSuggestion";
import { getWaitingFirstApprovedAt } from "../../Types/AutoRemediation/RemediationApprovals";
import Incident from "../../Models/DatabaseModels/Incident";
import KubernetesAiAgent from "../../Models/DatabaseModels/KubernetesAiAgent";
import KubernetesCluster from "../../Models/DatabaseModels/KubernetesCluster";
import RunnerJob from "../../Models/DatabaseModels/RunnerJob";
import GlobalCache from "../Infrastructure/GlobalCache";
import Semaphore, { SemaphoreMutex } from "../Infrastructure/Semaphore";
import AIRunService from "../Services/AIRunService";
import AlertService from "../Services/AlertService";
import AutoRemediationSuggestionService from "../Services/AutoRemediationSuggestionService";
import IncidentService from "../Services/IncidentService";
import KubernetesAiAgentService from "../Services/KubernetesAiAgentService";
import KubernetesClusterService from "../Services/KubernetesClusterService";
import KubernetesClusterAiAccessService from "../Services/KubernetesClusterAiAccessService";
import RunnerJobService from "../Services/RunnerJobService";
import QueryHelper from "../Types/Database/QueryHelper";
import logger from "../Utils/Logger";
import CallerPermission from "../Utils/Permission/CallerPermission";
import InvestigationReportSummary from "../Utils/AI/SRE/InvestigationReportSummary";
import AiActivityInsightsReader, {
  AiActivityInsightsScope,
} from "../Utils/AI/ActivityInsights/AiActivityInsightsReader";
import {
  KubernetesClusterIdLabelKeys,
  KubernetesClusterNameLabelKeys,
} from "../Utils/Monitor/SeriesResourceLabels";
import KubectlJobRunner, {
  KUBECTL_CLAIM_TIMEOUT_MS,
  KubectlJobOutcome,
} from "../Utils/AI/ClusterAccess/KubectlJobRunner";

const router: ExpressRouter = Express.getRouter();

/*
 * The custom calls behind a cluster's AI pages (AI → Insights, AI → Logs
 * and AI → Agent). Everything else there is ordinary CRUD on
 * KubernetesCluster (the two switches, the allowlist, the previous
 * in-cluster Runner's binding).
 *
 *   POST /kubernetes-cluster/ai-access/status       { clusterId }
 *     The readiness checklist: can OneUptime AI reach this cluster, through
 *     which access target, what may it do, and what is missing. Requires
 *     read access to the cluster.
 *
 *   POST /kubernetes-cluster/ai-access/test         { clusterId }
 *     Runs `kubectl version` and `kubectl auth can-i --list` through the
 *     cluster's access target (its Kubernetes AI agent, or the Runner it is
 *     reached through) and returns their output, so an operator can see the
 *     access work (and the RBAC it actually has) before an incident does.
 *     Read-only, but it spends the target's time, so it requires edit
 *     access to THIS cluster (decided for its row, labels and owners
 *     included, as an update of it would be) and has its own limits instead
 *     of spending the project's investigation budget: one test at a time
 *     per cluster (an atomic reservation), a few per minute and a
 *     cumulative ceiling per hour per cluster, and a few per minute per
 *     user.
 *
 *   POST /kubernetes-cluster/ai-access/reset-agent  { clusterId }
 *     Forgets the key of the cluster's Kubernetes AI agent, so whatever
 *     holds it is locked out and the real pod registers afresh within a
 *     few minutes. For the people who may loosen AI access, and may edit
 *     THIS cluster.
 *
 *   POST /kubernetes-cluster/ai-access/logs         { clusterId }
 *     Everything AI did on the cluster, newest first, as summaries: the AI
 *     Logs page. Same read gate as the status.
 *
 *   POST /kubernetes-cluster/ai-access/insights     { clusterId }
 *     What AI learned on the cluster and what deserves attention
 *     (AiActivityInsights): the AI Insights page. Same read gate as the
 *     status; what it says about incidents, alerts and findings follows
 *     the caller's own read access to those (AiActivityInsightsReader).
 */

async function getLoggedInProps(
  req: ExpressRequest,
): Promise<DatabaseCommonInteractionProps> {
  const props: DatabaseCommonInteractionProps =
    await CommonAPI.getDatabaseCommonInteractionProps(req);

  CommonAPI.assertAuthenticatedUser(props);

  return { ...props, isMultiTenantRequest: false };
}

/*
 * Access check under the USER's permissions inside the tenant. Null is
 * "does not exist OR not yours", reported identically so the route never
 * leaks whether an id exists in another project.
 */
async function findAccessibleCluster(data: {
  req: ExpressRequest;
  props: DatabaseCommonInteractionProps;
  tenantId: ObjectID;
}): Promise<KubernetesCluster> {
  const clusterIdString: string | undefined = data.req.body["clusterId"] as
    | string
    | undefined;

  if (!clusterIdString || !ObjectID.isValidUUID(clusterIdString)) {
    throw new BadDataException("clusterId is required.");
  }

  /*
   * Read under the user's own props — so the cluster's read ACL (and any
   * label-scoped block) applies exactly as on a CRUD read — and scoped to
   * the tenant in the query itself.
   */
  const cluster: KubernetesCluster | null =
    await KubernetesClusterService.findOneBy({
      query: {
        _id: clusterIdString,
        projectId: data.tenantId,
      },
      select: { _id: true, projectId: true, name: true },
      props: data.props,
    });

  /*
   * A row from another project is reported exactly like a missing one
   * (belt and braces: the query is already tenant-scoped), so the route
   * never confirms that an id exists somewhere else.
   */
  if (
    !cluster ||
    !cluster.id ||
    !cluster.projectId ||
    cluster.projectId.toString() !== data.tenantId.toString()
  ) {
    throw new BadDataException(
      "Kubernetes cluster not found (or you do not have access to it).",
    );
  }

  return cluster;
}

/*
 * The access test is read-only, but it spends the bound Runner's (or the
 * Kubernetes AI agent's) time, prints the RBAC it holds in the cluster and
 * records the cluster's Last verified, so it is for the people who may edit
 * THIS cluster - decided for its own row, as an update of it would be
 * (KubernetesClusterAiAccessService.assertCallerMayChangeCluster): an edit
 * grant limited to other labels, or to clusters the caller does not own,
 * does not reach it, and a block on one of its labels takes it away.
 * Holding an edit permission somewhere in the project is not enough.
 */
async function assertCanEditCluster(data: {
  props: DatabaseCommonInteractionProps;
  projectId: ObjectID;
  cluster: KubernetesCluster;
}): Promise<void> {
  await KubernetesClusterAiAccessService.assertCallerMayChangeCluster({
    props: data.props,
    projectId: data.projectId,
    clusterId: data.cluster.id!,
    refusal: KUBERNETES_AI_ACCESS_TEST_EDIT_REFUSAL,
  });
}

/*
 * The access test's own limits. It enqueues real Runner jobs and holds the
 * request open while they run, so it is bounded where it is triggered and
 * never counted against the project-wide investigation brake (the
 * chokepoint keeps access-test jobs out of it), so no amount of testing can
 * starve real incident investigations:
 *
 * - one test at a time per cluster: an atomic reservation (Redis SET NX,
 *   released when the test ends and expiring on its own after the longest
 *   a test can run), so concurrent requests cannot all read "nothing
 *   running" and all start. The per-cluster counts below are read inside
 *   it, so they are exact;
 * - a few per minute and a cumulative ceiling per hour per cluster, and a
 *   few per minute per user across clusters — the per-user count is read
 *   and the test's first command run under a per-user lock, so a user's
 *   concurrent requests on different clusters are counted one after the
 *   other. Counted on the RunnerJob rows the test creates, which every API
 *   node shares.
 */
export const MAX_AI_ACCESS_TESTS_PER_CLUSTER_PER_MINUTE: number = 3;
export const MAX_AI_ACCESS_TESTS_PER_CLUSTER_PER_HOUR: number = 30;
export const MAX_AI_ACCESS_TESTS_PER_USER_PER_MINUTE: number = 6;

/*
 * A test job older than this is past both of its windows (claim plus
 * execution, twice over), so a row a crashed request left Pending never
 * blocks the next test for good — and neither does a reservation a crashed
 * request never released.
 */
const AI_ACCESS_TEST_MAX_DURATION_MINUTES: number = 4;

export const AI_ACCESS_TEST_RESERVATION_NAMESPACE: string =
  "kubernetes-ai-access-test";
export const AI_ACCESS_TEST_USER_LOCK_NAMESPACE: string =
  "kubernetes-ai-access-test-user";

/*
 * Held from the per-user count until the test's first command has finished.
 * The lock refreshes itself while it is held; the timeout is how long it
 * outlives a request that died holding it.
 */
const AI_ACCESS_TEST_USER_LOCK_TIMEOUT_MS: number = 30_000;
const AI_ACCESS_TEST_USER_LOCK_ACQUIRE_TIMEOUT_MS: number = 15_000;

const ALREADY_RUNNING_MESSAGE: string =
  "An AI access test is already running for this cluster. Wait for it to finish, then run it again.";

/*
 * Gaps that block both capabilities but not the access test's transport:
 * they are about the project's AI (switched off, no provider, no credits),
 * and the test runs kubectl, never a model.
 */
const NON_TRANSPORT_GAP_CODES: Array<KubernetesAiAccessGapCode> = [
  "project_ai_disabled",
  "llm_provider_missing",
  "ai_balance_insufficient",
];

const AI_ACCESS_TEST_COMMANDS: Array<string> = [
  "kubectl version",
  "kubectl auth can-i --list",
];

/*
 * Every access-test job's stepId starts with this; the first command's
 * with the "-1-" form plus the user who ran it, so a test (not a command)
 * can be counted per cluster and per user from the rows alone.
 */
export const AI_ACCESS_TEST_STEP_ID_PREFIX: string = "ai-access-test-";

export function getAiAccessTestStepId(data: {
  commandNumber: number;
  userId: ObjectID;
}): string {
  return `${AI_ACCESS_TEST_STEP_ID_PREFIX}${data.commandNumber}-${data.userId.toString()}`;
}

/*
 * Take this cluster's one access-test slot, atomically, and return the
 * token that releases it — or refuse: 429 while another test holds it, 503
 * when the reservation cannot be checked at all (failing closed: the
 * reservation is what makes "one at a time" true under concurrency).
 */
async function reserveClusterForAccessTest(
  clusterId: ObjectID,
): Promise<string> {
  const token: string = ObjectID.generate().toString();
  let isReserved: boolean = false;

  try {
    isReserved = await GlobalCache.setStringIfNotExists(
      AI_ACCESS_TEST_RESERVATION_NAMESPACE,
      clusterId.toString(),
      token,
      { expiresInSeconds: AI_ACCESS_TEST_MAX_DURATION_MINUTES * 60 },
    );
  } catch (error) {
    logger.error(
      `KubernetesClusterAiAccessAPI: could not reserve the AI access test of cluster ${clusterId.toString()}: ${error}`,
    );
    throw new ServiceUnavailableException(
      "The AI access test could not start right now. Try again in a moment.",
    );
  }

  if (!isReserved) {
    throw new TooManyRequestsException(ALREADY_RUNNING_MESSAGE);
  }

  return token;
}

// Best effort: the reservation expires on its own if this fails.
async function releaseClusterReservation(data: {
  clusterId: ObjectID;
  token: string;
}): Promise<void> {
  try {
    await GlobalCache.deleteKeyIfValue(
      AI_ACCESS_TEST_RESERVATION_NAMESPACE,
      data.clusterId.toString(),
      data.token,
    );
  } catch (error) {
    logger.error(
      `KubernetesClusterAiAccessAPI: could not release the AI access test reservation of cluster ${data.clusterId.toString()}; it expires on its own: ${error}`,
    );
  }
}

/*
 * The per-cluster limits, read while this request holds the cluster's
 * reservation — so no other test of this cluster can be counting (or
 * creating rows) at the same time.
 */
async function assertClusterAccessTestMayRun(data: {
  projectId: ObjectID;
  clusterId: ObjectID;
}): Promise<void> {
  const inFlight: number = (
    await RunnerJobService.countBy({
      query: {
        projectId: data.projectId,
        kubernetesClusterId: data.clusterId,
        stepId: QueryHelper.startsWith(AI_ACCESS_TEST_STEP_ID_PREFIX),
        status: QueryHelper.any([
          RunnerJobStatus.Pending,
          RunnerJobStatus.Claimed,
          RunnerJobStatus.Running,
        ]),
        createdAt: QueryHelper.greaterThan(
          OneUptimeDate.getSomeMinutesAgo(AI_ACCESS_TEST_MAX_DURATION_MINUTES),
        ),
      },
      props: { isRoot: true },
    })
  ).toNumber();

  if (inFlight > 0) {
    throw new TooManyRequestsException(ALREADY_RUNNING_MESSAGE);
  }

  const testsForCluster: number = (
    await RunnerJobService.countBy({
      query: {
        projectId: data.projectId,
        kubernetesClusterId: data.clusterId,
        stepId: QueryHelper.startsWith(`${AI_ACCESS_TEST_STEP_ID_PREFIX}1-`),
        createdAt: QueryHelper.greaterThan(OneUptimeDate.getSomeMinutesAgo(1)),
      },
      props: { isRoot: true },
    })
  ).toNumber();

  if (testsForCluster >= MAX_AI_ACCESS_TESTS_PER_CLUSTER_PER_MINUTE) {
    throw new TooManyRequestsException(
      `This cluster's AI access was tested ${testsForCluster} times in the last minute, which is its limit (${MAX_AI_ACCESS_TESTS_PER_CLUSTER_PER_MINUTE}). Try again in a minute.`,
    );
  }

  /*
   * The cumulative ceiling: access-test jobs are kept out of the project's
   * investigation brake, so without this nothing would bound them over an
   * hour.
   */
  const testsForClusterThisHour: number = (
    await RunnerJobService.countBy({
      query: {
        projectId: data.projectId,
        kubernetesClusterId: data.clusterId,
        stepId: QueryHelper.startsWith(`${AI_ACCESS_TEST_STEP_ID_PREFIX}1-`),
        createdAt: QueryHelper.greaterThan(OneUptimeDate.getSomeHoursAgo(1)),
      },
      props: { isRoot: true },
    })
  ).toNumber();

  if (testsForClusterThisHour >= MAX_AI_ACCESS_TESTS_PER_CLUSTER_PER_HOUR) {
    throw new TooManyRequestsException(
      `This cluster's AI access was tested ${testsForClusterThisHour} times in the last hour, which is its limit (${MAX_AI_ACCESS_TESTS_PER_CLUSTER_PER_HOUR}). Try again later.`,
    );
  }
}

/*
 * The per-user limit spans clusters, so the cluster reservation does not
 * serialize it: the count is read and the test's first command run under a
 * per-user lock, so a user's concurrent tests on different clusters cannot
 * all read the same count. The lock is held until that first command has
 * finished, because KubectlJobRunner.run enqueues and waits in one call and
 * the job it creates is what the next count must see. That is seconds for
 * a Runner that is online (the test refuses to start for one that is not);
 * a second test of the same user started meanwhile waits up to the acquire
 * timeout and is then told one of theirs is still starting.
 */
async function lockUserForAccessTestStart(
  userId: ObjectID,
): Promise<SemaphoreMutex> {
  try {
    return await Semaphore.lock({
      key: userId.toString(),
      namespace: AI_ACCESS_TEST_USER_LOCK_NAMESPACE,
      lockTimeout: AI_ACCESS_TEST_USER_LOCK_TIMEOUT_MS,
      acquireTimeout: AI_ACCESS_TEST_USER_LOCK_ACQUIRE_TIMEOUT_MS,
    });
  } catch (error) {
    logger.error(
      `KubernetesClusterAiAccessAPI: could not take the AI access test lock of user ${userId.toString()}: ${error}`,
    );
    throw new TooManyRequestsException(
      "Another AI access test of yours is starting right now. Try again in a moment.",
    );
  }
}

async function releaseUserLock(mutex: SemaphoreMutex): Promise<void> {
  try {
    await Semaphore.release(mutex);
  } catch (error) {
    logger.error(
      `KubernetesClusterAiAccessAPI: could not release an AI access test user lock; it expires on its own: ${error}`,
    );
  }
}

async function assertUserMayStartAccessTest(data: {
  projectId: ObjectID;
  userId: ObjectID;
}): Promise<void> {
  const testsByUser: number = (
    await RunnerJobService.countBy({
      query: {
        projectId: data.projectId,
        stepId: QueryHelper.startsWith(
          getAiAccessTestStepId({ commandNumber: 1, userId: data.userId }),
        ),
        createdAt: QueryHelper.greaterThan(OneUptimeDate.getSomeMinutesAgo(1)),
      },
      props: { isRoot: true },
    })
  ).toNumber();

  if (testsByUser >= MAX_AI_ACCESS_TESTS_PER_USER_PER_MINUTE) {
    throw new TooManyRequestsException(
      `You ran ${testsByUser} AI access tests in the last minute, which is the limit (${MAX_AI_ACCESS_TESTS_PER_USER_PER_MINUTE}). Try again in a minute.`,
    );
  }
}

/*
 * One access-test command, run the way every AI kubectl command is
 * (KubectlJobRunner.run): enqueued through the kubectl chokepoint as an
 * access test — policy, the read-only rule and the current binding still
 * apply; the investigation switch and the project's investigation brake do
 * not — then waited on, read and recorded exactly like an investigation's
 * command:
 *
 * - whether kubectl ran is read from the row (never ran, ran, or unknown for
 *   a job a Runner took and went silent on), and a timeout is worded in
 *   kubectl's terms ("did not pick up … Nothing was run", "what the command
 *   did is unknown"), never a runbook step's;
 * - the output and the error get the shared kubectl redaction and cap;
 * - only a success or an ACCESS failure (never claimed, refused, timed out,
 *   could not reach, authenticate to or was not authorized by the API
 *   server) becomes the cluster's "Last verified" / "Last error". A command
 *   that ran and failed for any other reason says nothing about the access
 *   and must neither set nor clear it.
 *
 * No AI run: an access test has none to keep alive.
 */
async function runAccessTestCommand(data: {
  projectId: ObjectID;
  clusterId: ObjectID;
  runnerId: ObjectID;
  command: string;
  stepId: string;
}): Promise<KubectlJobOutcome> {
  return KubectlJobRunner.run({
    projectId: data.projectId,
    origin: RunnerJobOrigin.AiInvestigation,
    kubernetesClusterId: data.clusterId,
    targetRunnerId: data.runnerId,
    command: data.command,
    stepId: data.stepId,
    timeoutInMs: DEFAULT_KUBECTL_TIMEOUT_MS,
    claimTimeoutInMs: KUBECTL_CLAIM_TIMEOUT_MS,
    isAccessTest: true,
  });
}

/*
 * Resetting the agent locks out whatever holds its key, and the real pod
 * registers afresh: the same people who may loosen AI access may do it -
 * one of the admin set, and permission to edit THIS cluster, decided for
 * its own row as turning its fixes on is (an update of the cluster). The
 * admin set is checked first, here; the cluster's row next
 * (assertCanChangeClusterToResetAgent).
 */
function assertCanResetAiAgent(
  props: DatabaseCommonInteractionProps,
  projectId: ObjectID,
): void {
  /*
   * A block row for any of these is a denial even when a grant is present,
   * labelled or not: resetting reaches the agent whatever labels it has.
   */
  if (
    !props.isRoot &&
    !props.isMasterAdmin &&
    !CallerPermission.holdsAnyOf(
      props,
      KUBERNETES_AI_ACCESS_ADMIN_PERMISSIONS,
      {
        projectId: projectId,
        labelledBlocksRefuse: true,
      },
    )
  ) {
    throw new NotAuthorizedException(
      `You need one of these permissions to reset this cluster's Kubernetes AI agent: ${PermissionHelper.getPermissionTitles(
        KUBERNETES_AI_ACCESS_ADMIN_PERMISSIONS,
      ).join(", ")}.`,
    );
  }
}

/*
 * The other half of who may reset the agent: someone who may edit this
 * cluster. An admin whose edit of clusters is limited to other labels, or
 * blocked for a label this cluster carries, may not reset its agent - as
 * they may not turn its fixes on.
 */
async function assertCanChangeClusterToResetAgent(data: {
  props: DatabaseCommonInteractionProps;
  projectId: ObjectID;
  cluster: KubernetesCluster;
}): Promise<void> {
  await KubernetesClusterAiAccessService.assertCallerMayChangeCluster({
    props: data.props,
    projectId: data.projectId,
    clusterId: data.cluster.id!,
    refusal: KUBERNETES_AI_AGENT_RESET_EDIT_REFUSAL,
  });
}

router.post(
  "/kubernetes-cluster/ai-access/status",
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps = await getLoggedInProps(req);
      const tenantId: ObjectID = CommonAPI.assertTenantScoped(props);

      const cluster: KubernetesCluster = await findAccessibleCluster({
        req,
        props,
        tenantId,
      });

      const status: KubernetesClusterAiAccessStatus | null =
        await KubernetesClusterAiAccessService.getStatusForCluster({
          clusterId: cluster.id!,
          projectId: tenantId,
        });

      if (!status) {
        throw new BadDataException("Kubernetes cluster not found.");
      }

      Response.sendJsonObjectResponse(
        req,
        res,
        status as unknown as JSONObject,
      );
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

/*
 * Start the test: under this user's lock, check the per-user limit and run
 * the first command, so the next concurrent test of this user counts its
 * job (see lockUserForAccessTestStart). The limit refusal is thrown (the
 * route answers 429); a refusal from the chokepoint, or a wait that broke,
 * is returned as the first command's failure.
 */
async function startAccessTest(data: {
  projectId: ObjectID;
  clusterId: ObjectID;
  userId: ObjectID;
  runnerId: ObjectID;
  command: string;
}): Promise<{ outcome?: KubectlJobOutcome | undefined; error?: unknown }> {
  const userLock: SemaphoreMutex = await lockUserForAccessTestStart(
    data.userId,
  );

  try {
    await assertUserMayStartAccessTest({
      projectId: data.projectId,
      userId: data.userId,
    });

    try {
      const outcome: KubectlJobOutcome = await runAccessTestCommand({
        projectId: data.projectId,
        clusterId: data.clusterId,
        runnerId: data.runnerId,
        command: data.command,
        stepId: getAiAccessTestStepId({
          commandNumber: 1,
          userId: data.userId,
        }),
      });

      return { outcome };
    } catch (error) {
      return { error };
    }
  } finally {
    await releaseUserLock(userLock);
  }
}

function describeFailure(error: unknown): string {
  if (error === undefined || error === null) {
    return "The command could not be started.";
  }

  return error instanceof Error ? error.message : String(error);
}

router.post(
  "/kubernetes-cluster/ai-access/test",
  UserMiddleware.getUserMiddleware,
  ServerProductRoutes.refuseWhileOff(ProductKey.Kubernetes),
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps = await getLoggedInProps(req);
      const tenantId: ObjectID = CommonAPI.assertTenantScoped(props);

      const cluster: KubernetesCluster = await findAccessibleCluster({
        req,
        props,
        tenantId,
      });

      await assertCanEditCluster({ props, projectId: tenantId, cluster });

      // One test at a time per cluster: an atomic reservation, held to the end.
      const reservation: string = await reserveClusterForAccessTest(
        cluster.id!,
      );

      try {
        await assertClusterAccessTestMayRun({
          projectId: tenantId,
          clusterId: cluster.id!,
        });

        const status: KubernetesClusterAiAccessStatus | null =
          await KubernetesClusterAiAccessService.getStatusForCluster({
            clusterId: cluster.id!,
            projectId: tenantId,
          });

        if (!status) {
          throw new BadDataException("Kubernetes cluster not found.");
        }

        /*
         * The test needs a reachable access target, not the investigation
         * switch: an operator checks access BEFORE turning AI on. Only gaps
         * that block the transport itself stop it — never one about the
         * project's AI (the test runs kubectl, not a model).
         */
        const transportGap: KubernetesAiAccessGap | undefined =
          status.gaps.find((gap: KubernetesAiAccessGap) => {
            return (
              gap.blocks === "both" &&
              !NON_TRANSPORT_GAP_CODES.includes(gap.code)
            );
          });

        if (transportGap || !status.runner) {
          Response.sendJsonObjectResponse(req, res, {
            ok: false,
            message: transportGap
              ? `${transportGap.title}. ${transportGap.nextStep}`
              : "Nothing can reach this cluster yet: install the Kubernetes AI agent.",
            results: [],
            status: status as unknown as JSONObject,
          });
          return;
        }

        const runnerId: ObjectID = new ObjectID(status.runner.id);
        const results: Array<JSONObject> = [];
        let allSucceeded: boolean = true;

        const start: {
          outcome?: KubectlJobOutcome | undefined;
          error?: unknown;
        } = await startAccessTest({
          projectId: tenantId,
          clusterId: cluster.id!,
          userId: props.userId!,
          runnerId,
          command: AI_ACCESS_TEST_COMMANDS[0]!,
        });

        for (
          let index: number = 0;
          index < AI_ACCESS_TEST_COMMANDS.length;
          index++
        ) {
          const command: string = AI_ACCESS_TEST_COMMANDS[index]!;
          let failure: unknown = undefined;
          let outcome: KubectlJobOutcome | undefined = undefined;

          if (index === 0) {
            outcome = start.outcome;
            failure = start.error;
          } else {
            try {
              outcome = await runAccessTestCommand({
                projectId: tenantId,
                clusterId: cluster.id!,
                runnerId,
                command,
                stepId: getAiAccessTestStepId({
                  commandNumber: index + 1,
                  userId: props.userId!,
                }),
              });
            } catch (error) {
              failure = error;
            }
          }

          if (!outcome) {
            allSucceeded = false;
            results.push({
              command,
              succeeded: false,
              exitCode: null,
              output: "",
              errorMessage: describeFailure(failure),
            });
            break;
          }

          allSucceeded = allSucceeded && outcome.succeeded;

          results.push({
            command: outcome.displayCommand,
            succeeded: outcome.succeeded,
            exitCode: outcome.exitCode ?? null,
            output: outcome.output,
            errorMessage: outcome.errorMessage ?? null,
          });

          if (!outcome.succeeded) {
            break;
          }
        }

        const refreshed: KubernetesClusterAiAccessStatus | null =
          await KubernetesClusterAiAccessService.getStatusForCluster({
            clusterId: cluster.id!,
            projectId: tenantId,
          });

        Response.sendJsonObjectResponse(req, res, {
          ok: allSucceeded,
          message: allSucceeded
            ? `OneUptime AI can run kubectl on "${cluster.name}" through ${
                getKubernetesAiAccessTargetKind(status.runner) === "ai_agent"
                  ? "the Kubernetes AI agent"
                  : `Runner "${status.runner.name}"`
              }.`
            : "kubectl could not run successfully — see the command output below.",
          results,
          status: (refreshed || status) as unknown as JSONObject,
        });
        return;
      } finally {
        await releaseClusterReservation({
          clusterId: cluster.id!,
          token: reservation,
        });
      }
    } catch (err) {
      next(err);
      return;
    }
  },
);

/*
 * How many of the cluster's newest kubectl jobs the logs read to find the
 * AI runs and suggestions that ran commands on it. Each AI run runs at most
 * a handful, so this reaches well past the newest 25 of either.
 */
const LOGS_JOB_SCAN_LIMIT: number = 500;

// How many incidents and alerts linked to the cluster the logs read.
const LOGS_LINKED_SUBJECT_LIMIT: number = 200;

// What the logs' merge reads off every row it unions.
interface BaseRow {
  id?: ObjectID | null | undefined;
  createdAt?: Date | undefined;
}

function toIsoString(date: Date | undefined): string | undefined {
  return date ? OneUptimeDate.toString(date) : undefined;
}

function newestFirst<T extends { createdAt?: Date | undefined }>(
  rows: Array<T>,
): Array<T> {
  return rows.sort((a: T, b: T): number => {
    return (
      (b.createdAt ? new Date(b.createdAt).getTime() : 0) -
      (a.createdAt ? new Date(a.createdAt).getTime() : 0)
    );
  });
}

// The union of several newest-first reads: one row per id, newest first.
function mergeNewest<T extends BaseRow>(
  groups: Array<Array<T>>,
  limit?: number | undefined,
): Array<T> {
  const byId: Map<string, T> = new Map<string, T>();

  for (const rows of groups) {
    for (const row of rows) {
      const id: string | undefined = row.id?.toString();

      if (id && !byId.has(id)) {
        byId.set(id, row);
      }
    }
  }

  return newestFirst(Array.from(byId.values())).slice(0, limit);
}

/*
 * Everything OneUptime AI did on one cluster, newest first, as summaries
 * (KubernetesClusterAiLogs). The caller has already been checked for read
 * access to the cluster (findAccessibleCluster), which is a wider audience
 * than the incidents, alerts, AI runs and suggestions summarised here, so
 * what is said about THOSE follows the caller's own read access to them,
 * exactly as on a resource's AI page (ResourceAiAccessAPI
 * .getResourceAiLogs):
 *
 * - incidents and alerts are read under the caller's props (tenant, labels,
 *   private incidents), both to find the ones linked to the cluster and to
 *   name a run's subject; an investigation whose incident or alert the
 *   caller cannot read is left out altogether;
 * - an investigation's TL;DR and its report's summary are shown with its
 *   readable incident or alert - their own AI investigation panel shows the
 *   whole analysis to anyone who may read the subject - and, for a run with
 *   neither, only to a caller who may read AIRun's TL;DR;
 * - a fix's rationale is read under the caller's props, so only a caller who
 *   may read that AutoRemediationSuggestion (its ACL and its incident's or
 *   alert's privacy) gets it.
 *
 * The rest - which AI runs and suggestions touched the cluster, their status
 * and dates, the command counts - is about the cluster itself and is read as
 * root: AI runs, suggestions and Runner jobs have narrower read ACLs of
 * their own (an investigation run is private to its author), so reading
 * them under the caller's props would empty the page for exactly the people
 * it is for. Nothing here returns kubectl output, prompts or command plans.
 *
 * - investigations: AI investigations that ran kubectl on this cluster
 *   (their RunnerJob rows name it), UNION investigations of incidents and
 *   alerts linked to it — which also covers one whose cluster access was
 *   not set up, so it never ran kubectl. Newest first, at most
 *   KUBERNETES_CLUSTER_AI_LOGS_LIMIT.
 * - fixes: suggestions the cluster's Fixes setting produced (their
 *   kubernetesClusterId), UNION any suggestion whose kubectl ran on this
 *   cluster (a rule's round, too). Newest first, same limit.
 * - commandCounts: kubectl commands in the last
 *   KUBERNETES_CLUSTER_AI_LOGS_COMMAND_WINDOW_IN_DAYS days. The AI agent
 *   page's connection tests have no AI run behind them and are not counted,
 *   the way the project's investigation brake leaves them out.
 * - hiddenCommandCount: how many of the kubectl commands the page's list
 *   reads - under the caller's props, through the Runner job API - the
 *   caller may not read: another person's AI chat's, or one about a
 *   private incident or alert they don't see (#9155). Counted as root and
 *   as the caller, so only the number leaves. Absent for a caller who may
 *   not read Runner jobs at all, whom the page tells so on its own.
 */
export async function getClusterAiLogs(data: {
  projectId: ObjectID;
  clusterId: ObjectID;
  // The caller's own (tenant-pinned) props.
  props: DatabaseCommonInteractionProps;
}): Promise<KubernetesClusterAiLogs> {
  const { projectId, clusterId, props } = data;
  const limit: number = KUBERNETES_CLUSTER_AI_LOGS_LIMIT;

  const jobs: Array<RunnerJob> = await RunnerJobService.findBy({
    query: {
      projectId,
      kubernetesClusterId: clusterId,
      stepType: RunbookStepType.Kubectl,
    },
    select: { _id: true, aiRunId: true, autoRemediationSuggestionId: true },
    sort: { createdAt: SortOrder.Descending },
    limit: LOGS_JOB_SCAN_LIMIT,
    skip: 0,
    props: { isRoot: true },
  });

  const runIdsFromJobs: Map<string, ObjectID> = new Map<string, ObjectID>();
  const suggestionIdsFromJobs: Map<string, ObjectID> = new Map<
    string,
    ObjectID
  >();

  for (const job of jobs) {
    if (job.aiRunId) {
      runIdsFromJobs.set(job.aiRunId.toString(), job.aiRunId);
    }

    if (job.autoRemediationSuggestionId) {
      suggestionIdsFromJobs.set(
        job.autoRemediationSuggestionId.toString(),
        job.autoRemediationSuggestionId,
      );
    }
  }

  // Only the incidents and alerts the caller may read (see above).
  const [linkedIncidents, linkedAlerts]: [Array<Incident>, Array<Alert>] =
    await Promise.all([
      readIfPermitted<Incident>(() => {
        return IncidentService.findBy({
          query: {
            projectId,
            kubernetesClusters: QueryHelper.inRelationArray([clusterId]),
          },
          select: { _id: true },
          sort: { createdAt: SortOrder.Descending },
          limit: LOGS_LINKED_SUBJECT_LIMIT,
          skip: 0,
          props,
        });
      }),
      readIfPermitted<Alert>(() => {
        return AlertService.findBy({
          query: {
            projectId,
            kubernetesClusters: QueryHelper.inRelationArray([clusterId]),
          },
          select: { _id: true },
          sort: { createdAt: SortOrder.Descending },
          limit: LOGS_LINKED_SUBJECT_LIMIT,
          skip: 0,
          props,
        });
      }),
    ]);

  const investigations: Array<KubernetesClusterAiLogInvestigation> =
    await getLogInvestigations({
      projectId,
      props,
      runIds: Array.from(runIdsFromJobs.values()),
      incidentIds: getIds(linkedIncidents),
      alertIds: getIds(linkedAlerts),
      limit,
    });

  const fixes: Array<KubernetesClusterAiLogFix> = await getLogFixes({
    projectId,
    props,
    clusterId,
    suggestionIds: Array.from(suggestionIdsFromJobs.values()),
    limit,
  });

  const since: Date = OneUptimeDate.getSomeDaysAgo(
    KUBERNETES_CLUSTER_AI_LOGS_COMMAND_WINDOW_IN_DAYS,
  );

  const countCommands: (
    query: Record<string, unknown>,
  ) => Promise<number> = async (
    query: Record<string, unknown>,
  ): Promise<number> => {
    return (
      await RunnerJobService.countBy({
        query: {
          ...query,
          projectId,
          kubernetesClusterId: clusterId,
          stepType: RunbookStepType.Kubectl,
          createdAt: QueryHelper.greaterThan(since),
        } as never,
        props: { isRoot: true },
      })
    ).toNumber();
  };

  const [investigationCommands, remediationCommands, hiddenCommandCount]: [
    number,
    number,
    number | null,
  ] = await Promise.all([
    countCommands({
      origin: RunnerJobOrigin.AiInvestigation,
      // Connection tests have no AI run; every investigation command does.
      aiRunId: QueryHelper.notNull(),
    }),
    countCommands({ origin: RunnerJobOrigin.AiRemediation }),
    // What the page's list of kubectl commands reads, as the caller (see above).
    RunnerJobService.countJobsHiddenFrom({
      query: {
        projectId,
        kubernetesClusterId: clusterId,
        stepType: RunbookStepType.Kubectl,
      },
      props,
    }),
  ]);

  return {
    clusterId: clusterId.toString(),
    investigations,
    fixes,
    commandCounts: {
      investigation: investigationCommands,
      remediation: remediationCommands,
    },
    ...(hiddenCommandCount === null ? {} : { hiddenCommandCount }),
  };
}

function getIds(
  rows: Array<{ id?: ObjectID | null | undefined }>,
): Array<ObjectID> {
  return rows
    .map((row: { id?: ObjectID | null | undefined }): ObjectID | undefined => {
      return row.id || undefined;
    })
    .filter((id: ObjectID | undefined): id is ObjectID => {
      return Boolean(id);
    });
}

const LOG_RUN_SELECT: Record<string, boolean> = {
  _id: true,
  status: true,
  analysisTldr: true,
  createdAt: true,
  completedAt: true,
  triggeredByIncidentId: true,
  triggeredByAlertId: true,
};

/*
 * Who may read the TL;DR of a run that has no incident or alert to decide
 * it: the people who may read that column of AIRun.
 */
function getSubjectlessRunTldrReadPermissions(): Array<Permission> {
  return new AIRun().getColumnAccessControlFor("analysisTldr")?.read || [];
}

async function getLogInvestigations(data: {
  projectId: ObjectID;
  props: DatabaseCommonInteractionProps;
  runIds: Array<ObjectID>;
  incidentIds: Array<ObjectID>;
  alertIds: Array<ObjectID>;
  limit: number;
}): Promise<Array<KubernetesClusterAiLogInvestigation>> {
  const reads: Array<Promise<Array<AIRun>>> = [];

  const readRuns: (query: Record<string, unknown>) => Promise<Array<AIRun>> = (
    query: Record<string, unknown>,
  ): Promise<Array<AIRun>> => {
    return AIRunService.findBy({
      query: {
        ...query,
        projectId: data.projectId,
        runType: AIRunType.Investigation,
      } as never,
      select: LOG_RUN_SELECT,
      sort: { createdAt: SortOrder.Descending },
      limit: data.limit,
      skip: 0,
      props: { isRoot: true },
    });
  };

  if (data.runIds.length > 0) {
    reads.push(readRuns({ _id: QueryHelper.any(data.runIds) }));
  }

  if (data.incidentIds.length > 0) {
    reads.push(
      readRuns({ triggeredByIncidentId: QueryHelper.any(data.incidentIds) }),
    );
  }

  if (data.alertIds.length > 0) {
    reads.push(
      readRuns({ triggeredByAlertId: QueryHelper.any(data.alertIds) }),
    );
  }

  if (reads.length === 0) {
    return [];
  }

  // Every candidate, newest first: the limit applies after the subject check.
  const candidates: Array<AIRun> = mergeNewest(await Promise.all(reads));

  const incidentIds: Array<ObjectID> = getUniqueIds(
    candidates.map((run: AIRun): ObjectID | undefined => {
      return run.triggeredByIncidentId;
    }),
  );
  const alertIds: Array<ObjectID> = getUniqueIds(
    candidates.map((run: AIRun): ObjectID | undefined => {
      return run.triggeredByAlertId;
    }),
  );

  /*
   * The subjects under the CALLER's props: tenant, labels and private
   * incidents apply exactly as on a CRUD read, and a role that may not read
   * incidents (or alerts) at all reads none.
   */
  const [incidents, alerts]: [Array<Incident>, Array<Alert>] =
    await Promise.all([
      incidentIds.length > 0
        ? readIfPermitted<Incident>(() => {
            return IncidentService.findBy({
              query: {
                projectId: data.projectId,
                _id: QueryHelper.any(incidentIds),
              },
              select: { _id: true, title: true, incidentNumber: true },
              limit: incidentIds.length,
              skip: 0,
              props: data.props,
            });
          })
        : Promise.resolve([]),
      alertIds.length > 0
        ? readIfPermitted<Alert>(() => {
            return AlertService.findBy({
              query: {
                projectId: data.projectId,
                _id: QueryHelper.any(alertIds),
              },
              select: { _id: true, title: true },
              limit: alertIds.length,
              skip: 0,
              props: data.props,
            });
          })
        : Promise.resolve([]),
    ]);

  const incidentsById: Map<string, Incident> = new Map<string, Incident>(
    incidents.map((incident: Incident): [string, Incident] => {
      return [incident.id?.toString() || "", incident];
    }),
  );
  const alertsById: Map<string, Alert> = new Map<string, Alert>(
    alerts.map((alert: Alert): [string, Alert] => {
      return [alert.id?.toString() || "", alert];
    }),
  );

  // A run whose incident or alert the caller cannot read is left out.
  const runs: Array<AIRun> = candidates
    .filter((run: AIRun): boolean => {
      if (
        run.triggeredByIncidentId &&
        !incidentsById.has(run.triggeredByIncidentId.toString())
      ) {
        return false;
      }

      if (
        run.triggeredByAlertId &&
        !alertsById.has(run.triggeredByAlertId.toString())
      ) {
        return false;
      }

      return true;
    })
    .slice(0, data.limit);

  /*
   * A block row for any of these is a denial even when a grant is present,
   * labelled or not: the run has no record whose labels it could be held to.
   */
  const mayReadSubjectlessTldr: boolean =
    Boolean(data.props.isRoot || data.props.isMasterAdmin) ||
    CallerPermission.holdsAnyOf(
      data.props,
      getSubjectlessRunTldrReadPermissions(),
      { projectId: data.projectId, labelledBlocksRefuse: true },
    );

  /*
   * A completed run without a TL;DR still published a report on its
   * incident or alert, and its own Summary stands in
   * (InvestigationReportSummary): the page never says "No summary was
   * recorded." about a run that has one. Only runs with a subject have a
   * report, and every such run left here has a subject the caller may read.
   */
  const reportSummaries: Map<string, string> =
    await InvestigationReportSummary.getForRuns({
      projectId: data.projectId,
      runs: InvestigationReportSummary.getRunsWithoutTldr(runs),
    });

  return runs.map((run: AIRun): KubernetesClusterAiLogInvestigation => {
    const incident: Incident | undefined = run.triggeredByIncidentId
      ? incidentsById.get(run.triggeredByIncidentId.toString())
      : undefined;
    const alert: Alert | undefined = run.triggeredByAlertId
      ? alertsById.get(run.triggeredByAlertId.toString())
      : undefined;

    /*
     * Every run left here with a subject has a subject the caller may read,
     * and the subject's own AI panel shows its analysis to them.
     */
    const mayReadTldr: boolean =
      Boolean(run.triggeredByIncidentId || run.triggeredByAlertId) ||
      mayReadSubjectlessTldr;

    return {
      aiRunId: run.id!.toString(),
      status: run.status,
      analysisTldr: mayReadTldr ? run.analysisTldr || undefined : undefined,
      reportSummary: mayReadTldr
        ? reportSummaries.get(run.id!.toString())
        : undefined,
      createdAt: toIsoString(run.createdAt),
      completedAt: toIsoString(run.completedAt),
      incident: run.triggeredByIncidentId
        ? {
            id: run.triggeredByIncidentId.toString(),
            title: incident?.title,
            number: incident?.incidentNumber,
          }
        : undefined,
      alert: run.triggeredByAlertId
        ? {
            id: run.triggeredByAlertId.toString(),
            title: alert?.title,
          }
        : undefined,
    };
  });
}

function getUniqueIds(ids: Array<ObjectID | undefined>): Array<ObjectID> {
  const byId: Map<string, ObjectID> = new Map<string, ObjectID>();

  for (const id of ids) {
    if (id) {
      byId.set(id.toString(), id);
    }
  }

  return Array.from(byId.values());
}

/*
 * A read made under the caller's own props, which the permission layer
 * refuses outright for a role that cannot read the table at all (a
 * ReadKubernetesCluster-only role reading Incident): that caller gets
 * nothing from it, the same as a caller whose labels or private-incident
 * membership leave no row readable.
 */
async function readIfPermitted<T>(
  read: () => Promise<Array<T>>,
): Promise<Array<T>> {
  try {
    return await read();
  } catch (error) {
    if (error instanceof NotAuthorizedException) {
      return [];
    }

    throw error;
  }
}

/*
 * Read as root, so never the rationale: that is read under the caller's
 * props (getLogFixes).
 */
const LOG_FIX_SELECT: Record<string, boolean> = {
  _id: true,
  status: true,
  executionMode: true,
  suggestionType: true,
  createdAt: true,
  approvedAt: true,
  // A fix that waits for its second approval says so (getWaitingFirstApprovedAt).
  firstApprovedAt: true,
  incidentId: true,
  alertId: true,
};

async function getLogFixes(data: {
  projectId: ObjectID;
  props: DatabaseCommonInteractionProps;
  clusterId: ObjectID;
  suggestionIds: Array<ObjectID>;
  limit: number;
}): Promise<Array<KubernetesClusterAiLogFix>> {
  const readSuggestions: (
    query: Record<string, unknown>,
  ) => Promise<Array<AutoRemediationSuggestion>> = (
    query: Record<string, unknown>,
  ): Promise<Array<AutoRemediationSuggestion>> => {
    return AutoRemediationSuggestionService.findBy({
      query: { ...query, projectId: data.projectId } as never,
      select: LOG_FIX_SELECT,
      sort: { createdAt: SortOrder.Descending },
      limit: data.limit,
      skip: 0,
      props: { isRoot: true },
    });
  };

  const reads: Array<Promise<Array<AutoRemediationSuggestion>>> = [
    readSuggestions({ kubernetesClusterId: data.clusterId }),
  ];

  if (data.suggestionIds.length > 0) {
    reads.push(readSuggestions({ _id: QueryHelper.any(data.suggestionIds) }));
  }

  const suggestions: Array<AutoRemediationSuggestion> = mergeNewest(
    await Promise.all(reads),
    data.limit,
  );
  const ids: Array<ObjectID> = getIds(suggestions);

  /*
   * The rationale quotes the AI's analysis of the incident or alert, so it
   * is read under the CALLER's props: the suggestion's read ACL and its
   * subject's privacy decide it, as on a CRUD read.
   */
  const readable: Array<AutoRemediationSuggestion> =
    ids.length > 0
      ? await readIfPermitted<AutoRemediationSuggestion>(() => {
          return AutoRemediationSuggestionService.findBy({
            query: {
              projectId: data.projectId,
              _id: QueryHelper.any(ids),
            } as never,
            select: { _id: true, rationaleMarkdown: true },
            limit: ids.length,
            skip: 0,
            props: data.props,
          });
        })
      : [];

  const rationaleById: Map<string, string> = new Map<string, string>();

  for (const suggestion of readable) {
    if (suggestion.id && suggestion.rationaleMarkdown) {
      rationaleById.set(suggestion.id.toString(), suggestion.rationaleMarkdown);
    }
  }

  return suggestions.map(
    (suggestion: AutoRemediationSuggestion): KubernetesClusterAiLogFix => {
      const rationale: string | undefined = rationaleById.get(
        suggestion.id!.toString(),
      );

      return {
        id: suggestion.id!.toString(),
        status: suggestion.status,
        executionMode: suggestion.executionMode,
        suggestionType: suggestion.suggestionType,
        rationale: rationale
          ? rationale.slice(0, KUBERNETES_CLUSTER_AI_LOGS_RATIONALE_MAX_LENGTH)
          : undefined,
        createdAt: toIsoString(suggestion.createdAt),
        approvedAt: toIsoString(suggestion.approvedAt),
        firstApprovedAt: toIsoString(getWaitingFirstApprovedAt(suggestion)),
        incidentId: suggestion.incidentId?.toString(),
        alertId: suggestion.alertId?.toString(),
      };
    },
  );
}

router.post(
  "/kubernetes-cluster/ai-access/reset-agent",
  UserMiddleware.getUserMiddleware,
  ServerProductRoutes.refuseWhileOff(ProductKey.Kubernetes),
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps = await getLoggedInProps(req);
      const tenantId: ObjectID = CommonAPI.assertTenantScoped(props);

      const cluster: KubernetesCluster = await findAccessibleCluster({
        req,
        props,
        tenantId,
      });

      assertCanResetAiAgent(props, tenantId);

      await assertCanChangeClusterToResetAgent({
        props,
        projectId: tenantId,
        cluster,
      });

      const agent: KubernetesAiAgent | null =
        await KubernetesAiAgentService.findForCluster({
          projectId: tenantId,
          kubernetesClusterId: cluster.id!,
        });

      if (!agent) {
        throw new BadDataException(
          "This cluster has no Kubernetes AI agent to reset.",
        );
      }

      // Recorded on the cluster's Audit Logs as theirs.
      await KubernetesAiAgentService.resetAgent({
        projectId: tenantId,
        kubernetesClusterId: cluster.id!,
        props: props,
      });

      const status: KubernetesClusterAiAccessStatus | null =
        await KubernetesClusterAiAccessService.getStatusForCluster({
          clusterId: cluster.id!,
          projectId: tenantId,
        });

      Response.sendJsonObjectResponse(req, res, {
        ok: true,
        message:
          "The Kubernetes AI agent was reset. It reconnects on its own within a few minutes.",
        ...(status
          ? {
              status: status as unknown as JSONObject,
            }
          : {}),
      });
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

router.post(
  KUBERNETES_CLUSTER_AI_ACCESS_LOGS_PATH,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps = await getLoggedInProps(req);
      const tenantId: ObjectID = CommonAPI.assertTenantScoped(props);

      const cluster: KubernetesCluster = await findAccessibleCluster({
        req,
        props,
        tenantId,
      });

      const logs: KubernetesClusterAiLogs = await getClusterAiLogs({
        projectId: tenantId,
        clusterId: cluster.id!,
        props,
      });

      Response.sendJsonObjectResponse(req, res, logs as unknown as JSONObject);
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

/*
 * How the AI Insights reader finds a cluster's activity: its kubectl jobs,
 * the incidents and alerts linked through kubernetesClusters, the rounds
 * its Fixes setting produced, and the labels that name the cluster itself
 * (every subject here carries them, so they are never a hotspot).
 */
export function getClusterAiActivityInsightsScope(data: {
  projectId: ObjectID;
  props: DatabaseCommonInteractionProps;
  cluster: KubernetesCluster;
}): AiActivityInsightsScope {
  return {
    projectId: data.projectId,
    props: data.props,
    scopeId: data.cluster.id!,
    commandJobQuery: {
      kubernetesClusterId: data.cluster.id!,
      stepType: RunbookStepType.Kubectl,
    },
    subjectRelation: "kubernetesClusters",
    ownFixQuery: { kubernetesClusterId: data.cluster.id! },
    scopeLabelKeys: [
      ...KubernetesClusterIdLabelKeys,
      ...KubernetesClusterNameLabelKeys,
    ],
    scopeNames: data.cluster.name ? [data.cluster.name] : [],
  };
}

router.post(
  KUBERNETES_CLUSTER_AI_ACCESS_INSIGHTS_PATH,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps = await getLoggedInProps(req);
      const tenantId: ObjectID = CommonAPI.assertTenantScoped(props);

      const cluster: KubernetesCluster = await findAccessibleCluster({
        req,
        props,
        tenantId,
      });

      const insights: AiActivityInsights = await AiActivityInsightsReader.read(
        getClusterAiActivityInsightsScope({
          projectId: tenantId,
          props,
          cluster,
        }),
      );

      Response.sendJsonObjectResponse(
        req,
        res,
        insights as unknown as JSONObject,
      );
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

export default router;
