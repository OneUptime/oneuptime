import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import { AlertFeedEventType } from "../../../Models/DatabaseModels/AlertFeed";
import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import { IncidentFeedEventType } from "../../../Models/DatabaseModels/IncidentFeed";
import IncidentGroupingRule from "../../../Models/DatabaseModels/IncidentGroupingRule";
import AlertEpisodeFeedService from "../../../Server/Services/AlertEpisodeFeedService";
import AlertEpisodeMemberService from "../../../Server/Services/AlertEpisodeMemberService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertFeedService from "../../../Server/Services/AlertFeedService";
import AlertGroupingEngineService from "../../../Server/Services/AlertGroupingEngineService";
import IncidentEpisodeFeedService from "../../../Server/Services/IncidentEpisodeFeedService";
import IncidentEpisodeMemberService from "../../../Server/Services/IncidentEpisodeMemberService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentFeedService from "../../../Server/Services/IncidentFeedService";
import IncidentGroupingEngineService from "../../../Server/Services/IncidentGroupingEngineService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import EpisodeGroupingKey from "../../../Server/Utils/Rules/EpisodeGroupingKey";
import { EPISODE_NOT_OPENED_UNEXPLAINED_REASON } from "../../../Server/Utils/Rules/GroupingRuleEpisodeNotOpened";
import { Red500 } from "../../../Types/BrandColors";
import ColumnLength, {
  getMaxLengthFromTableColumnType,
} from "../../../Types/Database/ColumnLength";
import TableColumnType from "../../../Types/Database/TableColumnType";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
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
 * A GROUPING RULE OPENS ITS EPISODE WHATEVER THE FIRST RECORD HOLDS (#12125).
 *
 * An alert grouping rule whose Episode Description Template was
 * {{alertDescription}} never opened an episode for alerts whose description
 * ran to some 870 characters of Markdown, and nothing said so. The engine
 * filled the template in and stored it on the episode to write the
 * description again as alerts join (descriptionTemplate); that column was
 * held to 500 characters, so the episode's create was refused - after its
 * number was taken - and the refusal was only logged. The same held for a
 * title template filled in past the 500 characters a title holds, and for a
 * grouping key built from a title as long as a title holds.
 *
 * Here the episode's create runs the length check every create runs
 * (DatabaseService.checkMaxLengthOfFields) on what the engine builds, so a
 * value the database would refuse is refused here too; the rest of the
 * create, and the feeds, are stand-ins. GroupingEpisodeLongValuesPostgres
 * runs the same rules against the real tables.
 */

const RECORD_ID: ObjectID = new ObjectID(
  "0195d1e2-0000-4000-8000-0000000012d1",
);
const PROJECT_ID: ObjectID = new ObjectID(
  "0195d1e2-0000-4000-8000-000000001201",
);
const RULE_ID: ObjectID = new ObjectID("0195d1e2-0000-4000-8000-0000000012b1");
const EPISODE_ID: ObjectID = new ObjectID(
  "0195d1e2-0000-4000-8000-0000000012e1",
);
const SEVERITY_ID: ObjectID = new ObjectID(
  "0195d1e2-0000-4000-8000-0000000012c1",
);

/*
 * A monitor criteria's description as the reporter's read: some 870
 * characters of Markdown - bold text, a link written [text](<url>) with a
 * long query string, and a fenced JSON block.
 */
const MARKDOWN_DESCRIPTION: string = [
  "**Checkout is failing:** 3 requests in a row answered **503** on **eu-west-1**.",
  "",
  "Open [the failing requests in Logs](<https://oneuptime.example.com/dashboard/logs?service=checkout-api&environment=production&region=eu-west-1&status=503&from=2026-12-02T21%3A00%3A00Z&to=2026-12-02T21%3A30%3A00Z&columns=time%2Cstatus%2Croute%2Clatency%2CtraceId&sort=time%3Adesc>) to see each one.",
  "",
  "**Last request:** `POST /api/v2/checkout/confirm` from the storefront, 30 s after it was sent.",
  "**Runbook:** restart the payments gateway pods if they are not ready.",
  "",
  "```json",
  "{",
  '  "status": 503,',
  '  "route": "/api/v2/checkout/confirm",',
  '  "latencyMs": 30012,',
  '  "upstream": "payments-gateway.internal:8443",',
  '  "error": "upstream connect error or disconnect/reset before headers. reset reason: connection timeout",',
  '  "traceId": "4bf92f3577b34da6a3ce929d0e0e4736",',
  '  "spanId": "00f067aa0ba902b7",',
  '  "retries": 3',
  "}",
  "```",
].join("\n");

// A title as long as a record's title holds.
const LONGEST_TITLE: string =
  `Checkout failing: ${"upstream connect error or disconnect/reset before headers - ".repeat(10)}`.substring(
    0,
    ColumnLength.LongText,
  );

type AnyFunction = (...args: Array<unknown>) => unknown;

type Episode = IncidentEpisode | AlertEpisode;

type Rule = IncidentGroupingRule | AlertGroupingRule;

type GroupedRecord = Incident | Alert;

interface RecordValues {
  title: string;
  description?: string | undefined;
  isPrivate?: boolean | undefined;
}

interface RuleShape {
  name?: string | undefined;
  titleTemplate?: string | undefined;
  descriptionTemplate?: string | undefined;
  groupByTitle?: boolean | undefined;
}

// What writing the episode again sets.
interface Rewrite {
  title?: string | undefined;
  description?: string | undefined;
}

// The record's feed entry, as the engine asks for it.
interface RecordFeedItem {
  recordId: ObjectID;
  projectId: ObjectID;
  eventType: string;
  displayColor: unknown;
  feedInfoInMarkdown: string;
}

interface EngineCase {
  noun: string;
  variables: {
    title: string;
    description: string;
    count: string;
  };
  engine: Record<string, AnyFunction>;
  episodeService: Record<string, AnyFunction>;
  memberService: Record<string, AnyFunction>;
  episodeFeedService: Record<string, AnyFunction>;
  episodeFeedMethod: string;
  recordFeedService: Record<string, AnyFunction>;
  recordFeedMethod: string;
  notOpenedEventType: string;
  recountMethod: string;
  readFeedItem: (data: Record<string, unknown>) => RecordFeedItem;
  newRecord: (values: RecordValues) => GroupedRecord;
  newRule: (shape: RuleShape) => Rule;
}

const ENGINES: Array<EngineCase> = [
  {
    noun: "incident",
    variables: {
      title: "{{incidentTitle}}",
      description: "{{incidentDescription}}",
      count: "{{incidentCount}}",
    },
    engine: IncidentGroupingEngineService as unknown as Record<
      string,
      AnyFunction
    >,
    episodeService: IncidentEpisodeService as unknown as Record<
      string,
      AnyFunction
    >,
    memberService: IncidentEpisodeMemberService as unknown as Record<
      string,
      AnyFunction
    >,
    episodeFeedService: IncidentEpisodeFeedService as unknown as Record<
      string,
      AnyFunction
    >,
    episodeFeedMethod: "createIncidentEpisodeFeedItem",
    recordFeedService: IncidentFeedService as unknown as Record<
      string,
      AnyFunction
    >,
    recordFeedMethod: "createIncidentFeedItem",
    notOpenedEventType: IncidentFeedEventType.EpisodeNotOpened,
    recountMethod: "updateIncidentCount",
    readFeedItem: (data: Record<string, unknown>): RecordFeedItem => {
      return {
        recordId: data["incidentId"] as ObjectID,
        projectId: data["projectId"] as ObjectID,
        eventType: data["incidentFeedEventType"] as string,
        displayColor: data["displayColor"],
        feedInfoInMarkdown: data["feedInfoInMarkdown"] as string,
      };
    },
    newRecord: (values: RecordValues): Incident => {
      const incident: Incident = new Incident();
      incident.id = RECORD_ID;
      incident.projectId = PROJECT_ID;
      incident.title = values.title;
      if (values.description !== undefined) {
        incident.description = values.description;
      }
      incident.isPrivate = values.isPrivate === true;
      incident.incidentSeverityId = SEVERITY_ID;
      return incident;
    },
    newRule: (shape: RuleShape): IncidentGroupingRule => {
      const rule: IncidentGroupingRule = new IncidentGroupingRule();
      rule.id = RULE_ID;
      rule.projectId = PROJECT_ID;
      rule.name = shape.name ?? "Checkout incidents";
      if (shape.titleTemplate !== undefined) {
        rule.episodeTitleTemplate = shape.titleTemplate;
      }
      if (shape.descriptionTemplate !== undefined) {
        rule.episodeDescriptionTemplate = shape.descriptionTemplate;
      }
      rule.groupByIncidentTitle = shape.groupByTitle === true;
      rule.groupBySeverity = true;
      return rule;
    },
  },
  {
    noun: "alert",
    variables: {
      title: "{{alertTitle}}",
      description: "{{alertDescription}}",
      count: "{{alertCount}}",
    },
    engine: AlertGroupingEngineService as unknown as Record<
      string,
      AnyFunction
    >,
    episodeService: AlertEpisodeService as unknown as Record<
      string,
      AnyFunction
    >,
    memberService: AlertEpisodeMemberService as unknown as Record<
      string,
      AnyFunction
    >,
    episodeFeedService: AlertEpisodeFeedService as unknown as Record<
      string,
      AnyFunction
    >,
    episodeFeedMethod: "createAlertEpisodeFeedItem",
    recordFeedService: AlertFeedService as unknown as Record<
      string,
      AnyFunction
    >,
    recordFeedMethod: "createAlertFeedItem",
    notOpenedEventType: AlertFeedEventType.EpisodeNotOpened,
    recountMethod: "updateAlertCount",
    readFeedItem: (data: Record<string, unknown>): RecordFeedItem => {
      return {
        recordId: data["alertId"] as ObjectID,
        projectId: data["projectId"] as ObjectID,
        eventType: data["alertFeedEventType"] as string,
        displayColor: data["displayColor"],
        feedInfoInMarkdown: data["feedInfoInMarkdown"] as string,
      };
    },
    newRecord: (values: RecordValues): Alert => {
      const alert: Alert = new Alert();
      alert.id = RECORD_ID;
      alert.projectId = PROJECT_ID;
      alert.title = values.title;
      if (values.description !== undefined) {
        alert.description = values.description;
      }
      alert.isPrivate = values.isPrivate === true;
      alert.alertSeverityId = SEVERITY_ID;
      return alert;
    },
    newRule: (shape: RuleShape): AlertGroupingRule => {
      const rule: AlertGroupingRule = new AlertGroupingRule();
      rule.id = RULE_ID;
      rule.projectId = PROJECT_ID;
      rule.name = shape.name ?? "Checkout alerts";
      if (shape.titleTemplate !== undefined) {
        rule.episodeTitleTemplate = shape.titleTemplate;
      }
      if (shape.descriptionTemplate !== undefined) {
        rule.episodeDescriptionTemplate = shape.descriptionTemplate;
      }
      rule.groupByAlertTitle = shape.groupByTitle === true;
      rule.groupBySeverity = true;
      return rule;
    },
  },
];

afterEach(() => {
  jest.restoreAllMocks();
});

describe("what an episode holds, as its model says", () => {
  test.each([
    ["IncidentEpisode", new IncidentEpisode()],
    ["AlertEpisode", new AlertEpisode()],
  ])(
    "%s keeps its title and description templates at any length, and holds its title and grouping key to 500 characters",
    (_name: string, episode: Episode) => {
      for (const column of ["titleTemplate", "descriptionTemplate"]) {
        const type: TableColumnType | undefined =
          episode.getTableColumnMetadata(column).type;

        expect({ column, type }).toEqual({
          column,
          type: TableColumnType.VeryLongText,
        });
        expect(getMaxLengthFromTableColumnType(type!)).toBeUndefined();
      }

      for (const column of ["title", "groupingKey"]) {
        expect(
          getMaxLengthFromTableColumnType(
            episode.getTableColumnMetadata(column).type!,
          ),
        ).toBe(ColumnLength.LongText);
      }
    },
  );
});

describe.each(ENGINES)("the $noun grouping engine", (engine: EngineCase) => {
  const variables: EngineCase["variables"] = engine.variables;

  let episodes: Array<Episode> = [];
  let recordFeedItems: Array<RecordFeedItem> = [];
  let episodeCreate: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    episodes = [];
    recordFeedItems = [];

    // The create, refusing what any create refuses as too long.
    episodeCreate = jest
      .spyOn(engine.episodeService, "create")
      .mockImplementation((async (
        createBy: CreateBy<Episode>,
      ): Promise<Episode> => {
        (
          engine.episodeService as unknown as {
            checkMaxLengthOfFields: (data: Episode) => Episode;
          }
        ).checkMaxLengthOfFields(createBy.data);

        createBy.data.id = EPISODE_ID;
        episodes.push(createBy.data);
        return createBy.data;
      }) as never);

    jest
      .spyOn(engine.episodeFeedService, engine.episodeFeedMethod)
      .mockResolvedValue(undefined as never);

    jest
      .spyOn(engine.recordFeedService, engine.recordFeedMethod)
      .mockImplementation((async (
        data: Record<string, unknown>,
      ): Promise<void> => {
        recordFeedItems.push(engine.readFeedItem(data));
      }) as never);
  });

  async function createNewEpisode(
    record: GroupedRecord,
    rule: Rule,
    groupingKey: string = "default",
  ): Promise<Episode | null> {
    return (await engine.engine["createNewEpisode"]!.call(
      engine.engine,
      record,
      rule,
      groupingKey,
    )) as Episode | null;
  }

  // Writes the episode's title and description again, as when another joins.
  async function writeAgain(episode: Episode, count: number): Promise<Rewrite> {
    jest
      .spyOn(engine.memberService, "countBy")
      .mockResolvedValue(new PositiveNumber(count) as never);
    jest
      .spyOn(engine.episodeService, "findOneById")
      .mockResolvedValue(episode as never);

    const updates: Array<Rewrite> = [];
    jest
      .spyOn(engine.episodeService, "updateOneById")
      .mockImplementation((async (data: { data: Rewrite }): Promise<void> => {
        updates.push(data.data);
      }) as never);

    await (
      engine.episodeService as unknown as Record<
        string,
        (episodeId: ObjectID) => Promise<void>
      >
    )[engine.recountMethod]!(EPISODE_ID);

    expect(updates).toHaveLength(1);
    return updates[0]!;
  }

  describe("a description template of the description", () => {
    test(`REGRESSION (#12125): opens the episode for a long Markdown description, with the description whole`, async () => {
      expect(MARKDOWN_DESCRIPTION.length).toBeGreaterThan(
        ColumnLength.LongText,
      );

      const episode: Episode | null = await createNewEpisode(
        engine.newRecord({
          title: "[Prod] Checkout is failing",
          description: MARKDOWN_DESCRIPTION,
        }),
        engine.newRule({ descriptionTemplate: variables.description }),
      );

      expect(episode).not.toBeNull();
      expect(episodes).toHaveLength(1);
      expect(episodes[0]!.description).toBe(MARKDOWN_DESCRIPTION);
      expect(episodes[0]!.descriptionTemplate).toBe(MARKDOWN_DESCRIPTION);
      expect(recordFeedItems).toEqual([]);
    });

    test("writes the description again whole as more join, and its count where the template has one", async () => {
      await createNewEpisode(
        engine.newRecord({
          title: "[Prod] Checkout is failing",
          description: MARKDOWN_DESCRIPTION,
        }),
        engine.newRule({
          descriptionTemplate: `${variables.count} so far.\n\n${variables.description}`,
        }),
      );

      expect(episodes[0]!.description).toBe(
        `1 so far.\n\n${MARKDOWN_DESCRIPTION}`,
      );

      const rewrite: Rewrite = await writeAgain(episodes[0]!, 4);

      expect(rewrite.description).toBe(`4 so far.\n\n${MARKDOWN_DESCRIPTION}`);
    });
  });

  describe("a title template filled in past the 500 characters a title holds", () => {
    test.each([
      [
        "the description",
        (v: EngineCase["variables"]) => {
          return v.description;
        },
      ],
      [
        "a title as long as a title holds, and the count",
        (v: EngineCase["variables"]) => {
          return `${v.title} (${v.count})`;
        },
      ],
    ])(
      "opens the episode for a title template of %s, the title cut to fit with …, the template kept whole",
      async (
        _label: string,
        template: (v: EngineCase["variables"]) => string,
      ) => {
        const episode: Episode | null = await createNewEpisode(
          engine.newRecord({
            title: LONGEST_TITLE,
            description: MARKDOWN_DESCRIPTION,
          }),
          engine.newRule({ titleTemplate: template(variables) }),
        );

        expect(episode).not.toBeNull();

        const title: string = episodes[0]!.title!;
        expect(title.length).toBeLessThanOrEqual(ColumnLength.LongText);
        expect(title.endsWith("…")).toBe(true);
        expect(episodes[0]!.titleTemplate!.length).toBeGreaterThan(
          ColumnLength.LongText,
        );
        expect(
          episodes[0]!.titleTemplate!.startsWith(title.slice(0, -1).trimEnd()),
        ).toBe(true);
      },
    );

    test("writes the same cut title again as more join, so it still fits", async () => {
      await createNewEpisode(
        engine.newRecord({ title: LONGEST_TITLE }),
        engine.newRule({
          titleTemplate: `${variables.title} (${variables.count})`,
        }),
      );

      const opened: string = episodes[0]!.title!;

      for (const count of [2, 37, 12345]) {
        const rewrite: Rewrite = await writeAgain(episodes[0]!, count);

        expect(rewrite.title).toBe(opened);
      }
    });

    test("leaves a title that fits as it always was, count and all", async () => {
      await createNewEpisode(
        engine.newRecord({ title: "Checkout is failing" }),
        engine.newRule({
          titleTemplate: `${variables.title} (${variables.count})`,
        }),
      );

      expect(episodes[0]!.title).toBe("Checkout is failing (1)");

      const rewrite: Rewrite = await writeAgain(episodes[0]!, 3);

      expect(rewrite.title).toBe("Checkout is failing (3)");
    });
  });

  describe("a rule that groups by title", () => {
    function keyFor(record: GroupedRecord): string {
      return `severity:${SEVERITY_ID.toString()}|${EpisodeGroupingKey.getTitlePart(record.title!)}`;
    }

    test.each([
      ["a record", false],
      ["a private record", true],
    ])(
      "opens the episode for %s whose title is as long as a title holds, with a key that fits - the one the next record of the group looks for",
      async (_label: string, isPrivate: boolean) => {
        const record: GroupedRecord = engine.newRecord({
          title: LONGEST_TITLE,
          isPrivate: isPrivate,
        });
        const rule: Rule = engine.newRule({ groupByTitle: true });
        const groupingKey: string = keyFor(record);

        expect(groupingKey.length).toBeGreaterThan(ColumnLength.LongText);

        const episode: Episode | null = await createNewEpisode(
          record,
          rule,
          groupingKey,
        );

        expect(episode).not.toBeNull();

        const stored: string = episodes[0]!.groupingKey!;
        expect(stored.length).toBeLessThanOrEqual(ColumnLength.LongText);

        // The next record of the group - private or not - looks for it.
        for (const nextIsPrivate of [false, true]) {
          const next: GroupedRecord = engine.newRecord({
            title: LONGEST_TITLE.toUpperCase(),
            isPrivate: nextIsPrivate,
          });

          const keysToMatch: Array<string> = engine.engine[
            "getGroupingKeysToMatch"
          ]!.call(engine.engine, next, rule, keyFor(next)) as Array<string>;

          expect(keysToMatch).toContain(stored);

          for (const key of keysToMatch) {
            expect(key.length).toBeLessThanOrEqual(ColumnLength.LongText);
          }
        }
      },
    );

    test("keeps a key that fits exactly as it always was", async () => {
      const record: GroupedRecord = engine.newRecord({
        title: "Checkout is failing",
      });
      const rule: Rule = engine.newRule({ groupByTitle: true });

      await createNewEpisode(record, rule, keyFor(record));

      expect(episodes[0]!.groupingKey).toBe(keyFor(record));
      expect(
        engine.engine["getGroupingKeysToMatch"]!.call(
          engine.engine,
          record,
          rule,
          keyFor(record),
        ),
      ).toContain(keyFor(record));
    });
  });

  /*
   * A create refused for any other reason said so only in the log. The
   * record's feed says so now: which rule, that the record is in no
   * episode, and why - in OneUptime's words when it has some.
   */
  describe("when the episode cannot be opened all the same", () => {
    test(`says so on the ${engine.noun}'s feed, with why, and leaves the ${engine.noun} in no episode`, async () => {
      episodeCreate.mockRejectedValue(
        new BadDataException(
          "The project has no created state for episodes. Add one, then try again.",
        ) as never,
      );

      const episode: Episode | null = await createNewEpisode(
        engine.newRecord({ title: "Checkout is failing" }),
        engine.newRule({ name: "Checkout" }),
      );

      expect(episode).toBeNull();
      expect(recordFeedItems).toHaveLength(1);

      const item: RecordFeedItem = recordFeedItems[0]!;
      expect(item.recordId.toString()).toBe(RECORD_ID.toString());
      expect(item.projectId.toString()).toBe(PROJECT_ID.toString());
      expect(item.eventType).toBe(engine.notOpenedEventType);
      expect(item.displayColor).toEqual(Red500);
      expect(item.feedInfoInMarkdown).toBe(
        `⚠️ The **Checkout** grouping rule matched this ${engine.noun} but could not open an episode for it, so the ${engine.noun} is in no episode. You can add it to one from the ${engine.noun}s list.\n\nThe project has no created state for episodes. Add one, then try again.`,
      );
    });

    test("says only that the episode could not be saved when the failure has no words of OneUptime's", async () => {
      episodeCreate.mockRejectedValue(
        new Error(
          'connect ECONNREFUSED 10.0.0.12:5432 - relation "AlertEpisode" is locked',
        ) as never,
      );

      await createNewEpisode(
        engine.newRecord({ title: "Checkout is failing" }),
        engine.newRule({ name: "Checkout" }),
      );

      expect(recordFeedItems).toHaveLength(1);
      expect(recordFeedItems[0]!.feedInfoInMarkdown).toContain(
        EPISODE_NOT_OPENED_UNEXPLAINED_REASON,
      );
      expect(recordFeedItems[0]!.feedInfoInMarkdown).not.toMatch(
        /ECONNREFUSED|5432|relation/,
      );
    });

    test("puts the rule's name in as text", async () => {
      episodeCreate.mockRejectedValue(
        new BadDataException("The episode was refused.") as never,
      );

      await createNewEpisode(
        engine.newRecord({ title: "Checkout is failing" }),
        engine.newRule({ name: "*Prod* [rule](https://example.com) `x`" }),
      );

      const markdown: string = recordFeedItems[0]!.feedInfoInMarkdown;
      expect(markdown).not.toContain("[rule](https://example.com)");
      expect(markdown).not.toContain("*Prod*");
      expect(markdown).toContain("Prod");
    });

    test("still opens no episode, and throws nothing, when the feed cannot be written either", async () => {
      episodeCreate.mockRejectedValue(
        new BadDataException("The episode was refused.") as never,
      );
      jest
        .spyOn(engine.recordFeedService, engine.recordFeedMethod)
        .mockRejectedValue(new Error("The feed is down") as never);

      await expect(
        createNewEpisode(
          engine.newRecord({ title: "Checkout is failing" }),
          engine.newRule({}),
        ),
      ).resolves.toBeNull();
    });

    test("writes nothing on the feed when the episode opens", async () => {
      const episode: Episode | null = await createNewEpisode(
        engine.newRecord({ title: "Checkout is failing" }),
        engine.newRule({}),
      );

      expect(episode).not.toBeNull();
      expect(recordFeedItems).toEqual([]);
    });
  });
});
