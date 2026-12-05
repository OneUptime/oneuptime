import JobDictionary from "../../Utils/JobDictionary";
import { QueueJob } from "Common/Server/Infrastructure/Queue";
import SecurityBlocklistJobs, {
  SECURITY_BLOCKLIST_RECONCILE_JOB,
} from "Common/Server/Utils/SecurityBlocklist/SecurityBlocklistJobs";
import SecurityBlocklistReconciler from "Common/Server/Utils/SecurityBlocklist/SecurityBlocklistReconciler";
import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";

/*
 * One project's blocklist reconciled (#10338), queued when something about
 * it changes and by the every-minute pass (SecurityBlocklistJobs). Each
 * destination is reconciled under its own lock, so a job that arrives twice
 * writes each destination once at a time, and a destination that fails says
 * so on its blocks and is tried again later.
 *
 * A pass of what is due when the job asks for one (onlyDue: the
 * every-minute pass, a feed's fetch), unless a whole pass was asked for
 * since the project's last pass - a change whose own job the queue folded
 * into this one (#12162). A whole pass otherwise.
 */
export async function runSecurityBlocklistReconcile(
  job?: QueueJob,
): Promise<void> {
  const projectId: unknown = job?.data?.["projectId"];

  if (typeof projectId !== "string" || !ObjectID.isValidUUID(projectId)) {
    throw new BadDataException("A valid project ID is required.");
  }

  const id: ObjectID = new ObjectID(projectId);

  // Taken whatever this job asks: a whole pass answers it.
  const isWholePassAsked: boolean =
    await SecurityBlocklistJobs.takeWholePassRequest(id);

  await SecurityBlocklistReconciler.reconcileProject({
    projectId: id,
    onlyDue: job?.data?.["onlyDue"] === true && !isWholePassAsked,
  });
}

JobDictionary.setJobFunction(
  SECURITY_BLOCKLIST_RECONCILE_JOB,
  runSecurityBlocklistReconcile,
);
