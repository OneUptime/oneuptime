import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import { AlertEpisodeFeedEventType } from "../../../Models/DatabaseModels/AlertEpisodeFeed";
import AlertEpisodeStateTimeline from "../../../Models/DatabaseModels/AlertEpisodeStateTimeline";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import AlertEpisodeFeedService from "../../../Server/Services/AlertEpisodeFeedService";
import AlertEpisodeService, {
  MemberAlertsMoved,
} from "../../../Server/Services/AlertEpisodeService";
import AlertEpisodeStateTimelineService from "../../../Server/Services/AlertEpisodeStateTimelineService";
import AlertStateService from "../../../Server/Services/AlertStateService";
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
import AlertStatesChange, {
  AlertMovedTogether,
} from "../../../Server/Utils/Alert/AlertStatesChange";
import logger from "../../../Server/Utils/Logger";
import type { SpyInstance } from "jest-mock";

jest.mock("../../../Server/Utils/Logger");

/*
 * AN EPISODE'S STATE CHANGE SAYS HOW MANY OF ITS ALERTS MOVED WITH IT
 * (#12682).
 *
 * Since #12329 an episode's alerts move together, and each alert's move is
 * posted only to its own channels: a channel that hears of every alert and
 * of the episode is not told once an alert. Its one message is the
 * episode's own state change, which said nothing of the alerts. Now it does
 * - "✅ Changed Episode #12 State to Resolved. 1000 alerts in it moved to
 * Resolved too." - in the episode's feed and wherever the change is posted.
 *
 * The episode timeline's own hook (onCreateSuccess) is run here, with each
 * read and write it makes answered as the database would.
 */

type Hook = (...args: Array<unknown>) => Promise<unknown>;

const PROJECT_ID: ObjectID = new ObjectID(
  "12682000-0000-4000-8000-0000000000e1",
);
const EPISODE_ID: ObjectID = new ObjectID(
  "12682000-0000-4000-8000-0000000000e2",
);
const STARTS_AT: Date = new Date("2026-12-04T09:30:00.000Z");

function stateOf(data: {
  index: number;
  name: string;
  isAcknowledged?: boolean;
  isResolved?: boolean;
}): AlertState {
  const state: AlertState = new AlertState();
  state._id = `12682000-0000-4000-8000-0000000000f${data.index}`;
  state.projectId = PROJECT_ID;
  state.name = data.name;
  state.order = data.index;
  state.color = new Color("#10b981");
  state.isCreatedState = data.index === 1;
  state.isAcknowledgedState = Boolean(data.isAcknowledged);
  state.isResolvedState = Boolean(data.isResolved);
  return state;
}

const CREATED: AlertState = stateOf({ index: 1, name: "Created" });
const ACKNOWLEDGED: AlertState = stateOf({
  index: 2,
  name: "Acknowledged",
  isAcknowledged: true,
});
const RESOLVED: AlertState = stateOf({
  index: 3,
  name: "Resolved",
  isResolved: true,
});
const STATES: Array<AlertState> = [CREATED, ACKNOWLEDGED, RESOLVED];

function idOf(state: AlertState): ObjectID {
  return new ObjectID(state._id!);
}

function row(state: AlertState): AlertEpisodeStateTimeline {
  const timeline: AlertEpisodeStateTimeline = new AlertEpisodeStateTimeline();
  timeline._id = ObjectID.generate().toString();
  timeline.projectId = PROJECT_ID;
  timeline.alertEpisodeId = EPISODE_ID;
  timeline.alertStateId = idOf(state);
  timeline.startsAt = STARTS_AT;
  return timeline;
}

interface EpisodeEntry {
  alertEpisodeId: ObjectID;
  projectId: ObjectID;
  alertEpisodeFeedEventType: AlertEpisodeFeedEventType;
  feedInfoInMarkdown: string;
  workspaceNotification?: {
    sendWorkspaceNotification: boolean;
    updateKinds?: Array<NotificationRuleUpdateKind>;
  };
}

let alertsMoved: number;
// Those moved together, handed back with the count (#12717).
let alertsTogether: Array<AlertMovedTogether>;
let sharedChannelsTold: SpyInstance<
  typeof AlertStatesChange.tellSharedChannels
>;
let cascade: SpyInstance<typeof AlertEpisodeService.cascadeStateToMemberAlerts>;
let entries: Array<EpisodeEntry>;

beforeEach(() => {
  alertsMoved = 0;
  alertsTogether = [];
  entries = [];

  const service: Record<string, () => Promise<unknown>> =
    AlertEpisodeStateTimelineService as unknown as Record<
      string,
      () => Promise<unknown>
    >;

  jest.spyOn(service, "updateOneById").mockResolvedValue(undefined as never);

  jest
    .spyOn(AlertStateService, "isResolvedAlertState")
    .mockImplementation((async (data: { alertStateId: ObjectID }) => {
      return data.alertStateId.toString() === RESOLVED._id;
    }) as never);
  jest
    .spyOn(AlertStateService, "isAcknowledgedAlertState")
    .mockImplementation((async (data: { alertStateId: ObjectID }) => {
      return data.alertStateId.toString() !== CREATED._id;
    }) as never);
  jest.spyOn(AlertStateService, "findOneBy").mockImplementation((async (args: {
    query: { _id: string };
  }) => {
    return (
      STATES.find((state: AlertState): boolean => {
        return state._id === args.query._id;
      }) || null
    );
  }) as never);

  jest
    .spyOn(AlertEpisodeService, "findOneById")
    .mockImplementation((async () => {
      const episode: AlertEpisode = new AlertEpisode();
      episode._id = EPISODE_ID.toString();
      episode.episodeNumber = 12;
      return episode;
    }) as never);
  jest.spyOn(AlertEpisodeService, "updateOneBy").mockResolvedValue(1 as never);
  jest
    .spyOn(AlertEpisodeService, "getEpisodeLinkInDashboard")
    .mockResolvedValue(URL.fromString("https://oneuptime.test/episodes/12"));

  cascade = jest
    .spyOn(AlertEpisodeService, "cascadeStateToMemberAlerts")
    .mockImplementation((async () => {
      const moved: MemberAlertsMoved = {
        count: alertsMoved,
        together: alertsTogether,
      };
      return moved;
    }) as never);

  sharedChannelsTold = jest
    .spyOn(AlertStatesChange, "tellSharedChannels")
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
    .spyOn(AlertEpisodeFeedService, "createAlertEpisodeFeedItem")
    .mockImplementation((async (entry: EpisodeEntry): Promise<void> => {
      entries.push(entry);
    }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

// The episode moved from `from` into `to`: its timeline's hook, as a create runs it.
async function change(data: {
  from: AlertState;
  to: AlertState;
  backDated?: boolean;
  // The episode's first state: no row before it.
  isFirstState?: boolean;
}): Promise<void> {
  const created: AlertEpisodeStateTimeline = row(data.to);

  if (data.backDated) {
    created.endsAt = new Date("2026-12-04T09:45:00.000Z");
  }

  await (
    (AlertEpisodeStateTimelineService as unknown as Record<string, Hook>)[
      "onCreateSuccess"
    ]!.bind(AlertEpisodeStateTimelineService) as Hook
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
      entry.alertEpisodeFeedEventType ===
      AlertEpisodeFeedEventType.EpisodeStateChanged
    );
  });
}

describe("the episode's state change says how many of its alerts moved with it", () => {
  test("ACCEPTANCE: resolving an episode of 1,000 alerts is one message, which says 1000 alerts moved", async () => {
    alertsMoved = 1000;

    await change({ from: ACKNOWLEDGED, to: RESOLVED });

    expect(cascade).toHaveBeenCalledTimes(1);
    expect(cascade).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      episodeId: EPISODE_ID,
      alertStateId: idOf(RESOLVED),
    });

    // One entry, posted to the episode's channels: the one message.
    expect(stateChanges()).toHaveLength(1);
    expect(stateChanges()[0]!.feedInfoInMarkdown).toBe(
      "✅ Changed **Episode #12 State** to **Resolved**. **1000 alerts** in it moved to **Resolved** too.",
    );
    expect(
      stateChanges()[0]!.workspaceNotification?.sendWorkspaceNotification,
    ).toBe(true);
    expect(stateChanges()[0]!.workspaceNotification?.updateKinds).toEqual([
      NotificationRuleUpdateKind.ResolvedAndReopened,
    ]);
  });

  test("REGRESSION: acknowledging an episode says how many of its alerts it acknowledged", async () => {
    alertsMoved = 3;

    await change({ from: CREATED, to: ACKNOWLEDGED });

    expect(stateChanges()).toHaveLength(1);
    expect(stateChanges()[0]!.feedInfoInMarkdown).toBe(
      "👀 Changed **Episode #12 State** to **Acknowledged**. **3 alerts** in it moved to **Acknowledged** too.",
    );
  });

  test("one alert is one alert", async () => {
    alertsMoved = 1;

    await change({ from: CREATED, to: ACKNOWLEDGED });

    expect(stateChanges()[0]!.feedInfoInMarkdown).toContain(
      "**1 alert** in it moved to **Acknowledged** too.",
    );
  });

  test("no alert moved - each was there already - reads as it always did", async () => {
    alertsMoved = 0;

    await change({ from: ACKNOWLEDGED, to: RESOLVED });

    expect(stateChanges()[0]!.feedInfoInMarkdown).toBe(
      "✅ Changed **Episode #12 State** to **Resolved**",
    );
  });

  test("a move of its alerts that fails is logged, and the change is still posted, without a count", async () => {
    cascade.mockRejectedValue(new Error("The database went away.") as never);

    await change({ from: ACKNOWLEDGED, to: RESOLVED });

    expect(stateChanges()).toHaveLength(1);
    expect(stateChanges()[0]!.feedInfoInMarkdown).toBe(
      "✅ Changed **Episode #12 State** to **Resolved**",
    );
  });

  test("a row dated before the episode's latest moves no alert, and counts none", async () => {
    alertsMoved = 1000;

    await change({ from: CREATED, to: ACKNOWLEDGED, backDated: true });

    expect(cascade).not.toHaveBeenCalled();
    expect(stateChanges()[0]!.feedInfoInMarkdown).toBe(
      "👀 Changed **Episode #12 State** to **Acknowledged**",
    );
  });
});

// The alerts a move took together, as what is said of their move names them.
function movedTogether(count: number): Array<AlertMovedTogether> {
  return Array.from(
    { length: count },
    (_value: unknown, index: number): AlertMovedTogether => {
      const id: ObjectID = new ObjectID(
        `12717000-0000-4000-8000-0000000000a${String(index).padStart(3, "0")}`,
      );

      return {
        alertId: id,
        previousStateId: idOf(ACKNOWLEDGED),
        numberDisplay: `#${index + 1}`,
        link: `https://oneuptime.test/alerts/${index + 1}`,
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
 * A CHANNEL THAT HEARS OF THE ALERTS BUT NOT OF THE EPISODE (#12717):
 * #alerts, named by alert rules and by no episode rule, heard
 * nothing when the episode moved its alerts. Now it is told once of the
 * alerts moved together, after the episode's own change.
 */
describe("the channels that hear of its alerts, but not of the episode", () => {
  test("REGRESSION: resolving it tells them once of the alerts it moved together, except where its own change goes", async () => {
    alertsMoved = 1000;
    alertsTogether = movedTogether(998);

    await change({ from: ACKNOWLEDGED, to: RESOLVED });
    await settle();

    expect(sharedChannelsTold).toHaveBeenCalledTimes(1);
    expect(sharedChannelsTold).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      alertStateId: idOf(RESOLVED),
      alerts: alertsTogether,
      movedWith: {
        notificationFor: { alertEpisodeId: EPISODE_ID },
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
    alertsMoved = 2;
    alertsTogether = movedTogether(2);

    await change({ from: CREATED, to: ACKNOWLEDGED });
    await settle();

    expect(sharedChannelsTold.mock.calls[0]![0].movedWith.postedAs).toEqual({
      updateKinds: [NotificationRuleUpdateKind.StateChanges],
    });
  });

  test("its first state is not posted: no channel is left out", async () => {
    alertsMoved = 2;
    alertsTogether = movedTogether(2);

    await change({ from: CREATED, to: ACKNOWLEDGED, isFirstState: true });
    await settle();

    expect(sharedChannelsTold.mock.calls[0]![0].movedWith.postedAs).toBeNull();
  });

  test("none moved together - each was there already, or moved on its own - tells nothing", async () => {
    alertsMoved = 3;
    alertsTogether = [];

    await change({ from: ACKNOWLEDGED, to: RESOLVED });
    await settle();

    expect(sharedChannelsTold).not.toHaveBeenCalled();
  });

  test("telling them fails: logged, never thrown, and the change is still posted", async () => {
    alertsMoved = 1;
    alertsTogether = movedTogether(1);
    sharedChannelsTold.mockRejectedValue(new Error("Slack is down") as never);

    await change({ from: ACKNOWLEDGED, to: RESOLVED });
    await settle();

    expect(stateChanges()).toHaveLength(1);
    expect(logger.error).toHaveBeenCalled();
  });
});

describe("getStateChangeFeedInfo", () => {
  test("names the state the alerts moved into, as text", () => {
    expect(
      AlertEpisodeStateTimelineService.getStateChangeFeedInfo({
        stateEmoji: "➡️",
        episodeDisplayNumber: "EP-7",
        stateName: "Investigating *now*",
        alertsMoved: 2,
      }),
    ).toBe(
      "➡️ Changed **Episode EP-7 State** to **Investigating \\*now\\***. **2 alerts** in it moved to **Investigating \\*now\\*** too.",
    );
  });
});
