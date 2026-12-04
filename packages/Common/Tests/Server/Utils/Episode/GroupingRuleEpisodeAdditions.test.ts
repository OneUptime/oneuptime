import { AlertEpisodeFeedEventType } from "../../../../Models/DatabaseModels/AlertEpisodeFeed";
import { IncidentEpisodeFeedEventType } from "../../../../Models/DatabaseModels/IncidentEpisodeFeed";
import IncidentEpisodeRoleMember from "../../../../Models/DatabaseModels/IncidentEpisodeRoleMember";
import AlertEpisodeFeedService from "../../../../Server/Services/AlertEpisodeFeedService";
import IncidentEpisodeFeedService from "../../../../Server/Services/IncidentEpisodeFeedService";
import IncidentEpisodeRoleMemberService from "../../../../Server/Services/IncidentEpisodeRoleMemberService";
import TeamMemberService from "../../../../Server/Services/TeamMemberService";
import CreateBy from "../../../../Server/Types/Database/CreateBy";
import CountBy from "../../../../Server/Types/Database/CountBy";
import GroupingRuleEpisodeAdditionsUtil, {
  GROUPING_RULE_ADDITIONS_KEY,
  GroupingRuleEpisodeAdditions,
} from "../../../../Server/Utils/Episode/GroupingRuleEpisodeAdditions";
import logger from "../../../../Server/Utils/Logger";
import { Green500 } from "../../../../Types/BrandColors";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import PositiveNumber from "../../../../Types/PositiveNumber";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * WHAT A GROUPING RULE ADDS TO THE EPISODE IT OPENS, HANDED OVER WITH THE
 * CREATE (#12693).
 *
 * An incident rule's member role assignments and either rule's "Episode
 * Created by grouping rule" entry used to be added by the engine once the
 * episode's create had returned, so a server that stopped right then lost
 * them. Now the create carries them - OneUptime's own create only - and
 * the episode's own first steps add them, where it was made or in its
 * follow-up job. Either may run them again: nothing is added twice, and
 * nothing here throws. The database is stood in for.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12693000-0000-4000-8000-0000000000a1",
);
const EPISODE_ID: ObjectID = new ObjectID(
  "12693000-0000-4000-8000-0000000000e1",
);
const ADA: string = "12693000-0000-4000-8000-000000000001";
const BOB: string = "12693000-0000-4000-8000-000000000002";
// Left the project since the rule was saved.
const EVE: string = "12693000-0000-4000-8000-0000000000ee";
const COMMANDER: string = "12693000-0000-4000-8000-0000000000c1";
const SCRIBE: string = "12693000-0000-4000-8000-0000000000c2";

const ENTRY: { feedInfoInMarkdown: string; moreInformationInMarkdown: string } =
  {
    feedInfoInMarkdown:
      "**Episode Created** by grouping rule **Payments storms**",
    moreInformationInMarkdown:
      "**Rule:** Payments storms\n\n**Grouping Key:** default",
  };

const MEMBERS: Array<string> = [ADA, BOB];

describe("GroupingRuleEpisodeAdditions: what the create carries", () => {
  test("carries the rule's member roles and its entry under one key, as they read back", () => {
    const props: JSONObject = GroupingRuleEpisodeAdditionsUtil.toMiscDataProps({
      memberRoles: [{ userId: ADA, roleId: COMMANDER }],
      createdEntry: ENTRY,
    });

    expect(Object.keys(props)).toEqual([GROUPING_RULE_ADDITIONS_KEY]);
    expect(JSON.parse(JSON.stringify(props))).toEqual({
      [GROUPING_RULE_ADDITIONS_KEY]: {
        memberRoles: [{ userId: ADA, roleId: COMMANDER }],
        createdEntry: ENTRY,
      },
    });
  });

  test("carries nothing when there is nothing to carry", () => {
    expect(
      GroupingRuleEpisodeAdditionsUtil.toMiscDataProps({
        memberRoles: [],
        createdEntry: undefined,
      }),
    ).toEqual({});
  });

  test("a role that names no valid user or role is not carried", () => {
    const props: JSONObject = GroupingRuleEpisodeAdditionsUtil.toMiscDataProps({
      memberRoles: [
        { userId: "not-a-uuid", roleId: COMMANDER },
        { userId: BOB, roleId: "" },
        { userId: ADA, roleId: SCRIBE },
      ],
    });

    expect(props).toEqual({
      [GROUPING_RULE_ADDITIONS_KEY]: {
        memberRoles: [{ userId: ADA, roleId: SCRIBE }],
      },
    });
  });

  test("an incident rule's assignments become its member roles; one that names no role or no user is left out, as it always was", () => {
    expect(
      GroupingRuleEpisodeAdditionsUtil.memberRolesOf([
        { userId: ADA, incidentRoleId: COMMANDER },
        { userId: new ObjectID(BOB), incidentRoleId: new ObjectID(SCRIBE) },
        { userId: ADA, incidentRoleId: "" },
        { userId: undefined, incidentRoleId: SCRIBE },
        null as unknown as { userId: string; incidentRoleId: string },
      ]),
    ).toEqual([
      { userId: ADA, roleId: COMMANDER },
      { userId: BOB, roleId: SCRIBE },
    ]);

    expect(GroupingRuleEpisodeAdditionsUtil.memberRolesOf(undefined)).toEqual(
      [],
    );
    expect(GroupingRuleEpisodeAdditionsUtil.memberRolesOf(null)).toEqual([]);
  });

  test("only OneUptime's own create carries them: a request's misc data is whatever its body says", () => {
    const miscDataProps: JSONObject =
      GroupingRuleEpisodeAdditionsUtil.toMiscDataProps({
        memberRoles: [{ userId: ADA, roleId: COMMANDER }],
        createdEntry: ENTRY,
      });

    expect(
      GroupingRuleEpisodeAdditionsUtil.fromCreate({
        miscDataProps: miscDataProps,
        props: { isRoot: true },
      }),
    ).toEqual({
      memberRoles: [{ userId: ADA, roleId: COMMANDER }],
      createdEntry: ENTRY,
    });

    expect(
      GroupingRuleEpisodeAdditionsUtil.fromCreate({
        miscDataProps: miscDataProps,
        props: { userId: new ObjectID(ADA) },
      }),
    ).toBeNull();
    expect(
      GroupingRuleEpisodeAdditionsUtil.fromCreate({
        miscDataProps: miscDataProps,
        props: { isMasterAdmin: true },
      }),
    ).toBeNull();
    expect(
      GroupingRuleEpisodeAdditionsUtil.fromCreate({
        miscDataProps: undefined,
        props: { isRoot: true },
      }),
    ).toBeNull();
    expect(
      GroupingRuleEpisodeAdditionsUtil.fromCreate({
        miscDataProps: { ownerUsers: [ADA] },
        props: { isRoot: true },
      }),
    ).toBeNull();
  });

  test("reads back only what reads as it was written", () => {
    expect(GroupingRuleEpisodeAdditionsUtil.read(undefined)).toBeNull();
    expect(GroupingRuleEpisodeAdditionsUtil.read("entry")).toBeNull();
    expect(GroupingRuleEpisodeAdditionsUtil.read([ENTRY])).toBeNull();
    expect(GroupingRuleEpisodeAdditionsUtil.read({})).toBeNull();

    // An entry with no first line, or no more information, is no entry.
    expect(
      GroupingRuleEpisodeAdditionsUtil.read({
        createdEntry: { feedInfoInMarkdown: "", moreInformationInMarkdown: "" },
      }),
    ).toBeNull();
    expect(
      GroupingRuleEpisodeAdditionsUtil.read({
        createdEntry: { feedInfoInMarkdown: "**Episode Created**" },
      }),
    ).toBeNull();

    // Roles that do not read are dropped, the rest kept.
    expect(
      GroupingRuleEpisodeAdditionsUtil.read({
        memberRoles: [
          "role",
          { userId: 7, roleId: COMMANDER },
          { userId: ADA, roleId: COMMANDER },
        ],
        createdEntry: { ...ENTRY, moreInformationInMarkdown: "" },
      }),
    ).toEqual({
      memberRoles: [{ userId: ADA, roleId: COMMANDER }],
      createdEntry: { ...ENTRY, moreInformationInMarkdown: "" },
    });
  });
});

describe("GroupingRuleEpisodeAdditions: added to the episode", () => {
  // The rows already there, as countBy finds them.
  let rolesGiven: Array<{ userId: string; roleId: string }>;
  // Each episode's feed, by the entries' first lines.
  let incidentEntries: Array<string>;
  let alertEntries: Array<string>;
  let roleWrites: Array<{ row: IncidentEpisodeRoleMember; isRoot: boolean }>;
  let incidentFeedWrites: Array<JSONObject>;
  let alertFeedWrites: Array<JSONObject>;
  let errors: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    rolesGiven = [];
    incidentEntries = [];
    alertEntries = [];
    roleWrites = [];
    incidentFeedWrites = [];
    alertFeedWrites = [];

    errors = jest.spyOn(logger, "error").mockImplementation((() => {
      return undefined;
    }) as never);

    jest
      .spyOn(TeamMemberService, "isUserMemberOfProject")
      .mockImplementation(
        async (data: {
          projectId: ObjectID;
          userId: ObjectID;
        }): Promise<boolean> => {
          return (
            data.projectId.toString() === PROJECT_ID.toString() &&
            MEMBERS.includes(data.userId.toString())
          );
        },
      );

    jest
      .spyOn(IncidentEpisodeRoleMemberService, "countBy")
      .mockImplementation((async (
        count: CountBy<IncidentEpisodeRoleMember>,
      ): Promise<PositiveNumber> => {
        const query: JSONObject = count.query as unknown as JSONObject;
        expect(String(query["incidentEpisodeId"])).toBe(EPISODE_ID.toString());

        return new PositiveNumber(
          rolesGiven.filter((role: { userId: string; roleId: string }) => {
            return (
              role.userId === String(query["userId"]) &&
              role.roleId === String(query["incidentRoleId"])
            );
          }).length,
        );
      }) as never);

    jest
      .spyOn(IncidentEpisodeRoleMemberService, "create")
      .mockImplementation((async (
        create: CreateBy<IncidentEpisodeRoleMember>,
      ): Promise<IncidentEpisodeRoleMember> => {
        roleWrites.push({
          row: create.data,
          isRoot: create.props.isRoot === true,
        });
        rolesGiven.push({
          userId: create.data.userId!.toString(),
          roleId: create.data.incidentRoleId!.toString(),
        });
        return create.data;
      }) as never);

    const entriesFound: (
      count: { query: unknown },
      feed: Array<string>,
    ) => PositiveNumber = (
      count: { query: unknown },
      feed: Array<string>,
    ): PositiveNumber => {
      const query: JSONObject = count.query as JSONObject;
      return new PositiveNumber(
        feed.filter((line: string): boolean => {
          return line === query["feedInfoInMarkdown"];
        }).length,
      );
    };

    jest
      .spyOn(IncidentEpisodeFeedService, "countBy")
      .mockImplementation((async (count: {
        query: unknown;
      }): Promise<PositiveNumber> => {
        const query: JSONObject = count.query as JSONObject;
        expect(String(query["incidentEpisodeId"])).toBe(EPISODE_ID.toString());
        expect(query["incidentEpisodeFeedEventType"]).toBe(
          IncidentEpisodeFeedEventType.EpisodeCreated,
        );
        return entriesFound(count, incidentEntries);
      }) as never);

    jest
      .spyOn(IncidentEpisodeFeedService, "createIncidentEpisodeFeedItem")
      .mockImplementation((async (item: JSONObject): Promise<void> => {
        incidentFeedWrites.push(item);
        incidentEntries.push(String(item["feedInfoInMarkdown"]));
      }) as never);

    jest
      .spyOn(AlertEpisodeFeedService, "countBy")
      .mockImplementation((async (count: {
        query: unknown;
      }): Promise<PositiveNumber> => {
        const query: JSONObject = count.query as JSONObject;
        expect(String(query["alertEpisodeId"])).toBe(EPISODE_ID.toString());
        expect(query["alertEpisodeFeedEventType"]).toBe(
          AlertEpisodeFeedEventType.EpisodeCreated,
        );
        return entriesFound(count, alertEntries);
      }) as never);

    jest
      .spyOn(AlertEpisodeFeedService, "createAlertEpisodeFeedItem")
      .mockImplementation((async (item: JSONObject): Promise<void> => {
        alertFeedWrites.push(item);
        alertEntries.push(String(item["feedInfoInMarkdown"]));
      }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function applyToIncidentEpisode(
    additions: GroupingRuleEpisodeAdditions,
  ): Promise<void> {
    return GroupingRuleEpisodeAdditionsUtil.applyToIncidentEpisode({
      projectId: PROJECT_ID,
      incidentEpisodeId: EPISODE_ID,
      additions: additions,
    });
  }

  function applyToAlertEpisode(
    additions: GroupingRuleEpisodeAdditions,
  ): Promise<void> {
    return GroupingRuleEpisodeAdditionsUtil.applyToAlertEpisode({
      projectId: PROJECT_ID,
      alertEpisodeId: EPISODE_ID,
      additions: additions,
    });
  }

  test("an incident episode gets the rule's member roles, as root, and its entry, as the engine wrote them", async () => {
    await applyToIncidentEpisode({
      memberRoles: [
        { userId: ADA, roleId: COMMANDER },
        { userId: BOB, roleId: SCRIBE },
      ],
      createdEntry: ENTRY,
    });

    expect(
      roleWrites.map(
        (write: { row: IncidentEpisodeRoleMember; isRoot: boolean }) => {
          return {
            projectId: write.row.projectId?.toString(),
            incidentEpisodeId: write.row.incidentEpisodeId?.toString(),
            userId: write.row.userId?.toString(),
            incidentRoleId: write.row.incidentRoleId?.toString(),
            isRoot: write.isRoot,
          };
        },
      ),
    ).toEqual([
      {
        projectId: PROJECT_ID.toString(),
        incidentEpisodeId: EPISODE_ID.toString(),
        userId: ADA,
        incidentRoleId: COMMANDER,
        isRoot: true,
      },
      {
        projectId: PROJECT_ID.toString(),
        incidentEpisodeId: EPISODE_ID.toString(),
        userId: BOB,
        incidentRoleId: SCRIBE,
        isRoot: true,
      },
    ]);

    expect(incidentFeedWrites).toEqual([
      {
        incidentEpisodeId: EPISODE_ID,
        projectId: PROJECT_ID,
        incidentEpisodeFeedEventType:
          IncidentEpisodeFeedEventType.EpisodeCreated,
        displayColor: Green500,
        feedInfoInMarkdown: ENTRY.feedInfoInMarkdown,
        moreInformationInMarkdown: ENTRY.moreInformationInMarkdown,
      },
    ]);
    expect(errors).not.toHaveBeenCalled();
  });

  test("someone who has left the project since the rule was saved gets no role", async () => {
    await applyToIncidentEpisode({
      memberRoles: [
        { userId: EVE, roleId: COMMANDER },
        { userId: ADA, roleId: SCRIBE },
      ],
    });

    expect(
      roleWrites.map(
        (write: { row: IncidentEpisodeRoleMember; isRoot: boolean }) => {
          return write.row.userId?.toString();
        },
      ),
    ).toEqual([ADA]);
    expect(incidentFeedWrites).toEqual([]);
  });

  test("REGRESSION: run again - the job taking over a step this server had begun - nothing is added twice", async () => {
    const additions: GroupingRuleEpisodeAdditions = {
      memberRoles: [
        { userId: ADA, roleId: COMMANDER },
        { userId: BOB, roleId: SCRIBE },
      ],
      createdEntry: ENTRY,
    };

    await applyToIncidentEpisode(additions);
    await applyToIncidentEpisode(additions);

    expect(roleWrites).toHaveLength(2);
    expect(incidentFeedWrites).toHaveLength(1);

    // An alert episode's entry, on its own feed: written once too.
    await applyToAlertEpisode({ createdEntry: ENTRY });
    await applyToAlertEpisode({ createdEntry: ENTRY });

    expect(alertFeedWrites).toHaveLength(1);
  });

  test("the same user can hold two roles, and two users the same role: each pair is given once", async () => {
    rolesGiven = [{ userId: ADA, roleId: COMMANDER }];

    await applyToIncidentEpisode({
      memberRoles: [
        { userId: ADA, roleId: COMMANDER },
        { userId: ADA, roleId: SCRIBE },
        { userId: BOB, roleId: COMMANDER },
      ],
    });

    expect(
      roleWrites.map(
        (write: { row: IncidentEpisodeRoleMember; isRoot: boolean }) => {
          return [
            write.row.userId?.toString(),
            write.row.incidentRoleId?.toString(),
          ];
        },
      ),
    ).toEqual([
      [ADA, SCRIBE],
      [BOB, COMMANDER],
    ]);
  });

  test("a role that cannot be given is logged, and the other roles and the entry still go in", async () => {
    jest
      .spyOn(IncidentEpisodeRoleMemberService, "create")
      .mockImplementationOnce((async (): Promise<never> => {
        throw new Error("Connection reset");
      }) as never)
      .mockImplementation((async (
        create: CreateBy<IncidentEpisodeRoleMember>,
      ): Promise<IncidentEpisodeRoleMember> => {
        roleWrites.push({
          row: create.data,
          isRoot: create.props.isRoot === true,
        });
        return create.data;
      }) as never);

    await expect(
      applyToIncidentEpisode({
        memberRoles: [
          { userId: ADA, roleId: COMMANDER },
          { userId: BOB, roleId: SCRIBE },
        ],
        createdEntry: ENTRY,
      }),
    ).resolves.toBeUndefined();

    expect(
      roleWrites.map(
        (write: { row: IncidentEpisodeRoleMember; isRoot: boolean }) => {
          return write.row.userId?.toString();
        },
      ),
    ).toEqual([BOB]);
    expect(incidentFeedWrites).toHaveLength(1);
    expect(String(errors.mock.calls[0]![0])).toContain(
      "Error adding member role assignment to episode",
    );
  });

  test("an entry that cannot be written is logged, and never throws", async () => {
    jest
      .spyOn(IncidentEpisodeFeedService, "createIncidentEpisodeFeedItem")
      .mockRejectedValue(new Error("Connection reset") as never);
    jest
      .spyOn(AlertEpisodeFeedService, "countBy")
      .mockRejectedValue(new Error("Connection reset") as never);

    await expect(
      applyToIncidentEpisode({ createdEntry: ENTRY }),
    ).resolves.toBeUndefined();
    await expect(
      applyToAlertEpisode({ createdEntry: ENTRY }),
    ).resolves.toBeUndefined();

    expect(errors).toHaveBeenCalledTimes(2);
    for (const call of errors.mock.calls) {
      expect(String(call[0])).toContain(
        "Error creating episode feed for episode creation",
      );
    }
  });

  test("an alert episode gets the rule's entry; an alert rule gives no roles", async () => {
    await applyToAlertEpisode({
      createdEntry: {
        feedInfoInMarkdown:
          "\u{1F514} **Episode Created** by grouping rule **Payments storms**",
        moreInformationInMarkdown: ENTRY.moreInformationInMarkdown,
      },
    });

    expect(alertFeedWrites).toEqual([
      {
        alertEpisodeId: EPISODE_ID,
        projectId: PROJECT_ID,
        alertEpisodeFeedEventType: AlertEpisodeFeedEventType.EpisodeCreated,
        displayColor: Green500,
        feedInfoInMarkdown:
          "\u{1F514} **Episode Created** by grouping rule **Payments storms**",
        moreInformationInMarkdown: ENTRY.moreInformationInMarkdown,
      },
    ]);
    expect(roleWrites).toEqual([]);
  });

  test("nothing to add asks nothing", async () => {
    await applyToIncidentEpisode({});
    await applyToAlertEpisode({});

    expect(IncidentEpisodeFeedService.countBy).not.toHaveBeenCalled();
    expect(AlertEpisodeFeedService.countBy).not.toHaveBeenCalled();
    expect(TeamMemberService.isUserMemberOfProject).not.toHaveBeenCalled();
  });
});
