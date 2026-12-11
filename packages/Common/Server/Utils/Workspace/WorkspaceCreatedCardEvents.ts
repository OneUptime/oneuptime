import { AlertEpisodeFeedEventType } from "../../../Models/DatabaseModels/AlertEpisodeFeed";
import { AlertFeedEventType } from "../../../Models/DatabaseModels/AlertFeed";
import { IncidentEpisodeFeedEventType } from "../../../Models/DatabaseModels/IncidentEpisodeFeed";
import { IncidentFeedEventType } from "../../../Models/DatabaseModels/IncidentFeed";
import { ScheduledMaintenanceFeedEventType } from "../../../Models/DatabaseModels/ScheduledMaintenanceFeed";

/*
 * THE FEED ENTRIES THAT CHANGE WHAT A RECORD'S CREATED CARD SAYS (#13787).
 *
 * A record's Created card says who is on it (WorkspaceCreatedCardLines):
 * who holds which incident role, who owns it, the alerts linked to an
 * incident. Each change of them writes one of these entries in the record's
 * feed, and its feed service draws the card again then
 * (WorkspaceRecordAnnouncementCard.redrawInBackground), so it says who is
 * on the record now - not who was when it was declared.
 */

export const INCIDENT_FEED_EVENTS_ON_CREATED_CARD: ReadonlySet<IncidentFeedEventType> =
  new Set<IncidentFeedEventType>([
    IncidentFeedEventType.OwnerUserAdded,
    IncidentFeedEventType.OwnerUserRemoved,
    IncidentFeedEventType.OwnerTeamAdded,
    IncidentFeedEventType.OwnerTeamRemoved,
    IncidentFeedEventType.IncidentMemberAdded,
    IncidentFeedEventType.IncidentMemberRemoved,
    IncidentFeedEventType.AlertLinked,
    IncidentFeedEventType.AlertUnlinked,
  ]);

export const ALERT_FEED_EVENTS_ON_CREATED_CARD: ReadonlySet<AlertFeedEventType> =
  new Set<AlertFeedEventType>([
    AlertFeedEventType.OwnerUserAdded,
    AlertFeedEventType.OwnerUserRemoved,
    AlertFeedEventType.OwnerTeamAdded,
    AlertFeedEventType.OwnerTeamRemoved,
  ]);

export const INCIDENT_EPISODE_FEED_EVENTS_ON_CREATED_CARD: ReadonlySet<IncidentEpisodeFeedEventType> =
  new Set<IncidentEpisodeFeedEventType>([
    IncidentEpisodeFeedEventType.OwnerUserAdded,
    IncidentEpisodeFeedEventType.OwnerUserRemoved,
    IncidentEpisodeFeedEventType.OwnerTeamAdded,
    IncidentEpisodeFeedEventType.OwnerTeamRemoved,
  ]);

export const ALERT_EPISODE_FEED_EVENTS_ON_CREATED_CARD: ReadonlySet<AlertEpisodeFeedEventType> =
  new Set<AlertEpisodeFeedEventType>([
    AlertEpisodeFeedEventType.OwnerUserAdded,
    AlertEpisodeFeedEventType.OwnerUserRemoved,
    AlertEpisodeFeedEventType.OwnerTeamAdded,
    AlertEpisodeFeedEventType.OwnerTeamRemoved,
  ]);

export const SCHEDULED_MAINTENANCE_FEED_EVENTS_ON_CREATED_CARD: ReadonlySet<ScheduledMaintenanceFeedEventType> =
  new Set<ScheduledMaintenanceFeedEventType>([
    ScheduledMaintenanceFeedEventType.OwnerUserAdded,
    ScheduledMaintenanceFeedEventType.OwnerUserRemoved,
    ScheduledMaintenanceFeedEventType.OwnerTeamAdded,
    ScheduledMaintenanceFeedEventType.OwnerTeamRemoved,
  ]);
