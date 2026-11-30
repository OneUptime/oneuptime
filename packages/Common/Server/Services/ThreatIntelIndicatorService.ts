import ClickhouseDatabase from "../Infrastructure/ClickhouseDatabase";
import InMemoryTTLCache from "../Infrastructure/InMemoryTTLCache";
import AnalyticsDatabaseService, {
  DbJSONResponse,
  Results,
} from "./AnalyticsDatabaseService";
import ThreatIntelIndicator from "../../Models/AnalyticsModels/ThreatIntelIndicator";
import AnalyticsTableName from "../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../Types/AnalyticsDatabase/TableColumnType";
import Includes from "../../Types/BaseDatabase/Includes";
import ObjectID from "../../Types/ObjectID";
import { JSONObject } from "../../Types/JSON";
import { ThreatIntelIndicatorType } from "../../Types/SecurityEvent/ThreatIntelConstants";
import NetworkAddressBlockUtil from "../../Utils/NetworkTraffic/NetworkAddressBlock";
import {
  IndicatorRangePrefixLengths,
  emptyIndicatorRangePrefixLengths,
  getIndicatorRangeCandidates,
  getIndicatorRangeMinPrefixLength,
  hasIndicatorRangePrefixLengths,
  isBetterIndicatorMatch,
} from "../../Utils/SecurityEvent/ThreatIntel/IndicatorRange";
import { SQL, Statement } from "../Utils/AnalyticsDatabase/Statement";
import { getQuerySettings } from "../Utils/AnalyticsDatabase/QuerySettingsHelper";
import {
  RANGE_OBSERVABLE_PARAMETER,
  RANGE_PREFIX_PARAMETER,
  addressFamilySql,
  canonicalObservableSql,
  rangeNetworkSql,
  storedRangeAddressSql,
  storedRangeFamilySql,
  storedRangeLengthSql,
} from "../Utils/SecurityEvent/ThreatIntel/IndicatorRangeSql";

/*
 * The current state of one indicator value, resolved version-aware.
 *
 * The table is ReplacingMergeTree keyed (projectId, feedId,
 * indicatorValue, stixId) and merges are asynchronous, so every "current
 * state" read here resolves versions with argMax(column, version) grouped
 * by the FULL identity — never coarser. Two distinct STIX objects can
 * carry the same value (the standard replace-then-revoke workflow), and a
 * coarser group would let the latest-modified object's revocation or
 * expiry mask another object's still-active claim. So: resolve per
 * identity, apply the active predicate per identity, and only then
 * collapse to one row per value, keeping the value alive while ANY of its
 * identities is active.
 *
 * No alias in these statements spells a column that its own SELECT reads
 * (issue #5157). ClickHouse resolves a name to a SELECT alias before a
 * column of the same name - under its current analyzer and the older one
 * alike - so `max(confidence) AS confidence` beside
 * `argMax(stixId, confidence)` turned the second into an aggregate inside
 * an aggregate, and every match, enrichment and poll query failed with
 * ILLEGAL_AGGREGATION. Each level below names what it computes
 * (feedNameLatest, confidenceLatest, identityStixId, ...), and only the
 * level that answers the caller takes the plain names the rows are read by.
 * ThreatIntelIndicatorService.test.ts holds these statements to that rule,
 * and ClickhouseAliasShadowGuard holds every query in the code clear of the
 * failure.
 */
export interface ActiveIndicator {
  indicatorValue: string;
  /*
   * The value looked up that the indicator answers for: the indicator's own
   * value, or - for a range (#11518) - the address looked up inside it, one
   * row for each. Left out, it is the indicator's value
   * (getIndicatorMatchedValue).
   */
  matchedValue?: string | undefined;
  feedId: string;
  feedName: string;
  stixId: string;
  indicatorType: string;
  indicatorName: string;
  confidence: number;
}

export interface IndicatorMatchGroup {
  indicatorValue: string;
  stixId: string;
  indicatorType: string;
  indicatorName: string;
  confidence: number;
  matchCount: number;
  sampleMessage: string;
  sampleObservables: Array<string>;
  /*
   * For a range (#11518): the addresses inside it the events named, as they
   * wrote them, at most RANGE_ADDRESSES_PER_MATCH. Empty or left out for an
   * indicator of one value.
   */
  rangeAddresses?: Array<string> | undefined;
}

// The addresses a range's match keeps of those its events named.
export const RANGE_ADDRESSES_PER_MATCH: number = 20;

/*
 * The candidate ranges one lookup query asks for: each a parameter's element,
 * so a lookup stays well inside ClickHouse's 128 KiB a parameter.
 */
export const RANGE_CANDIDATES_PER_LOOKUP: number = 1000;

/*
 * The most one lookup's values may take, written as the list they travel
 * in. They travel in the request's URL, kept out of ClickHouse's records
 * (#11623): hex encoded, twice their size, in pieces of at most 100 KiB
 * (Statement). ClickHouse refuses a URL over 1 MiB (http_max_uri_size),
 * and refused any one parameter over 128 KiB ("Field value too long")
 * before the values went in pieces: 5,000 host names of a batch of events,
 * ThreatIntelEnricher's chunk, failed the whole lookup, and no event of the
 * batch was tagged. 64 KiB of values is 128 KiB of the URL, far inside.
 */
export const LOOKUP_VALUES_MAX_BYTES: number = 64 * 1024;

// What a parameter escapes in a value, each taking one more byte.
const ESCAPED_IN_PARAMETER_PATTERN: RegExp = /['\\]/g;

// A lookup's list, before any value: its brackets.
const EMPTY_LOOKUP_BYTES: number = 2;

/*
 * Values cut into lookups of at most `maxBytes` each, in their order, as
 * the list is written: in brackets, each value quoted, its quotes and
 * backslashes escaped, and separated. A value longer than that alone is a
 * lookup of its own.
 */
export function chunkLookupValues(
  values: Array<string>,
  maxBytes: number = LOOKUP_VALUES_MAX_BYTES,
): Array<Array<string>> {
  const chunks: Array<Array<string>> = [];
  let chunk: Array<string> = [];
  let bytes: number = EMPTY_LOOKUP_BYTES;

  for (const value of values) {
    const size: number =
      Buffer.byteLength(value, "utf8") +
      (value.match(ESCAPED_IN_PARAMETER_PATTERN)?.length || 0) +
      3;

    if (chunk.length > 0 && bytes + size > maxBytes) {
      chunks.push(chunk);
      chunk = [];
      bytes = EMPTY_LOOKUP_BYTES;
    }

    chunk.push(value);
    bytes += size;
  }

  if (chunk.length > 0) {
    chunks.push(chunk);
  }

  return chunks;
}

// How long a project's range lengths are remembered between lookups.
export const RANGE_PREFIX_LENGTHS_CACHE_TTL_IN_MS: number = 60 * 1000;

// The value an active indicator answers for: what was looked up.
export function getIndicatorMatchedValue(indicator: ActiveIndicator): string {
  return indicator.matchedValue ?? indicator.indicatorValue;
}

/*
 * One indicator for each value looked up: of the ones that answer for it,
 * the most confident, and of two as confident the narrower - the value
 * itself before a range that holds it (IndicatorRange's isBetterIndicatorMatch).
 */
export function getBestIndicatorByMatchedValue(
  indicators: ReadonlyArray<ActiveIndicator>,
): Map<string, ActiveIndicator> {
  const best: Map<string, ActiveIndicator> = new Map<string, ActiveIndicator>();

  for (const indicator of indicators) {
    const value: string = getIndicatorMatchedValue(indicator);
    const known: ActiveIndicator | undefined = best.get(value);

    if (!known || isBetterIndicatorMatch(indicator, known)) {
      best.set(value, indicator);
    }
  }

  return best;
}

/*
 * The exact matches and the range matches of one check, as one list: a
 * value both name - an event that named a range's text, and another an
 * address inside it - counted once with both counts, the busiest first.
 */
export function mergeIndicatorMatchGroups(
  exact: ReadonlyArray<IndicatorMatchGroup>,
  ranges: ReadonlyArray<IndicatorMatchGroup>,
  maxGroups: number,
): Array<IndicatorMatchGroup> {
  const merged: Map<string, IndicatorMatchGroup> = new Map<
    string,
    IndicatorMatchGroup
  >();

  for (const group of [...exact, ...ranges]) {
    const known: IndicatorMatchGroup | undefined = merged.get(
      group.indicatorValue,
    );

    if (!known) {
      merged.set(group.indicatorValue, {
        ...group,
        sampleObservables: [...group.sampleObservables],
        ...(group.rangeAddresses
          ? { rangeAddresses: [...group.rangeAddresses] }
          : {}),
      });
      continue;
    }

    known.matchCount += group.matchCount;
    known.sampleMessage = known.sampleMessage || group.sampleMessage;
    known.sampleObservables = Array.from(
      new Set<string>([...known.sampleObservables, ...group.sampleObservables]),
    );

    if (known.rangeAddresses || group.rangeAddresses) {
      known.rangeAddresses = Array.from(
        new Set<string>([
          ...(known.rangeAddresses || []),
          ...(group.rangeAddresses || []),
        ]),
      ).slice(0, RANGE_ADDRESSES_PER_MATCH);
    }
  }

  return Array.from(merged.values())
    .sort((a: IndicatorMatchGroup, b: IndicatorMatchGroup): number => {
      return b.matchCount - a.matchCount;
    })
    .slice(0, Math.max(0, maxGroups));
}

// A row of a match query, as the group it is.
function readMatchGroupRow(row: JSONObject): IndicatorMatchGroup {
  const readTexts: (value: unknown) => Array<string> = (
    value: unknown,
  ): Array<string> => {
    return Array.isArray(value)
      ? (value as Array<unknown>).map((item: unknown): string => {
          return String(item);
        })
      : [];
  };

  return {
    indicatorValue: String(row["indicatorValue"] ?? ""),
    stixId: String(row["stixId"] ?? ""),
    indicatorType: String(row["indicatorType"] ?? ""),
    indicatorName: String(row["indicatorName"] ?? ""),
    confidence: Number(row["confidence"] || 0),
    matchCount: Number(row["matchCount"] || 0),
    sampleMessage: String(row["sampleMessage"] ?? ""),
    sampleObservables: readTexts(row["sampleObservables"]),
    // Only a range's match reads which of its addresses the events named.
    ...(row["rangeAddresses"] !== undefined
      ? { rangeAddresses: readTexts(row["rangeAddresses"]) }
      : {}),
  };
}

export interface FindIndicatorMatchesData {
  projectId: ObjectID;
  feedId: ObjectID;
  startTime: Date;
  endTime: Date;
  maxGroups: number;
}

/*
 * The latest stored version of one (stixId, indicatorValue) identity in a
 * feed — what the poller reads before ingesting a page, to retract values
 * an updated pattern dropped and to keep retention monotonic per object.
 */
export interface StoredIndicatorVersion {
  stixId: string;
  indicatorValue: string;
  indicatorType: string;
  indicatorName: string;
  confidence: number;
  version: number;
  validFrom: string;
  validUntil: string;
  retentionDate: string;
  // Whether the latest version revoked it: a CrowdSec feed lets go only what it holds (#11521).
  revoked: boolean;
}

/*
 * The active-indicator predicate, applied over the argMax-resolved latest
 * version of one full identity: not revoked, and `now` inside the
 * validity window. TTL (retentionDate) is garbage collection only and
 * never part of this predicate.
 */
function appendActiveHavingClause(statement: Statement, now: Date): void {
  statement.append(
    SQL` HAVING revokedLatest = false AND validFromLatest <= ${{
      type: TableColumnType.DateTime64,
      value: now,
    }} AND validUntilLatest > ${{
      type: TableColumnType.DateTime64,
      value: now,
    }}`,
  );
}

export class ThreatIntelIndicatorService extends AnalyticsDatabaseService<ThreatIntelIndicator> {
  /*
   * The lengths of the ranges each project's feeds hold, as the lookups
   * last read them (findRangePrefixLengths): a lookup of addresses asks
   * for the ranges of those lengths alone. Remembered for a minute, and
   * forgotten by the poller once it writes a project's indicators.
   */
  private rangePrefixLengthsCache: InMemoryTTLCache<IndicatorRangePrefixLengths> =
    new InMemoryTTLCache<IndicatorRangePrefixLengths>();

  public constructor(clickhouseDatabase?: ClickhouseDatabase | undefined) {
    super({ modelType: ThreatIntelIndicator, database: clickhouseDatabase });
  }

  // The poller wrote the project's indicators: its next lookup reads the lengths again.
  public forgetRangePrefixLengths(projectId: ObjectID): void {
    this.rangePrefixLengthsCache.delete(projectId.toString());
  }

  // Test seam.
  public clearRangePrefixLengthsCache(): void {
    this.rangePrefixLengthsCache.clear();
  }

  /*
   * Cheap existence probe for the ingest-time enricher's short-circuit:
   * does this project have ANY indicator rows at all? Deliberately not
   * version- or validity-aware — a false positive costs one lookup query,
   * a scan for exactness would cost more than it saves.
   */
  public async hasIndicatorsForProject(projectId: ObjectID): Promise<boolean> {
    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string =
      this.database!.getDatasourceOptions().database!;

    const statement: Statement = SQL`SELECT 1 FROM `;
    statement.append(`${databaseName}.${this.model.tableName}`);
    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: projectId,
      }} LIMIT 1`,
    );
    statement.append(getQuerySettings({ maxExecutionTimeInSeconds: 10 }));

    const result: Results = await this.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();

    return (response.data || []).length > 0;
  }

  /*
   * The shared inner resolution: latest version per FULL identity
   * (feedId, indicatorValue, stixId), active predicate applied per
   * identity. Callers wrap this in a collapse to one row per value, which
   * reads identityStixId and the *Latest columns - none of them a column
   * of the table, so no alias here or there shadows one.
   */
  private appendPerIdentityActiveSubquery(
    statement: Statement,
    options: {
      databaseName: string;
      whereClause: Statement;
      groupByFeedId: boolean;
      now: Date;
    },
  ): void {
    statement.append(
      `SELECT
        indicatorValue,${options.groupByFeedId ? "\n        feedId," : ""}
        stixId AS identityStixId,
        argMax(feedName, version) AS feedNameLatest,
        argMax(indicatorType, version) AS indicatorTypeLatest,
        argMax(indicatorName, version) AS indicatorNameLatest,
        argMax(confidence, version) AS confidenceLatest,
        argMax(revoked, version) AS revokedLatest,
        argMax(validFrom, version) AS validFromLatest,
        argMax(validUntil, version) AS validUntilLatest
      FROM ${options.databaseName}.${this.model.tableName}`,
    );

    statement.append(options.whereClause);

    statement.append(
      ` GROUP BY ${
        options.groupByFeedId ? "feedId, " : ""
      }indicatorValue, stixId`,
    );

    appendActiveHavingClause(statement, options.now);
  }

  /*
   * Resolve which of `values` are active indicators right now, across all
   * of the project's feeds. Values must already be canonical (lowercased,
   * trimmed) — the poller stores them that way. Returns one row per
   * (feed, value); when several of a value's identities are active inside
   * one feed, the highest-confidence one represents it. The caller picks
   * a winner when one value is carried by several feeds
   * (getBestIndicatorByMatchedValue).
   *
   * An address is also an active indicator's when a range of the project's
   * feeds holds it (#11518): the range's row is returned for each address
   * it holds, with the address as its matchedValue. Ranges are kept by
   * their text, so they are looked up by the text of each range of the
   * lengths the project's ranges have that holds the address - an equality
   * on the indicator's value, as every value is - never by reading every
   * range there is.
   */
  public async findActiveIndicatorsByValues(data: {
    projectId: ObjectID;
    values: Array<string>;
    now: Date;
  }): Promise<Array<ActiveIndicator>> {
    if (data.values.length === 0) {
      return [];
    }

    const exact: Array<ActiveIndicator> =
      await this.findActiveByOwnValues(data);

    const addresses: Array<string> = data.values.filter(
      (value: string): boolean => {
        return NetworkAddressBlockUtil.readAddress(value) !== null;
      },
    );

    if (addresses.length === 0) {
      return exact;
    }

    const lengths: IndicatorRangePrefixLengths =
      await this.getProjectRangePrefixLengths(data.projectId);

    if (!hasIndicatorRangePrefixLengths(lengths)) {
      return exact;
    }

    // The ranges each address is in, of the lengths the project's ranges have.
    const addressesByRange: Map<string, Array<string>> = new Map<
      string,
      Array<string>
    >();

    for (const value of addresses) {
      for (const range of getIndicatorRangeCandidates(value, lengths)) {
        const addresses: Array<string> = addressesByRange.get(range) || [];

        if (!addresses.includes(value)) {
          addresses.push(value);
        }

        addressesByRange.set(range, addresses);
      }
    }

    if (addressesByRange.size === 0) {
      return exact;
    }

    const ranges: Array<string> = Array.from(addressesByRange.keys());
    const inRanges: Array<ActiveIndicator> = [];

    for (
      let offset: number = 0;
      offset < ranges.length;
      offset += RANGE_CANDIDATES_PER_LOOKUP
    ) {
      for (const indicator of await this.findActiveByOwnValues({
        projectId: data.projectId,
        values: ranges.slice(offset, offset + RANGE_CANDIDATES_PER_LOOKUP),
        now: data.now,
      })) {
        for (const address of addressesByRange.get(indicator.indicatorValue) ||
          []) {
          inRanges.push({ ...indicator, matchedValue: address });
        }
      }
    }

    return [...exact, ...inRanges];
  }

  /*
   * The lengths of the ranges a project's feeds hold, as findRangePrefixLengths
   * reads them, remembered for RANGE_PREFIX_LENGTHS_CACHE_TTL_IN_MS: the
   * lookups ask for them with every batch of events.
   */
  private async getProjectRangePrefixLengths(
    projectId: ObjectID,
  ): Promise<IndicatorRangePrefixLengths> {
    const key: string = projectId.toString();
    const cached: IndicatorRangePrefixLengths | undefined =
      this.rangePrefixLengthsCache.get(key);

    if (cached) {
      return cached;
    }

    const lengths: IndicatorRangePrefixLengths =
      await this.findRangePrefixLengths({ projectId });

    this.rangePrefixLengthsCache.set(
      key,
      lengths,
      RANGE_PREFIX_LENGTHS_CACHE_TTL_IN_MS,
    );

    return lengths;
  }

  /*
   * The lengths of the ranges (#11518) a project's feeds hold - one feed's,
   * given its id - by family, the widest a feed may name and narrower:
   * what an address is looked up and joined by. Read over every stored row,
   * active or not, so cheaply: a length too many costs a candidate an
   * address, never a match.
   */
  public async findRangePrefixLengths(data: {
    projectId: ObjectID;
    feedId?: ObjectID | undefined;
  }): Promise<IndicatorRangePrefixLengths> {
    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string =
      this.database!.getDatasourceOptions().database!;

    const statement: Statement = new Statement([
      `SELECT DISTINCT indicatorType AS rangeType, ${storedRangeLengthSql(
        "indicatorValue",
      )} AS rangeLength FROM ${databaseName}.${this.model.tableName}`,
    ]);

    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }}`,
    );

    if (data.feedId) {
      statement.append(
        SQL` AND feedId = ${{
          type: TableColumnType.ObjectID,
          value: data.feedId,
        }}`,
      );
    }

    statement.append(
      SQL` AND indicatorType IN ${{
        type: TableColumnType.Text,
        value: new Includes([
          ThreatIntelIndicatorType.Ipv4Address,
          ThreatIntelIndicatorType.Ipv6Address,
        ]),
      }} AND position(indicatorValue, '/') > 0 LIMIT 300`,
    );
    statement.append(getQuerySettings({ maxExecutionTimeInSeconds: 30 }));

    const result: Results = await this.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();

    const lengths: IndicatorRangePrefixLengths =
      emptyIndicatorRangePrefixLengths();

    for (const row of (response.data || []) as Array<JSONObject>) {
      const family: 4 | 6 | null =
        row["rangeType"] === ThreatIntelIndicatorType.Ipv4Address
          ? 4
          : row["rangeType"] === ThreatIntelIndicatorType.Ipv6Address
            ? 6
            : null;
      const length: number = Number(row["rangeLength"]);

      if (
        family === null ||
        !Number.isInteger(length) ||
        length < getIndicatorRangeMinPrefixLength(family) ||
        length >= (family === 4 ? 32 : 128) ||
        lengths[family].includes(length)
      ) {
        continue;
      }

      lengths[family].push(length);
    }

    lengths[4].sort((a: number, b: number): number => {
      return b - a;
    });
    lengths[6].sort((a: number, b: number): number => {
      return b - a;
    });

    return lengths;
  }

  /*
   * The active indicators whose own values are among `values`: the exact
   * lookup, in lookups ClickHouse takes (chunkLookupValues). Each answers
   * for its own values alone, so their rows are the whole answer's.
   */
  private async findActiveByOwnValues(data: {
    projectId: ObjectID;
    values: Array<string>;
    now: Date;
  }): Promise<Array<ActiveIndicator>> {
    const found: Array<ActiveIndicator> = [];

    for (const values of chunkLookupValues(data.values)) {
      found.push(
        ...(await this.findActiveByOwnValuesAtOnce({
          projectId: data.projectId,
          values,
          now: data.now,
        })),
      );
    }

    return found;
  }

  private async findActiveByOwnValuesAtOnce(data: {
    projectId: ObjectID;
    values: Array<string>;
    now: Date;
  }): Promise<Array<ActiveIndicator>> {
    if (data.values.length === 0) {
      return [];
    }

    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string =
      this.database!.getDatasourceOptions().database!;

    const statement: Statement = SQL`SELECT
      indicatorValue,
      feedId,
      argMax(feedNameLatest, confidenceLatest) AS feedName,
      argMax(identityStixId, confidenceLatest) AS stixId,
      argMax(indicatorTypeLatest, confidenceLatest) AS indicatorType,
      argMax(indicatorNameLatest, confidenceLatest) AS indicatorName,
      max(confidenceLatest) AS confidence
    FROM (`;

    /*
     * The values are an event's observables - addresses, emails, domains,
     * hashes - which no record ClickHouse keeps may hold (#11623): the list
     * is kept out of the plan, a set built from a subquery, which the
     * primary key and the bloom filter over indicatorValue prune by as by
     * the list itself.
     */
    const observables: Array<string> = data.values;

    this.appendPerIdentityActiveSubquery(statement, {
      databaseName,
      whereClause: SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND indicatorValue IN ${{
        type: TableColumnType.Text,
        value: new Includes(observables),
        keepOutOfPlan: true,
      }}`,
      groupByFeedId: true,
      now: data.now,
    });

    statement.append(`) GROUP BY feedId, indicatorValue`);
    statement.append(getQuerySettings({ maxExecutionTimeInSeconds: 30 }));

    const result: Results = await this.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();

    return (response.data || []).map((row: JSONObject): ActiveIndicator => {
      return {
        indicatorValue: String(row["indicatorValue"] ?? ""),
        feedId: String(row["feedId"] ?? ""),
        feedName: String(row["feedName"] ?? ""),
        stixId: String(row["stixId"] ?? ""),
        indicatorType: String(row["indicatorType"] ?? ""),
        indicatorName: String(row["indicatorName"] ?? ""),
        confidence: Number(row["confidence"] || 0),
      };
    });
  }

  /*
   * The matcher's join: security events in [startTime, endTime) whose
   * observables carry one of this feed's active indicator values, grouped
   * per indicator value.
   *
   * Mechanics worth naming:
   *  - lowerUTF8 on the event side because observables preserve source
   *    casing (buildObservables dedupes case-insensitively but stores the
   *    original spelling) while indicator values are stored lowercased.
   *  - GLOBAL INNER JOIN: events and indicators shard differently, so a
   *    local per-shard join would silently miss cross-shard matches on a
   *    cluster. The broadcast side is one feed's active indicators.
   *  - the join side resolves per full identity and then collapses to ONE
   *    row per value (highest confidence represents it), so matchCount is
   *    events, never events x identities.
   *  - classUid != 2004 keeps findings (Sigma's and our own) out of the
   *    match input — threat intel matches raw telemetry, not derived
   *    findings, and this is also what makes the write-back loop-free.
   *
   * A feed's address ranges (#11518) are matched beside its values, by a
   * join of their own (findRangeMatches) when the feed holds any: each
   * range is one group, of the events whose addresses are inside it. A
   * value both joins find - a range whose text an event also named - is one
   * group (mergeIndicatorMatchGroups).
   */
  public async findIndicatorMatches(
    data: FindIndicatorMatchesData,
  ): Promise<Array<IndicatorMatchGroup>> {
    const exact: Array<IndicatorMatchGroup> =
      await this.findOwnValueMatches(data);

    // Read for each check: a range of a length polled since the last one is matched at once.
    const lengths: IndicatorRangePrefixLengths =
      await this.findRangePrefixLengths({
        projectId: data.projectId,
        feedId: data.feedId,
      });

    if (!hasIndicatorRangePrefixLengths(lengths)) {
      return exact;
    }

    return mergeIndicatorMatchGroups(
      exact,
      await this.findRangeMatches({ ...data, lengths }),
      data.maxGroups,
    );
  }

  /*
   * The range join: the events in [startTime, endTime) with an address
   * inside one of this feed's active ranges, a group per range.
   *
   *  - An event's addresses are each paired with the lengths the feed's
   *    ranges have, of the address's family (IndicatorRangeSql), and joined
   *    on the family, the length and the range of that length the address
   *    is in: an equality, so a million ranges are a hash table the events
   *    are looked up in once a length, never a scan of every range for
   *    every event. One ARRAY JOIN of the pairs: the older analyzer takes
   *    no more than one.
   *  - matchCount is the events, counted once each however many of their
   *    addresses a range holds.
   *  - The join side is the feed's active ranges, resolved per identity and
   *    collapsed per value as the exact join's are, a range too broad to
   *    match left out whenever it was stored.
   */
  private async findRangeMatches(
    data: FindIndicatorMatchesData & { lengths: IndicatorRangePrefixLengths },
  ): Promise<Array<IndicatorMatchGroup>> {
    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string =
      this.database!.getDatasourceOptions().database!;

    // The code's own numbers, written into the text: (family, length) pairs.
    const pairs: string = `[${[
      ...data.lengths[4].map((length: number): string => {
        return `(4, ${String(Math.trunc(length))})`;
      }),
      ...data.lengths[6].map((length: number): string => {
        return `(6, ${String(Math.trunc(length))})`;
      }),
    ].join(", ")}]`;

    /*
     * The range's own family, length and address, from its value: written
     * out wherever they are read, so no alias of a SELECT is read by that
     * SELECT (ThreatIntelIndicatorService.test.ts holds them to it).
     */
    const rangeValue: string = "indicatorValue";
    const rangeAddress: string = storedRangeAddressSql(rangeValue);
    const rangeFamily: string = storedRangeFamilySql(rangeValue);
    const rangeLength: string = storedRangeLengthSql(rangeValue);

    const statement: Statement = new Statement([
      `SELECT
      i.indicatorValue AS indicatorValue,
      any(i.stixId) AS stixId,
      any(i.indicatorType) AS indicatorType,
      any(i.indicatorName) AS indicatorName,
      any(i.confidence) AS confidence,
      uniqExact(e._id) AS matchCount,
      any(e.message) AS sampleMessage,
      arrayDistinct(arrayFlatten(groupArray(20)(e.observables))) AS sampleObservables,
      groupUniqArray(${String(RANGE_ADDRESSES_PER_MATCH)})(rangeCandidate.1) AS rangeAddresses
    FROM ${databaseName}.${AnalyticsTableName.SecurityEvent} AS e ARRAY JOIN arrayFlatten(arrayMap(${RANGE_OBSERVABLE_PARAMETER} -> arrayMap(${RANGE_PREFIX_PARAMETER} -> tuple(${RANGE_OBSERVABLE_PARAMETER}, ${RANGE_PREFIX_PARAMETER}.1, ${RANGE_PREFIX_PARAMETER}.2), arrayFilter(${RANGE_PREFIX_PARAMETER} -> ${RANGE_PREFIX_PARAMETER}.1 = ${addressFamilySql(
      RANGE_OBSERVABLE_PARAMETER,
    )}, ${pairs})), e.observables)) AS rangeCandidate GLOBAL INNER JOIN (SELECT
        indicatorValue,
        stixId,
        indicatorType,
        indicatorName,
        confidence,
        ${rangeFamily} AS rangeFamily,
        ${rangeLength} AS rangeLength,
        ${rangeNetworkSql(rangeAddress, rangeFamily, rangeLength)} AS rangeNetwork
      FROM (SELECT
        indicatorValue,
        argMax(identityStixId, confidenceLatest) AS stixId,
        argMax(indicatorTypeLatest, confidenceLatest) AS indicatorType,
        argMax(indicatorNameLatest, confidenceLatest) AS indicatorName,
        max(confidenceLatest) AS confidence
      FROM (`,
    ]);

    this.appendPerIdentityActiveSubquery(statement, {
      databaseName,
      whereClause: SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND feedId = ${{
        type: TableColumnType.ObjectID,
        value: data.feedId,
      }} AND indicatorType IN ${{
        type: TableColumnType.Text,
        value: new Includes([
          ThreatIntelIndicatorType.Ipv4Address,
          ThreatIntelIndicatorType.Ipv6Address,
        ]),
      }} AND position(indicatorValue, '/') > 0`,
      groupByFeedId: false,
      now: data.endTime,
    });

    // Only ranges a feed may name: a stored one too broad to match never does.
    statement.append(
      `) GROUP BY indicatorValue) WHERE (${rangeFamily} = 4 AND isIPv4String(${rangeAddress}) AND ${rangeLength} >= ${String(
        getIndicatorRangeMinPrefixLength(4),
      )} AND ${rangeLength} <= 32) OR (${rangeFamily} = 6 AND isIPv6String(${rangeAddress}) AND ${rangeLength} >= ${String(
        getIndicatorRangeMinPrefixLength(6),
      )} AND ${rangeLength} <= 128)) AS i ON rangeCandidate.2 = i.rangeFamily AND rangeCandidate.3 = i.rangeLength AND ${rangeNetworkSql(
        "rangeCandidate.1",
        "rangeCandidate.2",
        "rangeCandidate.3",
      )} = i.rangeNetwork`,
    );

    statement.append(
      SQL` WHERE e.projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND e.time >= ${{
        type: TableColumnType.DateTime64,
        value: data.startTime,
      }} AND e.time < ${{
        type: TableColumnType.DateTime64,
        value: data.endTime,
      }} AND e.classUid != ${{
        type: TableColumnType.Number,
        value: 2004,
      }} GROUP BY i.indicatorValue ORDER BY matchCount DESC LIMIT ${{
        type: TableColumnType.Number,
        value: data.maxGroups,
      }}`,
    );

    statement.append(getQuerySettings({ maxExecutionTimeInSeconds: 60 }));

    const result: Results = await this.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();

    return (response.data || []).map(readMatchGroupRow);
  }

  // The exact join: events whose observables are one of the feed's values.
  private async findOwnValueMatches(
    data: FindIndicatorMatchesData,
  ): Promise<Array<IndicatorMatchGroup>> {
    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string =
      this.database!.getDatasourceOptions().database!;

    const now: Date = data.endTime;

    const statement: Statement = SQL`SELECT
      i.indicatorValue AS indicatorValue,
      any(i.stixId) AS stixId,
      any(i.indicatorType) AS indicatorType,
      any(i.indicatorName) AS indicatorName,
      any(i.confidence) AS confidence,
      count() AS matchCount,
      any(e.message) AS sampleMessage,
      arrayDistinct(arrayFlatten(groupArray(20)(e.observables))) AS sampleObservables
    FROM `;

    statement.append(
      `${databaseName}.${AnalyticsTableName.SecurityEvent} AS e ARRAY JOIN e.observables AS matchedObservable GLOBAL INNER JOIN (SELECT
        indicatorValue,
        argMax(identityStixId, confidenceLatest) AS stixId,
        argMax(indicatorTypeLatest, confidenceLatest) AS indicatorType,
        argMax(indicatorNameLatest, confidenceLatest) AS indicatorName,
        max(confidenceLatest) AS confidence
      FROM (`,
    );

    this.appendPerIdentityActiveSubquery(statement, {
      databaseName,
      whereClause: SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND feedId = ${{
        type: TableColumnType.ObjectID,
        value: data.feedId,
      }}`,
      groupByFeedId: false,
      now,
    });

    statement.append(`) GROUP BY indicatorValue`);

    statement.append(
      `) AS i ON ${canonicalObservableSql("matchedObservable")} = i.indicatorValue`,
    );

    statement.append(
      SQL` WHERE e.projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND e.time >= ${{
        type: TableColumnType.DateTime64,
        value: data.startTime,
      }} AND e.time < ${{
        type: TableColumnType.DateTime64,
        value: data.endTime,
      }} AND e.classUid != ${{
        type: TableColumnType.Number,
        value: 2004,
      }} GROUP BY i.indicatorValue ORDER BY matchCount DESC LIMIT ${{
        type: TableColumnType.Number,
        value: data.maxGroups,
      }}`,
    );

    statement.append(getQuerySettings({ maxExecutionTimeInSeconds: 60 }));

    const result: Results = await this.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();

    return (response.data || []).map(readMatchGroupRow);
  }

  /*
   * A feed's active indicators of the given types, as a subquery of their
   * values (lowercased): what a watchlist that follows the feed matches an
   * event's field against (SecurityWatchlistMatch). Resolved per identity
   * like every read here, so a revoked or expired indicator, or one an
   * update retracted, is not on the list. Read where it is used, at each
   * run of a rule, so the list is the feed's as it stands then: nothing is
   * copied, and the feed's own poll keeps it up to date.
   */
  public buildActiveValuesSubquery(data: {
    projectId: ObjectID;
    feedId: ObjectID;
    indicatorTypes: Array<string>;
    now: Date;
  }): Statement {
    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string =
      this.database!.getDatasourceOptions().database!;

    const statement: Statement = SQL`SELECT lowerUTF8(indicatorValue) FROM (`;

    this.appendPerIdentityActiveSubquery(statement, {
      databaseName,
      whereClause: SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND feedId = ${{
        type: TableColumnType.ObjectID,
        value: data.feedId,
      }}`,
      groupByFeedId: false,
      now: data.now,
    });

    statement.append(
      SQL`) WHERE indicatorTypeLatest IN ${{
        type: TableColumnType.Text,
        value: new Includes(data.indicatorTypes),
      }}`,
    );

    return statement;
  }

  /*
   * The values of one feed's identity (a list feed's single stixId) that
   * are active right now, resolved version-aware like every read here. The
   * list poller reads them before it writes a new copy of the list, to let
   * go of the values the list no longer has.
   */
  public async findActiveValuesForFeed(data: {
    projectId: ObjectID;
    feedId: ObjectID;
    stixId: string;
    now: Date;
    limit: number;
  }): Promise<Array<{ indicatorValue: string; indicatorType: string }>> {
    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string =
      this.database!.getDatasourceOptions().database!;

    const statement: Statement = SQL`SELECT
      indicatorValue,
      argMax(indicatorType, version) AS indicatorTypeLatest,
      argMax(revoked, version) AS revokedLatest,
      argMax(validFrom, version) AS validFromLatest,
      argMax(validUntil, version) AS validUntilLatest
    FROM `;

    statement.append(`${databaseName}.${this.model.tableName}`);

    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND feedId = ${{
        type: TableColumnType.ObjectID,
        value: data.feedId,
      }} AND stixId = ${{
        type: TableColumnType.Text,
        value: data.stixId,
      }} GROUP BY indicatorValue`,
    );

    appendActiveHavingClause(statement, data.now);

    statement.append(
      SQL` LIMIT ${{
        type: TableColumnType.Number,
        value: data.limit,
      }}`,
    );

    statement.append(getQuerySettings({ maxExecutionTimeInSeconds: 30 }));

    const result: Results = await this.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();

    return (response.data || []).map(
      (row: JSONObject): { indicatorValue: string; indicatorType: string } => {
        return {
          indicatorValue: String(row["indicatorValue"] ?? ""),
          indicatorType: String(row["indicatorTypeLatest"] ?? ""),
        };
      },
    );
  }

  /*
   * The poller's pre-ingest read: the latest stored version of every
   * (stixId, indicatorValue) identity for the given STIX objects in one
   * feed — revoked or not, active or not. The poller uses it to
   *  - write tombstones for values an updated pattern no longer contains
   *    (their identity would otherwise never be superseded), and
   *  - keep each object's retentionDate monotonic, so a superseding
   *    version can never be TTL-dropped out of an earlier partition than
   *    a version it masks.
   */
  public async findLatestVersionsByStixIds(data: {
    projectId: ObjectID;
    feedId: ObjectID;
    stixIds: Array<string>;
  }): Promise<Array<StoredIndicatorVersion>> {
    if (data.stixIds.length === 0) {
      return [];
    }

    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string =
      this.database!.getDatasourceOptions().database!;

    /*
     * Every aggregate reads version, so none of them may be named after
     * it, or after any other column one of them reads: max(version) AS
     * version made every argMax here an aggregate of an aggregate (#5157).
     */
    const statement: Statement = SQL`SELECT
      stixId,
      indicatorValue,
      argMax(indicatorType, version) AS indicatorTypeLatest,
      argMax(indicatorName, version) AS indicatorNameLatest,
      argMax(confidence, version) AS confidenceLatest,
      max(version) AS versionLatest,
      argMax(validFrom, version) AS validFromLatest,
      argMax(validUntil, version) AS validUntilLatest,
      argMax(revoked, version) AS revokedLatest,
      max(retentionDate) AS retentionDateHighest
    FROM `;

    statement.append(`${databaseName}.${this.model.tableName}`);

    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND feedId = ${{
        type: TableColumnType.ObjectID,
        value: data.feedId,
      }} AND stixId IN ${{
        type: TableColumnType.Text,
        value: new Includes(data.stixIds),
      }} GROUP BY stixId, indicatorValue`,
    );

    statement.append(getQuerySettings({ maxExecutionTimeInSeconds: 30 }));

    const result: Results = await this.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();

    return (response.data || []).map(
      (row: JSONObject): StoredIndicatorVersion => {
        return {
          stixId: String(row["stixId"] ?? ""),
          indicatorValue: String(row["indicatorValue"] ?? ""),
          indicatorType: String(row["indicatorTypeLatest"] ?? ""),
          indicatorName: String(row["indicatorNameLatest"] ?? ""),
          confidence: Number(row["confidenceLatest"] || 0),
          version: Number(row["versionLatest"] || 0),
          validFrom: String(row["validFromLatest"] ?? ""),
          validUntil: String(row["validUntilLatest"] ?? ""),
          retentionDate: String(row["retentionDateHighest"] ?? ""),
          revoked:
            row["revokedLatest"] === true ||
            row["revokedLatest"] === 1 ||
            row["revokedLatest"] === "1" ||
            row["revokedLatest"] === "true",
        };
      },
    );
  }

  public getBestIndicatorByMatchedValue(
    indicators: ReadonlyArray<ActiveIndicator>,
  ): Map<string, ActiveIndicator> {
    return getBestIndicatorByMatchedValue(indicators);
  }
}

export default new ThreatIntelIndicatorService();
