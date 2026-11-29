import ThreatIntelFeed from "../../../../Models/DatabaseModels/ThreatIntelFeed";
import OneUptimeDate from "../../../../Types/Date";
import BadDataException from "../../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { ThreatIntelIndicatorType } from "../../../../Types/SecurityEvent/ThreatIntelConstants";
import {
  THREAT_INTEL_CROWDSEC_FULL_READ_INTERVAL_IN_HOURS,
  getCrowdSecDecisionIndicatorId,
} from "../../../../Types/SecurityEvent/ThreatIntelFeedType";
import NetworkAddressBlockUtil, {
  NetworkAddressBlock,
} from "../../../../Utils/NetworkTraffic/NetworkAddressBlock";
import {
  IndicatorRangeReading,
  readIndicatorRange,
} from "../../../../Utils/SecurityEvent/ThreatIntel/IndicatorRange";
import { readClickhouseDate } from "../../../../Utils/SecurityEvent/Destinations/SecurityEventRecord";
import ThreatIntelIndicatorService, {
  StoredIndicatorVersion,
} from "../../../Services/ThreatIntelIndicatorService";
import CrowdSecDecisionStream, {
  CrowdSecDecisionStreamPage,
  CrowdSecStreamDecision,
  CrowdSecStreamFetch,
  isOneUptimeDecision,
} from "./CrowdSecDecisionStream";
import {
  buildIndicatorRow,
  INDICATOR_INSERT_BATCH_SIZE,
} from "./IndicatorRows";

/*
 * A CROWDSEC FEED'S POLL (#11521): the decisions a CrowdSec Local API holds
 * - its own detections', its community blocklist's (origin CAPI), the
 * blocklists its Console subscribes it to, a person's - read as one of its
 * bouncers reads them, become indicators OneUptime matches the rest of the
 * project's events against: the sign-ins, VPN sessions and flows CrowdSec
 * never saw.
 *
 *   - Incremental, as a bouncer polls (CrowdSecDecisionStream): a full read
 *     (the stream's startup) on the feed's first poll, after its Local API
 *     URL or key changes (the feed is repointed: ThreatIntelFeedService),
 *     after a poll that failed, and once every
 *     THREAT_INTEL_CROWDSEC_FULL_READ_INTERVAL_IN_HOURS; what changed since
 *     the last read in between. A failed poll's cursor is cleared
 *     (ThreatIntelFeedPoller): LAPI moved the bouncer on as soon as it had
 *     sent its answer, stored here or not, so the next poll reads all again.
 *   - Each decision is an indicator of its own (crowdsec-decision:<id>),
 *     valid until the decision ends, by the duration it had left: it stops
 *     matching on time whether or not a poll runs. One LAPI says ended -
 *     expired early with `cscli decisions delete`, or on time - is revoked
 *     at the next poll, when the feed holds it. One LAPI no longer has at
 *     all (an alert flushed with its decisions) ends when its decision
 *     would have.
 *   - The decision's confidence is the feed's (Confidence on its form), as
 *     a list's is: one for all, empty for Medium.
 *   - Addresses and ranges (scopes Ip and Range): a range is matched by
 *     every address inside it (IndicatorRange), and one too broad to match
 *     is left out and counted. Decisions in simulation, which CrowdSec
 *     enforces nowhere, are left out too.
 *   - OneUptime's own decisions - its blocklist's bans, scenario
 *     oneuptime/blocklist - are never read back as intel: LAPI is asked not
 *     to send them, and one an older LAPI sends anyway is dropped here. A
 *     block never comes back to block itself again.
 *
 * CrowdSec's terms let a project use the decisions its Security Engine
 * receives in its own tools, and forbid passing them on: a feed's
 * indicators are its project's, matched against that project's events,
 * never another's.
 */

// The latest a stored date may be (ThreatIntelFeedPoller's MAX_INDICATOR_DATE_MILLIS): ClickHouse's DateTime64 past 2262.
const MAX_INDICATOR_DATE_MILLIS: number = Date.UTC(2100, 0, 1);

// How many decisions that ended one read asks the feed's identities of.
export const CROWDSEC_ENDED_DECISIONS_PER_READ: number = 1000;

// The feed's cursor: when it last read every decision in force.
const CURSOR_PREFIX: string = "crowdsec-stream:full-read@";

// A Date column's text ("2027-01-01"), or ClickHouse's DateTime64 one.
const DATE_ONLY_PATTERN: RegExp = /^\d{4}-\d{2}-\d{2}$/;

export interface CrowdSecFeedCursor {
  lastFullReadAt: Date;
}

export function readCrowdSecFeedCursor(
  cursor: string | undefined | null,
): CrowdSecFeedCursor | null {
  if (!cursor || !cursor.startsWith(CURSOR_PREFIX)) {
    return null;
  }

  const lastFullReadAt: Date = new Date(cursor.slice(CURSOR_PREFIX.length));

  return Number.isNaN(lastFullReadAt.getTime()) ? null : { lastFullReadAt };
}

export function writeCrowdSecFeedCursor(cursor: CrowdSecFeedCursor): string {
  return `${CURSOR_PREFIX}${cursor.lastFullReadAt.toISOString()}`;
}

/*
 * Whether this poll reads every decision in force: no full read yet (or a
 * cursor that is not one), one more than a day old, or one from the future.
 */
export function isCrowdSecFullReadDue(
  cursor: CrowdSecFeedCursor | null,
  now: Date,
): boolean {
  if (!cursor) {
    return true;
  }

  const age: number = now.getTime() - cursor.lastFullReadAt.getTime();

  return (
    age < 0 ||
    age >= THREAT_INTEL_CROWDSEC_FULL_READ_INTERVAL_IN_HOURS * 3600000
  );
}

export interface CrowdSecFeedPollResult {
  // Whether this poll read every decision in force, rather than what changed.
  fullRead: boolean;
  // Decisions in force the Local API sent.
  decisions: number;
  // Of them, written as indicators.
  indicators: number;
  // Of those, address ranges.
  ranges: number;
  // Indicators let go: their decisions ended or were deleted.
  ended: number;
  // OneUptime's own decisions a Local API sent anyway, left out.
  own: number;
  // Decisions of a scope or value OneUptime does not match (a country, an AS, a user name).
  unsupported: number;
  // Ranges too broad to match, left out.
  broadRanges: number;
  // Decisions in simulation, or with no time left, left out.
  inactive: number;
  // The feed's new cursor, after a full read; undefined keeps the one it has.
  cursor?: string | undefined;
}

interface DecisionIndicator {
  type: ThreatIntelIndicatorType;
  value: string;
  isRange: boolean;
}

/*
 * What a decision is an indicator of: its address, or its range, written
 * the one way blocks are. "too-broad" for a range wider than a feed may
 * name, null for a scope or value OneUptime does not match.
 */
export function readCrowdSecDecisionIndicator(
  decision: CrowdSecStreamDecision,
): DecisionIndicator | "too-broad" | null {
  const scope: string = decision.scope.toLowerCase();

  if (scope !== "ip" && scope !== "range") {
    return null;
  }

  if (decision.value.includes("/")) {
    const range: IndicatorRangeReading | null = readIndicatorRange(
      decision.value,
    );

    if (!range) {
      return null;
    }

    if (range.kind === "too-broad") {
      return "too-broad";
    }

    return {
      type: range.type,
      value: range.value,
      isRange: range.kind === "range",
    };
  }

  const block: NetworkAddressBlock | null = NetworkAddressBlockUtil.parse(
    decision.value,
  );

  if (!block || !NetworkAddressBlockUtil.isSingleAddress(block)) {
    return null;
  }

  return {
    type:
      block.family === 4
        ? ThreatIntelIndicatorType.Ipv4Address
        : ThreatIntelIndicatorType.Ipv6Address,
    value: block.text,
    isRange: false,
  };
}

function plural(count: number, one: string, many: string): string {
  return `${count.toLocaleString("en-US")} ${count === 1 ? one : many}`;
}

// A stored retention date: a Date column's "2027-01-01", or a full time.
function readStoredDate(text: string): Date | null {
  const trimmed: string = (text || "").trim();

  if (DATE_ONLY_PATTERN.test(trimmed)) {
    const date: Date = new Date(`${trimmed}T00:00:00.000Z`);
    return Number.isNaN(date.getTime()) ? null : date;
  }

  return readClickhouseDate(trimmed);
}

function laterOf(first: Date, second: Date): Date {
  return first.getTime() >= second.getTime() ? first : second;
}

export default class CrowdSecDecisionSource {
  public static async poll(
    feed: ThreatIntelFeed,
    options: {
      fetchImplementation?: CrowdSecStreamFetch | undefined;
      now?: Date | undefined;
    } = {},
  ): Promise<CrowdSecFeedPollResult> {
    if (!feed.id || !feed.projectId) {
      throw new BadDataException("Threat intel feed is missing id or project.");
    }

    if (!feed.apiRootUrl) {
      throw new BadDataException(
        "This CrowdSec feed has no Local API URL. Edit the feed and give the address its bouncers read, such as http://127.0.0.1:8080.",
      );
    }

    const now: Date = options.now || OneUptimeDate.getCurrentDate();
    const fullRead: boolean = isCrowdSecFullReadDue(
      readCrowdSecFeedCursor(feed.cursor),
      now,
    );

    const page: CrowdSecDecisionStreamPage = await new CrowdSecDecisionStream({
      lapiUrl: feed.apiRootUrl,
      apiKey: feed.apiToken || "",
      fetchImplementation: options.fetchImplementation,
    }).read({ startup: fullRead });

    const projectId: ObjectID = feed.projectId;
    const feedId: ObjectID = feed.id;
    const version: number = now.getTime();
    const confidence: number = feed.indicatorConfidence || 0;

    const result: CrowdSecFeedPollResult = {
      fullRead,
      decisions: page.added.length,
      indicators: 0,
      ranges: 0,
      ended: 0,
      own: 0,
      unsupported: page.unreadable,
      broadRanges: 0,
      inactive: 0,
      ...(fullRead
        ? { cursor: writeCrowdSecFeedCursor({ lastFullReadAt: now }) }
        : {}),
    };

    const rows: Array<JSONObject> = [];
    // The identities this poll writes as active: none of them is let go in the same poll.
    const written: Set<string> = new Set<string>();

    for (const decision of page.added) {
      if (isOneUptimeDecision(decision)) {
        result.own++;
        continue;
      }

      const indicator: DecisionIndicator | "too-broad" | null =
        readCrowdSecDecisionIndicator(decision);

      if (indicator === null) {
        result.unsupported++;
        continue;
      }

      if (indicator === "too-broad") {
        result.broadRanges++;
        continue;
      }

      if (
        decision.simulated ||
        decision.durationInMs === null ||
        decision.durationInMs <= 0
      ) {
        result.inactive++;
        continue;
      }

      const stixId: string = getCrowdSecDecisionIndicatorId(decision.id);
      const identity: string = `${stixId}|${indicator.value}`;

      if (written.has(identity)) {
        continue;
      }

      written.add(identity);

      const validUntil: Date = new Date(
        Math.min(
          now.getTime() + decision.durationInMs,
          MAX_INDICATOR_DATE_MILLIS,
        ),
      );

      rows.push(
        buildIndicatorRow({
          projectId,
          feedId,
          feedName: feed.name || "",
          stixId,
          indicatorType: indicator.type,
          indicatorValue: indicator.value,
          // Why CrowdSec decided: "crowdsecurity/ssh-bf", "lists:firehol_level1".
          indicatorName: decision.scenario,
          confidence,
          labels: [decision.origin, decision.type].filter(
            (label: string): boolean => {
              return label.length > 0;
            },
          ),
          validFrom: now,
          validUntil,
          revoked: false,
          version,
          retentionDate: OneUptimeDate.addRemoveDurationInDays(validUntil, 1),
          now,
        }),
      );

      result.indicators++;

      if (indicator.isRange) {
        result.ranges++;
      }
    }

    // The decisions that ended, by the identity each is held under.
    const ended: Set<string> = new Set<string>();

    for (const decision of page.deleted) {
      if (!isOneUptimeDecision(decision)) {
        ended.add(getCrowdSecDecisionIndicatorId(decision.id));
      }
    }

    const endedIds: Array<string> = Array.from(ended);

    for (
      let offset: number = 0;
      offset < endedIds.length;
      offset += CROWDSEC_ENDED_DECISIONS_PER_READ
    ) {
      const held: Array<StoredIndicatorVersion> =
        await ThreatIntelIndicatorService.findLatestVersionsByStixIds({
          projectId,
          feedId,
          stixIds: endedIds.slice(
            offset,
            offset + CROWDSEC_ENDED_DECISIONS_PER_READ,
          ),
        });

      for (const stored of held) {
        const validUntil: Date | null = readClickhouseDate(stored.validUntil);

        // Let go already, ended by itself, or written again by this poll.
        if (
          stored.revoked ||
          (validUntil && validUntil.getTime() <= now.getTime()) ||
          written.has(`${stored.stixId}|${stored.indicatorValue}`)
        ) {
          continue;
        }

        /*
         * The revocation outlives the version it masks: a part dropped for
         * its retention never takes the newer version and leaves the older.
         */
        const storedRetention: Date | null = readStoredDate(
          stored.retentionDate,
        );
        const retentionDate: Date = laterOf(
          storedRetention || now,
          OneUptimeDate.addRemoveDurationInDays(now, 1),
        );

        rows.push(
          buildIndicatorRow({
            projectId,
            feedId,
            feedName: feed.name || "",
            stixId: stored.stixId,
            indicatorType: stored.indicatorType,
            indicatorValue: stored.indicatorValue,
            indicatorName: stored.indicatorName,
            confidence: stored.confidence,
            labels: [],
            validFrom: now,
            validUntil: now,
            revoked: true,
            version,
            retentionDate,
            now,
          }),
        );

        result.ended++;
      }
    }

    for (
      let index: number = 0;
      index < rows.length;
      index += INDICATOR_INSERT_BATCH_SIZE
    ) {
      await ThreatIntelIndicatorService.insertJsonRows(
        rows.slice(index, index + INDICATOR_INSERT_BATCH_SIZE),
      );
    }

    return result;
  }

  // What a poll did, in the words the feed's Last poll shows.
  public static describeResult(result: CrowdSecFeedPollResult): string {
    const ranges: string =
      result.ranges > 0
        ? ` (${plural(result.ranges, "address range", "address ranges")})`
        : "";

    const parts: Array<string> = [
      result.fullRead
        ? `Read every decision in force from CrowdSec: ${plural(result.indicators, "indicator", "indicators")}${ranges}`
        : `Read ${plural(result.indicators, "new decision", "new decisions")}${ranges} from CrowdSec`,
    ];

    if (result.ended > 0) {
      parts.push(
        `let go ${plural(result.ended, "indicator", "indicators")} whose decision ended`,
      );
    }

    if (result.own > 0) {
      parts.push(
        `left out ${plural(result.own, "decision", "decisions")} OneUptime made`,
      );
    }

    if (result.broadRanges > 0) {
      parts.push(
        `skipped ${plural(result.broadRanges, "address range", "address ranges")} too broad to match`,
      );
    }

    if (result.unsupported > 0) {
      parts.push(
        `skipped ${plural(result.unsupported, "decision", "decisions")} OneUptime cannot match (not an address or a range)`,
      );
    }

    if (result.inactive > 0) {
      parts.push(
        `skipped ${plural(result.inactive, "decision", "decisions")} in simulation or with no time left`,
      );
    }

    return `${parts.join(", ")}.`;
  }
}
