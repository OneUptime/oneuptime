import { QueueJob } from "../../Infrastructure/Queue";
import AlertService from "../../Services/AlertService";
import IncidentService from "../../Services/IncidentService";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import logger, { LogAttributes } from "../Logger";
import WorkspaceCreatedMessageFirst from "../Workspace/WorkspaceCreatedMessageFirst";
import CreatedFollowUpSteps, {
  CreatedFollowUpProgress,
} from "./CreatedFollowUpSteps";
import {
  CreatedRecordType,
  RECORD_CREATED_FOLLOW_UP_JOB,
  RecordCreatedFollowUpStage,
} from "./RecordCreatedFollowUp";

/*
 * RUNS A NEW RECORD'S FOLLOW-UP JOB (RecordCreatedFollowUp, #12323) on a
 * worker: the rest of its steps, or every step when the server that made it
 * stopped before handing them over.
 *
 * A run that throws is run again by BullMQ, after a backoff, and starts at
 * the first step not done (CreatedFollowUpSteps). When its last attempt
 * fails, the messages held behind the record's "Created" message go out
 * first, rather than once their hold runs out.
 */
export default class RecordCreatedFollowUpRun {
  public static async run(job: QueueJob): Promise<void> {
    const data: JSONObject = (job.data || {}) as JSONObject;
    const recordType: unknown = data["recordType"];
    const recordIdText: unknown = data["recordId"];

    if (
      (recordType !== CreatedRecordType.Incident &&
        recordType !== CreatedRecordType.Alert) ||
      typeof recordIdText !== "string" ||
      !recordIdText
    ) {
      logger.warn(
        `${RECORD_CREATED_FOLLOW_UP_JOB}: a job that does not say which incident or alert it is for was dropped.`,
      );
      return;
    }

    const recordId: ObjectID = new ObjectID(recordIdText);
    const context: JSONObject =
      data["context"] && typeof data["context"] === "object"
        ? (data["context"] as JSONObject)
        : {};
    const isTakeOver: boolean =
      data["stage"] !== RecordCreatedFollowUpStage.Rest;
    const logAttributes: LogAttributes = {
      projectId:
        typeof data["projectId"] === "string" ? data["projectId"] : undefined,
      [recordType === CreatedRecordType.Incident ? "incidentId" : "alertId"]:
        recordIdText,
    };

    const steps: CreatedFollowUpSteps = new CreatedFollowUpSteps({
      progress: job.progress,
      save: async (progress: CreatedFollowUpProgress): Promise<void> => {
        await job.updateProgress(progress);
      },
      logAttributes: logAttributes,
    });

    try {
      if (recordType === CreatedRecordType.Incident) {
        await IncidentService.runCreatedFollowUpJob({
          incidentId: recordId,
          context: context,
          isTakeOver: isTakeOver,
          steps: steps,
        });
      } else {
        await AlertService.runCreatedFollowUpJob({
          alertId: recordId,
          context: context,
          isTakeOver: isTakeOver,
          steps: steps,
        });
      }
    } catch (err) {
      logger.error(
        `${RECORD_CREATED_FOLLOW_UP_JOB}: a run of a new ${recordType.toLowerCase()}'s follow-up job failed${this.isFinalAttempt(job) ? ", for the last time" : ", and is run again later"}: ${err}`,
        logAttributes,
      );

      if (this.isFinalAttempt(job)) {
        // Never throws.
        await WorkspaceCreatedMessageFirst.postHeld(
          recordType === CreatedRecordType.Incident
            ? { incidentId: recordId }
            : { alertId: recordId },
        );
      }

      throw err;
    }
  }

  /*
   * Whether this run of the job is its last: BullMQ fails it for good if
   * this one throws (attemptsMade counts the attempts that failed before).
   */
  public static isFinalAttempt(job: QueueJob): boolean {
    const attempts: number = Number(job.opts?.attempts) || 1;
    const failedBefore: number = Number(job.attemptsMade) || 0;

    return failedBefore + 1 >= attempts;
  }
}
