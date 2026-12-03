import DetectionRuleService from "../../../../../Server/Services/DetectionRuleService";
import MonitorService from "../../../../../Server/Services/MonitorService";
import SecurityHuntService from "../../../../../Server/Services/SecurityHuntService";
import SecurityWatchlistReadersQuery, {
  WATCHLIST_READERS_PAGE_SIZE,
} from "../../../../../Server/Utils/SecurityEvent/Watchlists/SecurityWatchlistReadersQuery";
import DetectionRule from "../../../../../Models/DatabaseModels/DetectionRule";
import Monitor from "../../../../../Models/DatabaseModels/Monitor";
import SecurityHunt from "../../../../../Models/DatabaseModels/SecurityHunt";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../../../../Types/BaseDatabase/SortOrder";
import NotAuthorizedException from "../../../../../Types/Exception/NotAuthorizedException";
import PaymentRequiredException from "../../../../../Types/Exception/PaymentRequiredException";
import MonitorStep from "../../../../../Types/Monitor/MonitorStep";
import { MonitorStepSecurityEventsMonitorUtil } from "../../../../../Types/Monitor/MonitorStepSecurityEventsMonitor";
import MonitorSteps from "../../../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../../Types/ObjectID";
import {
  SecurityWatchlistReadersByKey,
  toSecurityWatchlistReadersAnswerJSON,
} from "../../../../../Types/SecurityEvent/SecurityWatchlistReaders";
import {
  WatchlistReadingHunt,
  WatchlistReadingMonitor,
  collectWatchlistReaders,
} from "../../../../../Utils/SecurityEvent/SecurityWatchlistReaderMatch";
import { WatchlistReadingRule } from "../../../../../Utils/SecurityEvent/Sigma/SigmaWatchlists";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { FindOperator } from "typeorm";

/*
 * WHAT READS EACH OF A PROJECT'S WATCHLISTS, DECIDED WITH QUERIES (#12433).
 *
 * Fake services answer the reads as Postgres would: by project (and, for
 * monitors, type), held to the records whose column holds the text the
 * query narrows by (textContainsAnyOf, compared without case), by name then
 * id, a page at a time. The Watchlists pages used to read every rule,
 * Security Events monitor and hunt, and match them in the browser
 * (collectWatchlistReaders, as they ran it): the answer is theirs, from
 * only the records that may read a list.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12433000-0000-4000-8000-000000000000",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "12433000-0000-4000-8000-0000000000ff",
);
const PROPS: DatabaseCommonInteractionProps = {
  userId: new ObjectID("12433000-0000-4000-8000-0000000000aa"),
  tenantId: PROJECT_ID,
};

function idOf(kind: number, n: number): ObjectID {
  return new ObjectID(
    `12433000-000${kind}-4000-8000-${String(n).padStart(12, "0")}`,
  );
}

function yamlReading(list: string): string {
  return [
    `title: reads ${list}`,
    "logsource:",
    "  product: okta",
    "detection:",
    "  selection:",
    `    principalUser|expand: '%${list}%'`,
    "  condition: selection",
  ].join("\n");
}

const PLAIN_YAML: string = [
  "title: plain",
  "logsource:",
  "  product: okta",
  "detection:",
  "  selection:",
  "    principalUser: bob",
  "  condition: selection",
].join("\n");

function ruleOf(data: {
  n: number;
  name: string;
  yaml: string | undefined;
  projectId?: ObjectID | undefined;
}): DetectionRule {
  const rule: DetectionRule = new DetectionRule();
  rule.id = idOf(1, data.n);
  rule.name = data.name;
  rule.projectId = data.projectId || PROJECT_ID;
  if (data.yaml !== undefined) {
    rule.sigmaRuleYaml = data.yaml;
  }
  return rule;
}

function monitorOf(data: {
  n: number;
  name: string;
  lists: Array<string>;
  monitorType?: MonitorType | undefined;
  projectId?: ObjectID | undefined;
}): Monitor {
  const step: MonitorStep = new MonitorStep();
  step.setSecurityEventsMonitor({
    ...MonitorStepSecurityEventsMonitorUtil.getDefault(),
    watchlistFilters: data.lists.map((list: string) => {
      return { field: "principalUser", watchlist: list };
    }),
  });

  const steps: MonitorSteps = new MonitorSteps();
  steps.setMonitorStepsInstanceArray([step]);

  const monitor: Monitor = new Monitor();
  monitor.id = idOf(2, data.n);
  monitor.name = data.name;
  monitor.projectId = data.projectId || PROJECT_ID;
  monitor.monitorType = data.monitorType || MonitorType.SecurityEvents;
  monitor.monitorSteps = steps;
  return monitor;
}

function huntOf(data: {
  n: number;
  name: string;
  searchQuery: string;
  projectId?: ObjectID | undefined;
}): SecurityHunt {
  const hunt: SecurityHunt = new SecurityHunt();
  hunt.id = idOf(3, data.n);
  hunt.name = data.name;
  hunt.projectId = data.projectId || PROJECT_ID;
  hunt.searchQuery = data.searchQuery;
  return hunt;
}

// Each record's column as Postgres writes it out, folded as ILIKE compares it.
function ruleText(rule: DetectionRule): string {
  return (rule.sigmaRuleYaml || "").toLowerCase();
}

function monitorText(monitor: Monitor): string {
  return JSON.stringify(
    MonitorSteps.toDatabaseJSON(monitor.monitorSteps!.toJSON()),
  ).toLowerCase();
}

function huntText(hunt: SecurityHunt): string {
  return (hunt.searchQuery || "").toLowerCase();
}

// The texts a textContainsAnyOf condition looks for: its bound patterns, as `%text%`.
function textsOf(operator: unknown): Array<string> {
  const parameters: Record<string, unknown> =
    (operator as FindOperator<unknown>).objectLiteralParameters || {};

  return ((Object.values(parameters)[0] as Array<string>) || []).map(
    (pattern: string): string => {
      return pattern.slice(1, -1).replace(/\\([\\%_])/g, "$1");
    },
  );
}

interface Read {
  of: string;
  query: Record<string, unknown>;
  texts: Array<string>;
  select: unknown;
  skip: number;
  limit: number;
  sort: unknown;
  props: unknown;
  returned: number;
}

interface FindByArgs {
  query: Record<string, unknown>;
  select: unknown;
  skip: number;
  limit: number;
  sort: unknown;
  props: unknown;
}

let rules: Array<DetectionRule> = [];
let monitors: Array<Monitor> = [];
let hunts: Array<SecurityHunt> = [];
let reads: Array<Read> = [];

function byNameThenId(
  left: { name?: string | undefined; id: ObjectID | null },
  right: { name?: string | undefined; id: ObjectID | null },
): number {
  return (
    (left.name || "").localeCompare(right.name || "") ||
    left.id!.toString().localeCompare(right.id!.toString())
  );
}

// A fake findBy over the rows: by project, narrowed by the column's text, by name then id, a page.
function fake<
  TModel extends { name?: string; id: ObjectID | null; projectId?: ObjectID },
>(
  of: string,
  column: string,
  rows: () => Array<TModel>,
  textOf: (row: TModel) => string,
  alsoHolds: (row: TModel, query: Record<string, unknown>) => boolean = () => {
    return true;
  },
): (args: FindByArgs) => Promise<Array<TModel>> {
  return async (args: FindByArgs): Promise<Array<TModel>> => {
    const texts: Array<string> = textsOf(args.query[column]);

    const page: Array<TModel> = rows()
      .filter((row: TModel): boolean => {
        return (
          row.projectId!.toString() ===
            (args.query["projectId"] as ObjectID).toString() &&
          alsoHolds(row, args.query) &&
          texts.some((text: string): boolean => {
            return textOf(row).includes(text.toLowerCase());
          })
        );
      })
      .sort(byNameThenId)
      .slice(args.skip, args.skip + args.limit);

    reads.push({
      of,
      query: args.query,
      texts,
      select: args.select,
      skip: args.skip,
      limit: args.limit,
      sort: args.sort,
      props: args.props,
      returned: page.length,
    });

    return page;
  };
}

beforeEach(() => {
  rules = [];
  monitors = [];
  hunts = [];
  reads = [];

  jest.spyOn(DetectionRuleService, "findBy").mockImplementation(
    fake<DetectionRule>(
      "rules",
      "sigmaRuleYaml",
      () => {
        return rules;
      },
      ruleText,
    ) as never,
  );
  jest.spyOn(MonitorService, "findBy").mockImplementation(
    fake<Monitor>(
      "monitors",
      "monitorSteps",
      () => {
        return monitors;
      },
      monitorText,
      (monitor: Monitor, query: Record<string, unknown>): boolean => {
        return monitor.monitorType === query["monitorType"];
      },
    ) as never,
  );
  jest.spyOn(SecurityHuntService, "findBy").mockImplementation(
    fake<SecurityHunt>(
      "hunts",
      "searchQuery",
      () => {
        return hunts;
      },
      huntText,
    ) as never,
  );
});

afterEach(() => {
  jest.restoreAllMocks();
});

async function ask(): Promise<SecurityWatchlistReadersByKey> {
  return await SecurityWatchlistReadersQuery.findReaders({
    projectId: PROJECT_ID,
    props: PROPS,
  });
}

// The project's own rows, of every project's.
function ofProject<T extends { projectId?: ObjectID }>(
  rows: Array<T>,
): Array<T> {
  return rows.filter((row: T): boolean => {
    return row.projectId!.toString() === PROJECT_ID.toString();
  });
}

// What the pages found: every record of the project, by name, matched in the browser.
function asThePagesFoundIt(): SecurityWatchlistReadersByKey {
  return collectWatchlistReaders({
    rules: ofProject(rules)
      .sort(byNameThenId)
      .map((rule: DetectionRule): WatchlistReadingRule => {
        return {
          id: rule.id!.toString(),
          name: rule.name || "",
          sigmaRuleYaml: rule.sigmaRuleYaml,
        };
      }),
    monitors: ofProject(monitors)
      .filter((monitor: Monitor): boolean => {
        return monitor.monitorType === MonitorType.SecurityEvents;
      })
      .sort(byNameThenId)
      .map((monitor: Monitor): WatchlistReadingMonitor => {
        return {
          id: monitor.id!.toString(),
          name: monitor.name || "",
          monitorSteps: monitor.monitorSteps,
        };
      }),
    hunts: ofProject(hunts)
      .sort(byNameThenId)
      .map((hunt: SecurityHunt): WatchlistReadingHunt => {
        return {
          id: hunt.id!.toString(),
          name: hunt.name || "",
          searchQuery: hunt.searchQuery,
        };
      }),
  });
}

function aProject(): void {
  rules = [
    ruleOf({ n: 1, name: "VIP sign-in", yaml: yamlReading("vip_users") }),
    ruleOf({ n: 2, name: "VIP MFA reset", yaml: yamlReading("VIP_USERS") }),
    ruleOf({ n: 3, name: "Admin from outside", yaml: yamlReading("admins") }),
    // The modifier in capitals: read, and found to read nothing, as the pages found it.
    ruleOf({
      n: 4,
      name: "Shouting",
      yaml: yamlReading("vip_users").replace("|expand", "|EXPAND"),
    }),
    ruleOf({ n: 5, name: "Being typed", yaml: "detection: |expand [" }),
    ruleOf({
      n: 6,
      name: "Another project's",
      yaml: yamlReading("vip_users"),
      projectId: OTHER_PROJECT_ID,
    }),
  ];

  // 300 rules that read no list: never read.
  for (let n: number = 100; n < 400; n++) {
    rules.push(ruleOf({ n, name: `plain ${n}`, yaml: PLAIN_YAML }));
  }

  monitors = [
    monitorOf({ n: 1, name: "VIP failures", lists: ["vip_users", "admins"] }),
    monitorOf({ n: 2, name: "No list", lists: [] }),
    monitorOf({ n: 3, name: "A row with no list", lists: [""] }),
    monitorOf({
      n: 4,
      name: "Another project's",
      lists: ["vip_users"],
      projectId: OTHER_PROJECT_ID,
    }),
    // A Logs monitor's steps never name a list a reader keeps.
    monitorOf({
      n: 5,
      name: "Not a Security Events monitor",
      lists: ["vip_users"],
      monitorType: MonitorType.Logs,
    }),
  ];

  // 300 Security Events monitors without a filter: never read.
  for (let n: number = 100; n < 400; n++) {
    monitors.push(monitorOf({ n, name: `count ${n}`, lists: [] }));
  }

  hunts = [
    huntOf({ n: 1, name: "Weekly admin review", searchQuery: "-ip:%ADMINS%" }),
    huntOf({ n: 2, name: "A percentage", searchQuery: "message:100%" }),
    huntOf({
      n: 3,
      name: "Another project's",
      searchQuery: "user:%vip_users%",
      projectId: OTHER_PROJECT_ID,
    }),
  ];

  // 300 hunts that read no list: never read.
  for (let n: number = 100; n < 400; n++) {
    hunts.push(
      huntOf({ n, name: `search ${n}`, searchQuery: "severity:High" }),
    );
  }
}

describe("what reads each of a project's watchlists, decided with queries (#12433)", () => {
  test("the readers are the ones the pages found, read from only the records that may read a list", async () => {
    aProject();

    const found: SecurityWatchlistReadersByKey = await ask();

    expect(toSecurityWatchlistReadersAnswerJSON(found)).toEqual(
      toSecurityWatchlistReadersAnswerJSON(asThePagesFoundIt()),
    );
    expect(toSecurityWatchlistReadersAnswerJSON(found)).toEqual({
      lists: [
        {
          key: "admins",
          readers: [
            {
              kind: "Detection Rule",
              id: idOf(1, 3).toString(),
              name: "Admin from outside",
            },
            {
              kind: "Monitor",
              id: idOf(2, 1).toString(),
              name: "VIP failures",
            },
            {
              kind: "Hunt",
              id: idOf(3, 1).toString(),
              name: "Weekly admin review",
            },
          ],
        },
        {
          key: "vip_users",
          readers: [
            {
              kind: "Detection Rule",
              id: idOf(1, 2).toString(),
              name: "VIP MFA reset",
            },
            {
              kind: "Detection Rule",
              id: idOf(1, 1).toString(),
              name: "VIP sign-in",
            },
            {
              kind: "Monitor",
              id: idOf(2, 1).toString(),
              name: "VIP failures",
            },
          ],
        },
      ],
    });

    // Of 305 rules, 305 monitors and 302 hunts of the project, a handful were read.
    const returned: (of: string) => number = (of: string): number => {
      return reads
        .filter((read: Read): boolean => {
          return read.of === of;
        })
        .reduce((total: number, read: Read): number => {
          return total + read.returned;
        }, 0);
    };

    expect(returned("rules")).toBe(5);
    expect(returned("monitors")).toBe(2);
    expect(returned("hunts")).toBe(2);
  });

  test("each read is the reader's own, by name then id, a page at a time, narrowed by what a reader writes", async () => {
    aProject();

    await ask();

    expect(
      reads.map((read: Read) => {
        return {
          of: read.of,
          keys: Object.keys(read.query).sort(),
          texts: read.texts,
          select: read.select,
          sort: read.sort,
          skip: read.skip,
          limit: read.limit,
          props: read.props,
        };
      }),
    ).toEqual([
      {
        of: "rules",
        keys: ["projectId", "sigmaRuleYaml"],
        texts: ["|expand"],
        select: { _id: true, name: true, sigmaRuleYaml: true },
        sort: { name: SortOrder.Ascending, _id: SortOrder.Ascending },
        skip: 0,
        limit: WATCHLIST_READERS_PAGE_SIZE,
        props: PROPS,
      },
      {
        of: "monitors",
        keys: ["monitorSteps", "monitorType", "projectId"],
        texts: ['"watchlist"'],
        select: { _id: true, name: true, monitorSteps: true },
        sort: { name: SortOrder.Ascending, _id: SortOrder.Ascending },
        skip: 0,
        limit: WATCHLIST_READERS_PAGE_SIZE,
        props: PROPS,
      },
      {
        of: "hunts",
        keys: ["projectId", "searchQuery"],
        texts: ["%"],
        select: { _id: true, name: true, searchQuery: true },
        sort: { name: SortOrder.Ascending, _id: SortOrder.Ascending },
        skip: 0,
        limit: WATCHLIST_READERS_PAGE_SIZE,
        props: PROPS,
      },
    ]);

    for (const read of reads) {
      expect((read.query["projectId"] as ObjectID).toString()).toBe(
        PROJECT_ID.toString(),
      );
    }

    expect(reads[1]!.query["monitorType"]).toBe(MonitorType.SecurityEvents);
  });

  test("past a page, every page is read, and the readers keep their order across them", async () => {
    // 1,203 rules that each read the list, named out of order.
    for (let n: number = 0; n < 1203; n++) {
      rules.push(
        ruleOf({
          n,
          name: `rule ${String((n * 7) % 1203).padStart(4, "0")}`,
          yaml: yamlReading("vip_users"),
        }),
      );
    }

    const found: SecurityWatchlistReadersByKey = await ask();

    expect(
      reads
        .filter((read: Read): boolean => {
          return read.of === "rules";
        })
        .map((read: Read): number => {
          return read.skip;
        }),
    ).toEqual([0, 500, 1000]);
    expect(found.get("vip_users")!.length).toBe(1203);
    expect(toSecurityWatchlistReadersAnswerJSON(found)).toEqual(
      toSecurityWatchlistReadersAnswerJSON(asThePagesFoundIt()),
    );
  });

  test.each([
    ["their role", new NotAuthorizedException("You may not read monitors.")],
    ["their plan", new PaymentRequiredException("Upgrade to read monitors.")],
  ])(
    "monitors and hunts the reader may not read (%s) are left out, as the pages left them out",
    async (_why: string, refusal: Error) => {
      aProject();

      jest.spyOn(MonitorService, "findBy").mockRejectedValue(refusal as never);
      jest
        .spyOn(SecurityHuntService, "findBy")
        .mockRejectedValue(refusal as never);

      expect(toSecurityWatchlistReadersAnswerJSON(await ask())).toEqual(
        toSecurityWatchlistReadersAnswerJSON(
          collectWatchlistReaders({
            rules: ofProject(rules)
              .sort(byNameThenId)
              .map((rule: DetectionRule): WatchlistReadingRule => {
                return {
                  id: rule.id!.toString(),
                  name: rule.name || "",
                  sigmaRuleYaml: rule.sigmaRuleYaml,
                };
              }),
          }),
        ),
      );
    },
  );

  test("a reader who may read the hunts and not the monitors is answered with the hunts", async () => {
    aProject();

    jest
      .spyOn(MonitorService, "findBy")
      .mockRejectedValue(new NotAuthorizedException("No monitors.") as never);

    const found: SecurityWatchlistReadersByKey = await ask();

    expect(
      found.get("admins")!.map((reader: { name: string }): string => {
        return reader.name;
      }),
    ).toEqual(["Admin from outside", "Weekly admin review"]);
  });

  test("a reader who may not read the rules is refused: the readers are not known", async () => {
    aProject();

    jest
      .spyOn(DetectionRuleService, "findBy")
      .mockRejectedValue(
        new NotAuthorizedException("You may not read rules.") as never,
      );

    await expect(ask()).rejects.toBeInstanceOf(NotAuthorizedException);
  });

  test("a read that fails for any other reason is the answer's, never left out", async () => {
    aProject();

    jest
      .spyOn(MonitorService, "findBy")
      .mockRejectedValue(new Error("The connection was lost.") as never);

    await expect(ask()).rejects.toThrow("The connection was lost.");
  });

  test("a project where nothing reads a list: no readers", async () => {
    expect((await ask()).size).toBe(0);
    expect(reads.length).toBe(3);
  });
});
