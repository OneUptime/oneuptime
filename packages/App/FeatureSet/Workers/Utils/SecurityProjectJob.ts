import JobDictionary, { WorkerJobFunction } from "./JobDictionary";
import { QueueJob } from "Common/Server/Infrastructure/Queue";
import ObjectID from "Common/Types/ObjectID";
import logger from "Common/Server/Utils/Logger";
import SecurityProjectWork, {
  SECURITY_PROJECT_WORK_JOB_TIMEOUT_IN_MS,
  SecurityProjectWorkDefinition,
  SecurityProjectWorkLease,
  SecurityProjectWorkTurnsResult,
} from "Common/Server/Utils/SecurityEvent/SecurityProjectWork";

/*
 * Registers the queue jobs of a security pipeline's turns
 * (SecurityProjectWork). The cron beside it puts the projects with work due
 * in the pipeline's line and queues its turn-takers; a turn-taker takes a
 * permit of the pool, or ends at once, and runs the turns of the projects
 * in line, each under the project's lease (#12148).
 *
 * A job of the project turn's own name, which a server not yet updated
 * still queues one per project, puts its project in line.
 */
export default function registerSecurityProjectJob(
  work: SecurityProjectWorkDefinition,
  turn: (projectId: ObjectID, lease: SecurityProjectWorkLease) => Promise<void>,
): WorkerJobFunction {
  const takeTurns: WorkerJobFunction = async (): Promise<void> => {
    const result: SecurityProjectWorkTurnsResult =
      await SecurityProjectWork.runTurns(work, turn);

    if (!result.hasPermit) {
      logger.debug(
        `${work.jobName}: every permit is taken; the projects in line wait for the next minute's turn-takers.`,
      );
      return;
    }

    if (result.busy > 0) {
      logger.debug(
        `${work.jobName}: ${result.busy} project(s) in line were held by another job, and left to it.`,
      );
    }
  };

  const lineUp: WorkerJobFunction = async (job?: QueueJob): Promise<void> => {
    await SecurityProjectWork.lineUpJob(work, job);
  };

  JobDictionary.setJobFunction(
    SecurityProjectWork.turnsJobNameOf(work),
    takeTurns,
  );
  JobDictionary.setTimeoutInMs(
    SecurityProjectWork.turnsJobNameOf(work),
    SECURITY_PROJECT_WORK_JOB_TIMEOUT_IN_MS,
  );
  JobDictionary.setJobFunction(work.jobName, lineUp);

  return takeTurns;
}
