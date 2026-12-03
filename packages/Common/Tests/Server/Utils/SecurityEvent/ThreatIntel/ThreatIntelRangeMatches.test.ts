import ThreatIntelFeed from "../../../../../Models/DatabaseModels/ThreatIntelFeed";
import ThreatIntelIndicatorService, {
  ActiveIndicator,
  IndicatorMatchGroup,
} from "../../../../../Server/Services/ThreatIntelIndicatorService";
import SecurityDetectionMatchedEventsReader, {
  MatchedEventsRead,
  buildMatchedEventsStatement,
} from "../../../../../Server/Utils/SecurityCase/SecurityDetectionMatchedEventsReader";
import { indicatorCondition } from "../../../../../Server/Utils/SecurityCase/Context/SecurityCaseMatches";
import {
  SQL,
  Statement,
} from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import {
  SecurityRiskFinding,
  riskFindingsForIndicatorMatches,
} from "../../../../../Server/Utils/SecurityEvent/EntityRisk/SecurityEntityRiskFindings";
import {
  addressFamilySql,
  buildArrayHoldsAddressInRangeSql,
  buildFirstRangeHoldingSql,
  canonicalObservableSql,
  getRangeNetworkText,
} from "../../../../../Server/Utils/SecurityEvent/ThreatIntel/IndicatorRangeSql";
import ThreatIntelEnricher from "../../../../../Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelEnricher";
import ThreatIntelMatcher from "../../../../../Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelMatcher";
import logger from "../../../../../Server/Utils/Logger";
import { SecurityDetectionSignal } from "../../../../../Server/Utils/SecurityCase/SecurityCaseIngest";
import ObjectID from "../../../../../Types/ObjectID";
import NormalizedSecurityEvent from "../../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import {
  ENRICHMENT_CONFIDENCE_ATTRIBUTE,
  ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE,
  ENRICHMENT_MATCH_COUNT_ATTRIBUTE,
} from "../../../../../Types/SecurityEvent/ThreatIntelConstants";
import {
  SecurityEntity,
  SecurityEntityType,
} from "../../../../../Types/SecurityCase/SecurityEntity";
import NetworkAddressBlockUtil, {
  NetworkAddressBlock,
} from "../../../../../Utils/NetworkTraffic/NetworkAddressBlock";
import { getJestSpyOn } from "../../../../Spy";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * WHAT A RANGE'S MATCH SAYS AND IS ABOUT (#11518). A range is one indicator,
 * and its match one group, but it names no one entity: the case it opens,
 * the risk it adds and the events it keeps are the addresses inside it the
 * events named. And of the indicators an arriving event's address matches,
 * the one it is tagged with is the most confident, the narrower of two as
 * confident. ThreatIntelRangesClickhouse runs the same against a real server.
 */

// A parameter's value sent hex encoded, kept out of ClickHouse's records (#11623).
const HEX_PATTERN: RegExp = /^(?:[0-9a-f]{2})+$/;

function decodeSent(value: unknown): string {
  const text: string =
    typeof value === "string" ? value : JSON.stringify(value);

  return HEX_PATTERN.test(text)
    ? Buffer.from(text, "hex").toString("utf8")
    : text;
}

// Every value a statement sends, as ClickHouse decodes it.
function sentText(statement: Statement): string {
  return Object.values(statement.query_params || {})
    .map(decodeSent)
    .join(" ");
}

type Spy = ReturnType<typeof getJestSpyOn>;

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const FEED_ID: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const START: Date = new Date("2026-11-29T10:00:00.000Z");
const END: Date = new Date("2026-11-29T10:15:00.000Z");

function feed(): ThreatIntelFeed {
  const value: ThreatIntelFeed = new ThreatIntelFeed();
  value._id = FEED_ID.toString();
  value.projectId = PROJECT_ID;
  value.name = "CrowdSec Console";
  return value;
}

function rangeGroup(): IndicatorMatchGroup {
  return {
    indicatorValue: "198.51.100.0/24",
    stixId: "list",
    indicatorType: "ipv4-addr",
    indicatorName: "",
    confidence: 80,
    matchCount: 3,
    sampleMessage: "sshd: failed password",
    sampleObservables: ["198.51.100.7", "bastion-01", "198.51.100.0/24"],
    rangeAddresses: ["198.51.100.7", "198.51.100.9"],
  };
}

function exactGroup(): IndicatorMatchGroup {
  return {
    indicatorValue: "203.0.113.7",
    stixId: "list",
    indicatorType: "ipv4-addr",
    indicatorName: "",
    confidence: 80,
    matchCount: 1,
    sampleMessage: "",
    sampleObservables: ["203.0.113.7", "web-01"],
  };
}

function valuesOf(entities: Array<SecurityEntity>): Array<string> {
  return entities
    .map((entity: SecurityEntity): string => {
      return entity.value;
    })
    .sort();
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("what a range's match is about", () => {
  test("the addresses inside it the events named, and their other observables - never the range's text", () => {
    const entities: Array<SecurityEntity> =
      ThreatIntelMatcher.getMatchGroupEntities(rangeGroup());

    expect(valuesOf(entities)).toEqual(
      ["198.51.100.7", "198.51.100.9", "bastion-01"].sort(),
    );
    expect(
      entities.find((entity: SecurityEntity): boolean => {
        return entity.value === "198.51.100.9";
      })?.type,
    ).toBe(SecurityEntityType.IpAddress);
  });

  test("a value's match is about the value, as it always was", () => {
    expect(
      valuesOf(ThreatIntelMatcher.getMatchGroupEntities(exactGroup())),
    ).toEqual(["203.0.113.7", "web-01"]);
  });

  test("its case says which addresses inside the range the events named", () => {
    const [signal] = ThreatIntelMatcher.buildCaseSignals({
      feed: feed(),
      matchedGroups: [rangeGroup()],
      findingEventUids: new Map(),
      startTime: START,
      endTime: END,
    }) as Array<SecurityDetectionSignal>;

    expect(signal!.groupValue).toBe("198.51.100.0/24");
    expect(signal!.description).toContain(
      "Addresses inside the range: `198.51.100.7`, `198.51.100.9`",
    );
    expect(valuesOf(signal!.entities)).not.toContain("198.51.100.0/24");
  });

  test("a value's case says nothing of a range", () => {
    const [signal] = ThreatIntelMatcher.buildCaseSignals({
      feed: feed(),
      matchedGroups: [exactGroup()],
      findingEventUids: new Map(),
      startTime: START,
      endTime: END,
    }) as Array<SecurityDetectionSignal>;

    expect(signal!.description).not.toContain("Addresses inside the range");
  });

  test("its addresses, as one line, for its alert and its finding", () => {
    expect(ThreatIntelMatcher.getRangeAddressesText(rangeGroup())).toBe(
      "198.51.100.7, 198.51.100.9",
    );
    expect(ThreatIntelMatcher.getRangeAddressesText(exactGroup())).toBeNull();
    expect(
      ThreatIntelMatcher.getRangeAddressesText({
        ...rangeGroup(),
        rangeAddresses: [],
      }),
    ).toBeNull();
  });

  test("each address inside the range adds to its own risk; a value to its own", () => {
    const findings: Array<SecurityRiskFinding> =
      riskFindingsForIndicatorMatches({
        feed: feed(),
        matchedGroups: [rangeGroup(), exactGroup()],
        seenAt: END,
      });

    expect(
      findings.map((finding: SecurityRiskFinding): Array<string> => {
        return valuesOf(finding.entities);
      }),
    ).toEqual([["198.51.100.7", "198.51.100.9"], ["203.0.113.7"]]);
  });

  test("a range whose addresses are not known adds to no one's risk", () => {
    expect(
      riskFindingsForIndicatorMatches({
        feed: feed(),
        matchedGroups: [{ ...rangeGroup(), rangeAddresses: undefined }],
        seenAt: END,
      }),
    ).toEqual([]);
  });
});

describe("the events a range's match keeps", () => {
  test("are read with the ranges among the groups, and the addresses known to be in them", async () => {
    const readSpy: Spy = getJestSpyOn(
      SecurityDetectionMatchedEventsReader,
      "readForGroups",
    ).mockResolvedValue(new Map() as never);

    await ThreatIntelMatcher.readMatchedEvents({
      projectId: PROJECT_ID,
      matchedGroups: [
        rangeGroup(),
        exactGroup(),
        {
          ...rangeGroup(),
          indicatorValue: "2001:db8::/32",
          indicatorType: "ipv6-addr",
          rangeAddresses: ["2001:DB8::1"],
        },
      ],
      startTime: START,
      endTime: END,
    });

    const read: MatchedEventsRead = readSpy.mock
      .calls[0]![0] as MatchedEventsRead;

    expect(read.groupByObservable).toBe(true);
    expect(read.groupValues).toEqual([
      "198.51.100.0/24",
      "203.0.113.7",
      "2001:db8::/32",
    ]);
    expect(
      read.groupRanges!.map((range: NetworkAddressBlock): string => {
        return range.text;
      }),
    ).toEqual(["198.51.100.0/24", "2001:db8::/32"]);
    // Lower-cased, as the read compares observables.
    expect(read.groupRangeAddresses).toEqual([
      "198.51.100.7",
      "198.51.100.9",
      "2001:db8::1",
    ]);
  });

  test("a check of values alone reads as it always did", async () => {
    const readSpy: Spy = getJestSpyOn(
      SecurityDetectionMatchedEventsReader,
      "readForGroups",
    ).mockResolvedValue(new Map() as never);

    await ThreatIntelMatcher.readMatchedEvents({
      projectId: PROJECT_ID,
      matchedGroups: [exactGroup()],
      startTime: START,
      endTime: END,
    });

    const read: MatchedEventsRead = readSpy.mock
      .calls[0]![0] as MatchedEventsRead;

    expect(read.groupRanges).toBeUndefined();
    expect(read.groupRangeAddresses).toBeUndefined();
  });

  test("the read files an event under its value, else under the first range holding an address it names", () => {
    const ranges: Array<NetworkAddressBlock> = [
      NetworkAddressBlockUtil.parse("198.51.100.0/24")!,
      NetworkAddressBlockUtil.parse("2001:db8::/32")!,
    ];
    const statement: Statement = buildMatchedEventsStatement({
      read: {
        projectId: PROJECT_ID,
        start: START,
        end: END,
        condition: SQL`1`,
        groupExpression: null,
        groupByObservable: true,
        groupValues: ["198.51.100.0/24", "203.0.113.7", "2001:db8::/32"],
        groupRanges: ranges,
        groupRangeAddresses: ["198.51.100.7"],
      },
      limitPerGroup: 25,
    });

    const canonical: string = canonicalObservableSql("keptObservable");
    expect(statement.query).toContain("if(has({p");
    expect(statement.query).toContain(`${canonical}), ${canonical}, if(has(`);
    expect(statement.query).toContain(
      "arrayFirst((__range_text, __range_network, __range_family, __range_length) ->",
    );

    const params: string = JSON.stringify(statement.query_params);
    const sent: string = sentText(statement);

    expect(sent).toContain("'198.51.100.0/24'");
    expect(sent).toContain("'2001:db8::/32'");
    // Each range's first address, for the read to compare with.
    expect(sent).toContain("'198.51.100.0'");
    expect(sent).toContain("'2001:db8::'");
    expect(sent).toContain("'198.51.100.7'");
    // The ranges and the events' addresses are sent kept out of ClickHouse's records.
    expect(params).not.toContain("198.51.100.7");
    expect(params).not.toContain('"198.51.100.0"');
    expect(statement.query).toContain("unhex(identity({p");
  });

  test("a read without ranges files each event under its observable, as before", () => {
    const statement: Statement = buildMatchedEventsStatement({
      read: {
        projectId: PROJECT_ID,
        start: START,
        end: END,
        condition: SQL`1`,
        groupExpression: null,
        groupByObservable: true,
        groupValues: ["203.0.113.7"],
      },
      limitPerGroup: 25,
    });

    expect(statement.query).toContain(
      `${canonicalObservableSql("keptObservable")} AS keptGroup`,
    );
    expect(statement.query).not.toContain("arrayFirst");
  });
});

describe("a case's What matched for a range", () => {
  test("reads the events naming the range, or an address inside it", () => {
    const condition: Statement = indicatorCondition("198.51.100.0/24");

    // The range itself among the observables, kept out of ClickHouse's records (#11623).
    expect(condition.query).toContain(
      "(hasAny(observables, (SELECT CAST(unhex(identity({p",
    );
    expect(condition.query).toContain(" OR arrayExists(__range_observable -> ");
    // The range's length in IPv6's 128 bits: an IPv4 /24 is the mapped /120.
    expect(condition.query).toContain(", 120).1");
    // The range's network, sent kept out of ClickHouse's records.
    expect(Object.values(condition.query_params).map(decodeSent)).toContain(
      "198.51.100.0",
    );
    expect(JSON.stringify(condition.query_params)).not.toContain(
      '"198.51.100.0"',
    );
  });

  test("an IPv6 range is read in its own length", () => {
    const condition: Statement = indicatorCondition("2001:db8::/32");

    expect(condition.query).toContain(", 32).1");
    expect(Object.values(condition.query_params).map(decodeSent)).toContain(
      "2001:db8::",
    );
    expect(JSON.stringify(condition.query_params)).not.toContain(
      '"2001:db8::"',
    );
  });

  test("a value that is no range is read by its value alone, as it always was", () => {
    for (const value of ["203.0.113.7", "evil.example", "0.0.0.0/0"]) {
      const condition: Statement = indicatorCondition(value);

      expect(
        condition.query.startsWith(
          "hasAny(observables, (SELECT CAST(unhex(identity({p",
        ),
      ).toBe(true);
      expect(condition.query).not.toContain("arrayExists");
    }
  });
});

describe("the SQL of an address and a range", () => {
  test("an address's family: IPv4, and the IPv6 address that maps one, are 4", () => {
    expect(addressFamilySql("o")).toBe(
      "multiIf((isIPv4String(o) OR isIPv6String(o)) AND IPv6CIDRToRange(toIPv6OrDefault(o), 96).1 = toIPv6('::ffff:0.0.0.0'), 4, isIPv6String(o), 6, 0)",
    );
  });

  test("a range's first address, as text the database reads", () => {
    expect(
      getRangeNetworkText(NetworkAddressBlockUtil.parse("198.51.100.77/24")!),
    ).toBe("198.51.100.0");
    expect(
      getRangeNetworkText(NetworkAddressBlockUtil.parse("2001:DB8::/32")!),
    ).toBe("2001:db8::");
  });

  test("the ranges are bound as four parameters, whatever their number", () => {
    const ranges: Array<NetworkAddressBlock> = [];

    for (let index: number = 0; index < 100; index++) {
      ranges.push(NetworkAddressBlockUtil.parse(`10.${index}.0.0/16`)!);
    }

    const statement: Statement = buildFirstRangeHoldingSql("o", ranges);

    expect(Object.keys(statement.query_params)).toHaveLength(4);
    expect(statement.query).not.toContain("10.5.0.0");
  });

  test("a range's condition binds its network, and writes only the code's own numbers", () => {
    const statement: Statement = buildArrayHoldsAddressInRangeSql(
      "observables",
      NetworkAddressBlockUtil.parse("192.0.2.128/25")!,
    );

    expect(statement.query).not.toContain("192.0.2.128");
    expect(statement.query).toContain(", 121).1, observables)");
    // Sent kept out of ClickHouse's records, as every indicator is (#11623).
    expect(Object.values(statement.query_params).map(decodeSent)).toEqual([
      "192.0.2.128",
    ]);
    expect(JSON.stringify(statement.query_params)).not.toContain("192.0.2.128");
    expect(statement.query).toContain("unhex(identity({p0:String}))");
  });
});

describe("an arriving event inside a range", () => {
  function event(observables: Array<string>): NormalizedSecurityEvent {
    return {
      observables,
      attributes: {},
    } as unknown as NormalizedSecurityEvent;
  }

  function indicator(
    value: string,
    confidence: number,
    matchedValue?: string,
  ): ActiveIndicator {
    return {
      indicatorValue: value,
      ...(matchedValue ? { matchedValue } : {}),
      feedId: FEED_ID.toString(),
      feedName: "CrowdSec Console",
      stixId: "list",
      indicatorType: "ipv4-addr",
      indicatorName: "",
      confidence,
    };
  }

  beforeEach(() => {
    ThreatIntelEnricher.clearCaches();
    getJestSpyOn(
      ThreatIntelIndicatorService,
      "hasIndicatorsForProject",
    ).mockResolvedValue(true as never);
    getJestSpyOn(logger, "error").mockImplementation((() => {
      return undefined;
    }) as never);
  });

  test("is tagged with the range, the address it named counted", async () => {
    getJestSpyOn(
      ThreatIntelIndicatorService,
      "findActiveIndicatorsByValues",
    ).mockResolvedValue([
      indicator("198.51.100.0/24", 80, "198.51.100.7"),
    ] as never);

    const events: Array<NormalizedSecurityEvent> = [
      event(["web-01", "198.51.100.7"]),
      event(["198.51.101.7"]),
    ];

    await ThreatIntelEnricher.enrichNormalizedEvents({
      projectId: PROJECT_ID,
      events,
    });

    expect(events[0]!.attributes[ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE]).toBe(
      "198.51.100.0/24",
    );
    expect(events[0]!.attributes[ENRICHMENT_CONFIDENCE_ATTRIBUTE]).toBe("80");
    expect(events[0]!.attributes[ENRICHMENT_MATCH_COUNT_ATTRIBUTE]).toBe("1");
    expect(
      events[1]!.attributes[ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE],
    ).toBeUndefined();
  });

  test("of a range and the address itself, as confident, the address", async () => {
    getJestSpyOn(
      ThreatIntelIndicatorService,
      "findActiveIndicatorsByValues",
    ).mockResolvedValue([
      indicator("198.51.100.0/24", 80, "198.51.100.7"),
      indicator("198.51.100.7", 80),
      indicator("198.51.0.0/16", 80, "198.51.100.7"),
    ] as never);

    const events: Array<NormalizedSecurityEvent> = [event(["198.51.100.7"])];

    await ThreatIntelEnricher.enrichNormalizedEvents({
      projectId: PROJECT_ID,
      events,
    });

    expect(events[0]!.attributes[ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE]).toBe(
      "198.51.100.7",
    );
  });

  test("the more confident range before the address", async () => {
    getJestSpyOn(
      ThreatIntelIndicatorService,
      "findActiveIndicatorsByValues",
    ).mockResolvedValue([
      indicator("198.51.100.7", 40),
      indicator("198.51.0.0/16", 95, "198.51.100.7"),
    ] as never);

    const events: Array<NormalizedSecurityEvent> = [event(["198.51.100.7"])];

    await ThreatIntelEnricher.enrichNormalizedEvents({
      projectId: PROJECT_ID,
      events,
    });

    expect(events[0]!.attributes[ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE]).toBe(
      "198.51.0.0/16",
    );
    expect(events[0]!.attributes[ENRICHMENT_CONFIDENCE_ATTRIBUTE]).toBe("95");
  });

  test("two of an event's addresses inside ranges: the narrower of two as confident", async () => {
    getJestSpyOn(
      ThreatIntelIndicatorService,
      "findActiveIndicatorsByValues",
    ).mockResolvedValue([
      indicator("10.0.0.0/8", 70, "10.1.2.3"),
      indicator("192.0.2.0/24", 70, "192.0.2.5"),
    ] as never);

    const events: Array<NormalizedSecurityEvent> = [
      event(["10.1.2.3", "192.0.2.5"]),
    ];

    await ThreatIntelEnricher.enrichNormalizedEvents({
      projectId: PROJECT_ID,
      events,
    });

    expect(events[0]!.attributes[ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE]).toBe(
      "192.0.2.0/24",
    );
    expect(events[0]!.attributes[ENRICHMENT_MATCH_COUNT_ATTRIBUTE]).toBe("2");
  });

  /*
   * The lengths of the project's ranges are kept under the generation every
   * write of a range starts (#12504): the poller has nothing to forget.
   */
  test("the poller's word that it wrote a project's indicators leaves the lengths of its ranges to their generation", () => {
    const clear: Spy = getJestSpyOn(
      ThreatIntelIndicatorService,
      "clearRangePrefixLengthsCache",
    );

    ThreatIntelEnricher.invalidateProjectCache(PROJECT_ID);

    expect(clear).not.toHaveBeenCalled();
  });
});
