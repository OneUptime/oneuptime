import ThreatIntelFeed from "../../../../../Models/DatabaseModels/ThreatIntelFeed";
import ThreatIntelFeedService from "../../../../../Server/Services/ThreatIntelFeedService";
import ThreatIntelIndicatorService, {
  StoredIndicatorVersion,
} from "../../../../../Server/Services/ThreatIntelIndicatorService";
import DataSourceHttpFetch, {
  DataSourceHttpRequest,
  DataSourceHttpResponse,
} from "../../../../../Server/Utils/DataSource/HttpFetch";
import logger from "../../../../../Server/Utils/Logger";
import CrowdSecDecisionSource, {
  CrowdSecFeedPollResult,
  isCrowdSecFullReadDue,
  readCrowdSecDecisionIndicator,
  readCrowdSecFeedCursor,
  writeCrowdSecFeedCursor,
} from "../../../../../Server/Utils/SecurityEvent/ThreatIntel/CrowdSecDecisionSource";
import {
  CROWDSEC_ONEUPTIME_SCENARIO_PREFIX,
  CrowdSecDecisionStreamPage,
  CrowdSecStreamDecision,
  getCrowdSecDecisionStreamUrl,
  isOneUptimeDecision,
  readCrowdSecDecisionStream,
} from "../../../../../Server/Utils/SecurityEvent/ThreatIntel/CrowdSecDecisionStream";
import ThreatIntelEnricher from "../../../../../Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelEnricher";
import ThreatIntelFeedPoller from "../../../../../Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelFeedPoller";
import { parseGoDurationInMs } from "../../../../../Server/Utils/SecurityEvent/Response/CrowdSecLapiClient";
import OneUptimeDate from "../../../../../Types/Date";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import { CROWDSEC_ONEUPTIME_SCENARIO } from "../../../../../Types/SecurityEvent/CrowdSec/CrowdSecDecisions";
import ThreatIntelFeedType, {
  THREAT_INTEL_CROWDSEC_FULL_READ_INTERVAL_IN_HOURS,
} from "../../../../../Types/SecurityEvent/ThreatIntelFeedType";
import { readClickhouseDate } from "../../../../../Utils/SecurityEvent/Destinations/SecurityEventRecord";
import { getJestSpyOn } from "../../../../Spy";
import FakeCrowdSecDecisionStream, {
  FakeDecision,
  formatGoDuration,
} from "./FakeCrowdSecDecisionStream";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * CROWDSEC'S DECISIONS AS A THREAT INTEL FEED (#11521), against a fake Local
 * API that follows v1.8.2's own code (FakeCrowdSecDecisionStream): a full
 * read and the changes after it, decisions made, deleted early, ending on
 * time and flushed, OneUptime's own bans left out, a key LAPI refuses, and
 * a poll that failed after LAPI moved the bouncer on. What is written goes
 * to an in-memory copy of the indicator table that resolves each identity's
 * latest version as the table's reads do, so what each poll leaves active
 * is what the matcher would match. ThreatIntelCrowdSecClickhouse runs a
 * feed against a real ClickHouse.
 */

type Spy = ReturnType<typeof getJestSpyOn>;

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const FEED_ID: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const LAPI_URL: string = "http://crowdsec.internal:8080";
const BOUNCER_KEY: string = "Kp9bouncerKeyForOneUptimeThreatIntel";
const START: Date = new Date("2026-11-29T10:00:00.000Z");
const HOUR: number = 60 * 60 * 1000;
const MINUTE: number = 60 * 1000;

/*
 * The indicator table, as its reads see it: every row written, each
 * identity (stixId, value) at its latest version.
 */
class IndicatorStore {
  public readonly rows: Array<JSONObject> = [];
  public failNextInsert: boolean = false;

  public insert(rows: Array<JSONObject>): void {
    if (this.failNextInsert) {
      this.failNextInsert = false;
      throw new Error("ClickHouse is not answering");
    }

    this.rows.push(...rows);
  }

  private latestByIdentity(): Map<string, JSONObject> {
    const latest: Map<string, JSONObject> = new Map();

    for (const row of this.rows) {
      const identity: string = `${String(row["stixId"])}|${String(row["indicatorValue"])}`;
      const known: JSONObject | undefined = latest.get(identity);

      if (!known || Number(row["version"]) >= Number(known["version"])) {
        latest.set(identity, row);
      }
    }

    return latest;
  }

  public latestVersions(stixIds: Array<string>): Array<StoredIndicatorVersion> {
    const versions: Array<StoredIndicatorVersion> = [];

    for (const row of this.latestByIdentity().values()) {
      if (!stixIds.includes(String(row["stixId"]))) {
        continue;
      }

      versions.push({
        stixId: String(row["stixId"]),
        indicatorValue: String(row["indicatorValue"]),
        indicatorType: String(row["indicatorType"]),
        indicatorName: String(row["indicatorName"]),
        confidence: Number(row["confidence"]),
        version: Number(row["version"]),
        validFrom: String(row["validFrom"]),
        validUntil: String(row["validUntil"]),
        retentionDate: String(row["retentionDate"]),
        revoked: row["revoked"] === true,
      });
    }

    return versions;
  }

  // What would match at `now`: "value (decision id)", sorted.
  public active(now: Date): Array<string> {
    const active: Array<string> = [];

    for (const row of this.latestByIdentity().values()) {
      const validFrom: Date = readClickhouseDate(String(row["validFrom"]))!;
      const validUntil: Date = readClickhouseDate(String(row["validUntil"]))!;

      if (
        row["revoked"] !== true &&
        validFrom.getTime() <= now.getTime() &&
        validUntil.getTime() > now.getTime()
      ) {
        active.push(
          `${String(row["indicatorValue"])} (${String(row["stixId"]).replace("crowdsec-decision:", "#")})`,
        );
      }
    }

    return active.sort();
  }
}

function crowdSecFeed(): ThreatIntelFeed {
  const feed: ThreatIntelFeed = new ThreatIntelFeed();
  feed._id = FEED_ID.toString();
  feed.projectId = PROJECT_ID;
  feed.name = "CrowdSec decisions";
  feed.feedType = ThreatIntelFeedType.CrowdSec;
  feed.apiRootUrl = LAPI_URL;
  feed.apiToken = BOUNCER_KEY;
  feed.indicatorConfidence = 80;
  return feed;
}

let store: IndicatorStore;
let lapi: FakeCrowdSecDecisionStream;

beforeEach(() => {
  store = new IndicatorStore();
  lapi = new FakeCrowdSecDecisionStream({ now: START });
  lapi.addBouncer("oneuptime-threat-intel", BOUNCER_KEY);

  getJestSpyOn(
    ThreatIntelIndicatorService,
    "insertJsonRows",
  ).mockImplementation((async (rows: Array<JSONObject>): Promise<void> => {
    store.insert(rows);
  }) as never);
  getJestSpyOn(
    ThreatIntelIndicatorService,
    "findLatestVersionsByStixIds",
  ).mockImplementation((async (data: { stixIds: Array<string> }) => {
    return store.latestVersions(data.stixIds);
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

// A poll of the feed as it stands, at the fake LAPI's time; the cursor is kept as the poller keeps it.
async function poll(feed: ThreatIntelFeed): Promise<CrowdSecFeedPollResult> {
  const result: CrowdSecFeedPollResult = await CrowdSecDecisionSource.poll(
    feed,
    {
      fetchImplementation: lapi.fetch,
      now: new Date(lapi.now),
    },
  );

  if (result.cursor) {
    feed.cursor = result.cursor;
  }

  return result;
}

describe("the decision stream, as a bouncer reads it", () => {
  test("a full read asks for every decision in force, then what changed: dedup off, addresses and ranges, OneUptime's own left out", async () => {
    const feed: ThreatIntelFeed = crowdSecFeed();

    await poll(feed);
    lapi.advance(5 * MINUTE);
    await poll(feed);

    expect(lapi.requests).toHaveLength(2);

    const [first, second] = lapi.requests;

    expect(first!.method).toBe("GET");
    expect(first!.url.origin).toBe(LAPI_URL);
    expect(first!.url.pathname).toBe("/v1/decisions/stream");
    expect(Object.fromEntries(first!.url.searchParams.entries())).toEqual({
      startup: "true",
      dedup: "false",
      scopes: "ip,range",
      scenarios_not_containing: "oneuptime/",
    });
    expect(second!.url.searchParams.get("startup")).toBe("false");

    // The key is sent as a bouncer sends it, never in the address.
    expect(first!.headers["X-Api-Key"]).toBe(BOUNCER_KEY);
    expect(first!.url.toString()).not.toContain(BOUNCER_KEY);
    expect(first!.headers["User-Agent"]).toMatch(/^OneUptime\/[^\s/]+$/);
    expect(first!.headers["Accept"]).toBe("application/json");
  });

  test("OneUptime's own scenarios are told apart by their prefix, in any case", () => {
    expect(CROWDSEC_ONEUPTIME_SCENARIO_PREFIX).toBe("oneuptime/");
    expect(isOneUptimeDecision({ scenario: CROWDSEC_ONEUPTIME_SCENARIO })).toBe(
      true,
    );
    expect(isOneUptimeDecision({ scenario: "OneUptime/Challenge" })).toBe(true);
    expect(isOneUptimeDecision({ scenario: "crowdsecurity/ssh-bf" })).toBe(
      false,
    );
    expect(
      isOneUptimeDecision({ scenario: "manual 'ban' from 'oneuptime/x'" }),
    ).toBe(false);
  });

  test("the address of the stream, from a Local API URL however it was pasted", () => {
    for (const lapiUrl of [
      "http://127.0.0.1:8080",
      "http://127.0.0.1:8080/",
      "http://127.0.0.1:8080/v1",
      " http://127.0.0.1:8080/v1/ ",
    ]) {
      expect(
        getCrowdSecDecisionStreamUrl({ lapiUrl, startup: true }).split("?")[0],
      ).toBe("http://127.0.0.1:8080/v1/decisions/stream");
    }
  });

  test("a key LAPI does not know is refused, with what to do, and the key never shown", async () => {
    const feed: ThreatIntelFeed = crowdSecFeed();
    feed.apiToken = "a-key-nobody-made-for-this-lapi";

    const failure: unknown = await poll(feed).catch((error: unknown) => {
      return error;
    });

    expect(failure).toBeInstanceOf(BadDataException);
    expect((failure as Error).message).toContain(
      'The CrowdSec Local API refused the bouncer API key (HTTP 403: {"message":"access forbidden"})',
    );
    expect((failure as Error).message).toContain("sudo cscli bouncers add");
    expect((failure as Error).message).not.toContain(
      "a-key-nobody-made-for-this-lapi",
    );
    expect(store.rows).toEqual([]);
  });

  test("a feed with no key is refused before anything is asked", async () => {
    const feed: ThreatIntelFeed = crowdSecFeed();
    feed.apiToken = "";

    await expect(poll(feed)).rejects.toThrow("has no bouncer API key");
    expect(lapi.requests).toEqual([]);
  });

  test("an address that is no decision stream says to check the Local API URL", async () => {
    const feed: ThreatIntelFeed = crowdSecFeed();

    await expect(
      CrowdSecDecisionSource.poll(feed, {
        fetchImplementation: async (): Promise<DataSourceHttpResponse> => {
          return {
            statusCode: 404,
            bodyText: "404 page not found",
            bodyJson: undefined,
          };
        },
        now: START,
      }),
    ).rejects.toThrow("has no decision stream at this address (HTTP 404)");

    for (const body of [
      "<html><body>Sign in</body></html>",
      "[]",
      JSON.stringify({ new: "everything", deleted: [] }),
    ]) {
      await expect(
        CrowdSecDecisionSource.poll(feed, {
          fetchImplementation: async (): Promise<DataSourceHttpResponse> => {
            let bodyJson: unknown = undefined;

            try {
              bodyJson = JSON.parse(body);
            } catch {
              bodyJson = undefined;
            }

            return { statusCode: 200, bodyText: body, bodyJson };
          },
          now: START,
        }),
      ).rejects.toThrow(BadDataException);
    }
  });

  test("a Local API that cannot be reached says where it listens, the key never shown", async () => {
    const feed: ThreatIntelFeed = crowdSecFeed();

    lapi.unreachable = true;

    const failure: Error = (await poll(feed).catch((error: unknown) => {
      return error;
    })) as Error;

    expect(failure.message).toContain(
      "The CrowdSec Local API could not be reached",
    );
    expect(failure.message).toContain("api.server.listen_uri");
    expect(failure.message).not.toContain(BOUNCER_KEY);
  });

  test("an answer past the size one read takes says so", async () => {
    await expect(
      CrowdSecDecisionSource.poll(crowdSecFeed(), {
        fetchImplementation: async (): Promise<DataSourceHttpResponse> => {
          throw new BadDataException(
            "Could not reach data source: maxContentLength size of 20971520 exceeded",
          );
        },
        now: START,
      }),
    ).rejects.toThrow("more than 20\u00a0MiB of decisions");
  });

  test("an empty list written as null, as LAPI 1.6 and before write one, is none", () => {
    const page: CrowdSecDecisionStreamPage = readCrowdSecDecisionStream({
      new: null,
      deleted: null,
    });

    expect(page).toEqual({ added: [], deleted: [], unreadable: 0 });
    expect(readCrowdSecDecisionStream({})).toEqual({
      added: [],
      deleted: [],
      unreadable: 0,
    });
  });

  test("an entry that is no decision is counted, not read", () => {
    const page: CrowdSecDecisionStreamPage = readCrowdSecDecisionStream({
      new: [
        {
          id: 7,
          value: "203.0.113.7",
          scope: "Ip",
          type: "ban",
          origin: "crowdsec",
          scenario: "crowdsecurity/ssh-bf",
          duration: "3h59m58s",
        },
        { value: "203.0.113.8" },
        { id: "eight", value: "203.0.113.8" },
        { id: 9 },
        "203.0.113.9",
        null,
      ],
      deleted: [],
    });

    expect(page.added).toHaveLength(1);
    expect(page.added[0]).toEqual({
      id: "7",
      origin: "crowdsec",
      scenario: "crowdsecurity/ssh-bf",
      scope: "Ip",
      type: "ban",
      value: "203.0.113.7",
      duration: "3h59m58s",
      durationInMs: (3 * 3600 + 59 * 60 + 58) * 1000,
      uuid: "",
      simulated: false,
    } as CrowdSecStreamDecision);
    expect(page.unreadable).toBe(5);
  });

  test("the fake writes durations as Go does, and they read back", () => {
    for (const [milliseconds, text] of [
      [0, "0s"],
      [499, "0s"],
      [500, "1s"],
      [59 * 1000, "59s"],
      [60 * 1000, "1m0s"],
      [HOUR, "1h0m0s"],
      [168 * HOUR - 1000, "167h59m59s"],
      [-62 * 1000, "-1m2s"],
    ] as Array<[number, string]>) {
      expect(formatGoDuration(milliseconds)).toBe(text);
      expect(parseGoDurationInMs(text)).toBe(
        Math.sign(milliseconds) *
          Math.round(Math.abs(milliseconds) / 1000) *
          1000,
      );
    }
  });
});

describe("what a decision is an indicator of", () => {
  function decision(scope: string, value: string): CrowdSecStreamDecision {
    return {
      id: "1",
      origin: "crowdsec",
      scenario: "crowdsecurity/ssh-bf",
      scope,
      type: "ban",
      value,
      duration: "1h0m0s",
      durationInMs: HOUR,
      uuid: "",
      simulated: false,
    };
  }

  test.each([
    ["Ip", "203.0.113.7", "ipv4-addr 203.0.113.7"],
    ["Ip", "2001:DB8:0:0::7", "ipv6-addr 2001:db8::7"],
    // An IPv4 address an IPv6 one maps is that IPv4 address.
    ["Ip", "::ffff:203.0.113.7", "ipv4-addr 203.0.113.7"],
    ["Range", "198.51.100.0/24", "ipv4-addr 198.51.100.0/24 (a range)"],
    ["range", "2001:db8:abcd::/48", "ipv6-addr 2001:db8:abcd::/48 (a range)"],
    ["Range", "198.51.100.7/32", "ipv4-addr 198.51.100.7"],
  ])("%s %s is %s", (scope: string, value: string, expected: string) => {
    const read: ReturnType<typeof readCrowdSecDecisionIndicator> =
      readCrowdSecDecisionIndicator(decision(scope, value));

    expect(
      read && read !== "too-broad"
        ? `${read.type} ${read.value}${read.isRange ? " (a range)" : ""}`
        : read,
    ).toBe(expected);
  });

  test.each([
    ["Country", "FR"],
    ["AS", "64500"],
    ["Username", "root"],
    ["Ip", "not-an-address"],
    ["Range", "198.51.100.0/33"],
  ])(
    "a decision of %s %s is none OneUptime matches",
    (scope: string, value: string) => {
      expect(readCrowdSecDecisionIndicator(decision(scope, value))).toBeNull();
    },
  );

  test("a range too broad to match is told apart", () => {
    expect(readCrowdSecDecisionIndicator(decision("Range", "10.0.0.0/6"))).toBe(
      "too-broad",
    );
  });
});

describe("when a feed reads every decision again", () => {
  test("its first poll, with no cursor or one that is not its own", () => {
    expect(isCrowdSecFullReadDue(null, START)).toBe(true);
    expect(readCrowdSecFeedCursor(undefined)).toBeNull();
    expect(
      readCrowdSecFeedCursor("sha256:abc@2026-11-29T10:00:00.000Z"),
    ).toBeNull();
    expect(
      readCrowdSecFeedCursor("crowdsec-stream:full-read@yesterday"),
    ).toBeNull();
  });

  test("a day after the last, and never before it", () => {
    const cursor: { lastFullReadAt: Date } = readCrowdSecFeedCursor(
      writeCrowdSecFeedCursor({ lastFullReadAt: START }),
    )!;

    expect(cursor.lastFullReadAt.toISOString()).toBe(START.toISOString());
    expect(
      isCrowdSecFullReadDue(
        cursor,
        new Date(
          START.getTime() +
            THREAT_INTEL_CROWDSEC_FULL_READ_INTERVAL_IN_HOURS * HOUR -
            1,
        ),
      ),
    ).toBe(false);
    expect(
      isCrowdSecFullReadDue(
        cursor,
        new Date(
          START.getTime() +
            THREAT_INTEL_CROWDSEC_FULL_READ_INTERVAL_IN_HOURS * HOUR,
        ),
      ),
    ).toBe(true);
    // A cursor from the future is no position to go on from.
    expect(
      isCrowdSecFullReadDue(cursor, new Date(START.getTime() - MINUTE)),
    ).toBe(true);
  });
});

describe("a CrowdSec feed's poll, against a fake Local API", () => {
  let ssh: FakeDecision;
  let probing: FakeDecision;
  let captcha: FakeDecision;
  let ownBan: FakeDecision;
  let crowdsecOnOwnBan: FakeDecision;

  beforeEach(() => {
    // CrowdSec's own detection, four hours.
    ssh = lapi.addDecision({ value: "203.0.113.7", durationInMs: 4 * HOUR });
    // The community blocklist's range, a week.
    probing = lapi.addDecision({
      value: "198.51.100.0/24",
      scope: "Range",
      origin: "CAPI",
      scenario: "crowdsecurity/http-probing",
      durationInMs: 168 * HOUR,
    });
    // A captcha decided in the Console, an hour, on IPv6.
    captcha = lapi.addDecision({
      value: "2001:db8::7",
      type: "captcha",
      origin: "console",
      scenario: "manual captcha from console",
      durationInMs: HOUR,
    });
    // OneUptime's own week-long ban, and CrowdSec's own shorter one on the same address.
    ownBan = lapi.addDecision({
      value: "192.0.2.10",
      origin: "cscli",
      scenario: CROWDSEC_ONEUPTIME_SCENARIO,
      durationInMs: 168 * HOUR,
    });
    crowdsecOnOwnBan = lapi.addDecision({
      value: "192.0.2.10",
      scenario: "crowdsecurity/http-crawl-non_statics",
      durationInMs: 4 * HOUR,
    });
    // What the stream leaves out: a decision in simulation, and a country.
    lapi.addDecision({
      value: "192.0.2.99",
      simulated: true,
      durationInMs: HOUR,
    });
    lapi.addDecision({ value: "FR", scope: "Country", durationInMs: HOUR });
    // A person's ban of a range too broad to match.
    lapi.addDecision({
      value: "10.0.0.0/6",
      scope: "Range",
      origin: "cscli",
      scenario: "manual 'ban' from 'admin'",
      durationInMs: HOUR,
    });
  });

  test("its first poll reads every decision in force: each an indicator until its decision ends, OneUptime's own left out", async () => {
    const feed: ThreatIntelFeed = crowdSecFeed();
    const result: CrowdSecFeedPollResult = await poll(feed);

    expect(result).toEqual({
      fullRead: true,
      decisions: 5,
      indicators: 4,
      ranges: 1,
      ended: 0,
      own: 0,
      unsupported: 0,
      broadRanges: 1,
      inactive: 0,
      cursor: writeCrowdSecFeedCursor({ lastFullReadAt: START }),
    });

    expect(store.active(START)).toEqual(
      [
        `203.0.113.7 (#${ssh.id})`,
        `198.51.100.0/24 (#${probing.id})`,
        `2001:db8::7 (#${captcha.id})`,
        // CrowdSec's own claim on the address OneUptime bans: dedup=false keeps it.
        `192.0.2.10 (#${crowdsecOnOwnBan.id})`,
      ].sort(),
    );
    expect(
      store.rows.some((row: JSONObject): boolean => {
        return row["stixId"] === `crowdsec-decision:${ownBan.id}`;
      }),
    ).toBe(false);

    const row: JSONObject = store.rows.find(
      (candidate: JSONObject): boolean => {
        return candidate["stixId"] === `crowdsec-decision:${probing.id}`;
      },
    )!;

    expect(row).toMatchObject({
      projectId: PROJECT_ID.toString(),
      feedId: FEED_ID.toString(),
      feedName: "CrowdSec decisions",
      indicatorType: "ipv4-addr",
      indicatorValue: "198.51.100.0/24",
      indicatorName: "crowdsecurity/http-probing",
      confidence: 80,
      stixLabels: ["CAPI", "ban"],
      revoked: false,
      version: START.getTime(),
    });
    // Valid until the decision ends: a week from now, kept a day longer.
    expect(readClickhouseDate(String(row["validUntil"]))!.getTime()).toBe(
      probing.until,
    );
    expect(String(row["retentionDate"]).startsWith("2026-12-07")).toBe(true);

    expect(CrowdSecDecisionSource.describeResult(result)).toBe(
      "Read every decision in force from CrowdSec: 4 indicators (1 address range), skipped 1 address range too broad to match.",
    );
  });

  test("each indicator ends when its decision does, polled or not", async () => {
    await poll(crowdSecFeed());

    // An hour on: the captcha has ended, the four-hour bans have not.
    expect(store.active(new Date(START.getTime() + HOUR))).not.toContain(
      `2001:db8::7 (#${captcha.id})`,
    );
    expect(store.active(new Date(START.getTime() + HOUR))).toContain(
      `203.0.113.7 (#${ssh.id})`,
    );
    expect(store.active(new Date(START.getTime() + 4 * HOUR))).toEqual([
      `198.51.100.0/24 (#${probing.id})`,
    ]);
  });

  test("a later poll reads what changed: a new decision is added, one deleted early is let go at once", async () => {
    const feed: ThreatIntelFeed = crowdSecFeed();

    await poll(feed);

    lapi.advance(5 * MINUTE);
    const fresh: FakeDecision = lapi.addDecision({
      value: "198.51.100.200",
      scenario: "crowdsecurity/ssh-slow-bf",
      durationInMs: 4 * HOUR,
    });
    // `cscli decisions delete --id`: three hours and more before it would end.
    lapi.deleteDecision(ssh.id);
    lapi.advance(MINUTE);

    const result: CrowdSecFeedPollResult = await poll(feed);
    const now: Date = new Date(lapi.now);

    expect(result).toMatchObject({
      fullRead: false,
      decisions: 1,
      indicators: 1,
      ended: 1,
    });
    expect(result.cursor).toBeUndefined();
    expect(store.active(now)).toEqual(
      [
        `198.51.100.0/24 (#${probing.id})`,
        `2001:db8::7 (#${captcha.id})`,
        `192.0.2.10 (#${crowdsecOnOwnBan.id})`,
        `198.51.100.200 (#${fresh.id})`,
      ].sort(),
    );
    expect(CrowdSecDecisionSource.describeResult(result)).toBe(
      "Read 1 new decision from CrowdSec, let go 1 indicator whose decision ended.",
    );

    // The revocation is a newer version that outlives what it masks.
    const revocation: JSONObject = store.rows.find(
      (row: JSONObject): boolean => {
        return (
          row["stixId"] === `crowdsec-decision:${ssh.id}` &&
          row["revoked"] === true
        );
      },
    )!;

    expect(revocation["version"]).toBe(now.getTime());
    expect(String(revocation["retentionDate"]) >= "2026-11-30").toBe(true);
  });

  test("a decision that ended on time is not let go again: it ended by itself", async () => {
    const feed: ThreatIntelFeed = crowdSecFeed();

    await poll(feed);
    lapi.advance(HOUR + MINUTE);

    const result: CrowdSecFeedPollResult = await poll(feed);

    // LAPI sends the captcha as deleted; the indicator had already stopped matching.
    expect(result.ended).toBe(0);
    expect(
      store.rows.filter((row: JSONObject): boolean => {
        return row["revoked"] === true;
      }),
    ).toEqual([]);
    expect(store.active(new Date(lapi.now))).not.toContain(
      `2001:db8::7 (#${captcha.id})`,
    );
  });

  test("OneUptime's own ban, deleted or not, is never an indicator, nor let go", async () => {
    const feed: ThreatIntelFeed = crowdSecFeed();

    await poll(feed);
    lapi.advance(MINUTE);
    lapi.deleteDecision(ownBan.id);
    lapi.advance(MINUTE);

    const result: CrowdSecFeedPollResult = await poll(feed);

    expect(result.ended).toBe(0);
    expect(
      store.rows.some((row: JSONObject): boolean => {
        return row["stixId"] === `crowdsec-decision:${ownBan.id}`;
      }),
    ).toBe(false);
  });

  test("an older Local API that sends OneUptime's own bans anyway: they are left out here, and counted", async () => {
    lapi.ignoresDedupAndScenarioFilters = true;
    lapi.writesNullForEmpty = true;

    const result: CrowdSecFeedPollResult = await poll(crowdSecFeed());

    /*
     * Without dedup=false, LAPI sends each value's longest decision alone:
     * OneUptime's week-long ban stands for CrowdSec's own claim on
     * 192.0.2.10, and is left out - so the address is no indicator. A Local
     * API of 1.6 or later knows dedup=false.
     */
    expect(result.own).toBe(1);
    expect(store.active(START)).toEqual(
      [
        `203.0.113.7 (#${ssh.id})`,
        `198.51.100.0/24 (#${probing.id})`,
        `2001:db8::7 (#${captcha.id})`,
      ].sort(),
    );
    expect(CrowdSecDecisionSource.describeResult(result)).toContain(
      "left out 1 decision OneUptime made",
    );
  });

  test("a decision LAPI flushed while it was in force ends when it would have", async () => {
    const feed: ThreatIntelFeed = crowdSecFeed();

    await poll(feed);
    lapi.flushDecision(ssh.id);
    lapi.advance(MINUTE);

    const result: CrowdSecFeedPollResult = await poll(feed);

    expect(result.ended).toBe(0);
    expect(store.active(new Date(lapi.now))).toContain(
      `203.0.113.7 (#${ssh.id})`,
    );
    expect(store.active(new Date(START.getTime() + 4 * HOUR))).not.toContain(
      `203.0.113.7 (#${ssh.id})`,
    );
  });

  test("the next day's full read writes every decision in force again, and LAPI's cursor is not trusted past it", async () => {
    const feed: ThreatIntelFeed = crowdSecFeed();

    await poll(feed);
    lapi.advance(THREAT_INTEL_CROWDSEC_FULL_READ_INTERVAL_IN_HOURS * HOUR);

    const result: CrowdSecFeedPollResult = await poll(feed);

    expect(result.fullRead).toBe(true);
    expect(lapi.requests[1]!.url.searchParams.get("startup")).toBe("true");
    expect(result.cursor).toBe(
      writeCrowdSecFeedCursor({ lastFullReadAt: new Date(lapi.now) }),
    );
    // Only the week-long range is still in force a day on.
    expect(store.active(new Date(lapi.now))).toEqual([
      `198.51.100.0/24 (#${probing.id})`,
    ]);
  });

  test("a decision in simulation, or with no time left, that a Local API sends anyway is left out", async () => {
    const result: CrowdSecFeedPollResult = await CrowdSecDecisionSource.poll(
      crowdSecFeed(),
      {
        fetchImplementation: async (): Promise<DataSourceHttpResponse> => {
          const body: JSONObject = {
            new: [
              {
                id: 1,
                value: "203.0.113.1",
                scope: "Ip",
                type: "ban",
                origin: "crowdsec",
                scenario: "a",
                duration: "1h0m0s",
                simulated: true,
              },
              {
                id: 2,
                value: "203.0.113.2",
                scope: "Ip",
                type: "ban",
                origin: "crowdsec",
                scenario: "a",
                duration: "-5s",
              },
              {
                id: 3,
                value: "203.0.113.3",
                scope: "Ip",
                type: "ban",
                origin: "crowdsec",
                scenario: "a",
                duration: "",
              },
              {
                id: 4,
                value: "203.0.113.4",
                scope: "Ip",
                type: "ban",
                origin: "crowdsec",
                scenario: "a",
                duration: "10m0s",
              },
            ],
            deleted: [],
          };

          return {
            statusCode: 200,
            bodyText: JSON.stringify(body),
            bodyJson: body,
          };
        },
        now: START,
      },
    );

    expect(result.inactive).toBe(3);
    expect(result.indicators).toBe(1);
    expect(store.active(START)).toEqual(["203.0.113.4 (#4)"]);
  });
});

describe("the poller and a CrowdSec feed", () => {
  let feedUpdates: Array<JSONObject>;
  let feedUpdateSpy: Spy;

  beforeEach(() => {
    feedUpdates = [];
    feedUpdateSpy = getJestSpyOn(
      ThreatIntelFeedService,
      "updateOneById",
    ).mockImplementation((async (update: { data: JSONObject }) => {
      feedUpdates.push(update.data);
    }) as never);
    getJestSpyOn(logger, "error").mockImplementation((() => {
      return undefined;
    }) as never);
  });

  test("a poll records what it read, keeps the full read's cursor, and tells the tagging of events", async () => {
    const invalidate: Spy = getJestSpyOn(
      ThreatIntelEnricher,
      "invalidateProjectCache",
    );

    lapi.addDecision({ value: "203.0.113.7", durationInMs: HOUR });

    await ThreatIntelFeedPoller.pollFeedFromSource(crowdSecFeed(), {
      crowdSecFetch: lapi.fetch,
    });

    expect(feedUpdates).toHaveLength(1);
    expect(feedUpdates[0]!["lastPollSummary"]).toBe(
      "Read every decision in force from CrowdSec: 1 indicator.",
    );
    expect(String(feedUpdates[0]!["cursor"])).toMatch(
      /^crowdsec-stream:full-read@/,
    );
    expect(feedUpdates[0]!["lastError"]).toBeNull();
    expect(invalidate).toHaveBeenCalledWith(PROJECT_ID);
  });

  test("a failed poll clears the cursor, so the next reads every decision again: LAPI moved the bouncer on anyway", async () => {
    const feed: ThreatIntelFeed = crowdSecFeed();

    // A first full read, stored.
    lapi.addDecision({ value: "203.0.113.7", durationInMs: 4 * HOUR });
    await poll(feed);

    // A decision LAPI sends with the next delta, which is never stored.
    lapi.advance(5 * MINUTE);
    const missed: FakeDecision = lapi.addDecision({
      value: "198.51.100.42",
      durationInMs: 4 * HOUR,
    });
    store.failNextInsert = true;

    getJestSpyOn(ThreatIntelFeedService, "findAllBy").mockResolvedValue([
      feed,
    ] as never);
    // The poller reads LAPI through the real transport, here the fake, on the fake's clock.
    getJestSpyOn(DataSourceHttpFetch, "fetch").mockImplementation(((
      request: DataSourceHttpRequest,
    ) => {
      return lapi.fetch(request);
    }) as never);
    getJestSpyOn(OneUptimeDate, "getCurrentDate").mockImplementation((() => {
      return new Date(lapi.now);
    }) as never);

    await ThreatIntelFeedPoller.pollDueFeedsForProject(PROJECT_ID);

    // The failed poll was a delta: LAPI sent only what changed since the full read.
    expect(lapi.requests[1]!.url.searchParams.get("startup")).toBe("false");
    expect(feedUpdateSpy).toHaveBeenCalledTimes(1);
    expect(feedUpdates[0]!["lastError"]).toContain(
      "ClickHouse is not answering",
    );
    expect(feedUpdates[0]!["cursor"]).toBeNull();
    // LAPI moved the bouncer on: its next delta would never send the decision again.
    expect(lapi.getBouncer(BOUNCER_KEY)!.streamCursor).toBe(missed.id);

    // The next poll, with the cursor cleared, reads everything again and stores what was missed.
    feed.cursor = undefined as unknown as string;
    lapi.advance(MINUTE);
    const result: CrowdSecFeedPollResult = await poll(feed);

    expect(result.fullRead).toBe(true);
    expect(store.active(new Date(lapi.now))).toContain(
      `198.51.100.42 (#${missed.id})`,
    );
  });

  test("a failed poll of another source keeps its cursor", async () => {
    const feed: ThreatIntelFeed = crowdSecFeed();
    feed.feedType = ThreatIntelFeedType.List;
    feed.listUrl = "https://lists.example.com/blocklist.txt";
    feed.cursor = "sha256:abc@2026-11-29T09:00:00.000Z";

    getJestSpyOn(ThreatIntelFeedService, "findAllBy").mockResolvedValue([
      feed,
    ] as never);
    getJestSpyOn(DataSourceHttpFetch, "fetch").mockRejectedValue(
      new BadDataException(
        "Data source responded with HTTP 500: down",
      ) as never,
    );

    await ThreatIntelFeedPoller.pollDueFeedsForProject(PROJECT_ID);

    expect(feedUpdates[0]).not.toHaveProperty("cursor");
  });
});
