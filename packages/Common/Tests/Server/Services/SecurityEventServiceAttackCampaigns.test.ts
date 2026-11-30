import SecurityEventService from "../../../Server/Services/SecurityEventService";
import { Results } from "../../../Server/Services/AnalyticsDatabaseService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import { TelemetryServiceFilter } from "../../../Server/Utils/Telemetry/TelemetryReadScope";
import { readCampaignWindow } from "../../../Server/API/SecurityAttackCampaignAPI";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  SECURITY_ATTACK_CAMPAIGNS_MAX,
  SECURITY_ATTACK_CAMPAIGNS_MAX_DAYS,
  SecurityAttackCampaign,
} from "../../../Types/SecurityEvent/SecurityAttackCampaign";
import SecurityEventRequestOutcome from "../../../Types/SecurityEvent/SecurityEventRequestOutcome";
import { getJestSpyOn } from "../../Spy";
import { readStatementValues } from "../../Helpers/StatementEcho";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * The Campaigns page's read: the project's web attacks over a window, one
 * row per address that sent them, worst first. Every value - the project,
 * the window, the outcomes counted, the attribute keys read - is a bound
 * parameter, and the window is the page's to ask for but never longer than
 * a month or later than now.
 */

type Spy = ReturnType<typeof getJestSpyOn>;

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const START: Date = new Date("2026-10-20T12:00:00.000Z");
const END: Date = new Date("2026-10-27T12:00:00.000Z");

function stubExecuteQuery(rows: Array<JSONObject>): Spy {
  getJestSpyOn(
    SecurityEventService.database,
    "getDatasourceOptions",
  ).mockReturnValue({
    database: "oneuptime",
  } as never);

  const result: Results = {
    json: (): Promise<unknown> => {
      return Promise.resolve({ data: rows });
    },
  } as unknown as Results;

  return getJestSpyOn(SecurityEventService, "executeQuery").mockResolvedValue(
    result as never,
  );
}

function statementOf(spy: Spy): Statement {
  return spy.mock.calls[0]![0] as Statement;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("SecurityEventService.findAttackCampaigns", () => {
  test("groups the window's web attacks by the address that sent them, worst first", async () => {
    const spy: Spy = stubExecuteQuery([]);

    await SecurityEventService.findAttackCampaigns({
      projectId: PROJECT_ID,
      startTime: START,
      endTime: END,
      limit: 25,
    });

    const statement: Statement = statementOf(spy);
    const query: string = statement.query.replace(/\s+/g, " ");

    expect(query).toContain(
      "SELECT principalIp AS sourceIp, count() AS requestCount",
    );
    expect(query).toContain("FROM oneuptime.SecurityEventItemV1");
    expect(query).toContain("GROUP BY sourceIp");
    expect(query).toContain(
      "ORDER BY worstOutcomeRank DESC, requestCount DESC, sourceIp ASC",
    );
    // Nothing from the request is in the text: every value is a parameter.
    expect(query).not.toContain("Reached Database");
    expect(query).not.toContain("web.attack.kind");
    expect(query).not.toContain(PROJECT_ID.toString());

    const values: Array<unknown> = Object.values(statement.query_params);

    expect(
      values.some((value: unknown): boolean => {
        return String(value) === PROJECT_ID.toString();
      }),
    ).toBe(true);
    expect(values).toContain(SecurityEventRequestOutcome.Rejected);
    expect(values).toContain(SecurityEventRequestOutcome.ReachedApp);
    expect(values).toContain(SecurityEventRequestOutcome.Errored);
    expect(values).toContain(SecurityEventRequestOutcome.ReachedDatabase);
    expect(values).toContain("web.attack.kind");
    expect(values).toContain("user_agent.original");
    // HTTP Activity only.
    expect(values).toContain(4002);
    // One row past the page, so the caller can tell there were more.
    expect(values).toContain(26);
  });

  test("never asks for more than the page can list", async () => {
    const spy: Spy = stubExecuteQuery([]);

    await SecurityEventService.findAttackCampaigns({
      projectId: PROJECT_ID,
      startTime: START,
      endTime: END,
      limit: 10_000,
    });

    expect(Object.values(statementOf(spy).query_params)).toContain(
      SECURITY_ATTACK_CAMPAIGNS_MAX + 1,
    );
  });

  test("reads each row's figures, and its times as ISO dates", async () => {
    stubExecuteQuery([
      {
        sourceIp: "198.51.100.23",
        requestCount: "96",
        rejectedCount: "94",
        reachedAppCount: "1",
        erroredCount: "0",
        reachedDatabaseCount: "1",
        worstOutcomeRank: 4,
        maxSeverityId: 5,
        attackKinds: ["sql-injection", "path-traversal", ""],
        userAgents: ["Mozilla/5.0 (scanner)"],
        targetCount: "40",
        sampleTargets: ["/sitemap.xml?offset=1"],
        firstSeen: "2026-10-27 05:25:00.000000000",
        lastSeen: "2026-10-27 06:45:00.000000000",
      },
    ]);

    const campaigns: Array<SecurityAttackCampaign> =
      await SecurityEventService.findAttackCampaigns({
        projectId: PROJECT_ID,
        startTime: START,
        endTime: END,
        limit: 25,
      });

    expect(campaigns).toHaveLength(1);
    expect(campaigns[0]).toEqual({
      sourceIp: "198.51.100.23",
      requestCount: 96,
      rejectedCount: 94,
      reachedAppCount: 1,
      erroredCount: 0,
      reachedDatabaseCount: 1,
      worstOutcome: SecurityEventRequestOutcome.ReachedDatabase,
      maxSeverityId: 5,
      attackKinds: ["sql-injection", "path-traversal"],
      userAgents: ["Mozilla/5.0 (scanner)"],
      targetCount: 40,
      sampleTargets: ["/sitemap.xml?offset=1"],
      firstSeen: "2026-10-27T05:25:00.000Z",
      lastSeen: "2026-10-27T06:45:00.000Z",
    });
  });

  /*
   * #10397: the row of requests with no address says how many of them had
   * their address hidden by a scrub rule, so it can say why it names none.
   */
  test("counts the requests with no address whose address a scrub rule hid, its key and value bound", async () => {
    const spy: Spy = stubExecuteQuery([
      {
        sourceIp: "",
        requestCount: "12",
        rejectedCount: "12",
        reachedAppCount: "0",
        erroredCount: "0",
        reachedDatabaseCount: "0",
        worstOutcomeRank: 1,
        maxSeverityId: 2,
        attackKinds: ["path-traversal"],
        userAgents: [],
        targetCount: "3",
        sampleTargets: ["/static/../../etc/passwd"],
        firstSeen: "2026-10-27 05:25:00.000000000",
        lastSeen: "2026-10-27 06:45:00.000000000",
        hiddenAddressCount: "12",
      },
    ]);

    const campaigns: Array<SecurityAttackCampaign> =
      await SecurityEventService.findAttackCampaigns({
        projectId: PROJECT_ID,
        startTime: START,
        endTime: END,
        limit: 25,
      });

    const statement: Statement = statementOf(spy);
    const query: string = statement.query.replace(/\s+/g, " ");

    expect(query).toContain("countIf(principalIp = '' AND attributes[");
    expect(query).toContain(") AS hiddenAddressCount, ");
    expect(query).not.toContain("oneuptime.request.client_address_hidden");
    expect(query).not.toContain("scrub-rule");

    const values: Array<unknown> = Object.values(statement.query_params);

    expect(values).toContain("oneuptime.request.client_address_hidden");
    expect(values).toContain("scrub-rule");

    expect(campaigns[0]!.sourceIp).toBe("");
    expect(campaigns[0]!.hiddenAddressCount).toBe(12);
  });

  test("a row none of whose requests had its address hidden says nothing of it", async () => {
    stubExecuteQuery([
      {
        sourceIp: "198.51.100.23",
        requestCount: "4",
        hiddenAddressCount: "0",
      },
    ]);

    const campaigns: Array<SecurityAttackCampaign> =
      await SecurityEventService.findAttackCampaigns({
        projectId: PROJECT_ID,
        startTime: START,
        endTime: END,
        limit: 25,
      });

    expect(campaigns[0]).not.toHaveProperty("hiddenAddressCount");
  });
});

/*
 * The page's read keeps to the sources whose events the reader may read
 * (TelemetryReadAccess.getServiceFilter): the sources to keep and the ones a
 * block takes away, as conditions on primaryEntityId with every id bound,
 * before the attacks are grouped by the address that sent them. A read that
 * names no filter reads every source.
 */
describe("the sources a reader may read", () => {
  const OWNED_SOURCE: ObjectID = new ObjectID(
    "33333333-3333-4333-8333-333333333333",
  );
  const BLOCKED_SOURCE: ObjectID = new ObjectID(
    "44444444-4444-4444-8444-444444444444",
  );

  function read(filter?: TelemetryServiceFilter | undefined): Promise<unknown> {
    return SecurityEventService.findAttackCampaigns({
      projectId: PROJECT_ID,
      startTime: START,
      endTime: END,
      limit: 25,
      serviceFilter: filter,
    });
  }

  test("keeps to the sources the reader may read, and leaves out the ones a block takes away, before grouping", async () => {
    const spy: Spy = stubExecuteQuery([]);

    await read({
      serviceIds: [OWNED_SOURCE, PROJECT_ID],
      excludedServiceIds: [BLOCKED_SOURCE],
    });

    const statement: Statement = statementOf(spy);
    const where: string = statement.query.split(" GROUP BY ")[0]!;

    expect(where).toContain(" AND primaryEntityId IN (");
    expect(where).toContain(" AND primaryEntityId NOT IN (");
    expect(
      Object.values(statement.query_params)
        .filter((value: unknown): boolean => {
          return Array.isArray(value);
        })
        .flat()
        .map((value: unknown): string => {
          return String(value);
        }),
    ).toEqual(
      expect.arrayContaining([
        OWNED_SOURCE.toString(),
        PROJECT_ID.toString(),
        BLOCKED_SOURCE.toString(),
      ]),
    );
    // Every id is bound, never spliced into the SQL text.
    expect(statement.query).not.toContain(OWNED_SOURCE.toString());
    expect(statement.query).not.toContain(BLOCKED_SOURCE.toString());
  });

  test("with no filter reads every source", async () => {
    const spy: Spy = stubExecuteQuery([]);

    await read();

    expect(statementOf(spy).query).not.toContain("primaryEntityId");
  });
});

describe("the window the Campaigns page reads", () => {
  const NOW: Date = new Date("2026-10-27T12:00:00.000Z");

  test("is the last seven days when the page names none", () => {
    const window: { startTime: Date; endTime: Date } = readCampaignWindow(
      {},
      NOW,
    );

    expect(window.endTime).toEqual(NOW);
    expect(NOW.getTime() - window.startTime.getTime()).toBe(
      7 * 24 * 3600 * 1000,
    );
  });

  test("is the page's own when it names one", () => {
    expect(
      readCampaignWindow(
        {
          startTime: "2026-10-26T12:00:00.000Z",
          endTime: "2026-10-27T00:00:00.000Z",
        },
        NOW,
      ),
    ).toEqual({
      startTime: new Date("2026-10-26T12:00:00.000Z"),
      endTime: new Date("2026-10-27T00:00:00.000Z"),
    });
  });

  test("never ends in the future, nor reaches back further than a month", () => {
    const window: { startTime: Date; endTime: Date } = readCampaignWindow(
      {
        startTime: "2020-01-01T00:00:00.000Z",
        endTime: "2030-01-01T00:00:00.000Z",
      },
      NOW,
    );

    expect(window.endTime).toEqual(NOW);
    expect(NOW.getTime() - window.startTime.getTime()).toBe(
      SECURITY_ATTACK_CAMPAIGNS_MAX_DAYS * 24 * 3600 * 1000,
    );
  });

  test("a start after its end is refused", () => {
    expect(() => {
      return readCampaignWindow(
        {
          startTime: "2026-10-27T10:00:00.000Z",
          endTime: "2026-10-27T09:00:00.000Z",
        },
        NOW,
      );
    }).toThrow(BadDataException);
  });

  test("dates that are not dates are as good as none", () => {
    const window: { startTime: Date; endTime: Date } = readCampaignWindow(
      { startTime: "yesterday", endTime: 12 },
      NOW,
    );

    expect(window.endTime).toEqual(NOW);
    expect(NOW.getTime() - window.startTime.getTime()).toBe(
      7 * 24 * 3600 * 1000,
    );
  });
});

describe("campaigns by network (#10354)", () => {
  test("each row carries its ASN and its name, as Cloudflare's events carry them, the keys bound", async () => {
    const spy: Spy = stubExecuteQuery([
      {
        sourceIp: "203.0.113.7",
        requestCount: "9",
        asn: "14061",
        asnName: "DIGITALOCEAN-ASN",
      },
      { sourceIp: "198.51.100.23", requestCount: "3", asn: "", asnName: "" },
    ]);

    const campaigns: Array<SecurityAttackCampaign> =
      await SecurityEventService.findAttackCampaigns({
        projectId: PROJECT_ID,
        startTime: START,
        endTime: END,
        limit: 25,
      });

    const statement: Statement = statementOf(spy);
    const query: string = statement.query.replace(/\s+/g, " ");

    expect(query).toContain(" AS asn, anyIf(");
    expect(query).toContain(" AS asnName FROM ");
    expect(query).not.toContain("cloudflare.client.asn");

    const values: Array<unknown> = Object.values(statement.query_params);
    expect(values).toContain("cloudflare.client.asn");
    expect(values).toContain("cloudflare.client.asn_name");

    expect(campaigns[0]!.asn).toBe("AS14061");
    expect(campaigns[0]!.asnName).toBe("DIGITALOCEAN-ASN");
    expect(campaigns[1]!.asn).toBeUndefined();
    expect(campaigns[1]!.asnName).toBeUndefined();
  });

  test("grouping by network reads the window's 2,000 most serious addresses, never more", async () => {
    const spy: Spy = stubExecuteQuery([]);

    await SecurityEventService.findAttackCampaigns({
      projectId: PROJECT_ID,
      startTime: START,
      endTime: END,
      limit: 50_000,
      maxLimit: 50_000,
    });

    expect(Object.values(statementOf(spy).query_params)).toContain(2001);
  });
});

describe("SecurityEventService.findCampaignOfAddress (#10354)", () => {
  test("reads the address's tools and requests, then the other addresses that sent one of those requests with one of those tools", async () => {
    getJestSpyOn(
      SecurityEventService.database,
      "getDatasourceOptions",
    ).mockReturnValue({ database: "oneuptime" } as never);

    const answers: Array<Array<JSONObject>> = [
      [
        {
          userAgents: ["zgrab/0.x", "  "],
          targets: ["/.env", "/wp-login.php"],
        },
      ],
      [
        {
          sourceIp: "35.205.11.140",
          requestCount: "40",
          sharedTargetCount: "2",
          lastSeen: "2026-10-27 06:45:00.000000000",
        },
      ],
    ];
    const spy: Spy = getJestSpyOn(
      SecurityEventService,
      "executeQuery",
    ).mockImplementation((async (): Promise<Results> => {
      const rows: Array<JSONObject> = answers.shift() || [];

      return {
        json: (): Promise<unknown> => {
          return Promise.resolve({ data: rows });
        },
      } as unknown as Results;
    }) as never);

    const read: Awaited<
      ReturnType<(typeof SecurityEventService)["findCampaignOfAddress"]>
    > = await SecurityEventService.findCampaignOfAddress({
      projectId: PROJECT_ID,
      spellings: ["35.205.11.131", "::ffff:35.205.11.131", " "],
      startTime: START,
      endTime: END,
      limit: 50,
    });

    const own: Statement = spy.mock.calls[0]![0] as Statement;
    const others: Statement = spy.mock.calls[1]![0] as Statement;
    const ownQuery: string = own.query.replace(/\s+/g, " ");
    const othersQuery: string = others.query.replace(/\s+/g, " ");

    expect(ownQuery).toContain("AND principalIp IN ");
    expect(othersQuery).toContain("principalIp != '' AND principalIp NOT IN ");
    expect(othersQuery).toContain(
      "GROUP BY sourceIp ORDER BY requestCount DESC, sourceIp ASC LIMIT ",
    );

    // Every value a parameter: the address, its tools and its requests.
    for (const query of [ownQuery, othersQuery]) {
      expect(query).not.toContain("35.205.11.131");
      expect(query).not.toContain("zgrab");
      expect(query).not.toContain("/.env");
    }

    const otherValues: Array<unknown> = readStatementValues(others);
    expect(otherValues).toContainEqual([
      "35.205.11.131",
      "::ffff:35.205.11.131",
    ]);
    expect(otherValues).toContainEqual(["zgrab/0.x"]);
    expect(otherValues).toContainEqual(["/.env", "/wp-login.php"]);
    expect(otherValues).toContain(51);

    expect(read).toEqual({
      userAgents: ["zgrab/0.x"],
      targetCount: 2,
      addresses: [
        {
          address: "35.205.11.140",
          requestCount: 40,
          sharedTargetCount: 2,
          lastSeen: "2026-10-27T06:45:00.000Z",
        },
      ],
    });
  });

  test("with no tool or no request of its own to match, there is no campaign, and nothing else is read", async () => {
    const spy: Spy = stubExecuteQuery([{ userAgents: [], targets: ["/.env"] }]);

    const read: Awaited<
      ReturnType<(typeof SecurityEventService)["findCampaignOfAddress"]>
    > = await SecurityEventService.findCampaignOfAddress({
      projectId: PROJECT_ID,
      spellings: ["35.205.11.131"],
      startTime: START,
      endTime: END,
      limit: 50,
    });

    expect(spy).toHaveBeenCalledTimes(1);
    expect(read.addresses).toEqual([]);
  });

  test("an address with no spelling reads nothing", async () => {
    const spy: Spy = stubExecuteQuery([]);

    expect(
      await SecurityEventService.findCampaignOfAddress({
        projectId: PROJECT_ID,
        spellings: ["  "],
        startTime: START,
        endTime: END,
        limit: 50,
      }),
    ).toEqual({ userAgents: [], targetCount: 0, addresses: [] });
    expect(spy).not.toHaveBeenCalled();
  });
});
