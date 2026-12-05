import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import { IncidentEpisodeFeedEventType } from "../../../Models/DatabaseModels/IncidentEpisodeFeed";
import IncidentEpisodeStateTimeline from "../../../Models/DatabaseModels/IncidentEpisodeStateTimeline";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import IncidentEpisodeFeedService from "../../../Server/Services/IncidentEpisodeFeedService";
import IncidentEpisodeService, {
  MemberIncidentsMoved,
} from "../../../Server/Services/IncidentEpisodeService";
import { LinkedAlertsMoved } from "../../../Server/Services/IncidentAlertService";
import IncidentEpisodeStateTimelineService from "../../../Server/Services/IncidentEpisodeStateTimelineService";
import IncidentStateService from "../../../Server/Services/IncidentStateService";
import WorkspaceNotificationRuleService from "../../../Server/Services/WorkspaceNotificationRuleService";
import OnCallAcknowledgementTimeout from "../../../Server/Utils/OnCall/OnCallAcknowledgementTimeout";
import StateChangeLock from "../../../Server/Utils/StateChangeLock";
import StateChangeNote from "../../../Server/Utils/StateChangeNote";
import WorkspaceRecordAnnouncementCard from "../../../Server/Utils/Workspace/LiveMessages/WorkspaceRecordAnnouncementCard";
import URL from "../../../Types/API/URL";
import Color from "../../../Types/Color";
import ObjectID from "../../../Types/ObjectID";
import { NotificationRuleUpdateKind } from "../../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import IncidentStatesChange, {
  IncidentMovedTogether,
} from "../../../Server/Utils/Incident/IncidentStatesChange";
import logger from "../../../Server/Utils/Logger";
import type { SpyInstance } from "jest-mock";

jest.mock("../../../Server/Utils/Logger");

/*
 * AN INCIDENT EPISODE'S STATE CHANGE SAYS HOW MANY OF ITS INCIDENTS MOVED
 * WITH IT (#12683), AS AN ALERT EPISODE'S SAYS IT OF ITS ALERTS (#12682).
 *
 * An incident episode's incidents now move together, and each incident's
 * move is posted only to its own channels: a channel that hears of every
 * incident and of the episode is not told once an incident. Its one message
 * is the episode's own state change, which said nothing of the incidents.
 * Now it does - "✅ Changed Episode #12 State to Resolved. 40 incidents in
 * it moved to Resolved too." - in the episode's feed and wherever the change
 * is posted.
 *
 * The episode timeline's own hook (onCreateSuccess) is run here, with each
 * read and write it makes answered as the database would.
 */

type Hook = (...args: Array<unknown>) => Promise<unknown>;

const PROJECT_ID: ObjectID = new ObjectID(
  "12683000-0000-4000-8000-0000000000e1",
);
const EPISODE_ID: ObjectID = new ObjectID(
  "12683000-0000-4000-8000-0000000000e2",
);
const STARTS_AT: Date = new Date("2026-12-04T09:30:00.000Z");

function stateOf(data: {
  index: number;
  name: string;
  isAcknowledged?: boolean;
  isResolved?: boolean;
}): IncidentState {
  const state: IncidentState = new IncidentState();
  state._id = `12683000-0000-4000-8000-0000000000f${data.index}`;
  state.projectId = PROJECT_ID;
  state.name = data.name;
  state.order = data.index;
  state.color = new Color("#10b981");
  state.isCreatedState = data.index === 1;
  state.isAcknowledgedState = Boolean(data.isAcknowledged);
  state.isResolvedState = Boolean(data.isResolved);
  return state;
}

const CREATED: IncidentState = stateOf({ index: 1, name: "Created" });
const ACKNOWLEDGED: IncidentState = stateOf({
  index: 2,
  name: "Acknowledged",
  isAcknowledged: true,
});
const RESOLVED: IncidentState = stateOf({
  index: 3,
  name: "Resolved",
  isResolved: true,
});
const STATES: Array<IncidentState> = [CREATED, ACKNOWLEDGED, RESOLVED];

function idOf(state: IncidentState): ObjectID {
  return new ObjectID(state._id!);
}

function row(state: IncidentState): IncidentEpisodeStateTimeline {
  const timeline: IncidentEpisodeStateTimeline =
    new IncidentEpisodeStateTimeline();
  timeline._id = ObjectID.generate().toString();
  timeline.projectId = PROJECT_ID;
  timeline.incidentEpisodeId = EPISODE_ID;
  timeline.incidentStateId = idOf(state);
  timeline.startsAt = STARTS_AT;
  return timeline;
}

interface EpisodeEntry {
  incidentEpisodeId: ObjectID;
  projectId: ObjectID;
  incidentEpisodeFeedEventType: IncidentEpisodeFeedEventType;
  feedInfoInMarkdown: string;
  workspaceNotification?: {
    sendWorkspaceNotification: boolean;
    updateKinds?: Array<NotificationRuleUpdateKind>;
  };
}

let incidentsMoved: number;
// Those moved together, handed back with the count (#12717).
let incidentsTogether: Array<IncidentMovedTogether>;
// The alerts linked to them that moved, handed back once moved (#12738).
let linkedAlerts: Array<LinkedAlertsMoved>;
let linkedAlertsTold: SpyInstance<
  typeof IncidentStatesChange.tellLinkedAlertsSharedChannels
>;
let sharedChannelsTold: SpyInstance<
  typeof IncidentStatesChange.tellSharedChannels
>;
let cascade: SpyInstance<
  typeof IncidentEpisodeService.cascadeStateToMemberIncidents
>;
let entries: Array<EpisodeEntry>;

beforeEach(() => {
  incidentsMoved = 0;
  incidentsTogether = [];
  linkedAlerts = [];
  entries = [];

  const service: Record<string, () => Promise<unknown>> =
    IncidentEpisodeStateTimelineService as unknown as Record<
      string,
      () => Promise<unknown>
    >;

  jest.spyOn(service, "updateOneById").mockResolvedValue(undefined as never);

  jest
    .spyOn(IncidentStateService, "isResolvedIncidentState")
    .mockImplementation((async (data: { incidentStateId: ObjectID }) => {
      return data.incidentStateId.toString() === RESOLVED._id;
    }) as never);
  jest
    .spyOn(IncidentStateService, "isAcknowledgedIncidentState")
    .mockImplementation((async (data: { incidentStateId: ObjectID }) => {
      return data.incidentStateId.toString() !== CREATED._id;
    }) as never);
  jest
    .spyOn(IncidentStateService, "findOneBy")
    .mockImplementation((async (args: { query: { _id: string } }) => {
      return (
        STATES.find((state: IncidentState): boolean => {
          return state._id === args.query._id;
        }) || null
      );
    }) as never);

  jest
    .spyOn(IncidentEpisodeService, "findOneById")
    .mockImplementation((async () => {
      const episode: IncidentEpisode = new IncidentEpisode();
      episode._id = EPISODE_ID.toString();
      episode.episodeNumber = 12;
      return episode;
    }) as never);
  jest
    .spyOn(IncidentEpisodeService, "updateOneBy")
    .mockResolvedValue(1 as never);
  jest
    .spyOn(IncidentEpisodeService, "getEpisodeLinkInDashboard")
    .mockResolvedValue(URL.fromString("https://oneuptime.test/episodes/12"));

  cascade = jest
    .spyOn(IncidentEpisodeService, "cascadeStateToMemberIncidents")
    .mockImplementation((async () => {
      const moved: MemberIncidentsMoved = {
        count: incidentsMoved,
        together: incidentsTogether,
        linkedAlertsMoved: Promise.resolve(linkedAlerts),
      };
      return moved;
    }) as never);

  sharedChannelsTold = jest
    .spyOn(IncidentStatesChange, "tellSharedChannels")
    .mockResolvedValue(undefined as never);

  linkedAlertsTold = jest
    .spyOn(IncidentStatesChange, "tellLinkedAlertsSharedChannels")
    .mockResolvedValue(undefined as never);

  jest.spyOn(StateChangeLock, "giveBackFor").mockResolvedValue(undefined);
  jest
    .spyOn(WorkspaceRecordAnnouncementCard, "refreshInBackground")
    .mockImplementation((() => {
      // refreshed
    }) as never);
  jest
    .spyOn(StateChangeNote, "postPrivateNotes")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(OnCallAcknowledgementTimeout, "onRecordStateChanged")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(WorkspaceNotificationRuleService, "archiveWorkspaceChannels")
    .mockResolvedValue(undefined as never);

  jest
    .spyOn(IncidentEpisodeFeedService, "createIncidentEpisodeFeedItem")
    .mockImplementation((async (entry: EpisodeEntry): Promise<void> => {
      entries.push(entry);
    }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

// The episode moved from `from` into `to`: its timeline's hook, as a create runs it.
async function change(data: {
  from: IncidentState;
  to: IncidentState;
  backDated?: boolean;
  // The episode's first state: no row before it.
  isFirstState?: boolean;
}): Promise<void> {
  const created: IncidentEpisodeStateTimeline = row(data.to);

  if (data.backDated) {
    created.endsAt = new Date("2026-12-04T09:45:00.000Z");
  }

  await (
    (IncidentEpisodeStateTimelineService as unknown as Record<string, Hook>)[
      "onCreateSuccess"
    ]!.bind(IncidentEpisodeStateTimelineService) as Hook
  )(
    {
      createBy: { data: created, props: { isRoot: true } },
      carryForward: {
        statusTimelineBeforeThisStatus: data.isFirstState
          ? null
          : row(data.from),
        statusTimelineAfterThisStatus: null,
        mutex: null,
      },
    },
    created,
  );
}

function stateChanges(): Array<EpisodeEntry> {
  return entries.filter((entry: EpisodeEntry): boolean => {
    return (
      entry.incidentEpisodeFeedEventType ===
      IncidentEpisodeFeedEventType.EpisodeStateChanged
    );
  });
}

describe("the episode's state change says how many of its incidents moved with it", () => {
  test("ACCEPTANCE: resolving an episode of 1,000 incidents is one message, which says 1000 incidents moved", async () => {
    incidentsMoved = 1000;

    await change({ from: ACKNOWLEDGED, to: RESOLVED });

    expect(cascade).toHaveBeenCalledTimes(1);
    expect(cascade).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      episodeId: EPISODE_ID,
      incidentStateId: idOf(RESOLVED),
    });

    // One entry, posted to the episode's channels: the one message.
    expect(stateChanges()).toHaveLength(1);
    expect(stateChanges()[0]!.feedInfoInMarkdown).toBe(
      "✅ Changed **Episode #12 State** to **Resolved**. **1000 incidents** in it moved to **Resolved** too.",
    );
    expect(
      stateChanges()[0]!.workspaceNotification?.sendWorkspaceNotification,
    ).toBe(true);
    expect(stateChanges()[0]!.workspaceNotification?.updateKinds).toEqual([
      NotificationRuleUpdateKind.ResolvedAndReopened,
    ]);
  });

  test("REGRESSION: acknowledging an episode says how many of its incidents it acknowledged", async () => {
    incidentsMoved = 3;

    await change({ from: CREATED, to: ACKNOWLEDGED });

    expect(stateChanges()).toHaveLength(1);
    expect(stateChanges()[0]!.feedInfoInMarkdown).toBe(
      "👀 Changed **Episode #12 State** to **Acknowledged**. **3 incidents** in it moved to **Acknowledged** too.",
    );
  });

  test("one incident is one incident", async () => {
    incidentsMoved = 1;

    await change({ from: CREATED, to: ACKNOWLEDGED });

    expect(stateChanges()[0]!.feedInfoInMarkdown).toContain(
      "**1 incident** in it moved to **Acknowledged** too.",
    );
  });

  test("no incident moved - each was there already - reads as it always did", async () => {
    incidentsMoved = 0;

    await change({ from: ACKNOWLEDGED, to: RESOLVED });

    expect(stateChanges()[0]!.feedInfoInMarkdown).toBe(
      "✅ Changed **Episode #12 State** to **Resolved**",
    );
  });

  test("a move of its incidents that fails is logged, and the change is still posted, without a count", async () => {
    cascade.mockRejectedValue(new Error("The database went away.") as never);

    await change({ from: ACKNOWLEDGED, to: RESOLVED });

    expect(stateChanges()).toHaveLength(1);
    expect(stateChanges()[0]!.feedInfoInMarkdown).toBe(
      "✅ Changed **Episode #12 State** to **Resolved**",
    );
  });

  test("a row dated before the episode's latest moves no incident, and counts none", async () => {
    incidentsMoved = 1000;

    await change({ from: CREATED, to: ACKNOWLEDGED, backDated: true });

    expect(cascade).not.toHaveBeenCalled();
    expect(stateChanges()[0]!.feedInfoInMarkdown).toBe(
      "👀 Changed **Episode #12 State** to **Acknowledged**",
    );
  });
});

// The incidents a move took together, as what is said of their move names them.
function movedTogether(count: number): Array<IncidentMovedTogether> {
  return Array.from(
    { length: count },
    (_value: unknown, index: number): IncidentMovedTogether => {
      const id: ObjectID = new ObjectID(
        `12717000-0000-4000-8000-0000000000b${String(index).padStart(3, "0")}`,
      );

      return {
        incidentId: id,
        previousStateId: idOf(ACKNOWLEDGED),
        numberDisplay: `#${index + 1}`,
        link: `https://oneuptime.test/incidents/${index + 1}`,
      };
    },
  );
}

// What the episode's change sets going in the background, done.
async function settle(): Promise<void> {
  await new Promise((resolve: (value: unknown) => void) => {
    setTimeout(resolve, 0);
  });
}

/*
 * A CHANNEL THAT HEARS OF THE INCIDENTS BUT NOT OF THE EPISODE (#12717):
 * #incidents, named by incident rules and by no episode rule, heard
 * nothing when the episode moved its incidents. Now it is told once of the
 * incidents moved together, after the episode's own change.
 */
describe("the channels that hear of its incidents, but not of the episode", () => {
  test("REGRESSION: resolving it tells them once of the incidents it moved together, except where its own change goes", async () => {
    incidentsMoved = 1000;
    incidentsTogether = movedTogether(998);

    await change({ from: ACKNOWLEDGED, to: RESOLVED });
    await settle();

    expect(sharedChannelsTold).toHaveBeenCalledTimes(1);
    expect(sharedChannelsTold).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      incidentStateId: idOf(RESOLVED),
      incidents: incidentsTogether,
      movedWith: {
        notificationFor: { incidentEpisodeId: EPISODE_ID },
        displayName: "Episode #12",
        link: "https://oneuptime.test/episodes/12",
        // A channel that hears the episode's change, which counts them, is left out.
        postedAs: {
          updateKinds: [NotificationRuleUpdateKind.ResolvedAndReopened],
        },
      },
    });
  });

  test("acknowledging it tells them as a state change", async () => {
    incidentsMoved = 2;
    incidentsTogether = movedTogether(2);

    await change({ from: CREATED, to: ACKNOWLEDGED });
    await settle();

    expect(sharedChannelsTold.mock.calls[0]![0].movedWith.postedAs).toEqual({
      updateKinds: [NotificationRuleUpdateKind.StateChanges],
    });
  });

  test("its first state is not posted: no channel is left out", async () => {
    incidentsMoved = 2;
    incidentsTogether = movedTogether(2);

    await change({ from: CREATED, to: ACKNOWLEDGED, isFirstState: true });
    await settle();

    expect(sharedChannelsTold.mock.calls[0]![0].movedWith.postedAs).toBeNull();
  });

  test("none moved together - each was there already, or moved on its own - tells nothing", async () => {
    incidentsMoved = 3;
    incidentsTogether = [];

    await change({ from: ACKNOWLEDGED, to: RESOLVED });
    await settle();

    expect(sharedChannelsTold).not.toHaveBeenCalled();
  });

  test("telling them fails: logged, never thrown, and the change is still posted", async () => {
    incidentsMoved = 1;
    incidentsTogether = movedTogether(1);
    sharedChannelsTold.mockRejectedValue(new Error("Slack is down") as never);

    await change({ from: ACKNOWLEDGED, to: RESOLVED });
    await settle();

    expect(stateChanges()).toHaveLength(1);
    expect(logger.error).toHaveBeenCalled();
  });
});

/*
 * THE ALERTS LINKED TO ITS INCIDENTS (#12738): each incident it moved moves
 * its linked alerts on its own, and tells none of the channels the alerts'
 * rules name. Once they have all moved, the episode tells those channels
 * once of every incident's alerts.
 */
describe("the channels that hear of the alerts linked to its incidents", () => {
  function linkedMoved(count: number): LinkedAlertsMoved {
    return {
      alertState: new AlertState(),
      isResolving: true,
      moved: count,
      together: [],
    };
  }

  test("REGRESSION: told once, of every incident's alerts, after the incidents' own message - nothing left out for its post", async () => {
    incidentsMoved = 50;
    incidentsTogether = movedTogether(50);
    linkedAlerts = [linkedMoved(600), linkedMoved(400)];

    await change({ from: ACKNOWLEDGED, to: RESOLVED });
    await settle();

    expect(linkedAlertsTold).toHaveBeenCalledTimes(1);
    expect(linkedAlertsTold).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      linkedAlertsMoved: linkedAlerts,
      movedWith: {
        notificationFor: { incidentEpisodeId: EPISODE_ID },
        displayName: "Episode #12",
        link: "https://oneuptime.test/episodes/12",
        // Its own post counts its incidents, not their alerts.
        postedAs: null,
      },
    });

    // After the channels that hear of the incidents.
    expect(sharedChannelsTold.mock.invocationCallOrder[0]!).toBeLessThan(
      linkedAlertsTold.mock.invocationCallOrder[0]!,
    );
  });

  test("no incident moved together: no alert is told either", async () => {
    incidentsMoved = 2;
    incidentsTogether = [];
    linkedAlerts = [linkedMoved(10)];

    await change({ from: ACKNOWLEDGED, to: RESOLVED });
    await settle();

    expect(linkedAlertsTold).not.toHaveBeenCalled();
  });
});

describe("getStateChangeFeedInfo", () => {
  test("names the state the incidents moved into, as text", () => {
    expect(
      IncidentEpisodeStateTimelineService.getStateChangeFeedInfo({
        stateEmoji: "➡️",
        episodeDisplayNumber: "EP-7",
        stateName: "Investigating *now*",
        incidentsMoved: 2,
      }),
    ).toBe(
      "➡️ Changed **Episode EP-7 State** to **Investigating \\*now\\***. **2 incidents** in it moved to **Investigating \\*now\\*** too.",
    );
  });
});
