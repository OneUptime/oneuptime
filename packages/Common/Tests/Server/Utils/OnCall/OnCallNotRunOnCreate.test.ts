import AlertEpisodeFeedService from "../../../../Server/Services/AlertEpisodeFeedService";
import AlertFeedService from "../../../../Server/Services/AlertFeedService";
import IncidentEpisodeFeedService from "../../../../Server/Services/IncidentEpisodeFeedService";
import IncidentFeedService from "../../../../Server/Services/IncidentFeedService";
import OnCallDutyPolicyService from "../../../../Server/Services/OnCallDutyPolicyService";
import OnCallNotRunOnCreate, {
  ON_CALL_NOT_RUN_FEED_TITLE,
  OnCallNotRunRecord,
} from "../../../../Server/Utils/OnCall/OnCallNotRunOnCreate";
import { AlertEpisodeFeedEventType } from "../../../../Models/DatabaseModels/AlertEpisodeFeed";
import { AlertFeedEventType } from "../../../../Models/DatabaseModels/AlertFeed";
import { IncidentEpisodeFeedEventType } from "../../../../Models/DatabaseModels/IncidentEpisodeFeed";
import { IncidentFeedEventType } from "../../../../Models/DatabaseModels/IncidentFeed";
import OnCallDutyPolicy from "../../../../Models/DatabaseModels/OnCallDutyPolicy";
import { Gray500 } from "../../../../Types/BrandColors";
import ObjectID from "../../../../Types/ObjectID";
import { StartingStage } from "../../../../Utils/StartingStage";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

jest.mock("../../../../Server/Utils/Logger");

/*
 * The one line an incident, alert or episode created already acknowledged
 * or resolved writes to its feed instead of paging: who was not paged, and
 * why, in plain words.
 */

const PRIMARY: string = "0193c0de-5a7e-4ddd-8eee-0000000000b1";
const DATABASE: string = "0193c0de-5a7e-4ddd-8eee-0000000000b2";
const PAYMENTS: string = "0193c0de-5a7e-4ddd-8eee-0000000000b3";
const DELETED: string = "0193c0de-5a7e-4ddd-8eee-0000000000b9";

const NAMES: Record<string, string | undefined> = {
  [PRIMARY]: "Primary",
  [DATABASE]: "Database",
  [PAYMENTS]: "Payments",
};

const PROJECT_ID: ObjectID = new ObjectID(
  "0193c0de-5a7e-4ddd-8eee-000000000001",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "0193c0de-5a7e-4ddd-8eee-000000000002",
);

// The policies as a record lists them: their ids only.
function listed(ids: Array<string>): Array<OnCallDutyPolicy> {
  return ids.map((id: string): OnCallDutyPolicy => {
    const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
    policy._id = id;
    return policy;
  });
}

describe("OnCallNotRunOnCreate.getMarkdown - the line", () => {
  test("one policy, created acknowledged", () => {
    expect(
      OnCallNotRunOnCreate.getMarkdown({
        noun: "incident",
        stage: StartingStage.Acknowledged,
        policyNames: ["Primary"],
      }).toString(),
    ).toBe(
      "📞 **No one was paged.** This incident was created already acknowledged, so its on-call policy **Primary** was not run.",
    );
  });

  test("two policies, created resolved", () => {
    expect(
      OnCallNotRunOnCreate.getMarkdown({
        noun: "alert",
        stage: StartingStage.Resolved,
        policyNames: ["Primary", "Database"],
      }).toString(),
    ).toBe(
      "📞 **No one was paged.** This alert was created already resolved, so its on-call policies **Primary** and **Database** were not run.",
    );
  });

  test("three or more policies are listed with commas and a final 'and'", () => {
    expect(
      OnCallNotRunOnCreate.getMarkdown({
        noun: "episode",
        stage: StartingStage.Acknowledged,
        policyNames: ["Primary", "Database", "Payments"],
      }).toString(),
    ).toBe(
      "📞 **No one was paged.** This episode was created already acknowledged, so its on-call policies **Primary**, **Database** and **Payments** were not run.",
    );
  });

  test("a policy name is free text: it cannot become a link, an image, formatting or a second line", () => {
    const markdown: string = OnCallNotRunOnCreate.getMarkdown({
      noun: "incident",
      stage: StartingStage.Resolved,
      policyNames: [
        "![x](https://tracker.example/p) **bold** [team]\n# heading",
      ],
    }).toString();

    expect(markdown).toBe(
      "📞 **No one was paged.** This incident was created already resolved, so its on-call policy **!\\[x\\](https://tracker.example/p) \\*\\*bold\\*\\* \\[team\\] # heading** was not run.",
    );
    expect(markdown).not.toContain("\n");
  });

  test("it is one line, whatever the stage", () => {
    for (const stage of [StartingStage.Acknowledged, StartingStage.Resolved]) {
      expect(
        OnCallNotRunOnCreate.getMarkdown({
          noun: "incident",
          stage: stage,
          policyNames: ["Primary", "Database"],
        }).toString(),
      ).not.toContain("\n");
    }
  });
});

describe("OnCallNotRunOnCreate.getFeedMarkdown - the line for the policies a record lists", () => {
  // Each read of the policies: what it asked for.
  let reads: Array<{
    ids: Array<string>;
    projectId: string;
    select: Record<string, unknown>;
    props: Record<string, unknown>;
  }> = [];

  beforeEach(() => {
    reads = [];

    jest
      .spyOn(OnCallDutyPolicyService, "findBy")
      .mockImplementation((async (findBy: {
        query: Record<string, unknown>;
        select: Record<string, unknown>;
        props: Record<string, unknown>;
      }): Promise<Array<OnCallDutyPolicy>> => {
        const asked: string = JSON.stringify(findBy.query["_id"]).toLowerCase();
        const ids: Array<string> = Object.keys(NAMES)
          .concat([DELETED])
          .filter((id: string): boolean => {
            return asked.includes(id);
          });
        const projectId: string = String(findBy.query["projectId"]);

        reads.push({
          ids: ids,
          projectId: projectId,
          select: findBy.select,
          props: findBy.props,
        });

        // Every policy here is of PROJECT_ID.
        if (projectId !== PROJECT_ID.toString()) {
          return [];
        }

        // The database answers in its own order, and has no DELETED policy.
        return ids
          .filter((id: string): boolean => {
            return id !== DELETED;
          })
          .reverse()
          .map((id: string): OnCallDutyPolicy => {
            const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
            policy._id = id;
            if (NAMES[id]) {
              policy.name = NAMES[id]!;
            }
            return policy;
          });
      }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("names the policies in the order the record lists them, read once, as OneUptime, their names only", async () => {
    const markdown: string | null = await OnCallNotRunOnCreate.getFeedMarkdown({
      noun: "incident",
      stage: StartingStage.Acknowledged,
      projectId: PROJECT_ID,
      policies: listed([PRIMARY, DATABASE]),
    });

    expect(markdown).toBe(
      "📞 **No one was paged.** This incident was created already acknowledged, so its on-call policies **Primary** and **Database** were not run.",
    );
    expect(reads).toHaveLength(1);
    expect(reads[0]!.ids.sort()).toEqual([DATABASE, PRIMARY].sort());
    expect(reads[0]!.select).toEqual({ _id: true, name: true });
    expect(reads[0]!.props).toEqual({ isRoot: true });
  });

  test("the names are read from the record's own project only", async () => {
    const markdown: string | null = await OnCallNotRunOnCreate.getFeedMarkdown({
      noun: "incident",
      stage: StartingStage.Acknowledged,
      projectId: OTHER_PROJECT_ID,
      policies: listed([PRIMARY]),
    });

    expect(reads).toHaveLength(1);
    expect(reads[0]!.projectId).toBe(OTHER_PROJECT_ID.toString());
    // A policy of another project is no policy of this record's.
    expect(markdown).toBeNull();
  });

  test("a policy listed twice, in any letter case, is named once", async () => {
    const upper: OnCallDutyPolicy = new OnCallDutyPolicy();
    upper._id = PRIMARY.toUpperCase();

    const markdown: string | null = await OnCallNotRunOnCreate.getFeedMarkdown({
      noun: "alert",
      stage: StartingStage.Resolved,
      projectId: PROJECT_ID,
      policies: [...listed([PRIMARY]), upper, ...listed([PRIMARY])],
    });

    expect(markdown).toBe(
      "📞 **No one was paged.** This alert was created already resolved, so its on-call policy **Primary** was not run.",
    );
  });

  test("a policy deleted since is left out of the line", async () => {
    const markdown: string | null = await OnCallNotRunOnCreate.getFeedMarkdown({
      noun: "episode",
      stage: StartingStage.Resolved,
      projectId: PROJECT_ID,
      policies: listed([DELETED, PAYMENTS]),
    });

    expect(markdown).toBe(
      "📞 **No one was paged.** This episode was created already resolved, so its on-call policy **Payments** was not run.",
    );
  });

  test("no line when every policy it lists is gone: there was nobody to page", async () => {
    expect(
      await OnCallNotRunOnCreate.getFeedMarkdown({
        noun: "incident",
        stage: StartingStage.Acknowledged,
        projectId: PROJECT_ID,
        policies: listed([DELETED]),
      }),
    ).toBeNull();
  });

  test("no line, and no read, when the record lists no policy", async () => {
    expect(
      await OnCallNotRunOnCreate.getFeedMarkdown({
        noun: "incident",
        stage: StartingStage.Acknowledged,
        projectId: PROJECT_ID,
        policies: [],
      }),
    ).toBeNull();
    expect(
      await OnCallNotRunOnCreate.getFeedMarkdown({
        noun: "incident",
        stage: StartingStage.Acknowledged,
        projectId: PROJECT_ID,
        // A policy with no id yet names nothing.
        policies: [new OnCallDutyPolicy()],
      }),
    ).toBeNull();
    expect(reads).toEqual([]);
  });

  test("a policy with no name is still named, as an unnamed policy - and an empty id in the list is skipped", async () => {
    jest.restoreAllMocks();
    jest
      .spyOn(OnCallDutyPolicyService, "findBy")
      .mockImplementation((async (): Promise<Array<OnCallDutyPolicy>> => {
        const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
        policy._id = PRIMARY;
        return [policy];
      }) as never);

    expect(
      (
        await OnCallNotRunOnCreate.getFeedMarkdown({
          noun: "incident",
          stage: StartingStage.Acknowledged,
          projectId: PROJECT_ID,
          policies: [new OnCallDutyPolicy(), ...listed([PRIMARY])],
        })
      )?.toString(),
    ).toBe(
      "📞 **No one was paged.** This incident was created already acknowledged, so its on-call policy **Unnamed policy** was not run.",
    );
  });
});

/*
 * The one place the line is written: each of the four services hands its
 * record over (createFeedItem), and the line lands in that record's own
 * feed - a grey on-call entry, kept off Slack and Microsoft Teams.
 */
describe("OnCallNotRunOnCreate.createFeedItem - the line, in the record's own feed", () => {
  const RECORD_ID: ObjectID = new ObjectID(
    "0193c0de-5a7e-4ddd-8eee-0000000000d1",
  );

  // Every item a feed service was asked to write, by service.
  let written: Array<{ feed: string; item: Record<string, unknown> }> = [];

  function stubFeed(target: unknown, method: string, feed: string): void {
    jest
      .spyOn(
        target as Record<string, (...args: Array<unknown>) => unknown>,
        method,
      )
      .mockImplementation((async (
        item: Record<string, unknown>,
      ): Promise<void> => {
        written.push({ feed: feed, item: item });
      }) as never);
  }

  beforeEach(() => {
    written = [];

    stubFeed(IncidentFeedService, "createIncidentFeedItem", "incident");
    stubFeed(AlertFeedService, "createAlertFeedItem", "alert");
    stubFeed(
      AlertEpisodeFeedService,
      "createAlertEpisodeFeedItem",
      "alert episode",
    );
    stubFeed(
      IncidentEpisodeFeedService,
      "createIncidentEpisodeFeedItem",
      "incident episode",
    );

    jest
      .spyOn(OnCallDutyPolicyService, "findBy")
      .mockImplementation((async (): Promise<Array<OnCallDutyPolicy>> => {
        const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
        policy._id = PRIMARY;
        policy.name = "Primary";
        return [policy];
      }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test.each([
    [
      "an incident",
      { incidentId: RECORD_ID },
      "incident",
      "incidentId",
      "incidentFeedEventType",
      IncidentFeedEventType.OnCallPolicy,
      "This incident",
    ],
    [
      "an alert",
      { alertId: RECORD_ID },
      "alert",
      "alertId",
      "alertFeedEventType",
      AlertFeedEventType.OnCallPolicy,
      "This alert",
    ],
    [
      "an alert episode",
      { alertEpisodeId: RECORD_ID },
      "alert episode",
      "alertEpisodeId",
      "alertEpisodeFeedEventType",
      AlertEpisodeFeedEventType.OnCallPolicy,
      "This episode",
    ],
    [
      "an incident episode",
      { incidentEpisodeId: RECORD_ID },
      "incident episode",
      "incidentEpisodeId",
      "incidentEpisodeFeedEventType",
      IncidentEpisodeFeedEventType.OnCallPolicy,
      "This episode",
    ],
  ] as Array<
    [string, OnCallNotRunRecord, string, string, string, string, string]
  >)(
    "%s: one grey on-call entry in its own feed, naming it as its feed does, posted nowhere else",
    async (
      _name: string,
      record: OnCallNotRunRecord,
      feed: string,
      recordKey: string,
      eventTypeKey: string,
      eventType: string,
      named: string,
    ) => {
      await OnCallNotRunOnCreate.createFeedItem({
        record: record,
        projectId: PROJECT_ID,
        stage: StartingStage.Resolved,
        policies: listed([PRIMARY]),
      });

      expect(written).toHaveLength(1);
      expect(written[0]!.feed).toBe(feed);

      const item: Record<string, unknown> = written[0]!.item;
      expect(String(item[recordKey])).toBe(RECORD_ID.toString());
      expect(String(item["projectId"])).toBe(PROJECT_ID.toString());
      expect(item[eventTypeKey]).toBe(eventType);
      expect(item["displayColor"]).toBe(Gray500);
      expect(item["feedInfoInMarkdown"]).toBe(
        `📞 **No one was paged.** ${named} was created already resolved, so its on-call policy **Primary** was not run.`,
      );
      // Not posted to Slack or Microsoft Teams, and written as OneUptime.
      expect(item["workspaceNotification"]).toBeUndefined();
      expect(item["userId"]).toBeUndefined();
    },
  );

  test("the stage it was handed is the one the line names", async () => {
    await OnCallNotRunOnCreate.createFeedItem({
      record: { alertId: RECORD_ID },
      projectId: PROJECT_ID,
      stage: StartingStage.Acknowledged,
      policies: listed([PRIMARY]),
    });

    expect(String(written[0]!.item["feedInfoInMarkdown"])).toContain(
      "was created already acknowledged",
    );
  });

  test("nothing is written when the record lists no policy", async () => {
    await OnCallNotRunOnCreate.createFeedItem({
      record: { incidentId: RECORD_ID },
      projectId: PROJECT_ID,
      stage: StartingStage.Acknowledged,
      policies: [],
    });

    expect(written).toEqual([]);
  });

  test("nothing is written when none of its policies exists any more", async () => {
    jest.restoreAllMocks();
    stubFeed(IncidentFeedService, "createIncidentFeedItem", "incident");
    jest
      .spyOn(OnCallDutyPolicyService, "findBy")
      .mockResolvedValue([] as never);

    await OnCallNotRunOnCreate.createFeedItem({
      record: { incidentId: RECORD_ID },
      projectId: PROJECT_ID,
      stage: StartingStage.Resolved,
      policies: listed([DELETED]),
    });

    expect(written).toEqual([]);
  });
});

/*
 * WRITTEN ONCE, HOWEVER OFTEN ITS RECORD'S PAGING STEP RUNS (#13554).
 *
 * The record's paging step claims the start of its on-call policies, then
 * writes the line. A later run of that step - its follow-up job's, after a
 * run that stopped in between or failed to write the line - finds the start
 * claimed, and asks the record's feed whether the line is in (hasFeedItem)
 * before it writes it. The line is written so that a failed write throws,
 * and fails the step, which the job runs again.
 */
describe("OnCallNotRunOnCreate - the line, written once however often its record's paging step runs (#13554)", () => {
  const RECORD_ID: ObjectID = new ObjectID(
    "0193c0de-5a7e-4ddd-8eee-0000000000d2",
  );

  type FeedCall = (item: {
    query: Record<string, unknown>;
    select: Record<string, unknown>;
    props: Record<string, unknown>;
  }) => Promise<unknown>;

  interface FeedOfRecord {
    name: string;
    record: OnCallNotRunRecord;
    feedService: unknown;
    // Writes one entry to it: createIncidentFeedItem and the like.
    write: string;
    recordKey: string;
    eventTypeKey: string;
    eventType: string;
  }

  const FEEDS_OF_RECORDS: Array<FeedOfRecord> = [
    {
      name: "an incident",
      record: { incidentId: RECORD_ID },
      feedService: IncidentFeedService,
      write: "createIncidentFeedItem",
      recordKey: "incidentId",
      eventTypeKey: "incidentFeedEventType",
      eventType: IncidentFeedEventType.OnCallPolicy,
    },
    {
      name: "an alert",
      record: { alertId: RECORD_ID },
      feedService: AlertFeedService,
      write: "createAlertFeedItem",
      recordKey: "alertId",
      eventTypeKey: "alertFeedEventType",
      eventType: AlertFeedEventType.OnCallPolicy,
    },
    {
      name: "an alert episode",
      record: { alertEpisodeId: RECORD_ID },
      feedService: AlertEpisodeFeedService,
      write: "createAlertEpisodeFeedItem",
      recordKey: "alertEpisodeId",
      eventTypeKey: "alertEpisodeFeedEventType",
      eventType: AlertEpisodeFeedEventType.OnCallPolicy,
    },
    {
      name: "an incident episode",
      record: { incidentEpisodeId: RECORD_ID },
      feedService: IncidentEpisodeFeedService,
      write: "createIncidentEpisodeFeedItem",
      recordKey: "incidentEpisodeId",
      eventTypeKey: "incidentEpisodeFeedEventType",
      eventType: IncidentEpisodeFeedEventType.OnCallPolicy,
    },
  ];

  function feedOf(feed: FeedOfRecord): Record<string, FeedCall> {
    return feed.feedService as Record<string, FeedCall>;
  }

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test.each(FEEDS_OF_RECORDS)(
    "$name: its own on-call entries are read, by the words the line opens with, as OneUptime - whether one is there is the answer",
    async (feed: FeedOfRecord) => {
      const read: Mock<FeedCall> = jest.fn<FeedCall>();
      read.mockResolvedValueOnce({ _id: "an entry" });
      read.mockResolvedValueOnce(null);
      jest.spyOn(feedOf(feed), "findOneBy").mockImplementation(read);

      await expect(
        OnCallNotRunOnCreate.hasFeedItem({
          record: feed.record,
          projectId: PROJECT_ID,
        }),
      ).resolves.toBe(true);
      await expect(
        OnCallNotRunOnCreate.hasFeedItem({
          record: feed.record,
          projectId: PROJECT_ID,
        }),
      ).resolves.toBe(false);

      const asked: Parameters<FeedCall>[0] = read.mock.calls[0]![0];
      const query: Record<string, unknown> = asked.query;
      const text: {
        getSql: (alias: string) => string;
        objectLiteralParameters: Record<string, unknown>;
      } = query["feedInfoInMarkdown"] as {
        getSql: (alias: string) => string;
        objectLiteralParameters: Record<string, unknown>;
      };

      expect(Object.keys(query).sort()).toEqual(
        [
          feed.recordKey,
          "projectId",
          feed.eventTypeKey,
          "feedInfoInMarkdown",
        ].sort(),
      );
      expect(String(query[feed.recordKey])).toBe(RECORD_ID.toString());
      expect(String(query["projectId"])).toBe(PROJECT_ID.toString());
      expect(query[feed.eventTypeKey]).toBe(feed.eventType);
      // Its text, as a case-insensitive LIKE (QueryHelper.search).
      expect(text.getSql("COLUMN")).toContain("CAST(COLUMN AS TEXT) ILIKE");
      expect(Object.values(text.objectLiteralParameters)).toEqual([
        "%no one was paged.%",
      ]);
      expect(asked.select).toEqual({ _id: true });
      expect(asked.props).toEqual({ isRoot: true });
    },
  );

  test.each(FEEDS_OF_RECORDS)(
    "$name: a read that fails throws, so its paging step runs again",
    async (feed: FeedOfRecord) => {
      jest
        .spyOn(feedOf(feed), "findOneBy")
        .mockRejectedValue(new Error("The database is gone"));

      await expect(
        OnCallNotRunOnCreate.hasFeedItem({
          record: feed.record,
          projectId: PROJECT_ID,
        }),
      ).rejects.toThrow("The database is gone");
    },
  );

  test("every line opens with the words a later run looks for", () => {
    expect(ON_CALL_NOT_RUN_FEED_TITLE).toBe("No one was paged.");

    for (const stage of [StartingStage.Acknowledged, StartingStage.Resolved]) {
      for (const noun of ["incident", "alert", "episode"]) {
        expect(
          OnCallNotRunOnCreate.getMarkdown({
            noun: noun,
            stage: stage,
            policyNames: ["Primary", "Database"],
          }).toString(),
        ).toContain(`📞 **${ON_CALL_NOT_RUN_FEED_TITLE}** This ${noun} `);
      }
    }
  });

  test.each(FEEDS_OF_RECORDS)(
    "$name: the line is written so that a failed write throws - its paging step fails with it, and runs again",
    async (feed: FeedOfRecord) => {
      const written: Mock<FeedCall> = jest.fn<FeedCall>();
      written.mockResolvedValue(undefined);
      jest.spyOn(feedOf(feed), feed.write).mockImplementation(written);
      jest
        .spyOn(OnCallDutyPolicyService, "findBy")
        .mockImplementation((async (): Promise<Array<OnCallDutyPolicy>> => {
          const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
          policy._id = PRIMARY;
          policy.name = "Primary";
          return [policy];
        }) as never);

      await OnCallNotRunOnCreate.createFeedItem({
        record: feed.record,
        projectId: PROJECT_ID,
        stage: StartingStage.Acknowledged,
        policies: listed([PRIMARY]),
      });

      expect(written).toHaveBeenCalledTimes(1);
      expect(
        (written.mock.calls[0]![0] as unknown as Record<string, unknown>)[
          "throwIfNotWritten"
        ],
      ).toBe(true);
    },
  );
});
