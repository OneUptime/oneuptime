import QueueWorker from "../../Infrastructure/QueueWorker";
import WorkerQueues from "../../Infrastructure/WorkerQueues";
import { getServerInstallKind } from "../ServerSetup/ServerInstallKind";
import Dictionary from "../../../Types/Dictionary";
import { InstallationHealthQueueWorkers } from "../../../Types/InstallationHealth/QueueWorkersHealth";

/*
 * WHO WORKS THE QUEUES ON THIS INSTALL, as the server that answers sees it
 * (#12927): how it was installed, the queues it built a worker for itself,
 * the worker pods' deployment on Kubernetes, the critical queues its
 * WORKER_QUEUES leaves to critical workers and their deployment (#12914),
 * and whether the workers hand telemetry to telemetry writers. OneUptime
 * Health words each queue finding's fix by it (QueueWorkersHealth).
 */

/*
 * The Helm release's name, from this pod's own deployment
 * (K8S_DEPLOYMENT_NAME): "<release>-app", "<release>-worker", or
 * "<release>-critical-worker" (#12914). Null when it cannot be told.
 */
const getReleaseName: (env: Dictionary<string | undefined>) => string | null = (
  env: Dictionary<string | undefined>,
): string | null => {
  const deployment: string = (env["K8S_DEPLOYMENT_NAME"] || "").trim();
  // The longest first: "-critical-worker" also ends in "-worker".
  const suffixes: Array<string> = ["-critical-worker", "-app", "-worker"];

  for (const suffix of suffixes) {
    if (deployment.length > suffix.length && deployment.endsWith(suffix)) {
      return deployment.slice(0, -suffix.length);
    }
  }

  return null;
};

/*
 * The Helm chart's worker deployment, from this pod's own deployment
 * (K8S_DEPLOYMENT_NAME, "<release>-app"): "<release>-worker". Null when
 * it cannot be told.
 */
export const getWorkerDeploymentName: (
  env: Dictionary<string | undefined>,
) => string | null = (env: Dictionary<string | undefined>): string | null => {
  const release: string | null = getReleaseName(env);

  return release === null ? null : `${release}-worker`;
};

/*
 * The Helm chart's critical worker deployment (#12914), likewise:
 * "<release>-critical-worker". Null when it cannot be told.
 */
export const getCriticalWorkerDeploymentName: (
  env: Dictionary<string | undefined>,
) => string | null = (env: Dictionary<string | undefined>): string | null => {
  const release: string | null = getReleaseName(env);

  return release === null ? null : `${release}-critical-worker`;
};

export const readQueueWorkersContext: (
  env?: Dictionary<string | undefined>,
) => InstallationHealthQueueWorkers = (
  env: Dictionary<string | undefined> = process.env,
): InstallationHealthQueueWorkers => {
  return {
    installKind: getServerInstallKind(env),
    queuesWorkedHere: QueueWorker.getQueuesWorkedHere(),
    workerDeployment: getWorkerDeploymentName(env),
    criticalWorkerQueues: WorkerQueues.getCriticalWorkerQueues(env),
    criticalWorkerDeployment: getCriticalWorkerDeploymentName(env),
    // As TelemetryWriterClient reads it: forwarding is on while the URL is set.
    hasTelemetryWriters: Boolean((env["TELEMETRY_WRITER_URL"] || "").trim()),
  };
};
