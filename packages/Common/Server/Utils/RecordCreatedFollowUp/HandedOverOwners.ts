import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

/*
 * THE OWNERS OneUptime'S OWN CODE GIVES A NEW INCIDENT, ALERT OR EPISODE,
 * HANDED OVER WITH ITS CREATE (#12533, #12642, #12693).
 *
 * The people a record is meant to reach - a monitor's criteria's and its
 * network device's owners, an SLO rule's, a network site's, a grouping
 * rule's Episode Owners - go in the create's miscDataProps rather than being
 * added once the create returns. The record's own first steps add them,
 * notified, with the owners any create hands over (IncidentService,
 * AlertService, IncidentEpisodeService and AlertEpisodeService
 * onCreateSuccess): before its owner rules run, its "Created" notification
 * goes out and its channels open. If the server stops right after the
 * create, the follow-up job adds them when it takes over
 * (RecordCreatedFollowUp). Added once the create had returned, they were
 * lost then.
 *
 * Notified only at an internal (root) create's ask, which the services
 * check: misc data is whatever a request body says.
 */
export default class HandedOverOwners {
  // The create's miscDataProps for these owners. Nothing when there is nobody.
  public static toMiscDataProps(data: {
    userIds: Array<ObjectID>;
    teamIds: Array<ObjectID>;
  }): JSONObject {
    if (data.userIds.length === 0 && data.teamIds.length === 0) {
      return {};
    }

    return {
      ownerUsers: data.userIds,
      ownerTeams: data.teamIds,
      notifyOwners: true,
    };
  }
}
