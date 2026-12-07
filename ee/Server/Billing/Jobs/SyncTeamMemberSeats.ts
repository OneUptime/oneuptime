import JobDictionary from "App/FeatureSet/Workers/Utils/JobDictionary";
import { QueueJob } from "Common/Server/Infrastructure/Queue";
import TeamMemberService from "Common/Server/Services/TeamMemberService";
import { TEAM_MEMBER_SEAT_SYNC_JOB } from "Common/Server/Utils/Billing/TeamMemberSeatSyncJob";
import logger from "Common/Server/Utils/Logger";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";

/*
 * A project's seat sync (TeamMemberSeatSyncJob, #12354). A membership
 * created or deleted queues it to run a little later, so a burst of them -
 * a SCIM push, a bulk invite, a team import - is synced with the payment
 * provider once, to the number of people the project ends up with
 * (TeamMemberService.updateSubscriptionSeatsByUniqueTeamMembersInProject),
 * and makes one prorated invoice, not one for each person.
 *
 * Queued by membership changes, never scheduled. A run that fails is tried
 * again by BullMQ, after a backoff; should the last attempt fail too, the
 * seat reconciliation every fifteen minutes (UpdateTeamMembersIfNull) syncs
 * the project. With billing off it does nothing, as the sync does nothing.
 */
export async function syncTeamMemberSeats(job?: QueueJob): Promise<void> {
  const data: JSONObject = (job?.data || {}) as JSONObject;
  const projectIdText: unknown = data["projectId"];

  if (
    typeof projectIdText !== "string" ||
    !ObjectID.isValidUUID(projectIdText)
  ) {
    logger.warn(
      `${TEAM_MEMBER_SEAT_SYNC_JOB}: a job that does not say which project it is for was dropped.`,
    );
    return;
  }

  await TeamMemberService.updateSubscriptionSeatsByUniqueTeamMembersInProject(
    new ObjectID(projectIdText),
  );
}

JobDictionary.setJobFunction(TEAM_MEMBER_SEAT_SYNC_JOB, syncTeamMemberSeats);
