import {
  THREAT_INTEL_IPV4_RANGE_MIN_PREFIX_LENGTH,
  THREAT_INTEL_IPV6_RANGE_MIN_PREFIX_LENGTH,
  ThreatIntelIndicatorType,
} from "../../../Types/SecurityEvent/ThreatIntelConstants";
import NetworkAddressBlockUtil, {
  NetworkAddressBlock,
} from "../../NetworkTraffic/NetworkAddressBlock";

/*
 * AN ADDRESS RANGE AS A THREAT INTEL INDICATOR (#11518).
 *
 * A feed may name a range of addresses - a list's "198.51.100.0/24", a
 * TAXII collection's [ipv4-addr:value ISSUBSET '198.51.100.0/24'], a
 * CrowdSec decision of scope Range - and every address inside it matches
 * the indicator. It is kept as one indicator, of type ipv4-addr or
 * ipv6-addr as STIX types a range, its value the range written the one
 * way blocks are (NetworkAddressBlock: the first address and the length,
 * IPv6 compressed and in lower case), so two spellings of one range are
 * one indicator, and the lookups below find it by that text.
 *
 * HOW A RANGE'S CONFIDENCE AND EXPIRY APPLY TO THE ADDRESSES IN IT. Each
 * address in the range is the range's indicator for as long as the range
 * is: it matches with the range's confidence, from the range's valid_from
 * to its valid_until, and stops the moment the range is revoked or
 * dropped. A narrower indicator says nothing about the wider one: an
 * address also listed alone, or in a narrower range, is a match of each.
 * Where one indicator has to be chosen for an address - the tag an event
 * is stamped with as it arrives - it is the most confident one, and of
 * two as confident the narrower: the address itself before any range, a
 * /24 before the /16 around it (isBetterIndicatorMatch).
 *
 * A range wider than THREAT_INTEL_IPV4_RANGE_MIN_PREFIX_LENGTH (IPv4) or
 * THREAT_INTEL_IPV6_RANGE_MIN_PREFIX_LENGTH (IPv6) is too broad: it is
 * read as such, skipped and counted, and never matched.
 *
 * Pure and isomorphic, so the list and STIX parsers, the server's lookups
 * and the dashboard share it.
 */

export interface IndicatorRangeReading {
  /*
   * "range": a subnet. "address": a range of one address ("203.0.113.9/32"),
   * which is that address. "too-broad": a subnet wider than a feed's
   * indicator may be.
   */
  kind: "range" | "address" | "too-broad";
  type: ThreatIntelIndicatorType;
  // As it is kept: "198.51.100.0/24", or the address of a range of one.
  value: string;
  block: NetworkAddressBlock;
}

// Each family's prefix lengths, the ones a project's or a feed's ranges hold.
export type IndicatorRangePrefixLengths = Record<4 | 6, Array<number>>;

export function emptyIndicatorRangePrefixLengths(): IndicatorRangePrefixLengths {
  return { 4: [], 6: [] };
}

export function hasIndicatorRangePrefixLengths(
  lengths: IndicatorRangePrefixLengths,
): boolean {
  return lengths[4].length > 0 || lengths[6].length > 0;
}

// The narrowest range of each family a feed's indicator may name.
export function getIndicatorRangeMinPrefixLength(family: 4 | 6): number {
  return family === 4
    ? THREAT_INTEL_IPV4_RANGE_MIN_PREFIX_LENGTH
    : THREAT_INTEL_IPV6_RANGE_MIN_PREFIX_LENGTH;
}

function indicatorTypeOf(family: 4 | 6): ThreatIntelIndicatorType {
  return family === 4
    ? ThreatIntelIndicatorType.Ipv4Address
    : ThreatIntelIndicatorType.Ipv6Address;
}

/*
 * An address range written as "address/length", as a feed's indicator, or
 * null when the text is no range: not an address with a length the family
 * has, or with more than one.
 */
export function readIndicatorRange(text: string): IndicatorRangeReading | null {
  const trimmed: string = (text || "").trim();

  if (!trimmed.includes("/")) {
    return null;
  }

  const block: NetworkAddressBlock | null =
    NetworkAddressBlockUtil.parse(trimmed);

  if (!block) {
    return null;
  }

  const type: ThreatIntelIndicatorType = indicatorTypeOf(block.family);

  if (NetworkAddressBlockUtil.isSingleAddress(block)) {
    return { kind: "address", type, value: block.text, block };
  }

  if (block.prefixLength < getIndicatorRangeMinPrefixLength(block.family)) {
    return { kind: "too-broad", type, value: block.text, block };
  }

  return { kind: "range", type, value: block.text, block };
}

/*
 * The range a stored indicator names, or null for an indicator of one
 * value: an address type, its value a subnet no wider than a feed's
 * indicator may be.
 */
export function readIndicatorRangeBlock(indicator: {
  indicatorType: string;
  indicatorValue: string;
}): NetworkAddressBlock | null {
  if (
    indicator.indicatorType !== ThreatIntelIndicatorType.Ipv4Address &&
    indicator.indicatorType !== ThreatIntelIndicatorType.Ipv6Address
  ) {
    return null;
  }

  const reading: IndicatorRangeReading | null = readIndicatorRange(
    indicator.indicatorValue,
  );

  return reading && reading.kind === "range" ? reading.block : null;
}

export function isIndicatorRange(indicator: {
  indicatorType: string;
  indicatorValue: string;
}): boolean {
  return readIndicatorRangeBlock(indicator) !== null;
}

/*
 * The text of each range, of these lengths, an address is in: what the
 * address is looked up by among ranges kept by their text. Lengths a feed
 * may not name are left out; none for what is not one address.
 */
export function getIndicatorRangeCandidates(
  address: string,
  prefixLengths: IndicatorRangePrefixLengths,
): Array<string> {
  const allowed: Record<4 | 6, Array<number>> = {
    4: prefixLengths[4].filter((length: number): boolean => {
      return length >= THREAT_INTEL_IPV4_RANGE_MIN_PREFIX_LENGTH && length < 32;
    }),
    6: prefixLengths[6].filter((length: number): boolean => {
      return (
        length >= THREAT_INTEL_IPV6_RANGE_MIN_PREFIX_LENGTH && length < 128
      );
    }),
  };

  return NetworkAddressBlockUtil.subnetsHolding(address, allowed).map(
    (block: NetworkAddressBlock): string => {
      return block.text;
    },
  );
}

/*
 * How narrowly an indicator names what it matches: a range by its length,
 * one value (an address, a domain, a hash) by more than any range has.
 */
export function getIndicatorSpecificity(indicator: {
  indicatorType: string;
  indicatorValue: string;
}): number {
  const block: NetworkAddressBlock | null = readIndicatorRangeBlock(indicator);

  return block ? block.prefixLength : Number.MAX_SAFE_INTEGER;
}

/*
 * Of two indicators one value matches, whether `candidate` is the one it
 * is said to match rather than `current`: the more confident, and of two
 * as confident the narrower (the value itself before a range that holds
 * it, a /24 before the /16 around it).
 */
export function isBetterIndicatorMatch(
  candidate: {
    confidence: number;
    indicatorType: string;
    indicatorValue: string;
  },
  current: {
    confidence: number;
    indicatorType: string;
    indicatorValue: string;
  },
): boolean {
  if (candidate.confidence !== current.confidence) {
    return candidate.confidence > current.confidence;
  }

  return getIndicatorSpecificity(candidate) > getIndicatorSpecificity(current);
}
