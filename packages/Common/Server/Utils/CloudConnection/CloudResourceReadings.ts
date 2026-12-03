import CloudResource from "../../../Models/DatabaseModels/CloudResource";
import {
  CloudHealthSeverity,
  CloudResourceReading,
  CloudResourceReadings,
  CLOUD_READINGS_STALE_MS,
  findCloudHealthProblems,
  getCloudHealthPropertyPaths,
  getCloudHealthSeverity,
  getCloudReadingHoldMs,
  getCloudReadingKey,
  isCloudReadingTheHighestOfItsSeries,
  readCloudResourceReadings,
  toCloudDate,
  withHeldCloudReadings,
} from "../../../Types/Cloud/CloudResourceHealth";
import { isCloudReadingKeyOfType } from "../../../Types/Cloud/CloudReadingKeys";
import {
  CloudMonitoredResource,
  buildCloudMonitoredResourceIdentifier,
} from "../../../Types/Cloud/CloudMonitoredResource";
import { CloudResourceKind } from "../../../Types/Cloud/CloudResourceKind";
import {
  AZURE_DIMENSION_ATTRIBUTE_PREFIX,
  AwsKeyMetric,
  getAwsKeyMetricOfStoredName,
} from "../../../Types/Cloud/CloudKeyMetrics";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import CloudResourceService from "../../Services/CloudResourceService";
import QueryHelper from "../../Types/Database/QueryHelper";
import logger from "../Logger";
import { OtlpAttribute, resolveCloudResourceOf } from "./CloudMetricPayload";
import { mergeCollectedReadings } from "./CloudStreamReadings";

/*
 * A RESOURCE'S READINGS, FROM WHAT A CLOUD CONNECTION'S READ BROUGHT IN.
 *
 * A read hands the metrics ingest its metrics as OTLP/JSON
 * (CloudMetricPayload). Before it does, the read keeps - for each resource
 * the metrics are about - the newest value of each metric the resource's
 * type is judged by or its page leads with (CloudResourceHealth), on the
 * resource's record: its readings, when they were written, and the
 * severity of what the rules find in them. So the Cloud Overview's Needs
 * attention reads the few resources that need someone, and every list and
 * hero says how each one is, without a query over the metrics.
 *
 * Only the resources linked to the connection are written: two connections
 * reading one account each write their own. A resource the read brought no
 * reading for keeps the ones it had; once they are an hour old they are no
 * longer judged, and its severity is cleared.
 *
 * A resource the read did bring readings for gets them, and keeps of the
 * ones it had each that is read less often than every read - an Azure key
 * metric Azure Monitor keeps at five minutes, read every 15 - while its
 * datapoint is younger than its hold (withHeldCloudReadings, #9740): its
 * health and its page read it between its reads, rather than one read in
 * three.
 *
 * Its row is written only when what it says changes, or once its last
 * write is CLOUD_READINGS_REFRESH_MS old (#12356). Every read wrote every
 * resource it brought readings for, changed or not: a new version of a
 * row of one of the widest tables per resource per read, 144 to 288 a day,
 * though its severity - what the lists filter on - rarely moves, and its
 * metrics are in ClickHouse besides. Now a read that brings what the row
 * says already leaves it be (getCloudReadingsWriteReason): its severity
 * and what its rules find are exact on every read, and its tiles' values
 * within CLOUD_READING_MOVED_SHARE of the newest or under a refresh and a
 * read old, so its readings never go stale while the connection reads it.
 */

// Rows written in one statement at most.
export const CLOUD_READINGS_WRITE_BATCH_SIZE: number = 500;

/*
 * How long a row's readings stand while nothing they say changes: a third
 * of CLOUD_READINGS_STALE_MS. A resource read every 5 or 10 minutes is
 * written three times an hour, one read every 15 twice - one with a
 * reading Azure keeps at five minutes at each of its calls, four times -
 * and its readings are under a refresh and a read old - never stale -
 * while its connection reads it. A connection read every 20 minutes or
 * less often writes at every read, as before.
 */
export const CLOUD_READINGS_REFRESH_MS: number = 20 * 60 * 1000;

/*
 * How far a reading moves from the value its row holds before the row is
 * written ahead of its refresh: to half or twice it, or from or to zero -
 * another picture on its tile. A metric's noise between two reads - a
 * network's bytes a third up, a CPU a few points down - waits for the
 * refresh; what the rules find never does.
 */
export const CLOUD_READING_MOVED_SHARE: number = 0.5;

// Why a read writes a resource's row: the first that holds, in this order.
export type CloudReadingsWriteReason =
  // The row holds no readings written at a known time.
  | "unwritten"
  // Its readings were written CLOUD_READINGS_REFRESH_MS ago or more.
  | "refresh"
  // The severity it is stored with changes.
  | "severity"
  // What its rules find changes: a reason, or a figure one says.
  | "findings"
  // A reading comes or goes.
  | "readings"
  // The name a reading's metric is stored under changes.
  | "metric"
  // A reading read less often than every read has a newer datapoint.
  | "held"
  // A reading moved CLOUD_READING_MOVED_SHARE or more.
  | "moved";

export interface CollectedCloudReadings {
  provider: string;
  resourceType: string;
  readings: CloudResourceReadings;
}

export interface CloudReadingsWriteResult {
  // Resources whose readings were written.
  written: number;
  /*
   * Resources the read brought readings for whose rows already said what
   * they say, written within CLOUD_READINGS_REFRESH_MS: left as they are.
   */
  unchanged: number;
  // Of the resources the read judged, written or not, those whose rules found something.
  needingAttention: number;
  // Resources whose stale severity was cleared.
  cleared: number;
}

function readAttributes(value: unknown): Array<OtlpAttribute> {
  return Array.isArray(value) ? (value as Array<OtlpAttribute>) : [];
}

function readObject(value: unknown): JSONObject {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as JSONObject)
    : {};
}

function readArray(value: unknown): JSONArray {
  return Array.isArray(value) ? (value as JSONArray) : [];
}

// Whole nanoseconds, as OTLP/JSON writes a datapoint's time.
const DIGITS_ONLY: RegExp = /^\d+$/;

// A datapoint's time in milliseconds, from its OTLP nanoseconds.
export function readDatapointTimeMs(value: unknown): number | null {
  const text: string =
    typeof value === "number" ? String(Math.floor(value)) : String(value || "");

  if (!DIGITS_ONLY.test(text)) {
    return null;
  }

  // Nanoseconds: drop the last six digits, which no time read here uses.
  const ms: number =
    text.length > 6 ? Number(text.slice(0, text.length - 6)) : 0;

  return Number.isFinite(ms) && ms > 0 ? ms : null;
}

/*
 * What tells one split series of a resource's metric from the others: the
 * values of its split dimensions (a Service Bus queue's or topic's
 * metadata_entityname), "" for a series split by nothing.
 */
export function getSplitSeriesSignature(
  attributes: Array<OtlpAttribute>,
): string {
  const parts: Array<string> = [];

  for (const attribute of attributes) {
    if (
      !attribute ||
      typeof attribute.key !== "string" ||
      !attribute.key.startsWith(AZURE_DIMENSION_ATTRIBUTE_PREFIX)
    ) {
      continue;
    }

    const value: unknown = readObject(attribute.value)["stringValue"];
    parts.push(
      `${attribute.key}=${typeof value === "string" ? value.toLowerCase() : ""}`,
    );
  }

  return parts.sort().join("\n");
}

/*
 * What tells apart the series of one AWS resource's count that add up to
 * its whole: the values of the dimensions it is published on beyond the
 * resource's own - a Cognito user pool's per app client (UserPoolClient), a
 * SageMaker endpoint's per production variant (VariantName), a firewall's
 * per zone and engine, an Athena workgroup's per query state and type. A
 * count's series (a Sum, or a SampleCount) are parts of the resource's,
 * read side by side (AwsCloudConnector keeps every series with the fewest
 * dimensions): its reading is their sum. "" for a level's (an Average, a
 * Maximum, a Minimum: each series is one part's level, which adds up to
 * nothing), and for a metric no key metric is.
 */
export function getAwsAdditiveSeriesSignature(
  metricName: string,
  attributes: Array<OtlpAttribute>,
): string {
  const keyMetric: AwsKeyMetric | undefined =
    getAwsKeyMetricOfStoredName(metricName)?.metric;

  if (
    !keyMetric ||
    (keyMetric.statistic !== "Sum" && keyMetric.statistic !== "SampleCount")
  ) {
    return "";
  }

  const parts: Array<string> = [];

  for (const attribute of attributes) {
    if (!attribute || attribute.key !== "Dimensions") {
      continue;
    }

    for (const rawValue of readArray(
      readObject(readObject(attribute.value)["kvlistValue"])["values"],
    )) {
      const entry: JSONObject = readObject(rawValue);
      const value: unknown = readObject(entry["value"])["stringValue"];

      if (typeof entry["key"] === "string" && typeof value === "string") {
        parts.push(`${entry["key"].toLowerCase()}=${value.toLowerCase()}`);
      }
    }
  }

  return parts.sort().join("\n");
}

function readDatapointValue(point: JSONObject): number | null {
  const raw: unknown =
    point["asDouble"] !== undefined ? point["asDouble"] : point["asInt"];

  if (raw === null || raw === undefined || raw === "") {
    return null;
  }

  const value: number = Number(raw);
  return Number.isFinite(value) ? value : null;
}

/*
 * The readings of every resource the payloads are about, by the resource's
 * identifier (CloudResource.resourceIdentifier, lower case): for each metric
 * its type keeps, the value of its newest datapoint. A metric read split by
 * a dimension - a Service Bus or Event Hubs namespace's, one series per
 * queue and topic - reads the sum of its series at that newest time: the
 * namespace's whole count, the way its unsplit total read before. So does
 * an AWS count published only per part of its resource - a user pool's
 * per app client, an endpoint's per variant (getAwsAdditiveSeriesSignature):
 * the pool's sign-ins, the endpoint's invocations. One read
 * as its fullest part - an Ops Agent's disk use, a series per disk of a VM
 * - reads the highest of them (isCloudReadingTheHighestOfItsSeries). A
 * datapoint whose resource cannot be told is left out, as the ingest
 * leaves its resource.
 */
export function collectCloudResourceReadings(
  payloads: Array<JSONObject>,
): Map<string, CollectedCloudReadings> {
  const collected: Map<string, CollectedCloudReadings> = new Map();
  /*
   * Per resource and reading, the split series already summed into its
   * newest value: a series is counted once, however often it repeats.
   */
  const summedSeries: Map<string, Set<string>> = new Map();
  /*
   * One datapoint set shares its attributes: each set's resource is told
   * once per metric, not once per point.
   */
  const resolved: WeakMap<
    Array<OtlpAttribute>,
    Map<string, { resource: CloudMonitoredResource; identifier: string } | null>
  > = new WeakMap();

  const resolve: (
    metricName: string,
    resourceAttributes: Array<OtlpAttribute>,
    datapointAttributes: Array<OtlpAttribute>,
  ) => { resource: CloudMonitoredResource; identifier: string } | null = (
    metricName: string,
    resourceAttributes: Array<OtlpAttribute>,
    datapointAttributes: Array<OtlpAttribute>,
  ): { resource: CloudMonitoredResource; identifier: string } | null => {
    let byMetric:
      | Map<
          string,
          { resource: CloudMonitoredResource; identifier: string } | null
        >
      | undefined = resolved.get(datapointAttributes);

    if (!byMetric) {
      byMetric = new Map();
      resolved.set(datapointAttributes, byMetric);
    }

    if (byMetric.has(metricName)) {
      return byMetric.get(metricName) || null;
    }

    let answer: {
      resource: CloudMonitoredResource;
      identifier: string;
    } | null = null;

    try {
      const resource: CloudMonitoredResource | null = resolveCloudResourceOf({
        metricName,
        resourceAttributes,
        datapointAttributes,
      });

      if (resource) {
        answer = {
          resource,
          identifier:
            buildCloudMonitoredResourceIdentifier(resource).toLowerCase(),
        };
      }
    } catch {
      answer = null;
    }

    byMetric.set(metricName, answer);
    return answer;
  };

  for (const payload of payloads) {
    for (const rawResourceMetrics of readArray(payload["resourceMetrics"])) {
      const resourceMetrics: JSONObject = readObject(rawResourceMetrics);
      const resourceAttributes: Array<OtlpAttribute> = readAttributes(
        readObject(resourceMetrics["resource"])["attributes"],
      );

      for (const rawScope of readArray(resourceMetrics["scopeMetrics"])) {
        for (const rawMetric of readArray(readObject(rawScope)["metrics"])) {
          const metric: JSONObject = readObject(rawMetric);
          const metricName: string =
            typeof metric["name"] === "string" ? metric["name"] : "";

          if (!metricName) {
            continue;
          }

          const points: JSONArray = readArray(
            readObject(metric["gauge"] || metric["sum"])["dataPoints"],
          );

          for (const rawPoint of points) {
            const point: JSONObject = readObject(rawPoint);
            const timeMs: number | null = readDatapointTimeMs(
              point["timeUnixNano"],
            );
            const value: number | null = readDatapointValue(point);

            if (timeMs === null || value === null) {
              continue;
            }

            const target: {
              resource: CloudMonitoredResource;
              identifier: string;
            } | null = resolve(
              metricName,
              resourceAttributes,
              readAttributes(point["attributes"]),
            );

            if (!target) {
              continue;
            }

            const provider: string = target.resource.provider;
            const key: string | null = getCloudReadingKey(provider, metricName);

            /*
             * What the health rules judge and the page leads with, and every
             * metric a recommended monitor of the type reads whose stored
             * name the read decides (an Azure metric's aggregation): the
             * monitor reads it under the name its reading keeps.
             */
            if (
              !key ||
              !isCloudReadingKeyOfType({
                provider,
                resourceType: target.resource.resourceType,
                key,
              })
            ) {
              continue;
            }

            let entry: CollectedCloudReadings | undefined = collected.get(
              target.identifier,
            );

            if (!entry) {
              entry = {
                provider,
                resourceType: target.resource.resourceType,
                readings: {},
              };
              collected.set(target.identifier, entry);
            }

            const existing: CloudResourceReading | undefined =
              entry.readings[key];
            const summedKey: string = `${target.identifier}\n${key}`;
            const series: string =
              provider === CloudProvider.AWS
                ? getAwsAdditiveSeriesSignature(
                    metricName,
                    readAttributes(point["attributes"]),
                  )
                : getSplitSeriesSignature(readAttributes(point["attributes"]));

            /*
             * The newest datapoint wins; of two at one time, the first read -
             * but split series of one time add up: each is a part of the
             * whole (a queue's messages of the namespace's) - and a metric
             * read as its fullest part keeps the highest (a VM's disks).
             */
            if (existing && Date.parse(existing.time) === timeMs) {
              if (isCloudReadingTheHighestOfItsSeries(provider, key)) {
                if (value > existing.value) {
                  entry.readings[key] = { ...existing, value };
                }

                continue;
              }

              const summed: Set<string> | undefined =
                summedSeries.get(summedKey);

              if (series && summed && !summed.has("") && !summed.has(series)) {
                summed.add(series);
                entry.readings[key] = {
                  ...existing,
                  value: existing.value + value,
                };
              }

              continue;
            }

            if (!existing || Date.parse(existing.time) < timeMs) {
              summedSeries.set(summedKey, new Set<string>([series]));
              entry.readings[key] = {
                value,
                time: new Date(timeMs).toISOString(),
                /*
                 * An Azure metric's stored name says the aggregation its key
                 * leaves out, which a monitor of it must read
                 * (CloudResourceReading.metric).
                 */
                ...(provider === CloudProvider.Azure
                  ? { metric: metricName }
                  : {}),
              };
            }
          }
        }
      }
    }
  }

  return collected;
}

function countReturnedRows(rows: unknown): number {
  if (!Array.isArray(rows)) {
    return 0;
  }

  // UPDATE ... RETURNING answers [rows, count] through TypeORM's query().
  if (
    rows.length === 2 &&
    Array.isArray(rows[0]) &&
    typeof rows[1] === "number"
  ) {
    return rows[1];
  }

  return rows.length;
}

interface PendingReadingsWrite {
  id: string;
  readings: string;
  severity: CloudHealthSeverity | null;
}

// Whether a value moved CLOUD_READING_MOVED_SHARE or more from the one held.
function hasCloudReadingMoved(held: number, current: number): boolean {
  if (held === current) {
    return false;
  }

  if (!Number.isFinite(held) || !Number.isFinite(current)) {
    return true;
  }

  return (
    Math.abs(held - current) >=
    CLOUD_READING_MOVED_SHARE * Math.max(Math.abs(held), Math.abs(current))
  );
}

// What a resource's rules find in readings, as one comparable text.
function getCloudFindingsText(data: {
  provider: string;
  type: string;
  readings: CloudResourceReadings;
  properties?: unknown;
}): string {
  return JSON.stringify(findCloudHealthProblems(data).findings);
}

/*
 * Why a read writes a resource's row, or null when the row already says
 * what the read would write (#12356): written within
 * CLOUD_READINGS_REFRESH_MS, with the same severity, what its rules find
 * the same, the same readings of the same metrics, none read less often
 * than every read newer, and none moved CLOUD_READING_MOVED_SHARE.
 */
export function getCloudReadingsWriteReason(data: {
  provider: string;
  type: string;
  // What the row holds.
  held: {
    readings: CloudResourceReadings;
    readingsAt: Date | null;
    severity: CloudHealthSeverity | null;
  };
  // What the read would write, and the severity it would write with.
  readings: CloudResourceReadings;
  severity: CloudHealthSeverity | null;
  // The row's inventory properties, where its type's rules read them.
  properties?: unknown;
  now: Date;
}): CloudReadingsWriteReason | null {
  if (!data.held.readingsAt) {
    return "unwritten";
  }

  if (
    data.now.getTime() - data.held.readingsAt.getTime() >=
    CLOUD_READINGS_REFRESH_MS
  ) {
    return "refresh";
  }

  if ((data.held.severity || null) !== (data.severity || null)) {
    return "severity";
  }

  if (
    getCloudFindingsText({
      provider: data.provider,
      type: data.type,
      readings: data.held.readings,
      properties: data.properties,
    }) !==
    getCloudFindingsText({
      provider: data.provider,
      type: data.type,
      readings: data.readings,
      properties: data.properties,
    })
  ) {
    return "findings";
  }

  const heldKeys: Array<string> = Object.keys(data.held.readings).sort();
  const keys: Array<string> = Object.keys(data.readings).sort();

  if (
    heldKeys.length !== keys.length ||
    heldKeys.some((key: string, index: number): boolean => {
      return key !== keys[index];
    })
  ) {
    return "readings";
  }

  let moved: boolean = false;

  for (const key of keys) {
    const held: CloudResourceReading = data.held.readings[key]!;
    const reading: CloudResourceReading = data.readings[key]!;

    if ((held.metric || "") !== (reading.metric || "")) {
      return "metric";
    }

    /*
     * A reading kept between its reads is kept from its newest datapoint,
     * or its hold would end before the next one comes.
     */
    if (
      getCloudReadingHoldMs({
        provider: data.provider,
        type: data.type,
        key,
      }) !== null &&
      Date.parse(reading.time) > Date.parse(held.time)
    ) {
      return "held";
    }

    if (hasCloudReadingMoved(held.value, reading.value)) {
      moved = true;
    }
  }

  return moved ? "moved" : null;
}

export default class CloudResourceReadingsWriter {
  /*
   * What a read's payloads say of each resource, written: the read's own
   * step, between its lanes and its bookkeeping. Never throws.
   */
  public static async writeFromPayloads(data: {
    projectId: ObjectID;
    connectionId: ObjectID;
    payloads: Array<JSONObject>;
    writtenAt: Date;
    /*
     * What the connection's streams said of its resources' readings
     * (CloudStreamReadings): beside the read's, the newer of each.
     */
    streamedReadings?: ReadonlyMap<string, CollectedCloudReadings> | undefined;
  }): Promise<CloudReadingsWriteResult> {
    let collected: Map<string, CollectedCloudReadings>;

    try {
      collected = collectCloudResourceReadings(data.payloads);

      if (data.streamedReadings && data.streamedReadings.size > 0) {
        collected = mergeCollectedReadings(collected, data.streamedReadings);
      }
    } catch (error) {
      logger.error(
        `Cloud connection ${data.connectionId.toString()}: its resources' readings could not be read: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
      collected = new Map();
    }

    return await CloudResourceReadingsWriter.write({
      projectId: data.projectId,
      connectionId: data.connectionId,
      collected,
      writtenAt: data.writtenAt,
    });
  }

  /*
   * Writes what a read collected onto the connection's resources, and
   * clears the severity of the ones whose readings went stale. Never
   * throws: a resource whose readings cannot be written keeps the old ones,
   * which go stale, and the failure is logged once.
   */
  public static async write(data: {
    projectId: ObjectID;
    connectionId: ObjectID;
    collected: Map<string, CollectedCloudReadings>;
    writtenAt: Date;
  }): Promise<CloudReadingsWriteResult> {
    const result: CloudReadingsWriteResult = {
      written: 0,
      unchanged: 0,
      needingAttention: 0,
      cleared: 0,
    };

    try {
      if (data.collected.size > 0) {
        const rows: Array<CloudResource> = await CloudResourceService.findBy({
          query: {
            projectId: data.projectId,
            cloudConnectionId: data.connectionId,
            cloudResourceKind: CloudResourceKind.Resource,
          },
          select: {
            _id: true,
            resourceIdentifier: true,
            cloudProvider: true,
            cloudResourceType: true,
            /*
             * What it held: a slow reading is kept between its reads, and
             * a row that already says what the read brings is not written.
             */
            cloudReadings: true,
            cloudReadingsAt: true,
            healthSeverity: true,
          },
          skip: 0,
          limit: LIMIT_MAX,
          props: { isRoot: true },
        });

        const judged: Array<{
          row: CloudResource;
          id: string;
          entry: CollectedCloudReadings;
          provider: string;
          type: string;
        }> = [];

        for (const row of rows) {
          const entry: CollectedCloudReadings | undefined = data.collected.get(
            (row.resourceIdentifier || "").toLowerCase(),
          );

          if (!row.id || !entry) {
            continue;
          }

          judged.push({
            row,
            id: row.id.toString(),
            entry,
            provider: row.cloudProvider || entry.provider,
            type: row.cloudResourceType || entry.resourceType,
          });
        }

        // A row's properties, only where its type's rules read them.
        const properties: Map<string, unknown> =
          await CloudResourceReadingsWriter.loadHealthProperties({
            projectId: data.projectId,
            ids: judged
              .filter((item: { provider: string; type: string }): boolean => {
                return (
                  getCloudHealthPropertyPaths(item.provider, item.type).length >
                  0
                );
              })
              .map((item: { id: string }): string => {
                return item.id;
              }),
          });

        const pending: Array<PendingReadingsWrite> = [];

        for (const item of judged) {
          const held: CloudResourceReadings = readCloudResourceReadings(
            item.row.cloudReadings,
          );
          const readings: CloudResourceReadings = withHeldCloudReadings({
            provider: item.provider,
            type: item.type,
            previous: held,
            current: item.entry.readings,
            now: data.writtenAt,
          });
          const severity: CloudHealthSeverity | null = getCloudHealthSeverity({
            provider: item.provider,
            type: item.type,
            readings,
            properties: properties.get(item.id),
          });

          if (severity) {
            result.needingAttention++;
          }

          if (
            !getCloudReadingsWriteReason({
              provider: item.provider,
              type: item.type,
              held: {
                readings: held,
                readingsAt: toCloudDate(item.row.cloudReadingsAt),
                severity:
                  (item.row.healthSeverity as
                    | CloudHealthSeverity
                    | undefined) || null,
              },
              readings,
              severity,
              properties: properties.get(item.id),
              now: data.writtenAt,
            })
          ) {
            result.unchanged++;
            continue;
          }

          pending.push({
            id: item.id,
            readings: JSON.stringify(readings),
            severity,
          });
        }

        for (
          let start: number = 0;
          start < pending.length;
          start += CLOUD_READINGS_WRITE_BATCH_SIZE
        ) {
          const batch: Array<PendingReadingsWrite> = pending.slice(
            start,
            start + CLOUD_READINGS_WRITE_BATCH_SIZE,
          );

          const written: unknown =
            await CloudResourceService.getRepository().manager.query(
              `UPDATE "CloudResource" AS resource
              SET "cloudReadings" = reading."readings"::jsonb,
                "cloudReadingsAt" = $2,
                "healthSeverity" = reading."severity"
              FROM unnest($3::uuid[], $4::text[], $5::text[])
                AS reading("id", "readings", "severity")
              WHERE resource."_id" = reading."id"
                AND resource."projectId" = $1
                AND resource."deletedAt" IS NULL
              RETURNING resource."_id"`,
              [
                data.projectId.toString(),
                data.writtenAt,
                batch.map((entry: PendingReadingsWrite): string => {
                  return entry.id;
                }),
                batch.map((entry: PendingReadingsWrite): string => {
                  return entry.readings;
                }),
                batch.map((entry: PendingReadingsWrite): string | null => {
                  return entry.severity;
                }),
              ],
            );

          result.written += countReturnedRows(written);
        }
      }

      const cleared: unknown =
        await CloudResourceService.getRepository().manager.query(
          `UPDATE "CloudResource"
          SET "healthSeverity" = NULL
          WHERE "projectId" = $1
            AND "cloudConnectionId" = $2
            AND "healthSeverity" IS NOT NULL
            AND ("cloudReadingsAt" IS NULL OR "cloudReadingsAt" < $3)
            AND "deletedAt" IS NULL
          RETURNING "_id"`,
          [
            data.projectId.toString(),
            data.connectionId.toString(),
            new Date(data.writtenAt.getTime() - CLOUD_READINGS_STALE_MS),
          ],
        );

      result.cleared = countReturnedRows(cleared);
    } catch (error) {
      logger.error(
        `Cloud connection ${data.connectionId.toString()}: its resources' readings could not be written: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
    }

    return result;
  }

  /*
   * The inventory properties of the given rows, by id: read only for the
   * rows whose type's rules read one (getCloudHealthPropertyPaths), not
   * with every row of the connection (#12356).
   */
  private static async loadHealthProperties(data: {
    projectId: ObjectID;
    ids: Array<string>;
  }): Promise<Map<string, unknown>> {
    const properties: Map<string, unknown> = new Map<string, unknown>();

    for (
      let start: number = 0;
      start < data.ids.length;
      start += CLOUD_READINGS_WRITE_BATCH_SIZE
    ) {
      const batch: Array<string> = data.ids.slice(
        start,
        start + CLOUD_READINGS_WRITE_BATCH_SIZE,
      );
      const asked: Set<string> = new Set<string>(batch);
      const rows: Array<CloudResource> = await CloudResourceService.findBy({
        query: {
          projectId: data.projectId,
          _id: QueryHelper.any(batch),
        },
        select: {
          _id: true,
          cloudProperties: true,
        },
        skip: 0,
        limit: batch.length,
        props: { isRoot: true },
      });

      for (const row of rows) {
        if (row.id && asked.has(row.id.toString())) {
          properties.set(row.id.toString(), row.cloudProperties);
        }
      }
    }

    return properties;
  }
}
