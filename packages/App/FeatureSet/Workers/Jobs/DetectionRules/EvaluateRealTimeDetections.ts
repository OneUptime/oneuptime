import JobDictionary from "../../Utils/JobDictionary";
import { QueueJob } from "Common/Server/Infrastructure/Queue";
import BadDataException from "Common/Types/Exception/BadDataException";
import {
  REAL_TIME_DETECTION_JOB,
  RealTimeJobData,
} from "Common/Server/Utils/SecurityEvent/RealTime/RealTimeJobs";
import RealTimeDetectionJob, {
  readRealTimeJobData,
} from "Common/Server/Utils/SecurityEvent/RealTime/RealTimeDetectionJob";

/*
 * The confirmation of the events one write handed a project's real-time
 * detection rules, queued by every path that writes security events when a
 * rule's screen let some of them through (RealTimeDetections.screen): one
 * count of whether they can be read, then each rule's own query, restricted
 * to its events (#12268). A handover names a rule and a window instead. A
 * job that names no project, nor any rule, is refused.
 */
export async function evaluateRealTimeDetection(job?: QueueJob): Promise<void> {
  const data: RealTimeJobData | null = readRealTimeJobData(job?.data);

  if (!data) {
    throw new BadDataException(
      "A real-time detection job needs a project, and the rules its events are for.",
    );
  }

  await RealTimeDetectionJob.evaluate(data);
}

JobDictionary.setJobFunction(
  REAL_TIME_DETECTION_JOB,
  evaluateRealTimeDetection,
);
// A count, and each rule's query over a few hundred events: a rule that counts, a dozen windows at most.
JobDictionary.setTimeoutInMs(REAL_TIME_DETECTION_JOB, 5 * 60 * 1000);
