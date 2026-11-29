import { describe, expect, test } from "@jest/globals";
import IndicatorListParser, {
  IndicatorListParseResult,
  classifyIndicatorValue,
} from "../../../../Utils/SecurityEvent/ThreatIntel/IndicatorListParser";
import StixPatternParser, {
  ParsedIndicatorValue,
} from "../../../../Utils/SecurityEvent/ThreatIntel/StixPatternParser";
import {
  THREAT_INTEL_IPV4_RANGE_MIN_PREFIX_LENGTH,
  THREAT_INTEL_IPV6_RANGE_MIN_PREFIX_LENGTH,
  ThreatIntelIndicatorType,
} from "../../../../Types/SecurityEvent/ThreatIntelConstants";
import {
  IndicatorRangeReading,
  getIndicatorRangeCandidates,
  getIndicatorSpecificity,
  isBetterIndicatorMatch,
  isIndicatorRange,
  readIndicatorRange,
  readIndicatorRangeBlock,
} from "../../../../Utils/SecurityEvent/ThreatIntel/IndicatorRange";
import NetworkAddressBlockUtil, {
  NetworkAddressBlock,
} from "../../../../Utils/NetworkTraffic/NetworkAddressBlock";
import { FastestRun, fastestRun } from "../../../Helpers/FastestRun";
import { SeededRandom, seededRandom } from "../../../Helpers/SeededRandom";

/*
 * AN ADDRESS RANGE A LIST OR A TAXII COLLECTION NAMES (#11518).
 *
 * A list line such as "198.51.100.0/24" - what CrowdSec's Console sends
 * with its IP aggregation on - and a STIX pattern of a range, written
 * either way STIX writes one ([ipv4-addr:value = '198.51.100.0/24'] or
 * [ipv4-addr:value ISSUBSET '198.51.100.0/24']), are read as one
 * indicator: the range, written the one way blocks are, so every address
 * inside it is matched by it. Before, a list skipped the line as
 * unsupported, ISSUBSET skipped the whole pattern, and an equality kept
 * the text as written - a value no single address ever equals.
 */

const IPV4: ThreatIntelIndicatorType = ThreatIntelIndicatorType.Ipv4Address;
const IPV6: ThreatIntelIndicatorType = ThreatIntelIndicatorType.Ipv6Address;

function parseList(lines: Array<string>): IndicatorListParseResult {
  return IndicatorListParser.parse(lines.join("\n"), { maxValues: 1000 });
}

describe("a list's address ranges", () => {
  test.each([
    ["198.51.100.0/24", IPV4, "198.51.100.0/24"],
    // The range the person meant: the bits past its length cleared.
    ["198.51.100.77/24", IPV4, "198.51.100.0/24"],
    ["10.0.0.0/8", IPV4, "10.0.0.0/8"],
    ["192.0.2.128/25", IPV4, "192.0.2.128/25"],
    ["203.0.113.4/30", IPV4, "203.0.113.4/30"],
    // IPv6, compressed and in lower case as RFC 5952 writes it.
    ["2001:DB8::/32", IPV6, "2001:db8::/32"],
    ["2001:0db8:0000:0000::/48", IPV6, "2001:db8::/48"],
    ["2001:db8:1:2:3:4:5:6/64", IPV6, "2001:db8:1:2::/64"],
    ["2a00:1450::/16", IPV6, "2a00::/16"],
  ])("%s is the range %s %s", (line: string, type: string, value: string) => {
    expect(classifyIndicatorValue(line)).toEqual({ type, value });

    const parsed: IndicatorListParseResult = parseList([line]);

    expect(parsed.values).toEqual([{ type, value }]);
    expect(parsed.unsupported).toBe(0);
  });

  test.each([
    ["203.0.113.9/32", IPV4, "203.0.113.9"],
    ["2001:db8::9/128", IPV6, "2001:db8::9"],
  ])(
    "%s, a range of one address, is that address",
    (line: string, type: string, value: string) => {
      expect(classifyIndicatorValue(line)).toEqual({ type, value });
    },
  );

  test("a list of addresses and ranges of both families is read whole", () => {
    const parsed: IndicatorListParseResult = parseList([
      "# CrowdSec Console Raw IP List, IP aggregation on",
      "198.51.100.0/24",
      "203.0.113.7",
      "2001:db8:abcd::/48",
      "2001:db8::7",
      "192.0.2.0/24 # a comment after it",
    ]);

    expect(parsed.values).toEqual([
      { type: IPV4, value: "198.51.100.0/24" },
      { type: IPV4, value: "203.0.113.7" },
      { type: IPV6, value: "2001:db8:abcd::/48" },
      { type: IPV6, value: "2001:db8::7" },
      { type: IPV4, value: "192.0.2.0/24" },
    ]);
    expect(parsed.lines).toBe(5);
    expect(parsed.unsupported).toBe(0);
    expect(parsed.duplicates).toBe(0);
  });

  test("two spellings of one range are one indicator", () => {
    const parsed: IndicatorListParseResult = parseList([
      "198.51.100.0/24",
      "198.51.100.9/24",
      "2001:DB8::/32",
      "2001:0db8::/32",
    ]);

    expect(parsed.values).toEqual([
      { type: IPV4, value: "198.51.100.0/24" },
      { type: IPV6, value: "2001:db8::/32" },
    ]);
    expect(parsed.duplicates).toBe(2);
  });

  test.each([
    ["198.51.100.0/33", "a length IPv4 has not"],
    ["2001:db8::/129", "a length IPv6 has not"],
    ["198.51.100.0/24/8", "two lengths"],
    ["198.51.100.0/", "no length"],
    ["198.51.100.0/-1", "a negative length"],
    ["198.51.100/24", "three parts of an address"],
    ["evil.example/24", "a name with a length"],
    ["fe80::1%eth0/64", "an address with a zone"],
  ])("%s is not a range (%s)", (line: string) => {
    expect(classifyIndicatorValue(line)).toBeNull();
    expect(parseList([line]).unsupported).toBe(1);
  });
});

describe("a STIX pattern of an address range", () => {
  function parse(pattern: string): Array<ParsedIndicatorValue> | null {
    return StixPatternParser.parse(pattern);
  }

  test("ISSUBSET, as STIX writes an address inside a range", () => {
    expect(parse("[ipv4-addr:value ISSUBSET '198.51.100.0/24']")).toEqual([
      { type: IPV4, value: "198.51.100.0/24" },
    ]);
    expect(parse("[ipv6-addr:value ISSUBSET '2001:DB8::/32']")).toEqual([
      { type: IPV6, value: "2001:db8::/32" },
    ]);
    // The operator whatever its case, as the pattern's other words are read.
    expect(parse("[ipv4-addr:value issubset '198.51.100.0/24']")).toEqual([
      { type: IPV4, value: "198.51.100.0/24" },
    ]);
  });

  test("an equality whose value is a range, written the one way", () => {
    expect(parse("[ipv4-addr:value = '198.51.100.77/24']")).toEqual([
      { type: IPV4, value: "198.51.100.0/24" },
    ]);
    expect(parse("[ipv6-addr:value = '2001:0db8:0:0::/48']")).toEqual([
      { type: IPV6, value: "2001:db8::/48" },
    ]);
    expect(parse("[ipv4-addr:value = '203.0.113.9/32']")).toEqual([
      { type: IPV4, value: "203.0.113.9" },
    ]);
  });

  test("ranges beside addresses, joined with OR, are each an indicator", () => {
    expect(
      parse(
        "[ipv4-addr:value ISSUBSET '198.51.100.0/24'] OR [ipv4-addr:value = '203.0.113.9'] OR [ipv6-addr:value ISSUBSET '2001:db8::/32']",
      ),
    ).toEqual([
      { type: IPV4, value: "198.51.100.0/24" },
      { type: IPV4, value: "203.0.113.9" },
      { type: IPV6, value: "2001:db8::/32" },
    ]);
  });

  test.each([
    ["[ipv4-addr:value ISSUPERSET '198.51.100.0/24']", "ISSUPERSET"],
    ["[domain-name:value ISSUBSET 'evil.example']", "ISSUBSET of a name"],
    ["[ipv4-addr:value ISSUBSET '198.51.100.0/33']", "a length IPv4 has not"],
    ["[ipv4-addr:value ISSUBSET 'evil.example']", "a name for a range"],
    [
      "[ipv4-addr:value ISSUBSET '198.51.100.0/24' AND ipv4-addr:value = '198.51.100.7']",
      "AND",
    ],
    ["[NOT ipv4-addr:value ISSUBSET '198.51.100.0/24']", "NOT"],
    ["[ipv4-addr:valueISSUBSET'198.51.100.0/24']", "no space around ISSUBSET"],
    // A range too broad to match leaves the whole pattern unsupported.
    ["[ipv4-addr:value ISSUBSET '0.0.0.0/0']", "every IPv4 address"],
    ["[ipv6-addr:value = '2000::/3']", "an IPv6 range wider than /16"],
  ])("%s stays unsupported (%s)", (pattern: string) => {
    expect(parse(pattern)).toBeNull();
  });

  test("ISSUBSET of one address is that address", () => {
    expect(parse("[ipv4-addr:value ISSUBSET '203.0.113.9']")).toEqual([
      { type: IPV4, value: "203.0.113.9" },
    ]);
  });
});

describe("how wide a range a feed may name", () => {
  test("the floors are /8 for IPv4 and /16 for IPv6", () => {
    expect(THREAT_INTEL_IPV4_RANGE_MIN_PREFIX_LENGTH).toBe(8);
    expect(THREAT_INTEL_IPV6_RANGE_MIN_PREFIX_LENGTH).toBe(16);
  });

  test.each([
    ["10.0.0.0/8", "range"],
    ["10.0.0.0/7", "too-broad"],
    ["0.0.0.0/0", "too-broad"],
    ["2001::/16", "range"],
    ["2000::/15", "too-broad"],
    ["::/0", "too-broad"],
    ["203.0.113.9/32", "address"],
    ["2001:db8::9/128", "address"],
  ])("%s is read as %s", (text: string, kind: string) => {
    const reading: IndicatorRangeReading | null = readIndicatorRange(text);

    expect(reading?.kind).toBe(kind);
  });

  test("a list counts a range too broad to match apart from what it cannot read", () => {
    const parsed: IndicatorListParseResult = parseList([
      "0.0.0.0/0",
      "224.0.0.0/3",
      "::/0",
      "hello",
      "198.51.100.0/24",
    ]);

    expect(parsed.broadRanges).toBe(3);
    expect(parsed.unsupported).toBe(1);
    expect(parsed.ranges).toBe(1);
    expect(parsed.values).toEqual([{ type: IPV4, value: "198.51.100.0/24" }]);
  });

  test("an address is not read as a range at all", () => {
    expect(readIndicatorRange("198.51.100.7")).toBeNull();
    expect(readIndicatorRange("evil.example")).toBeNull();
    expect(readIndicatorRange("")).toBeNull();
  });
});

describe("a stored indicator's range", () => {
  test.each([
    [IPV4, "198.51.100.0/24", 24],
    [IPV6, "2001:db8::/32", 32],
    // A range kept as written before it was written the one way still reads.
    [IPV4, "198.51.100.77/24", 24],
  ])(
    "%s %s is a range of /%s",
    (type: string, value: string, length: number) => {
      const block: NetworkAddressBlock | null = readIndicatorRangeBlock({
        indicatorType: type,
        indicatorValue: value,
      });

      expect(block?.prefixLength).toBe(length);
      expect(
        isIndicatorRange({ indicatorType: type, indicatorValue: value }),
      ).toBe(true);
    },
  );

  test.each([
    [IPV4, "198.51.100.7", "one address"],
    [IPV4, "203.0.113.9/32", "a range of one address"],
    [IPV4, "0.0.0.0/0", "a range too broad to match"],
    [ThreatIntelIndicatorType.Url, "http://evil.example/24", "a URL"],
    [ThreatIntelIndicatorType.DomainName, "198.51.100.0/24", "another type"],
  ])("%s %s is no range (%s)", (type: string, value: string) => {
    expect(
      readIndicatorRangeBlock({ indicatorType: type, indicatorValue: value }),
    ).toBeNull();
  });
});

describe("the ranges an address is looked up by", () => {
  test("each length's range holding the address, written as ranges are kept", () => {
    expect(
      getIndicatorRangeCandidates("198.51.100.77", { 4: [24, 16, 8], 6: [64] }),
    ).toEqual(["198.51.100.0/24", "198.51.0.0/16", "198.0.0.0/8"]);
    expect(
      getIndicatorRangeCandidates("2001:DB8:ABCD:12::5", {
        4: [24],
        6: [64, 48, 32],
      }),
    ).toEqual(["2001:db8:abcd:12::/64", "2001:db8:abcd::/48", "2001:db8::/32"]);
  });

  test("the candidates are the ranges' own text: a stored range is found by every address in it", () => {
    for (const [range, inside] of [
      ["198.51.100.0/24", ["198.51.100.0", "198.51.100.255", "198.51.100.9"]],
      [
        "2001:db8:abcd::/48",
        [
          "2001:db8:abcd::",
          "2001:db8:abcd:ffff:ffff:ffff:ffff:ffff",
          "2001:0DB8:ABCD:0000::1",
        ],
      ],
    ] as Array<[string, Array<string>]>) {
      const block: NetworkAddressBlock = NetworkAddressBlockUtil.parse(range)!;

      for (const address of inside) {
        expect(
          getIndicatorRangeCandidates(address, {
            4: [block.family === 4 ? block.prefixLength : 24],
            6: [block.family === 6 ? block.prefixLength : 64],
          }),
        ).toEqual([range]);
      }
    }
  });

  test("an address just outside a range finds another range", () => {
    expect(
      getIndicatorRangeCandidates("198.51.99.255", { 4: [24], 6: [] }),
    ).toEqual(["198.51.99.0/24"]);
    expect(
      getIndicatorRangeCandidates("198.51.101.0", { 4: [24], 6: [] }),
    ).toEqual(["198.51.101.0/24"]);
  });

  test("an IPv4 address written as IPv6 is looked up as the IPv4 address it maps", () => {
    expect(
      getIndicatorRangeCandidates("::ffff:198.51.100.9", { 4: [24], 6: [64] }),
    ).toEqual(["198.51.100.0/24"]);
  });

  test("lengths a feed may not name, and a full address, are not looked up", () => {
    expect(
      getIndicatorRangeCandidates("198.51.100.77", {
        4: [0, 7, 8, 32, 33, 24, 24],
        6: [],
      }),
    ).toEqual(["198.0.0.0/8", "198.51.100.0/24"]);
    expect(
      getIndicatorRangeCandidates("2001:db8::1", { 4: [], 6: [15, 16, 128] }),
    ).toEqual(["2001::/16"]);
  });

  test("what is not one address is looked up by no range", () => {
    for (const value of [
      "evil.example",
      "198.51.100.0/24",
      "fe80::1%eth0",
      "",
      "198.051.100.7",
    ]) {
      expect(getIndicatorRangeCandidates(value, { 4: [24], 6: [64] })).toEqual(
        [],
      );
    }
  });

  test("a large batch of addresses is looked up in time growing with it", () => {
    const random: SeededRandom = seededRandom(11518);
    const addresses: Array<string> = [];

    for (let index: number = 0; index < 20000; index++) {
      addresses.push(
        index % 2 === 0
          ? `${random(224)}.${random(256)}.${random(256)}.${random(256)}`
          : `2001:db8:${random(65536).toString(16)}:${random(65536).toString(16)}::${random(65536).toString(16)}`,
      );
    }

    const lengths: { 4: Array<number>; 6: Array<number> } = {
      4: [24, 20, 16, 8],
      6: [64, 48, 32],
    };

    const looked: FastestRun<number> = fastestRun({
      run: (): number => {
        let candidates: number = 0;

        for (const address of addresses) {
          candidates += getIndicatorRangeCandidates(address, lengths).length;
        }

        return candidates;
      },
      limitInMs: 2000,
    });

    // Every address has one range of each of its family's lengths.
    expect(looked.result).toBe(10000 * 4 + 10000 * 3);
    expect(looked.inMs).toBeLessThan(2000);
  });
});

describe("which of several indicators an address is said to match", () => {
  const range16: {
    confidence: number;
    indicatorType: string;
    indicatorValue: string;
  } = {
    confidence: 80,
    indicatorType: IPV4,
    indicatorValue: "10.20.0.0/16",
  };
  const range8: {
    confidence: number;
    indicatorType: string;
    indicatorValue: string;
  } = {
    confidence: 80,
    indicatorType: IPV4,
    indicatorValue: "10.0.0.0/8",
  };
  const address: {
    confidence: number;
    indicatorType: string;
    indicatorValue: string;
  } = {
    confidence: 80,
    indicatorType: IPV4,
    indicatorValue: "10.20.1.1",
  };

  test("the more confident, whatever its width", () => {
    expect(isBetterIndicatorMatch({ ...range8, confidence: 90 }, address)).toBe(
      true,
    );
    expect(isBetterIndicatorMatch(address, { ...range8, confidence: 90 })).toBe(
      false,
    );
  });

  test("of two as confident, the narrower: the address itself before a range", () => {
    expect(isBetterIndicatorMatch(range16, range8)).toBe(true);
    expect(isBetterIndicatorMatch(range8, range16)).toBe(false);
    expect(isBetterIndicatorMatch(address, range16)).toBe(true);
    expect(isBetterIndicatorMatch(range16, address)).toBe(false);
    expect(isBetterIndicatorMatch(range16, range16)).toBe(false);
  });

  test("a value that is no range is as narrow as can be", () => {
    expect(getIndicatorSpecificity(address)).toBe(Number.MAX_SAFE_INTEGER);
    expect(getIndicatorSpecificity(range16)).toBe(16);
    expect(
      getIndicatorSpecificity({
        indicatorType: ThreatIntelIndicatorType.DomainName,
        indicatorValue: "evil.example",
      }),
    ).toBe(Number.MAX_SAFE_INTEGER);
  });
});

describe("the subnets that hold an address", () => {
  test("a length given twice, or one the family has not, is left out", () => {
    expect(
      NetworkAddressBlockUtil.subnetsHolding("192.0.2.130", {
        4: [25, 25, 33, -1, 1.5, 32],
        6: [64],
      }).map((block: NetworkAddressBlock): string => {
        return block.text;
      }),
    ).toEqual(["192.0.2.128/25", "192.0.2.130"]);
  });

  test("none for what is not one address", () => {
    expect(
      NetworkAddressBlockUtil.subnetsHolding("192.0.2.0/24", {
        4: [24],
        6: [64],
      }),
    ).toEqual([]);
    expect(
      NetworkAddressBlockUtil.subnetsHolding(undefined, { 4: [24], 6: [64] }),
    ).toEqual([]);
  });
});
