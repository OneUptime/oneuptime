import SnappedWindowCache, { SnappedWindowBucket } from "./SnappedWindowCache";
import { TelemetryServiceFilter } from "./TelemetryReadScope";
import { JSONObject, JSONValue } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

/*
 * THE ANSWERS OF THE PROMETHEUS- AND LOKI-COMPATIBLE QUERY APIS, KEPT FOR
 * A FEW SECONDS (#12266).
 *
 * Grafana asks query and query_range for every panel of every open
 * dashboard, on every refresh, for every viewer. Each answer read its
 * series or its logs from ClickHouse, and a PromQL one was then evaluated
 * in Node: with 768 request-counter series over an hour,
 * `sum by (service_name) (rate(...[5m]))` at a 15 second step sent 200k
 * points to Node and took 4.5 s, 4.8 s of it Node's CPU; over three hours,
 * 14.8 s. The in-app PromQL path already kept the same evaluation
 * (PromQLDataSourceQuery); these APIs now keep theirs the same way, with
 * SnappedWindowCache: in Redis across pods, SingleFlight on one, for 15
 * seconds for a window of up to an hour, 30 up to a day, 45 up to a week
 * and 60 beyond.
 *
 * An answer is kept under:
 *   - the project, and the services the caller may read
 *     (TelemetryReadAccess), so callers with different scopes never share
 *     one;
 *   - the API and the route;
 *   - every other parameter the answer is worked out from, read as the
 *     route reads it: the query's text, a range query's step, a Loki
 *     query's limit, direction and interval;
 *   - the window. One that ends now (within a slot of it: 15 seconds for a
 *     window of up to an hour, a minute up to a day) is snapped to the
 *     slot, so every viewer of a panel shares one answer until the next
 *     slot, as the in-app charts do: Grafana's own windows end where it
 *     was refreshed, an instant query's to the millisecond. Any other
 *     window is kept for exactly the window asked, to the nanosecond a
 *     Loki one names: a script reading the past, or a client paging back
 *     through it, gets exactly what it asked for, and the same request
 *     again within the TTL is a hit. An instant query's window is its
 *     time.
 *
 * A miss is answered by the same code as before, and a hit is that
 * answer as it was sent: it is kept as its JSON text, so no label is read
 * back as anything but itself (a series with labels named `_type` and
 * `value` is not revived into one of OneUptime's types, as
 * GlobalCache's reader would revive an object). A hit of a window that
 * ends now is the answer worked out for the first request of its slot,
 * a few seconds earlier, as every chart SnappedWindowCache keeps is; a
 * Loki answer's stats are that first request's. An answer that failed is
 * not kept: a mistake in the query, a read that ran out of time
 * (timeout_overflow_mode 'throw': a read never answers part of its
 * window) or too many points all throw, and the next request works it
 * out again.
 *
 * What a project may send a minute (CompatibleQueryRateLimit) counts every
 * request, an answer from here included; its queries count only the ones
 * `work` is called for, as the docs say (#12690). The APIs count a query
 * from inside `work`, so a request answered from here, or by another's
 * evaluation on this pod, is not one.
 */

export enum CompatibleQueryAnswerApi {
  Prometheus = "prometheus",
  Loki = "loki",
}

export enum CompatibleQueryAnswerRoute {
  // An instant query: its answer is the values at one time.
  Query = "query",
  // A range query: its answer is the values at every step of a window.
  QueryRange = "query_range",
}

// What a request's answer is worked out from, apart from who asks.
export interface CompatibleQueryAnswerKey {
  // The window, in milliseconds: an instant query's is its time, twice.
  startMs: number;
  endMs: number;
  /*
   * The window to the precision the answer reads it at, when finer than a
   * millisecond (Loki's nanoseconds, as text): a window that does not end
   * now is kept for exactly this. Without it, startMs and endMs.
   */
  exactWindow?: JSONObject | undefined;
  // Every other parameter the answer is worked out from.
  parameters: JSONObject;
}

export interface CompatibleQueryAnswerRequest extends CompatibleQueryAnswerKey {
  api: CompatibleQueryAnswerApi;
  route: CompatibleQueryAnswerRoute;
  projectId: ObjectID;
  // The services the caller may read: the answer is of these alone.
  serviceFilter: TelemetryServiceFilter;
  // When the request is answered, in milliseconds.
  nowMs: number;
}

export interface CompatibleQueryAnswerSlot {
  namespace: string;
  key: string;
  ttlSeconds: number;
  // Whether the window was snapped to its slot (it ends now) or kept exactly.
  isSnapped: boolean;
}

// The key a service filter's ids are kept under: sorted, the same in any order.
const idsKeyOf: (
  ids: ReadonlyArray<ObjectID> | null | undefined,
) => Array<string> | null = (
  ids: ReadonlyArray<ObjectID> | null | undefined,
): Array<string> | null => {
  if (ids === undefined || ids === null) {
    return null;
  }

  return ids
    .map((id: ObjectID): string => {
      return id.toString();
    })
    .sort();
};

export default class CompatibleQueryAnswerCache {
  // Where, and for how long, a request's answer is kept.
  public static getSlot(
    request: CompatibleQueryAnswerRequest,
  ): CompatibleQueryAnswerSlot {
    const bucket: SnappedWindowBucket = SnappedWindowCache.getBucketForWindow(
      request.startMs,
      request.endMs,
    );
    const isSnapped: boolean =
      Math.abs(request.endMs - request.nowMs) <= bucket.bucketMs;

    const window: JSONObject = isSnapped
      ? {
          snappedTo: bucket.bucketMs,
          startMs: SnappedWindowCache.snapTimestampMs(
            request.startMs,
            bucket.bucketMs,
          ),
          endMs: SnappedWindowCache.snapTimestampMs(
            request.endMs,
            bucket.bucketMs,
          ),
        }
      : {
          exactly: request.exactWindow || {
            startMs: request.startMs,
            endMs: request.endMs,
          },
        };

    const rawKey: string = SnappedWindowCache.stableSerialize({
      serviceIds: idsKeyOf(request.serviceFilter.serviceIds),
      excludedServiceIds: idsKeyOf(request.serviceFilter.excludedServiceIds),
      window,
      parameters: request.parameters,
    });

    return {
      namespace: `compatible-query-${request.api}-${request.route}`,
      key: `${request.projectId.toString()}:${SnappedWindowCache.hashKey(rawKey)}`,
      ttlSeconds: bucket.ttlSeconds,
      isSnapped,
    };
  }

  /*
   * A request's answer: the one kept for its slot, or `work`'s, kept for
   * the next request of the slot when it succeeds.
   *
   * `readKey` reads what the answer is worked out from, from the request,
   * as `work` reads it; it answers null for an answer that is not kept.
   * When it cannot read the request, the answer is `work`'s, not kept:
   * `work` reads the same parameters and says what is wrong with them, as
   * it always did.
   */
  public static async answer(data: {
    api: CompatibleQueryAnswerApi;
    route: CompatibleQueryAnswerRoute;
    projectId: ObjectID;
    serviceFilter: TelemetryServiceFilter;
    nowMs: number;
    readKey: () => CompatibleQueryAnswerKey | null;
    work: () => Promise<JSONObject>;
  }): Promise<JSONObject> {
    let key: CompatibleQueryAnswerKey | null = null;

    try {
      key = data.readKey();
    } catch {
      key = null;
    }

    if (!key) {
      return await data.work();
    }

    const slot: CompatibleQueryAnswerSlot = CompatibleQueryAnswerCache.getSlot({
      ...key,
      api: data.api,
      route: data.route,
      projectId: data.projectId,
      serviceFilter: data.serviceFilter,
      nowMs: data.nowMs,
    });

    // The answer's JSON text, so it is read back exactly as it was sent.
    const kept: JSONObject = await SnappedWindowCache.getOrCompute({
      namespace: slot.namespace,
      key: slot.key,
      ttlSeconds: slot.ttlSeconds,
      work: async (): Promise<JSONObject> => {
        return { answer: JSON.stringify(await data.work()) };
      },
    });
    const answer: JSONValue | undefined = kept["answer"];

    if (typeof answer !== "string") {
      // Not an answer this code kept: worked out again.
      return await data.work();
    }

    return JSON.parse(answer) as JSONObject;
  }
}
