import AlertEpisodeFeedService from "../../../../Server/Services/AlertEpisodeFeedService";
import IncidentEpisodeFeedService from "../../../../Server/Services/IncidentEpisodeFeedService";
import OnCallPoliciesExecutedEntry, {
  ON_CALL_POLICIES_EXECUTED_FEED_TITLE,
  OnCallPoliciesExecutedRecord,
} from "../../../../Server/Utils/OnCall/OnCallPoliciesExecutedEntry";
import { OnCallRulePagingHold } from "../../../../Server/Utils/OnCall/OnCallRulePagingHold";
import { AlertEpisodeFeedEventType } from "../../../../Models/DatabaseModels/AlertEpisodeFeed";
import { IncidentEpisodeFeedEventType } from "../../../../Models/DatabaseModels/IncidentEpisodeFeed";
import OnCallDutyPolicy from "../../../../Models/DatabaseModels/OnCallDutyPolicy";
import { Purple500 } from "../../../../Types/BrandColors";
import ObjectID from "../../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";

jest.mock("../../../../Server/Utils/Logger");

/*
 * The entry a new episode's feed names the on-call policies its create ran
 * in (OnCallPoliciesExecutedEntry): written once however often the
 * episode's paging step runs (#13595).
 */

const PRIMARY: string = "13595000-5a7e-4ddd-8eee-0000000000b1";
const DATABASE: string = "13595000-5a7e-4ddd-8eee-0000000000b2";

const PROJECT_ID: ObjectID = new ObjectID(
  "13595000-5a7e-4ddd-8eee-000000000001",
);
const EPISODE_ID: ObjectID = new ObjectID(
  "13595000-5a7e-4ddd-8eee-0000000000d2",
);

const HOLD: OnCallRulePagingHold = {
  pagingStartsAt: new Date("2026-12-11T09:00:00.000Z"),
  waitingStatusMessage:
    "Waiting for working hours. Paging starts Fri 09:00 (Europe/London).",
};

function policy(id: string, name?: string): OnCallDutyPolicy {
  const onCallDutyPolicy: OnCallDutyPolicy = new OnCallDutyPolicy();
  onCallDutyPolicy._id = id;
  if (name !== undefined) {
    onCallDutyPolicy.name = name;
  }
  return onCallDutyPolicy;
}

function noHolds(): Map<string, OnCallRulePagingHold> {
  return new Map<string, OnCallRulePagingHold>();
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("OnCallPoliciesExecutedEntry.getMarkdown - the entry", () => {
  test("one policy: as the episode's fan-out always wrote it", () => {
    expect(
      OnCallPoliciesExecutedEntry.getMarkdown({
        policies: [policy(PRIMARY, "Primary")],
        holds: noHolds(),
      }),
    ).toBe(
      "#### On-Call Policy Executed\n\nThe following on-call policy has been executed for this episode:\n\n- Primary\n",
    );
  });

  test("several policies, in the order given, one held until working hours", () => {
    expect(
      OnCallPoliciesExecutedEntry.getMarkdown({
        policies: [policy(PRIMARY, "Primary"), policy(DATABASE, "Database")],
        holds: new Map<string, OnCallRulePagingHold>([[DATABASE, HOLD]]),
      }),
    ).toBe(
      `#### On-Call Policy Executed\n\nThe following on-call policies have been executed for this episode:\n\n- Primary\n- Database: not paging yet. ${HOLD.waitingStatusMessage}\n`,
    );
  });

  test("a policy with no name is named as an unnamed policy", () => {
    expect(
      OnCallPoliciesExecutedEntry.getMarkdown({
        policies: [policy(PRIMARY)],
        holds: noHolds(),
      }),
    ).toContain("- Unnamed Policy\n");
  });

  test("a policy name is free text: it cannot become a link, formatting or a heading", () => {
    const markdown: string = OnCallPoliciesExecutedEntry.getMarkdown({
      policies: [policy(PRIMARY, "# [Pay](https://evil.example) *now*")],
      holds: noHolds(),
    });

    expect(markdown).not.toContain("[Pay](https://evil.example)");
    expect(markdown).not.toContain("*now*");
    expect(markdown.split("\n").slice(4)).toEqual([
      expect.stringMatching(/^- \\#/),
      "",
    ]);
  });

  test("it opens with the heading a later run looks for", () => {
    expect(ON_CALL_POLICIES_EXECUTED_FEED_TITLE).toBe(
      "On-Call Policy Executed",
    );
    expect(
      OnCallPoliciesExecutedEntry.getMarkdown({
        policies: [policy(PRIMARY, "Primary")],
        holds: noHolds(),
      }).startsWith(`#### ${ON_CALL_POLICIES_EXECUTED_FEED_TITLE}\n`),
    ).toBe(true);
  });
});

/*
 * The episode's paging step claims the start of its on-call policies, pages
 * them, then writes the entry. A later run of that step - its follow-up
 * job's, after a run that stopped in between or failed to write the entry -
 * finds the start claimed, and asks the episode's feed whether the entry is
 * in (hasFeedItem) before it writes it. The entry is written so that a
 * failed write throws, and fails the step, which the job runs again.
 */
describe("OnCallPoliciesExecutedEntry - written once however often its episode's paging step runs (#13595)", () => {
  type FeedCall = (item: {
    query: Record<string, unknown>;
    select: Record<string, unknown>;
    props: Record<string, unknown>;
  }) => Promise<unknown>;

  type WriteCall = (item: Record<string, unknown>) => Promise<unknown>;

  interface FeedOfEpisode {
    name: string;
    record: OnCallPoliciesExecutedRecord;
    feedService: unknown;
    // Writes one entry to it: createIncidentEpisodeFeedItem and the like.
    write: string;
    recordKey: string;
    eventTypeKey: string;
    eventType: string;
  }

  const FEEDS_OF_EPISODES: Array<FeedOfEpisode> = [
    {
      name: "an alert episode",
      record: { alertEpisodeId: EPISODE_ID },
      feedService: AlertEpisodeFeedService,
      write: "createAlertEpisodeFeedItem",
      recordKey: "alertEpisodeId",
      eventTypeKey: "alertEpisodeFeedEventType",
      eventType: AlertEpisodeFeedEventType.OnCallPolicy,
    },
    {
      name: "an incident episode",
      record: { incidentEpisodeId: EPISODE_ID },
      feedService: IncidentEpisodeFeedService,
      write: "createIncidentEpisodeFeedItem",
      recordKey: "incidentEpisodeId",
      eventTypeKey: "incidentEpisodeFeedEventType",
      eventType: IncidentEpisodeFeedEventType.OnCallPolicy,
    },
  ];

  function feedOf(feed: FeedOfEpisode): Record<string, FeedCall> {
    return feed.feedService as Record<string, FeedCall>;
  }

  test.each(FEEDS_OF_EPISODES)(
    "$name: its own on-call entries are read, by the words of the heading the entry opens with, as OneUptime - whether one is there is the answer",
    async (feed: FeedOfEpisode) => {
      const read: Mock<FeedCall> = jest.fn<FeedCall>();
      read.mockResolvedValueOnce({ _id: "an entry" });
      read.mockResolvedValueOnce(null);
      jest.spyOn(feedOf(feed), "findOneBy").mockImplementation(read);

      await expect(
        OnCallPoliciesExecutedEntry.hasFeedItem({
          record: feed.record,
          projectId: PROJECT_ID,
        }),
      ).resolves.toBe(true);
      await expect(
        OnCallPoliciesExecutedEntry.hasFeedItem({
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
      expect(String(query[feed.recordKey])).toBe(EPISODE_ID.toString());
      expect(String(query["projectId"])).toBe(PROJECT_ID.toString());
      expect(query[feed.eventTypeKey]).toBe(feed.eventType);
      // Its heading's words, as a case-insensitive LIKE (QueryHelper.search).
      expect(text.getSql("COLUMN")).toContain("CAST(COLUMN AS TEXT) ILIKE");
      expect(Object.values(text.objectLiteralParameters)).toEqual([
        "%on-call policy executed%",
      ]);
      expect(asked.select).toEqual({ _id: true });
      expect(asked.props).toEqual({ isRoot: true });
    },
  );

  test.each(FEEDS_OF_EPISODES)(
    "$name: a read that fails throws, so its paging step runs again",
    async (feed: FeedOfEpisode) => {
      jest
        .spyOn(feedOf(feed), "findOneBy")
        .mockRejectedValue(new Error("The database is gone"));

      await expect(
        OnCallPoliciesExecutedEntry.hasFeedItem({
          record: feed.record,
          projectId: PROJECT_ID,
        }),
      ).rejects.toThrow("The database is gone");
    },
  );

  test.each(FEEDS_OF_EPISODES)(
    "$name: the entry is written to its own feed, as an on-call entry posted nowhere else, so that a failed write throws - its paging step fails with it, and runs again",
    async (feed: FeedOfEpisode) => {
      const written: Mock<WriteCall> = jest.fn<WriteCall>();
      written.mockResolvedValue(undefined);
      jest
        .spyOn(feed.feedService as Record<string, WriteCall>, feed.write)
        .mockImplementation(written);

      await OnCallPoliciesExecutedEntry.createFeedItem({
        record: feed.record,
        projectId: PROJECT_ID,
        policies: [policy(PRIMARY, "Primary"), policy(DATABASE, "Database")],
        holds: new Map<string, OnCallRulePagingHold>([[DATABASE, HOLD]]),
      });

      expect(written).toHaveBeenCalledTimes(1);
      expect(written.mock.calls[0]![0]).toEqual({
        [feed.recordKey]: EPISODE_ID,
        projectId: PROJECT_ID,
        [feed.eventTypeKey]: feed.eventType,
        displayColor: Purple500,
        feedInfoInMarkdown: OnCallPoliciesExecutedEntry.getMarkdown({
          policies: [policy(PRIMARY, "Primary"), policy(DATABASE, "Database")],
          holds: new Map<string, OnCallRulePagingHold>([[DATABASE, HOLD]]),
        }),
        throwIfNotWritten: true,
      });
    },
  );

  test.each(FEEDS_OF_EPISODES)(
    "$name: a write the database refuses throws",
    async (feed: FeedOfEpisode) => {
      jest
        .spyOn(feedOf(feed), "create")
        .mockRejectedValue(new Error("The database is gone"));

      await expect(
        OnCallPoliciesExecutedEntry.createFeedItem({
          record: feed.record,
          projectId: PROJECT_ID,
          policies: [policy(PRIMARY, "Primary")],
          holds: noHolds(),
        }),
      ).rejects.toThrow("The database is gone");
    },
  );
});
