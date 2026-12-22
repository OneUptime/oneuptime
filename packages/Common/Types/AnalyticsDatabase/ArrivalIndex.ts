import { SkipIndex, SkipIndexType } from "./TableColumn";

/*
 * THE INDEXES OF WHEN ROWS ARRIVED, on the tables that are read by when
 * their rows arrived but sorted by when they happened:
 *
 *  - SecurityEventItemV1: scheduled detection rules and hunts judge the
 *    events that arrived since their last run (#10337), and destinations
 *    send them in arrival order (#12243);
 *  - LogItemV3: the security scan of "Your logs" reads, every minute, the
 *    lines that arrived since its last turn (#12358);
 *  - SpanItemV3: the trace scan of "Your OneUptime data" reads the spans
 *    that arrived since its last turn (#12358);
 *  - NetworkFlowV1: the flow scan reads the flows ingested in each window
 *    (#12358).
 *
 * Such a read bounds when its rows happened only from below - an hour
 * before its window for the scans, a day for the rules - so that a row
 * that arrives late is still read, and without an index it read every row
 * of that hour or day for the few that arrived in its minute: about 61
 * times a one-minute window's rows, every minute, for every project. With
 * one it skips every granule whose rows all arrived outside the read: it
 * reads about the granules an on-time read of the same minutes would, and
 * one more for each row that arrived late.
 *
 * idx_created_at, of createdAt (whole seconds): a set of each granule's
 * arrival seconds, not their minimum and maximum. A granule's few rows that
 * arrived hours late stretch its range over every read in between, and a
 * minmax index read every granule of the hours a source's lateness spans
 * (measured on ClickHouse 26.7 at 15,000 security events a minute with a
 * long tail of late ones: 645 granules a run with minmax, 77 with the set).
 * Up to CREATED_AT_INDEX_MAX_VALUES values a granule, 16 KB at most; a
 * granule that arrived over more seconds than that - a project of a few
 * rows a minute, whose whole day is a couple of dozen granules - keeps
 * none, and is read.
 *
 * idx_ingested_at, of NetworkFlow.ingestedAt (DateTime64): each granule's
 * earliest and latest. A set would hold nearly every row's own value and
 * overflow on every granule. Most flows are exported within a minute or
 * two of when they started, so most granules span minutes; a long flow,
 * exported at its device's active timeout, widens its granule's range up
 * to that timeout.
 *
 * Existing installs: boot schema-sync (AnalyticsTableManagement
 * .reconcileSkipIndexes) adds each definition - metadata only, no part is
 * rewritten. Parts written from then on carry it, and older parts gain it
 * when they merge. MaterializeSecurityEventCreatedAtIndex built the
 * security events' for every part; MaterializeSecurityScanArrivalIndexes
 * builds the logs', spans' and flows' for the parts of the days the scans
 * read.
 */
export const CREATED_AT_INDEX_NAME: string = "idx_created_at";
export const CREATED_AT_INDEX_MAX_VALUES: number = 4096;
export const INGESTED_AT_INDEX_NAME: string = "idx_ingested_at";

type SkipIndexFunction = () => SkipIndex;

// A fresh object per model, so one table's schema can never alter another's.
export const arrivalSecondsSkipIndex: SkipIndexFunction = (): SkipIndex => {
  return {
    name: CREATED_AT_INDEX_NAME,
    type: SkipIndexType.Set,
    params: [CREATED_AT_INDEX_MAX_VALUES],
    granularity: 1,
  };
};

export const ingestedAtSkipIndex: SkipIndexFunction = (): SkipIndex => {
  return {
    name: INGESTED_AT_INDEX_NAME,
    type: SkipIndexType.MinMax,
    granularity: 1,
  };
};
