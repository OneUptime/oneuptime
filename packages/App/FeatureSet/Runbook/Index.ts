import RunbookAPI from "./API/Runbook";
import RunbookWebhookAPI from "./API/RunbookWebhook";
import KubernetesAiAgentIngressAPI from "./API/KubernetesAiAgentIngress";
import ResourceAiAgentIngressAPI from "./API/ResourceAiAgentIngress";
import RunnerIngressAPI from "./API/RunnerIngress";
import QueueRunbook from "./Services/QueueRunbook";
import RunRunbook from "./Services/RunRunbook";
import ObjectID from "Common/Types/ObjectID";
import { QueueJob, QueueName } from "Common/Server/Infrastructure/Queue";
import QueueWorker from "Common/Server/Infrastructure/QueueWorker";
import { DisableQueueWorkers } from "Common/Server/EnvironmentConfig";
import RunbookRuleEngineService from "Common/Server/Services/RunbookRuleEngineService";
import { Service as RunnerJobServiceClass } from "Common/Server/Services/RunnerJobService";
import FeatureSet from "Common/Server/Types/FeatureSet";
import Express, {
  ExpressApplication,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import { JSONObject } from "Common/Types/JSON";
import OldestKeyMap from "Common/Utils/OldestKeyMap";
import logger from "Common/Server/Utils/Logger";

const APP_NAME: string = "runbook";
const RUNBOOK_CONCURRENCY: number = (() => {
  const parsed: number = parseInt(process.env["RUNBOOK_CONCURRENCY"] || "", 10);
  return !isNaN(parsed) && parsed > 0 ? parsed : 25;
})();
/*
 * The Runner's work mount. Renamed from runbook-agent-ingest when the
 * Runbook Agent and AI Agent merged into the OneUptime Runner.
 */
const AGENT_INGRESS_PATH: string = "runner-ingest";

/*
 * The pre-merge Runbook Agent hardcoded this path, so an agent container that
 * has not been redeployed still calls it. Without this mount every heartbeat
 * and claim from one 404s: the container keeps running and logging, the
 * dashboard quietly shows the Runner Disconnected, and steps targeting it fail
 * with TimedOut — a failure mode that says nothing about its own cause.
 *
 * The credentials behind both paths are identical (same Runner row, same
 * id and key), so this is purely the URL an older container happens to know.
 * Safe to remove once the legacy-use log below has been quiet for a release.
 */
const LEGACY_AGENT_INGRESS_PATH: string = "runbook-agent-ingest";

/*
 * The Kubernetes AI agent's mount (the kubernetes-agent chart's in-cluster
 * kubectl executor). Its own path, not a sub-path of the Runner's: the agent
 * is not a Runner, and nothing that authorizes a Runner request applies to
 * it. nginx routes it explicitly (default.conf.template), like the Runner's.
 */
const KUBERNETES_AI_AGENT_INGRESS_PATH: string = "kubernetes-ai-agent-ingest";

/*
 * The resource AI agents' mount (the executor installed next to a Docker or
 * Podman host's, a Docker Swarm, Proxmox or Ceph cluster's, a vCenter's, a
 * database server's or a host's telemetry collector). Its own path, like the
 * Kubernetes AI agent's: it is not a Runner, and nothing that authorizes a
 * Runner request applies to it. Must equal RESOURCE_AI_AGENT_INGEST_PATH
 * (Types/ResourceAiAgent/ResourceAiAccess.ts, what the agent calls); nginx
 * routes it explicitly (default.conf.template).
 */
const RESOURCE_AI_AGENT_INGRESS_PATH: string = "resource-ai-agent-ingest";

/*
 * An old agent polls every few seconds, so logging every request would bury
 * the signal it carries. One line per agent per process is enough to answer
 * "is anyone still on the old path, and who".
 */
const MAX_LEGACY_AGENTS_SEEN: number = 1_000;
const legacyAgentsSeen: OldestKeyMap<string, true> = new OldestKeyMap<
  string,
  true
>();

const RunbookFeatureSet: FeatureSet = {
  init: async (): Promise<void> => {
    try {
      const app: ExpressApplication = Express.getExpressApp();

      app.use(`/${APP_NAME}`, new RunbookAPI().router);
      // A runbook's webhook URL, and where its Triggers page reads the key.
      app.use(`/${APP_NAME}`, new RunbookWebhookAPI().router);
      app.use(`/${AGENT_INGRESS_PATH}`, new RunnerIngressAPI().router);
      app.use(
        `/${KUBERNETES_AI_AGENT_INGRESS_PATH}`,
        new KubernetesAiAgentIngressAPI().router,
      );
      app.use(
        `/${RESOURCE_AI_AGENT_INGRESS_PATH}`,
        new ResourceAiAgentIngressAPI().router,
      );

      /*
       * Same router, older URL — see LEGACY_AGENT_INGRESS_PATH. The agent id
       * is read straight off the unauthenticated request purely to name the
       * agent in the log; authorization happens inside the router exactly as
       * it does on the current path.
       */
      app.use(
        `/${LEGACY_AGENT_INGRESS_PATH}`,
        (
          req: ExpressRequest,
          _res: ExpressResponse,
          next: NextFunction,
        ): void => {
          const body: JSONObject = (req.body as JSONObject) || {};
          const agentId: string = String(
            body["agentId"] || req.headers["x-agent-id"] || "unknown",
          );

          if (!legacyAgentsSeen.has(agentId)) {
            if (legacyAgentsSeen.size >= MAX_LEGACY_AGENTS_SEEN) {
              const oldest: string | undefined = legacyAgentsSeen.oldestKey();
              if (oldest !== undefined) {
                legacyAgentsSeen.delete(oldest);
              }
            }
            legacyAgentsSeen.set(agentId, true);
            logger.warn(
              `Runbook Agent ${agentId} is calling the pre-merge /${LEGACY_AGENT_INGRESS_PATH} endpoint. It still works, but that agent is running the retired oneuptime/runbook-agent image — redeploy it as oneuptime/runner with ONEUPTIME_RUNNER_ID and ONEUPTIME_RUNNER_KEY (its id and key are unchanged).`,
            );
          }

          next();
        },
        new RunnerIngressAPI().router,
      );

      // Hand the engine a queue enqueuer so rule-triggered runs actually start.
      RunbookRuleEngineService.registerExecutionEnqueuer(
        async (data: { runbookExecutionId: ObjectID }) => {
          await QueueRunbook.addExecutionToQueue(data);
        },
      );

      /*
       * A run parks while its step's job waits on a Runner (#12161): the
       * job's result, which a Runner sends here in every role, queues the
       * run again.
       */
      RunnerJobServiceClass.registerRunbookStepJobFinishedListener(
        async (data: { runbookExecutionId: ObjectID }) => {
          await QueueRunbook.addExecutionToQueue(data);
        },
      );

      /*
       * Job process. Skipped in the "api" role (DISABLE_QUEUE_WORKERS=true) —
       * the dedicated worker deployment drains the Runbook queue. The
       * execution enqueuer registered above stays active so rule-triggered
       * runs still enqueue from the api role.
       */
      if (DisableQueueWorkers) {
        logger.info(
          "DISABLE_QUEUE_WORKERS=true — Runbook queue consumer not registered (api role).",
          { service: "runbook" },
        );
      } else {
        QueueWorker.getWorker(
          QueueName.Runbook,
          async (job: QueueJob) => {
            const runbookExecutionId: string = job.data[
              "runbookExecutionId"
            ] as string;
            if (!runbookExecutionId) {
              return;
            }
            await new RunRunbook().runExecution({
              runbookExecutionId: new ObjectID(runbookExecutionId),
            });
          },
          {
            concurrency: RUNBOOK_CONCURRENCY,
            drainDelay: 15,
            /*
             * A run holds its job while it runs its steps, but not while a
             * step's job waits on a Runner: it parks then (#12161). An HTTP or
             * AI step still runs here, an hour at most. BullMQ renews the lock
             * while the process is alive, so this is not a cap on job length —
             * it is how long after a Worker dies before the job is treated as
             * stalled and handed to another Worker. 120s avoids spurious stall
             * redelivery during GC/CPU spikes while still recovering a crashed
             * pod within two minutes (#11749).
             */
            lockDuration: 120_000,
            /*
             * Default is 1, which spends the execution's only recovery on the
             * first restart — a rolling deploy that bounces this pod twice
             * during an hour-long HTTP step would drop the run on the floor.
             * Three covers an ordinary deploy while still bounding a job that
             * stalls because of something about the job itself. Past that the
             * TimeoutStuckExecutions sweep fails the execution with a reason.
             */
            maxStalledCount: 3,
          },
        );
      }
    } catch (err) {
      logger.error("App Init Failed:", { service: "runbook" });
      logger.error(err, { service: "runbook" });
      throw err;
    }
  },
};

export default RunbookFeatureSet;
