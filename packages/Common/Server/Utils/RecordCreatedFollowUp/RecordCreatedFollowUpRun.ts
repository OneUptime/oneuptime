import { QueueJob } from "../../Infrastructure/Queue";
import AlertEpisodeMemberService from "../../Services/AlertEpisodeMemberService";
import AlertEpisodeService from "../../Services/AlertEpisodeService";
import AlertService from "../../Services/AlertService";
import AlertStateTimelineService from "../../Services/AlertStateTimelineService";
import IncidentEpisodeMemberService from "../../Services/IncidentEpisodeMemberService";
import IncidentEpisodeService from "../../Services/IncidentEpisodeService";
import IncidentService from "../../Services/IncidentService";
import IncidentStateTimelineService from "../../Services/IncidentStateTimelineService";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import EpisodeMembersAddedPost, {
  EPISODE_MEMBERS_ADDED_POST_JOB,
  WaitingMembers,
} from "../Episode/EpisodeMembersAddedPost";
import logger, { LogAttributes } from "../Logger";
import WorkspaceCreatedMessageFirst from "../Workspace/WorkspaceCreatedMessageFirst";
import CreatedFollowUpSteps, {
  CreatedFollowUpProgress,
} from "./CreatedFollowUpSteps";
import RecordCreatedFollowUp, {
  CreatedRecordKey,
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
 * stopped before handing them over. The record is an incident, an alert, or
 * an incident or alert episode (#12531), run by its own service.
 *
 * A run that throws is run again by BullMQ, after a backoff, and starts at
 * the first step not done (CreatedFollowUpSteps). When its last attempt
 * fails, the messages held behind the record's "Created" message go out
 * first, rather than once their hold runs out. The first steps that failed
 * where the record was made, left to the job with the rest (#13595), are
 * handed to the record's service with its steps, which runs them first.
 *
 * The same queue runs a record's state-change follow-up job
 * (RecordStateChangeFollowUp, #12321): what the record's state changes
 * made while a monitor's result was evaluated post, in order. And an
 * episode's "added" job (EpisodeMembersAddedPost, #12325): one entry naming
 * the records a grouping rule added to it in a window.
 */
export default class RecordCreatedFollowUpRun {
  public static async run(job: QueueJob): Promise<void> {
    const data: JSONObject = (job.data || {}) as JSONObject;

    // Names an episode, not a record.
    if (job.name === EPISODE_MEMBERS_ADDED_POST_JOB) {
      await this.postWaitingMembersAdded({ job: job, data: data });
      return;
    }

    const recordType: unknown = data["recordType"];
    const recordIdText: unknown = data["recordId"];

    if (
      !RecordCreatedFollowUp.isRecordType(recordType) ||
      typeof recordIdText !== "string" ||
      !recordIdText
    ) {
      logger.warn(
        `${RECORD_CREATED_FOLLOW_UP_JOB}: a job that does not say which incident, alert or episode it is for was dropped.`,
      );
      return;
    }

    const recordId: ObjectID = new ObjectID(recordIdText);

    if (job.name === RECORD_STATE_CHANGE_FOLLOW_UP_JOB) {
      // Only an incident's or an alert's state changes wait in a line.
      if (
        recordType !== CreatedRecordType.Incident &&
        recordType !== CreatedRecordType.Alert
      ) {
        logger.warn(
          `${RECORD_STATE_CHANGE_FOLLOW_UP_JOB}: a job for a ${recordType} was dropped: only an incident's or an alert's state changes are posted in order.`,
        );
        return;
      }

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
    const recordKey: CreatedRecordKey =
      RecordCreatedFollowUp.getRecordKey(recordType);
    const logAttributes: LogAttributes = {
      projectId:
        typeof data["projectId"] === "string" ? data["projectId"] : undefined,
      [recordKey]: recordIdText,
    };

    const steps: CreatedFollowUpSteps = new CreatedFollowUpSteps({
      progress: job.progress,
      save: async (progress: CreatedFollowUpProgress): Promise<void> => {
        await job.updateProgress(progress);
      },
      logAttributes: logAttributes,
      /*
       * The first steps that failed where the record was made, left to the
       * job with the rest (#13595): its service runs each before the rest,
       * again from it when a run fails - but on the last attempt, when the
       * rest goes on without it.
       */
      left: data["firstStepsLeft"],
      isFinalAttempt: this.isFinalAttempt(job),
    });

    try {
      await this.runCreatedFollowUp({
        recordType: recordType,
        recordId: recordId,
        context: context,
        isTakeOver: isTakeOver,
        steps: steps,
      });
    } catch (err) {
      logger.error(
        `${RECORD_CREATED_FOLLOW_UP_JOB}: a run of a new ${this.describe(recordType)}'s follow-up job failed${this.isFinalAttempt(job) ? ", for the last time" : ", and is run again later"}: ${err}`,
        logAttributes,
      );

      if (this.isFinalAttempt(job)) {
        // Never throws.
        await WorkspaceCreatedMessageFirst.postHeld({ [recordKey]: recordId });
      }

      throw err;
    }
  }

  // The record's own service runs its steps.
  private static async runCreatedFollowUp(data: {
    recordType: CreatedRecordType;
    recordId: ObjectID;
    context: JSONObject;
    isTakeOver: boolean;
    steps: CreatedFollowUpSteps;
  }): Promise<void> {
    const run: {
      context: JSONObject;
      isTakeOver: boolean;
      steps: CreatedFollowUpSteps;
    } = {
      context: data.context,
      isTakeOver: data.isTakeOver,
      steps: data.steps,
    };

    switch (data.recordType) {
      case CreatedRecordType.Incident:
        await IncidentService.runCreatedFollowUpJob({
          incidentId: data.recordId,
          ...run,
        });
        return;
      case CreatedRecordType.Alert:
        await AlertService.runCreatedFollowUpJob({
          alertId: data.recordId,
          ...run,
        });
        return;
      case CreatedRecordType.IncidentEpisode:
        await IncidentEpisodeService.runCreatedFollowUpJob({
          incidentEpisodeId: data.recordId,
          ...run,
        });
        return;
      case CreatedRecordType.AlertEpisode:
        await AlertEpisodeService.runCreatedFollowUpJob({
          alertEpisodeId: data.recordId,
          ...run,
        });
        return;
    }
  }

  // The record's type as a log line names it: "incident episode".
  private static describe(recordType: CreatedRecordType): string {
    return recordType.replace(/([a-z])([A-Z])/g, "$1 $2").toLowerCase();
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
   * An episode's "added" job (EpisodeMembersAddedPost, #12325): writes one
   * entry naming the records a grouping rule added to the episode and
   * waiting in its line, filed when the first of them was added, and posts
   * it once to the episode's Slack and Microsoft Teams channels. A run that
   * fails is tried again by BullMQ, after a backoff. Should its last attempt
   * fail, it first queues the episode's next job, a while later, so the
   * records still waiting are never left without one.
   */
  private static async postWaitingMembersAdded(data: {
    job: QueueJob;
    data: JSONObject;
  }): Promise<void> {
    const memberType: unknown = data.data["memberType"];
    const episodeIdText: unknown = data.data["episodeId"];
    const projectIdText: unknown = data.data["projectId"];

    if (
      (memberType !== CreatedRecordType.Incident &&
        memberType !== CreatedRecordType.Alert) ||
      typeof episodeIdText !== "string" ||
      !episodeIdText ||
      typeof projectIdText !== "string" ||
      !projectIdText
    ) {
      logger.warn(
        `${EPISODE_MEMBERS_ADDED_POST_JOB}: a job that does not say which episode it is for was dropped.`,
      );
      return;
    }

    const episodeId: ObjectID = new ObjectID(episodeIdText);
    const projectId: ObjectID = new ObjectID(projectIdText);
    const isFinalAttempt: boolean = this.isFinalAttempt(data.job);
    const logAttributes: LogAttributes = {
      projectId: projectIdText,
      [memberType === CreatedRecordType.Incident
        ? "incidentEpisodeId"
        : "alertEpisodeId"]: episodeIdText,
    };

    try {
      await EpisodeMembersAddedPost.postWaiting({
        memberType: memberType,
        projectId: projectId,
        episodeId: episodeId,
        post: async (waiting: WaitingMembers): Promise<void> => {
          // Added by the episode's grouping rule: no person to lead with.
          if (memberType === CreatedRecordType.Incident) {
            await IncidentEpisodeMemberService.createIncidentsAddedFeedItem({
              projectId: projectId,
              incidentEpisodeId: episodeId,
              incidentIds: waiting.recordIds,
              addedByUserId: undefined,
              postedAt: waiting.firstAddedAt,
            });
            return;
          }

          await AlertEpisodeMemberService.createAlertsAddedFeedItem({
            projectId: projectId,
            alertEpisodeId: episodeId,
            alertIds: waiting.recordIds,
            addedByUserId: undefined,
            postedAt: waiting.firstAddedAt,
          });
        },
      });
    } catch (err) {
      logger.error(
        `${EPISODE_MEMBERS_ADDED_POST_JOB}: a run of ${memberType.toLowerCase()} episode ${episodeIdText}'s "added" job failed${isFinalAttempt ? ", for the last time" : ", and is run again later"}: ${err}`,
        logAttributes,
      );

      if (isFinalAttempt) {
        // Best effort: should even this fail, the episode's next add queues its job.
        try {
          await EpisodeMembersAddedPost.queueJob({
            memberType: memberType,
            projectId: projectId,
            episodeId: episodeId,
            delayInMs: EpisodeMembersAddedPost.RETRY_LATER_MS,
          });
        } catch (queueError) {
          logger.error(
            `${EPISODE_MEMBERS_ADDED_POST_JOB}: could not queue ${memberType.toLowerCase()} episode ${episodeIdText}'s next "added" job; the records waiting are named after its next add: ${queueError}`,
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
