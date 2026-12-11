import { AlertEpisodeFeedEventType } from "../../../Models/DatabaseModels/AlertEpisodeFeed";
import { AlertFeedEventType } from "../../../Models/DatabaseModels/AlertFeed";
import { IncidentEpisodeFeedEventType } from "../../../Models/DatabaseModels/IncidentEpisodeFeed";
import { IncidentFeedEventType } from "../../../Models/DatabaseModels/IncidentFeed";
import { ScheduledMaintenanceFeedEventType } from "../../../Models/DatabaseModels/ScheduledMaintenanceFeed";
import AlertEpisodeFeedService from "../../../Server/Services/AlertEpisodeFeedService";
import AlertFeedService from "../../../Server/Services/AlertFeedService";
import IncidentEpisodeFeedService from "../../../Server/Services/IncidentEpisodeFeedService";
import IncidentFeedService from "../../../Server/Services/IncidentFeedService";
import ScheduledMaintenanceFeedService from "../../../Server/Services/ScheduledMaintenanceFeedService";
import WorkspaceRecordAnnouncementCard from "../../../Server/Utils/Workspace/LiveMessages/WorkspaceRecordAnnouncementCard";
import {
  ALERT_EPISODE_FEED_EVENTS_ON_CREATED_CARD,
  ALERT_FEED_EVENTS_ON_CREATED_CARD,
  INCIDENT_EPISODE_FEED_EVENTS_ON_CREATED_CARD,
  INCIDENT_FEED_EVENTS_ON_CREATED_CARD,
  SCHEDULED_MAINTENANCE_FEED_EVENTS_ON_CREATED_CARD,
} from "../../../Server/Utils/Workspace/WorkspaceCreatedCardEvents";
import ObjectID from "../../../Types/ObjectID";
import { WorkspaceLiveMessageAnnouncementRecordType } from "../../../Types/Workspace/WorkspaceLiveMessageKey";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

jest.mock("../../../Server/Utils/Logger");

/*
 * A RECORD'S CREATED CARD IS DRAWN AGAIN WHEN WHO IS ON IT CHANGES (#13787).
 *
 * The card says who holds which incident role, who owns the record and the
 * alerts linked to an incident. Every change of them writes an entry in
 * the record's feed, through its feed service; the service draws the card
 * again, in the background, for those entries and for no other - a note
 * or a state change leaves the card to what already draws it.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "13787000-0000-4000-8000-000000000001",
);
const RECORD_ID: ObjectID = new ObjectID(
  "13787000-0000-4000-8000-000000000002",
);
// A user or a team added as an owner, or removed.
const OWNER_EVENT: RegExp = /^Owner(User|Team)(Added|Removed)$/;

interface FeedKind {
  label: string;
  service: unknown;
  method: string;
  recordKey: string;
  eventKey: string;
  recordType: WorkspaceLiveMessageAnnouncementRecordType;
  onCard: ReadonlySet<string>;
  // Every event its feed has.
  events: Array<string>;
  // An event that is not about who is on the record.
  notOnCard: string;
}

const FEED_KINDS: Array<FeedKind> = [
  {
    label: "an incident",
    service: IncidentFeedService,
    method: "createIncidentFeedItem",
    recordKey: "incidentId",
    eventKey: "incidentFeedEventType",
    recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
    onCard: INCIDENT_FEED_EVENTS_ON_CREATED_CARD,
    events: Object.values(IncidentFeedEventType),
    notOnCard: IncidentFeedEventType.PublicNote,
  },
  {
    label: "an alert",
    service: AlertFeedService,
    method: "createAlertFeedItem",
    recordKey: "alertId",
    eventKey: "alertFeedEventType",
    recordType: WorkspaceLiveMessageAnnouncementRecordType.Alert,
    onCard: ALERT_FEED_EVENTS_ON_CREATED_CARD,
    events: Object.values(AlertFeedEventType),
    notOnCard: AlertFeedEventType.AlertStateChanged,
  },
  {
    label: "an incident episode",
    service: IncidentEpisodeFeedService,
    method: "createIncidentEpisodeFeedItem",
    recordKey: "incidentEpisodeId",
    eventKey: "incidentEpisodeFeedEventType",
    recordType: WorkspaceLiveMessageAnnouncementRecordType.IncidentEpisode,
    onCard: INCIDENT_EPISODE_FEED_EVENTS_ON_CREATED_CARD,
    events: Object.values(IncidentEpisodeFeedEventType),
    notOnCard: IncidentEpisodeFeedEventType.EpisodeStateChanged,
  },
  {
    label: "an alert episode",
    service: AlertEpisodeFeedService,
    method: "createAlertEpisodeFeedItem",
    recordKey: "alertEpisodeId",
    eventKey: "alertEpisodeFeedEventType",
    recordType: WorkspaceLiveMessageAnnouncementRecordType.AlertEpisode,
    onCard: ALERT_EPISODE_FEED_EVENTS_ON_CREATED_CARD,
    events: Object.values(AlertEpisodeFeedEventType),
    notOnCard: AlertEpisodeFeedEventType.EpisodeStateChanged,
  },
  {
    label: "a scheduled maintenance event",
    service: ScheduledMaintenanceFeedService,
    method: "createScheduledMaintenanceFeedItem",
    recordKey: "scheduledMaintenanceId",
    eventKey: "scheduledMaintenanceFeedEventType",
    recordType: WorkspaceLiveMessageAnnouncementRecordType.ScheduledMaintenance,
    onCard: SCHEDULED_MAINTENANCE_FEED_EVENTS_ON_CREATED_CARD,
    events: Object.values(ScheduledMaintenanceFeedEventType),
    notOnCard: ScheduledMaintenanceFeedEventType.PublicNote,
  },
];

let redraws: SpyInstance<
  typeof WorkspaceRecordAnnouncementCard.redrawInBackground
>;

beforeEach(() => {
  redraws = jest
    .spyOn(WorkspaceRecordAnnouncementCard, "redrawInBackground")
    .mockImplementation((): void => {});
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe.each(FEED_KINDS)("the feed of $label", (kind: FeedKind) => {
  async function write(eventType: string): Promise<void> {
    await (
      kind.service as Record<
        string,
        (data: Record<string, unknown>) => Promise<unknown>
      >
    )[kind.method]!({
      projectId: PROJECT_ID,
      [kind.recordKey]: RECORD_ID,
      [kind.eventKey]: eventType,
      feedInfoInMarkdown: "A line.",
    });
  }

  beforeEach(() => {
    jest
      .spyOn(kind.service as Record<string, () => Promise<unknown>>, "create")
      .mockResolvedValue({} as never);
  });

  test("every change of who is on it draws its card again, as the record's", async () => {
    expect(kind.onCard.size).toBeGreaterThan(0);

    for (const eventType of kind.onCard) {
      // Each is one of its feed's events: a renamed event would draw nothing.
      expect(kind.events).toContain(eventType);

      redraws.mockClear();
      await write(eventType);

      expect(redraws).toHaveBeenCalledTimes(1);
      expect(redraws).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        recordType: kind.recordType,
        recordId: RECORD_ID,
      });
    }
  });

  test("an owner added and removed are both among them", () => {
    const owners: Array<string> = kind.events.filter(
      (eventType: string): boolean => {
        return OWNER_EVENT.test(eventType);
      },
    );

    expect(owners).toHaveLength(4);

    for (const eventType of owners) {
      expect(kind.onCard.has(eventType)).toBe(true);
    }
  });

  test("anything else leaves the card as it is", async () => {
    await write(kind.notOnCard);

    expect(redraws).not.toHaveBeenCalled();
  });

  test("the card is drawn again even when the entry could not be written: who is on the record changed all the same", async () => {
    jest
      .spyOn(kind.service as Record<string, () => Promise<unknown>>, "create")
      .mockRejectedValue(new Error("database is down"));

    await write([...kind.onCard][0]!);

    expect(redraws).toHaveBeenCalledTimes(1);
  });
});

describe("an incident's", () => {
  test("roles given and taken, and alerts linked and unlinked, draw its card again too", () => {
    for (const eventType of [
      IncidentFeedEventType.IncidentMemberAdded,
      IncidentFeedEventType.IncidentMemberRemoved,
      IncidentFeedEventType.AlertLinked,
      IncidentFeedEventType.AlertUnlinked,
    ]) {
      expect(INCIDENT_FEED_EVENTS_ON_CREATED_CARD.has(eventType)).toBe(true);
    }
  });
});
