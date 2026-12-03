import { QueueJob } from "../../Infrastructure/Queue";
import AlertService from "../../Services/AlertService";
import AlertStateTimelineService from "../../Services/AlertStateTimelineService";
import IncidentService from "../../Services/IncidentService";
import IncidentStateTimelineService from "../../Services/IncidentStateTimelineService";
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
import RecordStateChangeFollowUp, {
  RECORD_STATE_CHANGE_FOLLOW_UP_JOB,
} from "./RecordStateChangeFollowUp";

/*
 * RUNS A NEW RECORD'S FOLLOW-UP JOB (RecordCreatedFollowUp, #12323) on a
 * worker: the rest of its steps, or every step when the server that made it
 * stopped before handing them over.
 *
 * A run that throws is run again by BullMQ, after a backoff, and starts at
 * the first step not done (CreatedFollowUpSteps). When its last attempt
 * fails, the messages held behind the record's "Created" message go out
 * first, rather than once their hold runs out.
 *
 * The same queue runs a record's state-change follow-up job
 * (RecordStateChangeFollowUp, #12321): what the record's state changes
 * made while a monitor's result was evaluated post, in order.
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

    if (job.name === RECORD_STATE_CHANGE_FOLLOW_UP_JOB) {
      await this.postWaitingStateChanges({
        job: job,
        recordType: recordType,
        recordId: recordId,
        projectId:
          typeof data["projectId"] === "string" && data["projectId"]
            ? new ObjectID(data["projectId"])
            : undefined,
      });
      return;
    }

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
   * A record's state-change follow-up job: posts the state changes waiting
   * in its line (RecordStateChangeFollowUp.postWaiting), each through its
   * record's state timeline service. A run that fails is tried again by
   * BullMQ, after a backoff. Should its last attempt fail, it first queues
   * the record's next job, a while later, so the state changes still
   * waiting are never left without one.
   */
  private static async postWaitingStateChanges(data: {
    job: QueueJob;
    recordType: CreatedRecordType;
    recordId: ObjectID;
    projectId: ObjectID | undefined;
  }): Promise<void> {
    const recordId: ObjectID = data.recordId;
    const isFinalAttempt: boolean = this.isFinalAttempt(data.job);
    const logAttributes: LogAttributes = {
      projectId: data.projectId?.toString(),
      [data.recordType === CreatedRecordType.Incident
        ? "incidentId"
        : "alertId"]: recordId.toString(),
    };

    try {
      await RecordStateChangeFollowUp.postWaiting({
        recordType: data.recordType,
        recordId: recordId,
        isFinalAttempt: isFinalAttempt,
        post: (waiting: {
          projectId: ObjectID;
          post: JSONObject;
        }): Promise<void> => {
          if (data.recordType === CreatedRecordType.Incident) {
            return IncidentStateTimelineService.postWaitingStateChange({
              incidentId: recordId,
              projectId: waiting.projectId,
              post: waiting.post,
            });
          }

          return AlertStateTimelineService.postWaitingStateChange({
            alertId: recordId,
            projectId: waiting.projectId,
            post: waiting.post,
          });
        },
      });
    } catch (err) {
      logger.error(
        `${RECORD_STATE_CHANGE_FOLLOW_UP_JOB}: a run of ${data.recordType.toLowerCase()} ${recordId.toString()}'s state-change follow-up job failed${isFinalAttempt ? ", for the last time" : ", and is run again later"}: ${err}`,
        logAttributes,
      );

      if (isFinalAttempt) {
        // Best effort: should even this fail, the record's next state change queues its job.
        try {
          await RecordStateChangeFollowUp.queueJob({
            recordType: data.recordType,
            recordId: recordId,
            projectId: data.projectId,
            delayInMs: RecordStateChangeFollowUp.RETRY_LATER_MS,
          });
        } catch (queueError) {
          logger.error(
            `${RECORD_STATE_CHANGE_FOLLOW_UP_JOB}: could not queue the next state-change follow-up job of ${data.recordType.toLowerCase()} ${recordId.toString()}; its waiting state changes are posted after its next state change: ${queueError}`,
            logAttributes,
          );
        }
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
