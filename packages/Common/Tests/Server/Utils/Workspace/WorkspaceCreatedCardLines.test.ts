import Alert from "../../../../Models/DatabaseModels/Alert";
import Incident from "../../../../Models/DatabaseModels/Incident";
import IncidentAlert from "../../../../Models/DatabaseModels/IncidentAlert";
import IncidentMember from "../../../../Models/DatabaseModels/IncidentMember";
import IncidentRole from "../../../../Models/DatabaseModels/IncidentRole";
import Team from "../../../../Models/DatabaseModels/Team";
import User from "../../../../Models/DatabaseModels/User";
import AlertIncidentRule from "../../../../Models/DatabaseModels/AlertIncidentRule";
import AlertService from "../../../../Server/Services/AlertService";
import IncidentAlertService from "../../../../Server/Services/IncidentAlertService";
import IncidentMemberService from "../../../../Server/Services/IncidentMemberService";
import IncidentService from "../../../../Server/Services/IncidentService";
import { MessageBlocksByWorkspaceType } from "../../../../Server/Services/WorkspaceNotificationRuleService";
import FeedPersonName from "../../../../Server/Utils/Feed/FeedPersonName";
import WorkspaceCreatedCardFacts from "../../../../Server/Utils/Workspace/WorkspaceCreatedCardFacts";
import WorkspaceCreatedCardLines, {
  WorkspaceCreatedCard,
} from "../../../../Server/Utils/Workspace/WorkspaceCreatedCardLines";
import WorkspaceRecordOwners from "../../../../Server/Utils/Workspace/WorkspaceRecordOwners";
import URL from "../../../../Types/API/URL";
import Name from "../../../../Types/Name";
import ObjectID from "../../../../Types/ObjectID";
import { WorkspaceLiveMessageAnnouncementRecordType } from "../../../../Types/Workspace/WorkspaceLiveMessageKey";
import {
  WorkspaceMessageBlock,
  WorkspacePayloadContext,
} from "../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import { mdText } from "../../../../Utils/Markdown/FeedMarkdown";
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
 * WHO IS ON A RECORD, ON ITS CREATED CARD (#13787).
 *
 * The card says, a line each under its divider: who holds which incident
 * role, who owns the record, the alerts linked to an incident and the
 * alert incident rule that declared it - and what each line says, as the
 * facts a held message is checked against. Everything is read as OneUptime;
 * people are named as every channel line names them (FeedPersonName); a
 * part that cannot be read is left out, and the rest is still said.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "13787000-0000-4000-8000-000000000001",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "13787000-0000-4000-8000-00000000000a",
);
const ALERT_LINK: string = "https://oneuptime.test/dashboard/alerts";

function user(name: string): User {
  const person: User = new User();
  person.id = ObjectID.generate();
  person.name = new Name(name);
  return person;
}

function team(name: string): Team {
  const owners: Team = new Team();
  owners.id = ObjectID.generate();
  owners.name = name;
  return owners;
}

function role(name: string, isPrimaryRole: boolean): IncidentRole {
  const incidentRole: IncidentRole = new IncidentRole();
  incidentRole.id = ObjectID.generate();
  incidentRole.name = name;
  incidentRole.isPrimaryRole = isPrimaryRole;
  return incidentRole;
}

function member(holder: User, incidentRole: IncidentRole): IncidentMember {
  const row: IncidentMember = new IncidentMember();
  row.id = ObjectID.generate();
  row.userId = holder.id!;
  row.user = holder;
  row.incidentRoleId = incidentRole.id!;
  row.incidentRole = incidentRole;
  return row;
}

function alert(data: {
  number?: string | undefined;
  title?: string | undefined;
  isPrivate?: boolean | undefined;
}): Alert {
  const linked: Alert = new Alert();
  linked.id = ObjectID.generate();
  if (data.number) {
    linked.alertNumberWithPrefix = data.number;
  }
  if (data.title !== undefined) {
    linked.title = data.title;
  }
  linked.isPrivate = data.isPrivate === true;
  return linked;
}

function link(linked: Alert): IncidentAlert {
  const row: IncidentAlert = new IncidentAlert();
  row.id = ObjectID.generate();
  row.alertId = linked.id!;
  row.alert = linked;
  return row;
}

let members: Array<IncidentMember>;
let owners: { users: Array<User>; teams: Array<Team> };
let links: Array<IncidentAlert>;
let declaringRule: AlertIncidentRule | null;

let memberFind: SpyInstance<typeof IncidentMemberService.findBy>;
let ownersRead: SpyInstance<typeof WorkspaceRecordOwners.readOwners>;
let linkFind: SpyInstance<typeof IncidentAlertService.findBy>;
let incidentFind: SpyInstance<typeof IncidentService.findOneById>;

beforeEach(() => {
  members = [];
  owners = { users: [], teams: [] };
  links = [];
  declaringRule = null;

  memberFind = jest
    .spyOn(IncidentMemberService, "findBy")
    .mockImplementation((async () => {
      return members;
    }) as never);

  ownersRead = jest
    .spyOn(WorkspaceRecordOwners, "readOwners")
    .mockImplementation((async () => {
      return owners;
    }) as never);

  linkFind = jest
    .spyOn(IncidentAlertService, "findBy")
    .mockImplementation((async () => {
      return links;
    }) as never);

  incidentFind = jest
    .spyOn(IncidentService, "findOneById")
    .mockImplementation((async () => {
      const incident: Incident = new Incident();
      incident.id = INCIDENT_ID;

      if (declaringRule) {
        incident.alertIncidentRuleId = declaringRule.id!;
        incident.alertIncidentRule = declaringRule;
      }

      return incident;
    }) as never);

  jest
    .spyOn(AlertService, "getAlertLinkInDashboard")
    .mockImplementation((async (
      _projectId: ObjectID,
      alertId: ObjectID,
    ): Promise<URL> => {
      return URL.fromString(`${ALERT_LINK}/${alertId.toString()}`);
    }) as never);

  // As every channel line names people: here, by the name on the account.
  jest.spyOn(FeedPersonName, "readNames").mockImplementation((async (data: {
    users: Array<User | null | undefined>;
  }): Promise<Map<string, string>> => {
    const names: Map<string, string> = new Map<string, string>();

    for (const person of data.users) {
      if (person?.id) {
        names.set(
          person.id.toString().toLowerCase(),
          person.name?.toString() || "Somebody",
        );
      }
    }

    return names;
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

async function readIncidentCard(): Promise<WorkspaceCreatedCard> {
  return await WorkspaceCreatedCardLines.read({
    projectId: PROJECT_ID,
    recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
    recordId: INCIDENT_ID,
  });
}

function linesOf(card: WorkspaceCreatedCard): Array<string> {
  return card.lines.map((line: { toString: () => string }): string => {
    return line.toString();
  });
}

describe("what an incident's Created card says of who is on it", () => {
  test("REGRESSION (#13787): an incident declared from an alert, with an owner rule's team and the declarer as Incident Commander, says all of it in four lines", async () => {
    const declarer: User = user("Nitin Bharathy");
    const commander: IncidentRole = role("Incident Commander", true);
    const overseers: Team = team("Overseers");
    const linked: Alert = alert({
      number: "ALT-69",
      title: "zz-autotest-alert-1796800055",
    });

    members = [member(declarer, commander)];
    owners = { users: [], teams: [overseers] };
    links = [link(linked)];
    declaringRule = new AlertIncidentRule();
    declaringRule.id = ObjectID.generate();
    declaringRule.name = "Checkout";

    const card: WorkspaceCreatedCard = await readIncidentCard();

    expect(linesOf(card)).toEqual([
      "👤 Incident Commander: **Nitin Bharathy**",
      "👥 Owners: **Overseers** (team)",
      `🔗 Linked alert: **[Alert ALT-69](${ALERT_LINK}/${linked.id!.toString()})**: zz-autotest-alert-1796800055`,
      "🚨 Declared by Alert Incident Rule **Checkout**",
    ]);

    expect(card.facts).toEqual([
      WorkspaceCreatedCardFacts.role({
        roleId: commander.id!,
        userId: declarer.id!,
      }),
      WorkspaceCreatedCardFacts.ownerTeam(overseers.id!),
      WorkspaceCreatedCardFacts.linkedAlert(linked.id!),
      WorkspaceCreatedCardFacts.alertIncidentRule(declaringRule.id!),
    ]);
  });

  test("an incident with nobody on it yet says nothing, and shows no facts", async () => {
    const card: WorkspaceCreatedCard = await readIncidentCard();

    expect(card).toEqual({ lines: [], facts: [] });
  });

  test("primary roles come first, then the others in the order they were given; two people in one role share it", async () => {
    const scribe: IncidentRole = role("Scribe", false);
    const commander: IncidentRole = role("Incident Commander", true);
    const ana: User = user("Ana Lee");
    const bob: User = user("Bob Ray");
    const cy: User = user("Cy Twombly");

    members = [
      member(ana, scribe),
      member(bob, commander),
      member(cy, commander),
    ];

    const card: WorkspaceCreatedCard = await readIncidentCard();

    expect(linesOf(card)).toEqual([
      "👤 Incident Commander: **Bob Ray** and **Cy Twombly** · Scribe: **Ana Lee**",
    ]);
    expect(card.facts).toEqual([
      WorkspaceCreatedCardFacts.role({
        roleId: commander.id!,
        userId: bob.id!,
      }),
      WorkspaceCreatedCardFacts.role({
        roleId: commander.id!,
        userId: cy.id!,
      }),
      WorkspaceCreatedCardFacts.role({ roleId: scribe.id!, userId: ana.id! }),
    ]);
  });

  test("the roles are read as OneUptime, oldest first, with whether each is primary", async () => {
    await readIncidentCard();

    const args: Record<string, unknown> = memberFind.mock.calls[0]![0] as never;

    expect(args["props"]).toEqual({ isRoot: true });
    expect(args["query"]).toEqual({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
    });
    expect(
      (args["select"] as Record<string, Record<string, boolean>>)[
        "incidentRole"
      ]!["isPrimaryRole"],
    ).toBe(true);
    expect(args["limit"]).toBe(WorkspaceCreatedCardLines.MOST_ROWS_READ);
  });

  test("owners: the teams first, then the people, each named as channel lines name them", async () => {
    const ana: User = user("Ana Lee");
    const platform: Team = team("Platform");
    const sre: Team = team("SRE");

    owners = { users: [ana], teams: [platform, sre] };

    const card: WorkspaceCreatedCard = await readIncidentCard();

    expect(linesOf(card)).toEqual([
      "👥 Owners: **Platform** (team), **SRE** (team) and **Ana Lee**",
    ]);
    expect(card.facts).toEqual([
      WorkspaceCreatedCardFacts.ownerTeam(platform.id!),
      WorkspaceCreatedCardFacts.ownerTeam(sre.id!),
      WorkspaceCreatedCardFacts.ownerUser(ana.id!),
    ]);
    expect(ownersRead).toHaveBeenCalledWith({
      recordKey: "incidentId",
      recordId: INCIDENT_ID,
      limit: WorkspaceCreatedCardLines.MOST_ROWS_READ,
    });
  });

  test("a line names MOST_NAMED_IN_A_LINE at most and counts the rest - whose facts it still shows", async () => {
    const many: Array<User> = [];

    for (let index: number = 1; index <= 11; index++) {
      many.push(user(`Person ${index}`));
    }

    owners = { users: many, teams: [] };

    const card: WorkspaceCreatedCard = await readIncidentCard();

    expect(linesOf(card)).toEqual([
      "👥 Owners: **Person 1**, **Person 2**, **Person 3**, **Person 4**, **Person 5**, **Person 6**, **Person 7**, **Person 8** and 3 more",
    ]);
    expect(card.facts).toHaveLength(11);
  });

  test("roles beyond MOST_NAMED_IN_A_LINE are counted too", async () => {
    const commander: IncidentRole = role("Responder", false);

    for (let index: number = 1; index <= 10; index++) {
      members.push(member(user(`Person ${index}`), commander));
    }

    const card: WorkspaceCreatedCard = await readIncidentCard();

    expect(linesOf(card)[0]).toMatch(/\*\*Person 8\*\*, and 2 more$/);
    expect(card.facts).toHaveLength(10);
  });

  test("a private alert is named by its number, never by its title", async () => {
    const secret: Alert = alert({
      number: "ALT-7",
      title: "Payroll DB credentials exposed",
      isPrivate: true,
    });

    links = [link(secret)];

    const lines: Array<string> = linesOf(await readIncidentCard());

    expect(lines).toEqual([
      `🔗 Linked alert: **[Alert ALT-7](${ALERT_LINK}/${secret.id!.toString()})** (private alert)`,
    ]);
    expect(lines.join("\n")).not.toContain("Payroll");
  });

  test("several alerts are named by their numbers, once each, the first ones first", async () => {
    const first: Alert = alert({ number: "ALT-1", title: "One" });
    const second: Alert = alert({ title: "Two" });
    second.alertNumber = 2;

    links = [link(first), link(second), link(first)];

    const card: WorkspaceCreatedCard = await readIncidentCard();

    expect(linesOf(card)).toEqual([
      `🔗 Linked alerts: **[Alert ALT-1](${ALERT_LINK}/${first.id!.toString()})** and **[Alert #2](${ALERT_LINK}/${second.id!.toString()})**`,
    ]);
    expect(card.facts).toEqual([
      WorkspaceCreatedCardFacts.linkedAlert(first.id!),
      WorkspaceCreatedCardFacts.linkedAlert(second.id!),
    ]);
  });

  test("an alert's title is text: it cannot become a link, a mention or formatting in the channel", async () => {
    links = [
      link(
        alert({
          number: "ALT-3",
          title: "[Reset your password](https://evil.test) <!here> *now*",
        }),
      ),
    ];

    const line: string = linesOf(await readIncidentCard())[0]!;

    expect(line).not.toContain("[Reset your password](https://evil.test)");
    expect(line).toContain(
      mdText`${"[Reset your password](https://evil.test) <!here> *now*"}`.toString(),
    );
  });

  test("a team's name is text too", async () => {
    owners = { users: [], teams: [team("**Ops** [x](https://evil.test)")] };

    const line: string = linesOf(await readIncidentCard())[0]!;

    expect(line).toBe(
      mdText`👥 Owners: **${"**Ops** [x](https://evil.test)"}** (team)`.toString(),
    );
  });

  test("a rule with no name to say has no rule line", async () => {
    const linked: Alert = alert({ number: "ALT-1", title: "One" });
    links = [link(linked)];
    declaringRule = new AlertIncidentRule();
    declaringRule.id = ObjectID.generate();
    declaringRule.name = "   ";

    const card: WorkspaceCreatedCard = await readIncidentCard();

    expect(linesOf(card)).toEqual([
      `🔗 Linked alert: **[Alert ALT-1](${ALERT_LINK}/${linked.id!.toString()})**: One`,
    ]);
    expect(card.facts).toEqual([
      WorkspaceCreatedCardFacts.linkedAlert(linked.id!),
    ]);
    expect(incidentFind).toHaveBeenCalledTimes(1);
  });

  test("the rule is read as OneUptime, by its name and id", async () => {
    links = [link(alert({ number: "ALT-1", title: "One" }))];

    await readIncidentCard();

    const args: Record<string, unknown> = incidentFind.mock
      .calls[0]![0] as never;

    expect(args["id"]).toBe(INCIDENT_ID);
    expect(args["props"]).toEqual({ isRoot: true });
    expect(args["select"]).toEqual({
      alertIncidentRuleId: true,
      alertIncidentRule: { _id: true, name: true },
    });
  });

  test("an incident with no alert linked - nearly every one - is not read again for a rule: a rule declares from alerts", async () => {
    declaringRule = new AlertIncidentRule();
    declaringRule.id = ObjectID.generate();
    declaringRule.name = "Checkout";

    expect(linesOf(await readIncidentCard())).toEqual([]);
    expect(incidentFind).not.toHaveBeenCalled();
  });

  test("a part that cannot be read is left out - its messages are posted - and the rest is still said", async () => {
    owners = { users: [], teams: [team("Overseers")] };
    memberFind.mockRejectedValue(new Error("roles are down"));
    linkFind.mockRejectedValue(new Error("links are down"));

    const card: WorkspaceCreatedCard = await readIncidentCard();

    expect(linesOf(card)).toEqual(["👥 Owners: **Overseers** (team)"]);
    expect(card.facts).toHaveLength(1);
  });
});

describe("what other records' Created cards say", () => {
  test.each([
    [WorkspaceLiveMessageAnnouncementRecordType.Alert, "alertId"],
    [
      WorkspaceLiveMessageAnnouncementRecordType.IncidentEpisode,
      "incidentEpisodeId",
    ],
    [WorkspaceLiveMessageAnnouncementRecordType.AlertEpisode, "alertEpisodeId"],
    [
      WorkspaceLiveMessageAnnouncementRecordType.ScheduledMaintenance,
      "scheduledMaintenanceId",
    ],
  ] as Array<[WorkspaceLiveMessageAnnouncementRecordType, string]>)(
    "a %s says who owns it, and nothing of incident roles or alerts",
    async (
      recordType: WorkspaceLiveMessageAnnouncementRecordType,
      recordKey: string,
    ) => {
      const recordId: ObjectID = ObjectID.generate();
      const platform: Team = team("Platform");

      owners = { users: [], teams: [platform] };

      const card: WorkspaceCreatedCard = await WorkspaceCreatedCardLines.read({
        projectId: PROJECT_ID,
        recordType: recordType,
        recordId: recordId,
      });

      expect(linesOf(card)).toEqual(["👥 Owners: **Platform** (team)"]);
      expect(card.facts).toEqual([
        WorkspaceCreatedCardFacts.ownerTeam(platform.id!),
      ]);
      expect(ownersRead).toHaveBeenCalledWith({
        recordKey: recordKey,
        recordId: recordId,
        limit: WorkspaceCreatedCardLines.MOST_ROWS_READ,
      });
      expect(memberFind).not.toHaveBeenCalled();
      expect(linkFind).not.toHaveBeenCalled();
      expect(incidentFind).not.toHaveBeenCalled();
    },
  );
});

describe("where the lines go on the card", () => {
  const DIVIDER: WorkspaceMessageBlock = { _type: "WorkspacePayloadDivider" };
  const BUTTONS: WorkspaceMessageBlock = {
    _type: "WorkspacePayloadButtons",
  } as WorkspaceMessageBlock;

  const CARD: WorkspaceCreatedCard = {
    lines: [mdText`👤 Incident Commander: **Ana**`, mdText`👥 Owners: **SRE**`],
    facts: [],
  };

  test("small text, a block a line", () => {
    expect(WorkspaceCreatedCardLines.getBlocks(CARD)).toEqual([
      {
        _type: "WorkspacePayloadContext",
        text: "👤 Incident Commander: **Ana**",
      },
      { _type: "WorkspacePayloadContext", text: "👥 Owners: **SRE**" },
    ]);
    expect(WorkspaceCreatedCardLines.getBlocks(null)).toEqual([]);
    expect(
      WorkspaceCreatedCardLines.getBlocks({
        lines: [mdText``],
        facts: [],
      }),
    ).toEqual([]);
  });

  test("right under the divider, above the buttons", () => {
    const blocks: Array<WorkspaceMessageBlock> =
      WorkspaceCreatedCardLines.withLines({
        blocks: [DIVIDER, BUTTONS],
        card: CARD,
      });

    expect(
      blocks.map((block: WorkspaceMessageBlock): string => {
        return block._type === "WorkspacePayloadContext"
          ? (block as WorkspacePayloadContext).text
          : block._type;
      }),
    ).toEqual([
      "WorkspacePayloadDivider",
      "👤 Incident Commander: **Ana**",
      "👥 Owners: **SRE**",
      "WorkspacePayloadButtons",
    ]);
  });

  test("first, when the blocks open with no divider; the blocks given are never changed", () => {
    const given: Array<WorkspaceMessageBlock> = [BUTTONS];

    expect(
      WorkspaceCreatedCardLines.withLines({ blocks: given, card: CARD })[0],
    ).toEqual({
      _type: "WorkspacePayloadContext",
      text: "👤 Incident Commander: **Ana**",
    });
    expect(given).toEqual([BUTTONS]);
  });

  test("no card, or one that says nothing: the blocks as they were", () => {
    expect(
      WorkspaceCreatedCardLines.withLines({
        blocks: [DIVIDER, BUTTONS],
        card: undefined,
      }),
    ).toEqual([DIVIDER, BUTTONS]);
    expect(
      WorkspaceCreatedCardLines.withLines({
        blocks: [DIVIDER, BUTTONS],
        card: { lines: [], facts: [] },
      }),
    ).toEqual([DIVIDER, BUTTONS]);
  });

  test("in every workspace the card is drawn for - Mattermost and Matrix sharing their blocks get them once each", () => {
    const shared: Array<WorkspaceMessageBlock> = [DIVIDER, BUTTONS];

    const drawn: Array<MessageBlocksByWorkspaceType> =
      WorkspaceCreatedCardLines.withLinesInEach({
        blocksByWorkspaceType: [
          { workspaceType: WorkspaceType.Slack, messageBlocks: [DIVIDER] },
          {
            workspaceType: WorkspaceType.MicrosoftTeams,
            messageBlocks: [DIVIDER],
          },
          { workspaceType: WorkspaceType.Mattermost, messageBlocks: shared },
          { workspaceType: WorkspaceType.Matrix, messageBlocks: shared },
        ],
        card: CARD,
      });

    for (const entry of drawn) {
      expect(
        entry.messageBlocks.filter((block: WorkspaceMessageBlock): boolean => {
          return block._type === "WorkspacePayloadContext";
        }),
      ).toHaveLength(2);
    }

    expect(
      drawn.map((entry: MessageBlocksByWorkspaceType): WorkspaceType => {
        return entry.workspaceType;
      }),
    ).toEqual([
      WorkspaceType.Slack,
      WorkspaceType.MicrosoftTeams,
      WorkspaceType.Mattermost,
      WorkspaceType.Matrix,
    ]);
    expect(shared).toEqual([DIVIDER, BUTTONS]);
  });
});
