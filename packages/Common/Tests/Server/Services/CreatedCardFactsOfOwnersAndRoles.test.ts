import AlertEpisodeOwnerTeam from "../../../Models/DatabaseModels/AlertEpisodeOwnerTeam";
import AlertOwnerTeam from "../../../Models/DatabaseModels/AlertOwnerTeam";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IncidentEpisodeOwnerTeam from "../../../Models/DatabaseModels/IncidentEpisodeOwnerTeam";
import IncidentMember from "../../../Models/DatabaseModels/IncidentMember";
import IncidentOwnerTeam from "../../../Models/DatabaseModels/IncidentOwnerTeam";
import ScheduledMaintenanceOwnerTeam from "../../../Models/DatabaseModels/ScheduledMaintenanceOwnerTeam";
import ScheduledMaintenanceOwnerUser from "../../../Models/DatabaseModels/ScheduledMaintenanceOwnerUser";
import Team from "../../../Models/DatabaseModels/Team";
import AlertEpisodeFeedService from "../../../Server/Services/AlertEpisodeFeedService";
import AlertEpisodeOwnerTeamService from "../../../Server/Services/AlertEpisodeOwnerTeamService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertFeedService from "../../../Server/Services/AlertFeedService";
import AlertOwnerTeamService from "../../../Server/Services/AlertOwnerTeamService";
import AlertService from "../../../Server/Services/AlertService";
import IncidentEpisodeFeedService from "../../../Server/Services/IncidentEpisodeFeedService";
import IncidentEpisodeOwnerTeamService from "../../../Server/Services/IncidentEpisodeOwnerTeamService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentFeedService from "../../../Server/Services/IncidentFeedService";
import IncidentMemberService from "../../../Server/Services/IncidentMemberService";
import IncidentOwnerTeamService from "../../../Server/Services/IncidentOwnerTeamService";
import IncidentService from "../../../Server/Services/IncidentService";
import ScheduledMaintenanceFeedService from "../../../Server/Services/ScheduledMaintenanceFeedService";
import ScheduledMaintenanceOwnerTeamService from "../../../Server/Services/ScheduledMaintenanceOwnerTeamService";
import ScheduledMaintenanceOwnerUserService from "../../../Server/Services/ScheduledMaintenanceOwnerUserService";
import ScheduledMaintenanceService from "../../../Server/Services/ScheduledMaintenanceService";
import TeamService from "../../../Server/Services/TeamService";
import UserService from "../../../Server/Services/UserService";
import WorkspaceNotificationRuleService from "../../../Server/Services/WorkspaceNotificationRuleService";
import { OnCreate } from "../../../Server/Types/Database/Hooks";
import WorkspaceCreatedCardFacts from "../../../Server/Utils/Workspace/WorkspaceCreatedCardFacts";
import URL from "../../../Types/API/URL";
import ObjectID from "../../../Types/ObjectID";
import { mdText } from "../../../Utils/Markdown/FeedMarkdown";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../Server/Utils/Logger");

/*
 * WHAT AN OWNER OR A ROLE ADDED SAYS, AS A RECORD'S CREATED CARD SAYS IT
 * (#13787).
 *
 * A record declared with an owner rule's team, or with its declarer as
 * Incident Commander, wrote "Added team Overseers to the Incident INC-49
 * as the owner" and "took the Incident Commander role" in the same second
 * as the card that announces it. The card says them now; each of those
 * messages names what it says (createdCardFacts), so a channel whose card
 * says it already does not hear it again. A record's owners are said on the
 * cards of incidents, alerts, both kinds of episode and scheduled
 * maintenance; the owner users of the first four are held in
 * OwnerChangeActor.test.ts, everything else here.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "13787000-0000-4000-8000-000000000001",
);
const RECORD_ID: ObjectID = new ObjectID(
  "13787000-0000-4000-8000-000000000002",
);
const OVERSEERS: ObjectID = new ObjectID(
  "13787000-0000-4000-8000-0000000000b1",
);
const DEANE_ID: ObjectID = new ObjectID("13787000-0000-4000-8000-0000000000c1");
const VALERIA_ID: ObjectID = new ObjectID(
  "13787000-0000-4000-8000-0000000000c2",
);
const COMMANDER_ROLE: ObjectID = new ObjectID(
  "13787000-0000-4000-8000-0000000000d1",
);

const LINK: URL = URL.fromString("https://oneuptime.test/dashboard/records/1");

type CreateHook = {
  onCreateSuccess: (
    onCreate: OnCreate<BaseModel>,
    created: BaseModel,
  ) => Promise<BaseModel>;
};

interface OwnerKind {
  label: string;
  service: unknown;
  model: { new (): BaseModel };
  recordIdColumn: string;
  ownerColumn: "teamId" | "userId";
  feedService: unknown;
  feedMethod: string;
  recordService: unknown;
  recordAnswers: Record<string, unknown>;
  fact: string;
}

const NUMBER: { number: number; numberWithPrefix: string } = {
  number: 49,
  numberWithPrefix: "X-49",
};

const OWNER_KINDS: Array<OwnerKind> = [
  {
    label: "a team owning an incident",
    service: IncidentOwnerTeamService,
    model: IncidentOwnerTeam,
    recordIdColumn: "incidentId",
    ownerColumn: "teamId",
    feedService: IncidentFeedService,
    feedMethod: "createIncidentFeedItem",
    recordService: IncidentService,
    recordAnswers: {
      getIncidentNumber: NUMBER,
      getIncidentLinkInDashboard: LINK,
      getWorkspaceChannelForIncident: [],
    },
    fact: WorkspaceCreatedCardFacts.ownerTeam(OVERSEERS),
  },
  {
    label: "a team owning an alert",
    service: AlertOwnerTeamService,
    model: AlertOwnerTeam,
    recordIdColumn: "alertId",
    ownerColumn: "teamId",
    feedService: AlertFeedService,
    feedMethod: "createAlertFeedItem",
    recordService: AlertService,
    recordAnswers: {
      getAlertNumber: NUMBER,
      getAlertLinkInDashboard: LINK,
      getWorkspaceChannelForAlert: [],
    },
    fact: WorkspaceCreatedCardFacts.ownerTeam(OVERSEERS),
  },
  {
    label: "a team owning an incident episode",
    service: IncidentEpisodeOwnerTeamService,
    model: IncidentEpisodeOwnerTeam,
    recordIdColumn: "incidentEpisodeId",
    ownerColumn: "teamId",
    feedService: IncidentEpisodeFeedService,
    feedMethod: "createIncidentEpisodeFeedItem",
    recordService: IncidentEpisodeService,
    recordAnswers: {
      getEpisodeNumber: NUMBER,
      getEpisodeLinkInDashboard: LINK,
      findOneById: null,
    },
    fact: WorkspaceCreatedCardFacts.ownerTeam(OVERSEERS),
  },
  {
    label: "a team owning an alert episode",
    service: AlertEpisodeOwnerTeamService,
    model: AlertEpisodeOwnerTeam,
    recordIdColumn: "alertEpisodeId",
    ownerColumn: "teamId",
    feedService: AlertEpisodeFeedService,
    feedMethod: "createAlertEpisodeFeedItem",
    recordService: AlertEpisodeService,
    recordAnswers: {
      getEpisodeNumber: NUMBER,
      getEpisodeLinkInDashboard: LINK,
      findOneById: null,
    },
    fact: WorkspaceCreatedCardFacts.ownerTeam(OVERSEERS),
  },
  {
    label: "a team owning a scheduled maintenance event",
    service: ScheduledMaintenanceOwnerTeamService,
    model: ScheduledMaintenanceOwnerTeam,
    recordIdColumn: "scheduledMaintenanceId",
    ownerColumn: "teamId",
    feedService: ScheduledMaintenanceFeedService,
    feedMethod: "createScheduledMaintenanceFeedItem",
    recordService: ScheduledMaintenanceService,
    recordAnswers: {
      getScheduledMaintenanceMarkdownLink: mdText`[Scheduled Maintenance X-49](${LINK.toString()})`,
      getWorkspaceChannelForScheduledMaintenance: [],
    },
    fact: WorkspaceCreatedCardFacts.ownerTeam(OVERSEERS),
  },
  {
    label: "a person owning a scheduled maintenance event",
    service: ScheduledMaintenanceOwnerUserService,
    model: ScheduledMaintenanceOwnerUser,
    recordIdColumn: "scheduledMaintenanceId",
    ownerColumn: "userId",
    feedService: ScheduledMaintenanceFeedService,
    feedMethod: "createScheduledMaintenanceFeedItem",
    recordService: ScheduledMaintenanceService,
    recordAnswers: {
      getScheduledMaintenanceMarkdownLink: mdText`[Scheduled Maintenance X-49](${LINK.toString()})`,
      getWorkspaceChannelForScheduledMaintenance: [],
    },
    fact: WorkspaceCreatedCardFacts.ownerUser(DEANE_ID),
  },
];

let feedCalls: Array<Record<string, unknown>>;

beforeEach(() => {
  feedCalls = [];

  jest.spyOn(TeamService, "findOneById").mockImplementation((async () => {
    const team: Team = new Team();
    team.id = OVERSEERS;
    team.name = "Overseers";
    return team;
  }) as never);

  jest
    .spyOn(UserService, "getUserMarkdownString")
    .mockResolvedValue(mdText`**${"Deane Looi"}**` as never);

  jest
    .spyOn(
      WorkspaceNotificationRuleService,
      "getNotificationRulesWhereInviteOwnersIsTrue",
    )
    .mockResolvedValue([]);
  jest
    .spyOn(
      WorkspaceNotificationRuleService,
      "inviteTeamsBasedOnRulesAndWorkspaceChannels",
    )
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(
      WorkspaceNotificationRuleService,
      "inviteUsersBasedOnRulesAndWorkspaceChannels",
    )
    .mockResolvedValue(undefined as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

function created(model: BaseModel): OnCreate<BaseModel> {
  return {
    createBy: {
      data: model,
      props: { tenantId: PROJECT_ID, userId: VALERIA_ID },
    },
    carryForward: null,
  } as OnCreate<BaseModel>;
}

describe.each(OWNER_KINDS)("$label, added", (kind: OwnerKind) => {
  beforeEach(() => {
    jest
      .spyOn(
        kind.feedService as Record<string, () => Promise<void>>,
        kind.feedMethod,
      )
      .mockImplementation((async (data: Record<string, unknown>) => {
        feedCalls.push(data);
      }) as never);

    for (const [method, answer] of Object.entries(kind.recordAnswers)) {
      jest
        .spyOn(kind.recordService as Record<string, () => unknown>, method)
        .mockResolvedValue(answer as never);
    }
  });

  test("its message names the owner it adds, as the record's Created card names them", async () => {
    const row: BaseModel = new kind.model();
    row._id = ObjectID.generate().toString();
    row.setColumnValue("projectId", PROJECT_ID);
    row.setColumnValue(kind.recordIdColumn, RECORD_ID);
    row.setColumnValue(
      kind.ownerColumn,
      kind.ownerColumn === "teamId" ? OVERSEERS : DEANE_ID,
    );

    await (kind.service as unknown as CreateHook).onCreateSuccess(
      created(row),
      row,
    );

    expect(feedCalls).toHaveLength(1);
    expect(feedCalls[0]!["workspaceNotification"]).toEqual({
      sendWorkspaceNotification: true,
      leadWithAuthor: true,
      createdCardFacts: [kind.fact],
    });
  });
});

describe("a role given on an incident", () => {
  type MemberServiceView = {
    getRoleName: () => Promise<string>;
    getIncidentMarkdown: () => Promise<unknown>;
    inviteToIncidentChannels: () => Promise<void>;
  };

  beforeEach(() => {
    const view: MemberServiceView =
      IncidentMemberService as unknown as MemberServiceView;

    jest.spyOn(view, "getRoleName").mockResolvedValue("Incident Commander");
    jest
      .spyOn(view, "getIncidentMarkdown")
      .mockResolvedValue(
        mdText`[Incident INC-49](${LINK.toString()})` as never,
      );
    jest
      .spyOn(view, "inviteToIncidentChannels")
      .mockResolvedValue(undefined);

    jest
      .spyOn(IncidentFeedService, "createIncidentFeedItem")
      .mockImplementation((async (data: Record<string, unknown>) => {
        feedCalls.push(data);
      }) as never);
  });

  function member(incidentRoleId: ObjectID | undefined): IncidentMember {
    const row: IncidentMember = new IncidentMember();
    row.id = ObjectID.generate();
    row.projectId = PROJECT_ID;
    row.incidentId = RECORD_ID;
    row.userId = DEANE_ID;
    if (incidentRoleId) {
      row.incidentRoleId = incidentRoleId;
    }
    return row;
  }

  test("REGRESSION: 'took the Incident Commander role' names the role and its holder, as the incident's Created card does", async () => {
    const row: IncidentMember = member(COMMANDER_ROLE);

    await IncidentMemberService.onCreateSuccess(
      created(row) as unknown as OnCreate<IncidentMember>,
      row,
    );

    expect(feedCalls).toHaveLength(1);
    expect(feedCalls[0]!["workspaceNotification"]).toEqual({
      sendWorkspaceNotification: true,
      leadWithAuthor: true,
      createdCardFacts: [
        WorkspaceCreatedCardFacts.role({
          roleId: COMMANDER_ROLE,
          userId: DEANE_ID,
        }),
      ],
    });
  });

  test("a member with no role names nothing a card shows: posted wherever its rules send it", async () => {
    const row: IncidentMember = member(undefined);

    await IncidentMemberService.onCreateSuccess(
      created(row) as unknown as OnCreate<IncidentMember>,
      row,
    );

    expect(feedCalls[0]!["workspaceNotification"]).toEqual({
      sendWorkspaceNotification: true,
      leadWithAuthor: true,
    });
  });
});
