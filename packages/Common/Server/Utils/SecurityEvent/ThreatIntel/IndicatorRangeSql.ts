import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import { NetworkAddressBlock } from "../../../../Utils/NetworkTraffic/NetworkAddressBlock";
import { SQL, Statement } from "../../AnalyticsDatabase/Statement";

/*
 * WHETHER AN EVENT'S ADDRESS IS INSIDE A THREAT INTEL RANGE, AS SQL (#11518).
 *
 * The one reading of an address the matcher, the events a match keeps and
 * a case's What matched share, the same as NetworkAddressBlock's: an
 * address of family 4 is an IPv4 address, written as one or as the IPv6
 * address that maps it (::ffff:198.51.100.9, what a dual-stack server
 * writes for an IPv4 client), and an address of family 6 is any other IPv6
 * address. ClickHouse's own isIPAddressInRange takes the mapped spelling
 * for an IPv6 address, outside every IPv4 range, so it is not used.
 *
 * Every address is compared in IPv6's 128 bits: toIPv6OrDefault reads an
 * IPv4 address as the IPv6 address that maps it, so an IPv4 range of
 * length n is the mapped range of length 96 + n, and IPv6CIDRToRange's
 * first address is the range's network either way. An address and a range
 * are of one family or never match: 2001:db8::/32 holds no IPv4 address,
 * and ::/16 holds none of the mapped ones.
 *
 * The expressions below are written around names the callers own - a
 * column, an ARRAY JOIN alias or a lambda's parameter - never around a
 * value; values (a range's text, its network) are bound as parameters.
 */

// The lambda parameters this file names: no column of the events is called so.
export const RANGE_OBSERVABLE_PARAMETER: string = "__range_observable";
export const RANGE_PREFIX_PARAMETER: string = "__range_prefix";
const RANGE_TEXT_PARAMETER: string = "__range_text";
const RANGE_NETWORK_PARAMETER: string = "__range_network";
const RANGE_FAMILY_PARAMETER: string = "__range_family";
const RANGE_LENGTH_PARAMETER: string = "__range_length";

// The first IPv6 address of the mapped range, ::ffff:0:0/96.
const MAPPED_NETWORK_SQL: string = "toIPv6('::ffff:0.0.0.0')";

// The family of an address: 4, 6, or 0 for text that is not one address.
export function addressFamilySql(address: string): string {
  return `multiIf((isIPv4String(${address}) OR isIPv6String(${address})) AND IPv6CIDRToRange(toIPv6OrDefault(${address}), 96).1 = ${MAPPED_NETWORK_SQL}, 4, isIPv6String(${address}), 6, 0)`;
}

/*
 * One observable written the way indicators are stored (#11733): an
 * IPv4-mapped IPv6 address as its IPv4 address, any other IPv6 address in
 * RFC 5952 form, and anything else trimmed/lowercased via lowerUTF8.
 */
export function canonicalObservableSql(observable: string): string {
  return `multiIf(isIPv6String(${observable}) AND IPv6CIDRToRange(toIPv6OrDefault(${observable}), 96).1 = ${MAPPED_NETWORK_SQL}, substring(IPv6NumToString(toIPv6OrDefault(${observable})), 8), isIPv6String(${observable}), IPv6NumToString(toIPv6OrDefault(${observable})), lowerUTF8(${observable}))`;
}

/*
 * The first address of the range of a family and length that holds an
 * address, in IPv6's 128 bits: how an address and a range are told to be
 * the same range.
 */
export function rangeNetworkSql(
  address: string,
  family: string,
  length: string,
): string {
  return `IPv6CIDRToRange(toIPv6OrDefault(${address}), toUInt8(if(${family} = 4, 96 + ${length}, ${length}))).1`;
}

/*
 * A stored range indicator's own family, length and network, from its
 * value ("198.51.100.0/24"): how the matcher's join side reads each range.
 */
export function storedRangeFamilySql(value: string): string {
  return `if(position(splitByChar('/', ${value})[1], ':') = 0, 4, 6)`;
}

export function storedRangeLengthSql(value: string): string {
  return `toUInt8OrZero(splitByChar('/', ${value})[2])`;
}

export function storedRangeAddressSql(value: string): string {
  return `splitByChar('/', ${value})[1]`;
}

// The first address of a range, as text the database reads: "198.51.100.0", "2001:db8::".
export function getRangeNetworkText(block: NetworkAddressBlock): string {
  const slash: number = block.text.indexOf("/");

  return slash === -1 ? block.text : block.text.slice(0, slash);
}

/*
 * The text of the first of these ranges that holds an address, '' for
 * none: how the events a match keeps are each filed under their range.
 */
export function buildFirstRangeHoldingSql(
  address: string,
  ranges: ReadonlyArray<NetworkAddressBlock>,
): Statement {
  const statement: Statement = new Statement([
    `arrayFirst((${RANGE_TEXT_PARAMETER}, ${RANGE_NETWORK_PARAMETER}, ${RANGE_FAMILY_PARAMETER}, ${RANGE_LENGTH_PARAMETER}) -> ${RANGE_FAMILY_PARAMETER} = ${addressFamilySql(
      address,
    )} AND ${rangeNetworkSql(
      address,
      RANGE_FAMILY_PARAMETER,
      RANGE_LENGTH_PARAMETER,
    )} = ${rangeNetworkSql(
      RANGE_NETWORK_PARAMETER,
      RANGE_FAMILY_PARAMETER,
      RANGE_LENGTH_PARAMETER,
    )}, `,
  ]);

  // A feed's ranges are indicators, which no record ClickHouse keeps may hold (#11623).
  statement.append(
    SQL`${{
      type: TableColumnType.ArrayText,
      value: ranges.map((range: NetworkAddressBlock): string => {
        return range.text;
      }),
      keepOutOfPlan: true,
    }}, ${{
      type: TableColumnType.ArrayText,
      value: ranges.map(getRangeNetworkText),
      keepOutOfPlan: true,
    }}, ${{
      type: TableColumnType.ArrayNumber,
      value: ranges.map((range: NetworkAddressBlock): number => {
        return range.family;
      }),
    }}, ${{
      type: TableColumnType.ArrayNumber,
      value: ranges.map((range: NetworkAddressBlock): number => {
        return range.prefixLength;
      }),
    }})`,
  );

  return statement;
}

/*
 * Whether any element of an array of text holds an address inside the
 * range: what a case's What matched reads a range's events by.
 */
export function buildArrayHoldsAddressInRangeSql(
  array: string,
  range: NetworkAddressBlock,
): Statement {
  // The range's length in IPv6's 128 bits: a number of the code's own.
  const length: string = String(
    range.family === 4 ? 96 + range.prefixLength : range.prefixLength,
  );

  const statement: Statement = new Statement([
    `arrayExists(${RANGE_OBSERVABLE_PARAMETER} -> ${addressFamilySql(
      RANGE_OBSERVABLE_PARAMETER,
    )} = ${String(range.family)} AND IPv6CIDRToRange(toIPv6OrDefault(${RANGE_OBSERVABLE_PARAMETER}), ${length}).1 = IPv6CIDRToRange(toIPv6OrDefault(`,
  ]);

  statement.append(
    SQL`${{
      type: TableColumnType.Text,
      value: getRangeNetworkText(range),
      // An indicator, which no record ClickHouse keeps may hold (#11623).
      keepOutOfPlan: true,
    }}`,
  );
  statement.append(`), ${length}).1, ${array})`);

  return statement;
}
