import AlertEpisodeFeed, {
  AlertEpisodeFeedEventType,
} from "../../../../Models/DatabaseModels/AlertEpisodeFeed";
import AlertFeed, {
  AlertFeedEventType,
} from "../../../../Models/DatabaseModels/AlertFeed";
import IncidentEpisodeFeed, {
  IncidentEpisodeFeedEventType,
} from "../../../../Models/DatabaseModels/IncidentEpisodeFeed";
import IncidentFeed, {
  IncidentFeedEventType,
} from "../../../../Models/DatabaseModels/IncidentFeed";
import OnCallDutyPolicyExecutionLog from "../../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import AlertEpisodeFeedService from "../../../../Server/Services/AlertEpisodeFeedService";
import AlertFeedService from "../../../../Server/Services/AlertFeedService";
import IncidentEpisodeFeedService from "../../../../Server/Services/IncidentEpisodeFeedService";
import IncidentFeedService from "../../../../Server/Services/IncidentFeedService";
import OnCallFeedText from "../../../../Server/Utils/OnCall/OnCallFeedText";
import OnCallRunStartedFeedEntry, {
  OnCallRunStartedFeedItem,
} from "../../../../Server/Utils/OnCall/OnCallRunStartedFeedEntry";
import OnCallRunStartedFeedPending, {
  OnCallRunStartedFeedKind,
  OnCallRunStartedFeedPendingItem,
} from "../../../../Server/Utils/OnCall/OnCallRunStartedFeedPending";
import { Blue500, Yellow500 } from "../../../../Types/BrandColors";
import ObjectID from "../../../../Types/ObjectID";
import OnCallDutyExecutionLogTimelineStatus from "../../../../Types/OnCallDutyPolicy/OnCalDutyExecutionLogTimelineStatus";
import OnCallDutyPolicyStatus from "../../../../Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import UserNotificationEventType from "../../../../Types/UserNotification/UserNotificationEventType";
import FeedMarkdown, {
  MarkdownText,
} from "../../../../Utils/Markdown/FeedMarkdown";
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

const PROJECT_ID: ObjectID = new ObjectID(
  "13627000-0000-4000-8000-000000000001",
);
const POLICY_ID: ObjectID = new ObjectID(
  "13627000-0000-4000-8000-000000000002",
);
const OTHER_POLICY_ID: ObjectID = new ObjectID(
  "13627000-0000-4000-8000-000000000003",
);
const RECORD_ID: ObjectID = new ObjectID(
  "13627000-0000-4000-8000-000000000004",
);
const USER_ID: ObjectID = new ObjectID("13627000-0000-4000-8000-000000000005");
const RUN_ID: ObjectID = new ObjectID("13627000-0000-4000-8000-000000000006");

const POLICY_URL: string = `https://oneuptime.test/dashboard/${PROJECT_ID.toString()}/on-call-duty/policies/${POLICY_ID.toString()}`;
const OTHER_POLICY_URL: string = `https://oneuptime.test/dashboard/${PROJECT_ID.toString()}/on-call-duty/policies/${OTHER_POLICY_ID.toString()}`;
const POLICY_LINK: MarkdownText = FeedMarkdown.link("Primary", POLICY_URL);
const OTHER_POLICY_LINK: MarkdownText = FeedMarkdown.link(
  "Secondary",
  OTHER_POLICY_URL,
);

const T0: Date = new Date("2026-12-10T09:00:00.000Z");
const T1: Date = new Date("2026-12-10T10:00:00.000Z");
const T2: Date = new Date("2026-12-10T17:00:00.000Z");

type RecordKind = "incident" | "alert" | "alert episode" | "incident episode";

function makeRun(
  kind: RecordKind,
  overrides: Partial<OnCallDutyPolicyExecutionLog> = {},
): OnCallDutyPolicyExecutionLog {
  const run: OnCallDutyPolicyExecutionLog = new OnCallDutyPolicyExecutionLog();
  run.id = RUN_ID;
  run.projectId = PROJECT_ID;
  run.onCallDutyPolicyId = POLICY_ID;
  run.status = OnCallDutyPolicyStatus.Scheduled;
  run.createdAt = T0;

  switch (kind) {
    case "incident":
      run.triggeredByIncidentId = RECORD_ID;
      run.userNotificationEventType = UserNotificationEventType.IncidentCreated;
      break;
    case "alert":
      run.triggeredByAlertId = RECORD_ID;
      run.userNotificationEventType = UserNotificationEventType.AlertCreated;
      break;
    case "alert episode":
      run.triggeredByAlertEpisodeId = RECORD_ID;
      run.userNotificationEventType =
        UserNotificationEventType.AlertEpisodeCreated;
      break;
    case "incident episode":
      run.triggeredByIncidentEpisodeId = RECORD_ID;
      run.userNotificationEventType =
        UserNotificationEventType.IncidentEpisodeCreated;
      break;
  }

  return Object.assign(run, overrides);
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("OnCallRunStartedFeedPending", () => {
  test("round-trips Started and Waiting items with and without optional fields", () => {
    const withAll: OnCallRunStartedFeedPendingItem = {
      kind: OnCallRunStartedFeedKind.Started,
      failedTries: 2,
      since: T1,
      startedEarlyReason: 'The alert matches rule "P1", which pages now.',
    };
    const roundTripped: OnCallRunStartedFeedPendingItem | null =
      OnCallRunStartedFeedPending.fromCacheValue(
        OnCallRunStartedFeedPending.toCacheValue(withAll),
      );
    expect(roundTripped).toEqual(withAll);

    const minimal: OnCallRunStartedFeedPendingItem = {
      kind: OnCallRunStartedFeedKind.Waiting,
      failedTries: 0,
    };
    expect(
      OnCallRunStartedFeedPending.fromCacheValue(
        OnCallRunStartedFeedPending.toCacheValue(minimal),
      ),
    ).toEqual(minimal);
  });

  test("rejects malformed or invalid cached payloads cleanly", () => {
    expect(OnCallRunStartedFeedPending.fromCacheValue(null)).toBeNull();
    expect(OnCallRunStartedFeedPending.fromCacheValue("")).toBeNull();
    expect(OnCallRunStartedFeedPending.fromCacheValue("not-json")).toBeNull();
    expect(
      OnCallRunStartedFeedPending.fromCacheValue(
        JSON.stringify({ kind: "Unknown", failedTries: 1 }),
      ),
    ).toBeNull();
    expect(
      OnCallRunStartedFeedPending.fromCacheValue(
        JSON.stringify({
          kind: OnCallRunStartedFeedKind.Started,
          failedTries: -1,
        }),
      ),
    ).toBeNull();
    expect(
      OnCallRunStartedFeedPending.fromCacheValue(
        JSON.stringify({
          kind: OnCallRunStartedFeedKind.Started,
          failedTries: 1.5,
        }),
      ),
    ).toBeNull();
  });

  test("read, remember and forget batch through GlobalCache and never throw when Redis fails", async () => {
    const store: Map<string, string> = new Map();

    jest.spyOn(GlobalCache, "setString").mockImplementation((async (
      ns: string,
      key: string,
      val: string,
    ): Promise<void> => {
      store.set(`${ns}:${key}`, val);
    }) as never);
    jest.spyOn(GlobalCache, "getStrings").mockImplementation((async (
      ns: string,
      keys: Array<string>,
    ): Promise<Array<string | null>> => {
      return keys.map((key: string): string | null => {
        return store.get(`${ns}:${key}`) || null;
      });
    }) as never);
    jest.spyOn(GlobalCache, "deleteKey").mockImplementation((async (
      ns: string,
      key: string,
    ): Promise<void> => {
      store.delete(`${ns}:${key}`);
    }) as never);

    const otherRunId: ObjectID = ObjectID.generate();
    await OnCallRunStartedFeedPending.remember(RUN_ID, {
      kind: OnCallRunStartedFeedKind.Started,
      failedTries: 1,
      since: T0,
    });

    const read: Map<string, OnCallRunStartedFeedPendingItem> =
      await OnCallRunStartedFeedPending.read([RUN_ID, otherRunId, null]);
    expect(read.size).toBe(1);
    expect(read.get(RUN_ID.toString())).toEqual({
      kind: OnCallRunStartedFeedKind.Started,
      failedTries: 1,
      since: T0,
    });

    await OnCallRunStartedFeedPending.forget(RUN_ID);
    expect((await OnCallRunStartedFeedPending.read([RUN_ID])).size).toBe(0);

    // Redis outage never throws.
    jest
      .spyOn(GlobalCache, "getStrings")
      .mockRejectedValue(new Error("Redis down"));
    jest
      .spyOn(GlobalCache, "setString")
      .mockRejectedValue(new Error("Redis down"));
    jest
      .spyOn(GlobalCache, "deleteKey")
      .mockRejectedValue(new Error("Redis down"));

    await expect(OnCallRunStartedFeedPending.read([RUN_ID])).resolves.toEqual(
      new Map(),
    );
    await expect(
      OnCallRunStartedFeedPending.remember(RUN_ID, {
        kind: OnCallRunStartedFeedKind.Started,
        failedTries: 1,
      }),
    ).resolves.toBeUndefined();
    await expect(
      OnCallRunStartedFeedPending.forget(RUN_ID),
    ).resolves.toBeUndefined();
  });
});

describe("OnCallRunStartedFeedEntry.isApplicable", () => {
  test.each<RecordKind>([
    "incident",
    "alert",
    "alert episode",
    "incident episode",
  ])("is true for a policy run triggered by %s", (kind: RecordKind) => {
    expect(OnCallRunStartedFeedEntry.isApplicable(makeRun(kind))).toBe(true);
  });

  test("is false for direct pages, test pages, page-again runs, missing project, or runs with no record", () => {
    const directPage: OnCallDutyPolicyExecutionLog = makeRun("incident");
    delete directPage.onCallDutyPolicyId;
    expect(OnCallRunStartedFeedEntry.isApplicable(directPage)).toBe(false);

    const testPage: OnCallDutyPolicyExecutionLog = makeRun("incident", {
      userNotificationEventType: UserNotificationEventType.TestPage,
    });
    expect(OnCallRunStartedFeedEntry.isApplicable(testPage)).toBe(false);

    const pageAgain: OnCallDutyPolicyExecutionLog = makeRun("incident", {
      pageAgainNumber: 1,
    });
    expect(OnCallRunStartedFeedEntry.isApplicable(pageAgain)).toBe(false);

    const noProject: OnCallDutyPolicyExecutionLog = makeRun("incident");
    delete noProject.projectId;
    expect(OnCallRunStartedFeedEntry.isApplicable(noProject)).toBe(false);

    const noRecord: OnCallDutyPolicyExecutionLog =
      new OnCallDutyPolicyExecutionLog();
    noRecord.projectId = PROJECT_ID;
    noRecord.onCallDutyPolicyId = POLICY_ID;
    expect(OnCallRunStartedFeedEntry.isApplicable(noRecord)).toBe(false);
  });
});

describe("OnCallRunStartedFeedEntry.getSince", () => {
  test("prefers explicit startedAt over run columns", () => {
    const run: OnCallDutyPolicyExecutionLog = makeRun("incident", {
      createdAt: T0,
      pagingStartsAt: T2,
    });

    expect(
      OnCallRunStartedFeedEntry.getSince({
        run: run,
        kind: OnCallRunStartedFeedKind.Started,
        startedAt: T1,
      }),
    ).toEqual(T1);
  });

  test("for Waiting uses createdAt rather than future pagingStartsAt", () => {
    const run: OnCallDutyPolicyExecutionLog = makeRun("alert", {
      status: OnCallDutyPolicyStatus.Waiting,
      createdAt: T0,
      pagingStartsAt: T2,
    });

    expect(
      OnCallRunStartedFeedEntry.getSince({
        run: run,
        kind: OnCallRunStartedFeedKind.Waiting,
      }),
    ).toEqual(T0);
  });

  test("for Started uses pagingStartsAt once the run has left Waiting, and createdAt otherwise", () => {
    const startedFromWaiting: OnCallDutyPolicyExecutionLog = makeRun("alert", {
      status: OnCallDutyPolicyStatus.Executing,
      createdAt: T0,
      pagingStartsAt: T1,
    });
    expect(
      OnCallRunStartedFeedEntry.getSince({
        run: startedFromWaiting,
        kind: OnCallRunStartedFeedKind.Started,
      }),
    ).toEqual(T1);

    const normal: OnCallDutyPolicyExecutionLog = makeRun("alert", {
      status: OnCallDutyPolicyStatus.Executing,
      createdAt: T0,
    });
    expect(
      OnCallRunStartedFeedEntry.getSince({
        run: normal,
        kind: OnCallRunStartedFeedKind.Started,
      }),
    ).toEqual(T0);
  });
});

describe("OnCallRunStartedFeedEntry.buildFeedItem", () => {
  test("builds waiting entry with Blue500 and actor attribution", () => {
    const run: OnCallDutyPolicyExecutionLog = makeRun("incident", {
      status: OnCallDutyPolicyStatus.Waiting,
      statusMessage: "Waiting for working hours. Paging starts Mon 09:00.",
      triggeredByUserId: USER_ID,
    });

    const entry: OnCallRunStartedFeedItem =
      OnCallRunStartedFeedEntry.buildFeedItem({
        run: run,
        kind: OnCallRunStartedFeedKind.Waiting,
        policyLink: POLICY_LINK,
      });

    expect(entry.displayColor).toEqual(Blue500);
    expect(entry.userId).toEqual(USER_ID);
    expect(entry.feedInfoInMarkdown).toBe(
      `started on-call policy **${POLICY_LINK.toString()}**. It is not paging yet. Waiting for working hours. Paging starts Mon 09:00.`,
    );
  });

  test("builds started-from-waiting entry with Yellow500, no user attribution, and early reason", () => {
    const run: OnCallDutyPolicyExecutionLog = makeRun("alert", {
      status: OnCallDutyPolicyStatus.Started,
      pagingStartsAt: T1,
      triggeredByUserId: USER_ID,
      triggeredByWorkflowName: "Nightly check",
      pagingStartedEarlyReason:
        'The alert now matches on-call rule "P1", which pages right away.',
      isObserverPage: true,
    });

    const entry: OnCallRunStartedFeedItem =
      OnCallRunStartedFeedEntry.buildFeedItem({
        run: run,
        kind: OnCallRunStartedFeedKind.Started,
        policyLink: POLICY_LINK,
      });

    expect(entry.displayColor).toEqual(Yellow500);
    expect(entry.userId).toBeUndefined();
    expect(entry.feedInfoInMarkdown).toBe(
      `On-call policy **${POLICY_LINK.toString()}** started paging as observers early. The alert now matches on-call rule "P1", which pages right away.`,
    );
  });
});

describe("OnCallRunStartedFeedEntry.matchesMarkdown", () => {
  const startedVariants: Array<[string, string]> = [
    [
      "automatic responder",
      OnCallFeedText.getRunStartedMarkdown({
        policyLink: POLICY_LINK,
        isStartedBySomeone: false,
      }),
    ],
    [
      "automatic observer",
      OnCallFeedText.getRunStartedMarkdown({
        policyLink: POLICY_LINK,
        isStartedBySomeone: false,
        isObserverPage: true,
      }),
    ],
    [
      "started by person",
      OnCallFeedText.getRunStartedMarkdown({
        policyLink: POLICY_LINK,
        isStartedBySomeone: true,
      }),
    ],
    [
      "started by person as observers",
      OnCallFeedText.getRunStartedMarkdown({
        policyLink: POLICY_LINK,
        isStartedBySomeone: true,
        isObserverPage: true,
      }),
    ],
    [
      "started by workflow",
      OnCallFeedText.getRunStartedMarkdown({
        policyLink: POLICY_LINK,
        isStartedBySomeone: false,
        startedByWorkflowName: "Page SRE",
      }),
    ],
    [
      "started by workflow as observers",
      OnCallFeedText.getRunStartedMarkdown({
        policyLink: POLICY_LINK,
        isStartedBySomeone: false,
        startedByWorkflowName: "Page SRE",
        isObserverPage: true,
      }),
    ],
    [
      "started early",
      OnCallFeedText.getRunStartedMarkdown({
        policyLink: POLICY_LINK,
        isStartedBySomeone: false,
        startedEarlyReason: "Severity raised to Critical.",
      }),
    ],
    [
      "started early as observers",
      OnCallFeedText.getRunStartedMarkdown({
        policyLink: POLICY_LINK,
        isStartedBySomeone: false,
        startedEarlyReason: "Severity raised to Critical.",
        isObserverPage: true,
      }),
    ],
  ];

  const waitingVariants: Array<[string, string]> = [
    [
      "automatic waiting",
      OnCallFeedText.getRunWaitingMarkdown({
        policyLink: POLICY_LINK,
        isStartedBySomeone: false,
        waitingMessage: "Waiting for working hours.",
      }),
    ],
    [
      "automatic observer waiting",
      OnCallFeedText.getRunWaitingMarkdown({
        policyLink: POLICY_LINK,
        isStartedBySomeone: false,
        waitingMessage: "Waiting for working hours.",
        isObserverPage: true,
      }),
    ],
    [
      "person waiting",
      OnCallFeedText.getRunWaitingMarkdown({
        policyLink: POLICY_LINK,
        isStartedBySomeone: true,
        waitingMessage: "Waiting for working hours.",
      }),
    ],
    [
      "person observer waiting",
      OnCallFeedText.getRunWaitingMarkdown({
        policyLink: POLICY_LINK,
        isStartedBySomeone: true,
        waitingMessage: "Waiting for working hours.",
        isObserverPage: true,
      }),
    ],
    [
      "workflow waiting",
      OnCallFeedText.getRunWaitingMarkdown({
        policyLink: POLICY_LINK,
        isStartedBySomeone: false,
        startedByWorkflowName: "Nightly",
        waitingMessage: "Waiting for working hours.",
      }),
    ],
    [
      "workflow observer waiting",
      OnCallFeedText.getRunWaitingMarkdown({
        policyLink: POLICY_LINK,
        isStartedBySomeone: false,
        startedByWorkflowName: "Nightly",
        waitingMessage: "Waiting for working hours.",
        isObserverPage: true,
      }),
    ],
  ];

  test.each(startedVariants)(
    "matches Started variant (%s) as Started and NOT as Waiting",
    (_label: string, markdown: string) => {
      expect(
        OnCallRunStartedFeedEntry.matchesMarkdown({
          markdown: markdown,
          policyId: POLICY_ID,
          policyLink: POLICY_LINK.toString(),
          kind: OnCallRunStartedFeedKind.Started,
        }),
      ).toBe(true);
      expect(
        OnCallRunStartedFeedEntry.matchesMarkdown({
          markdown: markdown,
          policyId: POLICY_ID,
          policyLink: POLICY_LINK.toString(),
          kind: OnCallRunStartedFeedKind.Waiting,
        }),
      ).toBe(false);
    },
  );

  test.each(waitingVariants)(
    "matches Waiting variant (%s) as Waiting and NOT as Started",
    (_label: string, markdown: string) => {
      expect(
        OnCallRunStartedFeedEntry.matchesMarkdown({
          markdown: markdown,
          policyId: POLICY_ID,
          policyLink: POLICY_LINK.toString(),
          kind: OnCallRunStartedFeedKind.Waiting,
        }),
      ).toBe(true);
      expect(
        OnCallRunStartedFeedEntry.matchesMarkdown({
          markdown: markdown,
          policyId: POLICY_ID,
          policyLink: POLICY_LINK.toString(),
          kind: OnCallRunStartedFeedKind.Started,
        }),
      ).toBe(false);
    },
  );

  test("still matches after the policy is renamed (matched by policy ID in link URL)", () => {
    const oldLink: MarkdownText = FeedMarkdown.link("Old Name", POLICY_URL);
    const renamedLink: MarkdownText = FeedMarkdown.link("New Name", POLICY_URL);
    const writtenBeforeRename: string = OnCallFeedText.getRunStartedMarkdown({
      policyLink: oldLink,
      isStartedBySomeone: false,
    });

    expect(
      OnCallRunStartedFeedEntry.matchesMarkdown({
        markdown: writtenBeforeRename,
        policyId: POLICY_ID,
        policyLink: renamedLink.toString(),
        kind: OnCallRunStartedFeedKind.Started,
      }),
    ).toBe(true);
  });

  test("matches a policy whose name contains brackets, parentheses and asterisks", () => {
    const trickyLink: MarkdownText = FeedMarkdown.link(
      "Ops [Tier-1] (EU) **Core**",
      POLICY_URL,
    );
    const markdown: string = OnCallFeedText.getRunStartedMarkdown({
      policyLink: trickyLink,
      isStartedBySomeone: false,
    });

    expect(
      OnCallRunStartedFeedEntry.matchesMarkdown({
        markdown: markdown,
        policyId: POLICY_ID,
        kind: OnCallRunStartedFeedKind.Started,
      }),
    ).toBe(true);
  });

  test("rejects a different policy, step entries, ending entries, page-again, and adversarial policy names", () => {
    const trickyNameLink: MarkdownText = FeedMarkdown.link(
      "started paging is not paging yet",
      POLICY_URL,
    );
    const nonMatchingEntries: Array<string> = [
      // Another policy started.
      OnCallFeedText.getRunStartedMarkdown({
        policyLink: OTHER_POLICY_LINK,
        isStartedBySomeone: false,
      }),
      // Step entry for a policy named "started paging is not paging yet".
      OnCallFeedText.getStepMarkdown({
        status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
        policyLink: trickyNameLink,
        ruleOrder: 1,
        ruleCount: 2,
        recipient: FeedMarkdown.link("Ana Lopez", "https://oneuptime.test/u/1"),
      }),
      // Ending entry.
      OnCallFeedText.getRunStatusMarkdown({
        status: OnCallDutyPolicyStatus.Completed,
        policyLink: POLICY_LINK,
        statusMessage: "Stopped because incident is acknowledged.",
      }),
      // Held for schedule off-hours (not an initial waiting entry).
      OnCallFeedText.getRunHeldForOnCallHoursMarkdown({
        policyLink: POLICY_LINK,
        scheduleName: "Office hours",
        waitingMessage: "Waiting for on-call hours.",
      }),
      // Page again.
      OnCallFeedText.getRunPagedAgainMarkdown({
        policyLink: POLICY_LINK,
        pageAgainNumber: 1,
        minutes: 30,
        recordKind: "incident",
      }),
      // Record's own summary entries.
      "#### On-Call Policy Executed\n\n- Primary",
      "📞 **No one was paged.** This incident was created already resolved.",
    ];

    for (const markdown of nonMatchingEntries) {
      expect(
        OnCallRunStartedFeedEntry.matchesMarkdown({
          markdown: markdown,
          policyId: POLICY_ID,
          policyLink: POLICY_LINK.toString(),
          kind: OnCallRunStartedFeedKind.Started,
        }),
      ).toBe(false);
      expect(
        OnCallRunStartedFeedEntry.matchesMarkdown({
          markdown: markdown,
          policyId: POLICY_ID,
          policyLink: POLICY_LINK.toString(),
          kind: OnCallRunStartedFeedKind.Waiting,
        }),
      ).toBe(false);
    }
  });
});

describe("OnCallRunStartedFeedEntry.hasFeedItem", () => {
  interface FeedKindHarness {
    kind: RecordKind;
    recordColumn: string;
    eventTypeColumn: string;
    eventType: string;
    spyFindBy: () => SpyInstance<(...args: Array<any>) => Promise<any>>;
    makeRow: (markdown: string, postedAt: Date) => unknown;
  }

  const harnesses: Array<FeedKindHarness> = [
    {
      kind: "incident",
      recordColumn: "incidentId",
      eventTypeColumn: "incidentFeedEventType",
      eventType: IncidentFeedEventType.OnCallPolicy,
      spyFindBy: () => {
        return jest.spyOn(
          IncidentFeedService,
          "findBy",
        ) as unknown as SpyInstance<(...args: Array<any>) => Promise<any>>;
      },
      makeRow: (markdown: string, postedAt: Date): IncidentFeed => {
        const row: IncidentFeed = new IncidentFeed();
        row.feedInfoInMarkdown = markdown;
        row.postedAt = postedAt;
        return row;
      },
    },
    {
      kind: "alert",
      recordColumn: "alertId",
      eventTypeColumn: "alertFeedEventType",
      eventType: AlertFeedEventType.OnCallPolicy,
      spyFindBy: () => {
        return jest.spyOn(AlertFeedService, "findBy") as unknown as SpyInstance<
          (...args: Array<any>) => Promise<any>
        >;
      },
      makeRow: (markdown: string, postedAt: Date): AlertFeed => {
        const row: AlertFeed = new AlertFeed();
        row.feedInfoInMarkdown = markdown;
        row.postedAt = postedAt;
        return row;
      },
    },
    {
      kind: "alert episode",
      recordColumn: "alertEpisodeId",
      eventTypeColumn: "alertEpisodeFeedEventType",
      eventType: AlertEpisodeFeedEventType.OnCallPolicy,
      spyFindBy: () => {
        return jest.spyOn(
          AlertEpisodeFeedService,
          "findBy",
        ) as unknown as SpyInstance<(...args: Array<any>) => Promise<any>>;
      },
      makeRow: (markdown: string, postedAt: Date): AlertEpisodeFeed => {
        const row: AlertEpisodeFeed = new AlertEpisodeFeed();
        row.feedInfoInMarkdown = markdown;
        row.postedAt = postedAt;
        return row;
      },
    },
    {
      kind: "incident episode",
      recordColumn: "incidentEpisodeId",
      eventTypeColumn: "incidentEpisodeFeedEventType",
      eventType: IncidentEpisodeFeedEventType.OnCallPolicy,
      spyFindBy: () => {
        return jest.spyOn(
          IncidentEpisodeFeedService,
          "findBy",
        ) as unknown as SpyInstance<(...args: Array<any>) => Promise<any>>;
      },
      makeRow: (markdown: string, postedAt: Date): IncidentEpisodeFeed => {
        const row: IncidentEpisodeFeed = new IncidentEpisodeFeed();
        row.feedInfoInMarkdown = markdown;
        row.postedAt = postedAt;
        return row;
      },
    },
  ];

  let startedMarkdown: string;

  beforeEach(() => {
    startedMarkdown = OnCallFeedText.getRunStartedMarkdown({
      policyLink: POLICY_LINK,
      isStartedBySomeone: false,
    });
  });

  test.each(harnesses)(
    "for $kind, queries the right feed service and respects `since` so an earlier run's entry does not hide a later run's missing entry",
    async (harness: FeedKindHarness) => {
      const findBy: SpyInstance<(...args: Array<any>) => Promise<any>> =
        harness.spyFindBy();

      // Only an earlier run's entry at T0 exists; checking since T1 returns false.
      findBy.mockResolvedValue([harness.makeRow(startedMarkdown, T0)]);

      await expect(
        OnCallRunStartedFeedEntry.hasFeedItem({
          run: makeRun(harness.kind, { createdAt: T1 }),
          kind: OnCallRunStartedFeedKind.Started,
          policyLink: POLICY_LINK.toString(),
          since: T1,
        }),
      ).resolves.toBe(false);

      const query: Record<string, unknown> = (
        findBy.mock.calls[0]![0] as { query: Record<string, unknown> }
      ).query;
      expect(query[harness.recordColumn]).toEqual(RECORD_ID);
      expect(query["projectId"]).toEqual(PROJECT_ID);
      expect(query[harness.eventTypeColumn]).toBe(harness.eventType);
      expect(query["postedAt"]).toBeDefined();

      // An entry at T1 itself matches.
      findBy.mockResolvedValue([harness.makeRow(startedMarkdown, T1)]);

      await expect(
        OnCallRunStartedFeedEntry.hasFeedItem({
          run: makeRun(harness.kind, { createdAt: T1 }),
          kind: OnCallRunStartedFeedKind.Started,
          policyLink: POLICY_LINK.toString(),
          since: T1,
        }),
      ).resolves.toBe(true);
    },
  );

  test("propagates database read failures so callers retry instead of writing blindly", async () => {
    jest
      .spyOn(IncidentFeedService, "findBy")
      .mockRejectedValue(new Error("Connection terminated unexpectedly"));

    await expect(
      OnCallRunStartedFeedEntry.hasFeedItem({
        run: makeRun("incident"),
        kind: OnCallRunStartedFeedKind.Started,
        policyLink: POLICY_LINK.toString(),
        since: T0,
      }),
    ).rejects.toThrow("Connection terminated unexpectedly");
  });
});
