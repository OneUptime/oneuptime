import WorkspaceLiveMessage from "../../../../Models/DatabaseModels/WorkspaceLiveMessage";
import WorkspaceLiveMessageService from "../../../../Server/Services/WorkspaceLiveMessageService";
import WorkspaceCreatedCardFacts, {
  WorkspaceCreatedCardCoverage,
  WorkspaceCreatedCardFactKind,
} from "../../../../Server/Utils/Workspace/WorkspaceCreatedCardFacts";
import ObjectID from "../../../../Types/ObjectID";
import WorkspaceLiveMessageKey, {
  WorkspaceLiveMessageAnnouncementRecordType,
  WorkspaceLiveMessageData,
  WorkspaceLiveMessageDestinationType,
} from "../../../../Types/Workspace/WorkspaceLiveMessageKey";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

jest.mock("../../../../Server/Utils/Logger");

/*
 * WHAT A RECORD'S CREATED CARD SAYS, AND WHERE (#13787).
 *
 * A message held back until its record's Created card was posted - "Added
 * team Overseers to the Incident as the owner", "took the Incident
 * Commander role", "declared from 1 alert" - names what it says. Each
 * channel's card is kept with what it showed there. The message is left
 * out of a channel only when that channel's card shows every fact it names;
 * anything else - no facts, no card, a card that cannot be read, a card
 * kept before cards said who is on a record - posts it.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "13787000-0000-4000-8000-000000000001",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "13787000-0000-4000-8000-00000000000a",
);
const TEAM_ID: ObjectID = new ObjectID("13787000-0000-4000-8000-0000000000b1");
const USER_ID: ObjectID = new ObjectID("13787000-0000-4000-8000-0000000000c1");
const ROLE_ID: ObjectID = new ObjectID("13787000-0000-4000-8000-0000000000d1");
const ALERT_ID: ObjectID = new ObjectID("13787000-0000-4000-8000-0000000000e1");

const OWNER_TEAM: string = WorkspaceCreatedCardFacts.ownerTeam(TEAM_ID);
const COMMANDER: string = WorkspaceCreatedCardFacts.role({
  roleId: ROLE_ID,
  userId: USER_ID,
});
const LINKED_ALERT: string = WorkspaceCreatedCardFacts.linkedAlert(ALERT_ID);

function keptCard(data: {
  workspaceType?: WorkspaceType;
  channelId?: string;
  messageData?: WorkspaceLiveMessageData;
}): WorkspaceLiveMessage {
  const row: WorkspaceLiveMessage = new WorkspaceLiveMessage();
  row.id = ObjectID.generate();
  row.projectId = PROJECT_ID;
  row.workspaceType = data.workspaceType || WorkspaceType.Slack;
  row.messageKey = WorkspaceLiveMessageKey.forRecordAnnouncement(
    WorkspaceLiveMessageAnnouncementRecordType.Incident,
    INCIDENT_ID,
  );
  row.destinationType = WorkspaceLiveMessageDestinationType.Channel;
  row.channelId = data.channelId || "C0INC49";
  row.messageId = "1700000000.000100";
  row.messageData = data.messageData || {};
  return row;
}

let findByMessageKey: SpyInstance<
  typeof WorkspaceLiveMessageService.findByMessageKey
>;

beforeEach(() => {
  findByMessageKey = jest
    .spyOn(WorkspaceLiveMessageService, "findByMessageKey")
    .mockResolvedValue([]);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the facts a Created card shows", () => {
  test("each kind names its record by its ids, in lower case, so a fact reads the same however its ids were written", () => {
    const upper: ObjectID = new ObjectID(TEAM_ID.toString().toUpperCase());

    expect(WorkspaceCreatedCardFacts.ownerTeam(upper)).toBe(
      `OwnerTeam:${TEAM_ID.toString().toLowerCase()}`,
    );
    expect(WorkspaceCreatedCardFacts.ownerUser(USER_ID)).toBe(
      `OwnerUser:${USER_ID.toString()}`,
    );
    expect(COMMANDER).toBe(`Role:${ROLE_ID.toString()}:${USER_ID.toString()}`);
    expect(LINKED_ALERT).toBe(`LinkedAlert:${ALERT_ID.toString()}`);
    expect(WorkspaceCreatedCardFacts.alertIncidentRule(ROLE_ID)).toBe(
      `AlertIncidentRule:${ROLE_ID.toString()}`,
    );
  });

  test("a person owning a record and a team with the same id are different facts, as are two people in one role", () => {
    expect(WorkspaceCreatedCardFacts.ownerUser(TEAM_ID)).not.toBe(
      WorkspaceCreatedCardFacts.ownerTeam(TEAM_ID),
    );
    expect(
      WorkspaceCreatedCardFacts.role({ roleId: ROLE_ID, userId: USER_ID }),
    ).not.toBe(
      WorkspaceCreatedCardFacts.role({ roleId: ROLE_ID, userId: TEAM_ID }),
    );
  });

  test("every kind of fact starts with its kind", () => {
    for (const kind of Object.values(WorkspaceCreatedCardFactKind)) {
      expect(
        [
          WorkspaceCreatedCardFacts.ownerUser(USER_ID),
          WorkspaceCreatedCardFacts.ownerTeam(TEAM_ID),
          COMMANDER,
          LINKED_ALERT,
          WorkspaceCreatedCardFacts.alertIncidentRule(ROLE_ID),
        ].some((fact: string): boolean => {
          return fact.startsWith(`${kind}:`);
        }),
      ).toBe(true);
    }
  });

  test("a list read back from JSON keeps its facts once each, and nothing that is not one", () => {
    expect(
      WorkspaceCreatedCardFacts.cleanFacts([
        OWNER_TEAM,
        OWNER_TEAM,
        "",
        "   ",
        7,
        null,
        { fact: OWNER_TEAM },
        COMMANDER,
      ]),
    ).toEqual([OWNER_TEAM, COMMANDER]);
    expect(WorkspaceCreatedCardFacts.cleanFacts(undefined)).toEqual([]);
    expect(WorkspaceCreatedCardFacts.cleanFacts(OWNER_TEAM)).toEqual([]);
    expect(WorkspaceCreatedCardFacts.cleanFacts({})).toEqual([]);
  });

  test("the record a message is checked against is the one its card is kept for, or none for a record with no card", () => {
    expect(
      WorkspaceCreatedCardFacts.getRecord({ incidentId: INCIDENT_ID }),
    ).toEqual({
      recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
      recordId: INCIDENT_ID,
    });

    const maintenanceId: ObjectID = ObjectID.generate();

    expect(
      WorkspaceCreatedCardFacts.getRecord({
        scheduledMaintenanceId: maintenanceId,
      })?.recordType,
    ).toBe(WorkspaceLiveMessageAnnouncementRecordType.ScheduledMaintenance);
    expect(
      WorkspaceCreatedCardFacts.getRecord({ monitorId: ObjectID.generate() }),
    ).toBeNull();
    expect(
      WorkspaceCreatedCardFacts.getRecord({
        onCallDutyPolicyId: ObjectID.generate(),
      }),
    ).toBeNull();
    expect(WorkspaceCreatedCardFacts.getRecord(undefined)).toBeNull();
  });
});

describe("where a held message's facts are on the card already", () => {
  async function whereShown(
    facts: Array<string> | undefined,
    notificationFor: { incidentId?: ObjectID; monitorId?: ObjectID } = {
      incidentId: INCIDENT_ID,
    },
  ): Promise<WorkspaceCreatedCardCoverage> {
    return await WorkspaceCreatedCardFacts.whereShown({
      projectId: PROJECT_ID,
      notificationFor: notificationFor,
      facts: facts,
    });
  }

  test("a channel whose card shows every fact the message names: it is not posted there", async () => {
    findByMessageKey.mockResolvedValue([
      keptCard({
        channelId: "C0INC49",
        messageData: { createdCardFacts: [OWNER_TEAM, COMMANDER] },
      }),
    ]);

    const coverage: WorkspaceCreatedCardCoverage = await whereShown([
      OWNER_TEAM,
    ]);

    expect(coverage).toEqual({
      shownIn: [{ workspaceType: WorkspaceType.Slack, channelId: "C0INC49" }],
      isMissingFromACard: false,
    });

    // The card the message is about is the one asked for.
    expect(findByMessageKey).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      messageKey: WorkspaceLiveMessageKey.forRecordAnnouncement(
        WorkspaceLiveMessageAnnouncementRecordType.Incident,
        INCIDENT_ID,
      ),
    });
  });

  test("a channel whose card read the record before one of them came in is posted to, and the card is told it misses it", async () => {
    findByMessageKey.mockResolvedValue([
      keptCard({
        channelId: "C0INC49",
        messageData: { createdCardFacts: [OWNER_TEAM] },
      }),
    ]);

    const coverage: WorkspaceCreatedCardCoverage = await whereShown([
      OWNER_TEAM,
      COMMANDER,
    ]);

    expect(coverage).toEqual({ shownIn: [], isMissingFromACard: true });
  });

  test("each channel is asked on its own: one whose card shows it all, one whose card does not", async () => {
    findByMessageKey.mockResolvedValue([
      keptCard({
        channelId: "C0INC49",
        messageData: { createdCardFacts: [LINKED_ALERT] },
      }),
      keptCard({
        workspaceType: WorkspaceType.MicrosoftTeams,
        channelId: "19:inc-49@thread.tacv2",
        messageData: { createdCardFacts: [] },
      }),
    ]);

    const coverage: WorkspaceCreatedCardCoverage = await whereShown([
      LINKED_ALERT,
    ]);

    expect(coverage.shownIn).toEqual([
      { workspaceType: WorkspaceType.Slack, channelId: "C0INC49" },
    ]);
    expect(coverage.isMissingFromACard).toBe(true);
  });

  test("a channel that keeps more than one post of the card shows what any of them shows", async () => {
    findByMessageKey.mockResolvedValue([
      keptCard({
        channelId: "C0INC49",
        messageData: { createdCardFacts: [OWNER_TEAM] },
      }),
      keptCard({
        channelId: "C0INC49",
        messageData: { createdCardFacts: [COMMANDER] },
      }),
    ]);

    expect((await whereShown([OWNER_TEAM, COMMANDER])).shownIn).toEqual([
      { workspaceType: WorkspaceType.Slack, channelId: "C0INC49" },
    ]);
  });

  test("the same channel id in two workspaces is two channels", async () => {
    findByMessageKey.mockResolvedValue([
      keptCard({
        workspaceType: WorkspaceType.Mattermost,
        channelId: "same-id",
        messageData: { createdCardFacts: [OWNER_TEAM] },
      }),
      keptCard({
        workspaceType: WorkspaceType.Matrix,
        channelId: "same-id",
        messageData: { createdCardFacts: [] },
      }),
    ]);

    const coverage: WorkspaceCreatedCardCoverage = await whereShown([
      OWNER_TEAM,
    ]);

    expect(coverage.shownIn).toEqual([
      { workspaceType: WorkspaceType.Mattermost, channelId: "same-id" },
    ]);
    expect(coverage.isMissingFromACard).toBe(true);
  });

  test("a card kept before cards said who is on a record, or a thread's first post in a channel the card never reached, shows nothing", async () => {
    findByMessageKey.mockResolvedValue([
      // Posted before #13787: its lead blocks, and no facts.
      keptCard({
        channelId: "C0OLD",
        messageData: { leadBlocks: [] },
      }),
      // A thread root WorkspaceRecordThreads kept for a late channel.
      keptCard({ channelId: "C0LATE", messageData: {} }),
    ]);

    expect(await whereShown([OWNER_TEAM])).toEqual({
      shownIn: [],
      isMissingFromACard: false,
    });
  });

  test("facts kept as anything but a list of text are no facts", async () => {
    findByMessageKey.mockResolvedValue([
      keptCard({
        channelId: "C0INC49",
        messageData: {
          createdCardFacts: OWNER_TEAM as unknown as Array<string>,
        },
      }),
    ]);

    expect((await whereShown([OWNER_TEAM])).shownIn).toEqual([]);
  });

  test("a card with no channel to name is passed over", async () => {
    const row: WorkspaceLiveMessage = keptCard({
      messageData: { createdCardFacts: [OWNER_TEAM] },
    });
    row.channelId = "";

    findByMessageKey.mockResolvedValue([row]);

    expect((await whereShown([OWNER_TEAM])).shownIn).toEqual([]);
  });

  test("a message that names no facts is posted everywhere, and no card is read for it", async () => {
    expect(await whereShown(undefined)).toEqual({
      shownIn: [],
      isMissingFromACard: false,
    });
    expect(await whereShown([])).toEqual({
      shownIn: [],
      isMissingFromACard: false,
    });
    expect(await whereShown(["", "  "])).toEqual({
      shownIn: [],
      isMissingFromACard: false,
    });
    expect(findByMessageKey).not.toHaveBeenCalled();
  });

  test("a message about a record with no Created card - a monitor - is posted everywhere, and nothing is read", async () => {
    expect(
      await whereShown([OWNER_TEAM], { monitorId: ObjectID.generate() }),
    ).toEqual({ shownIn: [], isMissingFromACard: false });
    expect(findByMessageKey).not.toHaveBeenCalled();
  });

  test("a record whose card was posted nowhere: posted everywhere", async () => {
    findByMessageKey.mockResolvedValue([]);

    expect(await whereShown([OWNER_TEAM])).toEqual({
      shownIn: [],
      isMissingFromACard: false,
    });
  });

  test("kept cards that cannot be read: posted everywhere, never thrown", async () => {
    findByMessageKey.mockRejectedValue(new Error("database is down"));

    await expect(whereShown([OWNER_TEAM])).resolves.toEqual({
      shownIn: [],
      isMissingFromACard: false,
    });
  });
});
