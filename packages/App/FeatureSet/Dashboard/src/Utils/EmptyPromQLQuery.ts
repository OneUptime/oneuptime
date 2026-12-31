import API from "Common/UI/Utils/API/API";
import URL from "Common/Types/API/URL";
import { APP_API_URL } from "Common/UI/Config";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";

/*
 * WHY A PROMQL QUERY OVER THE PROJECT'S METRICS CAME BACK EMPTY (issue #22007).
 *
 * A name typed wrong and a quiet hour are answered alike: with nothing. The
 * server tells them apart when it is asked to (POST
 * /telemetry/metrics/explain-empty-query, in ou-analytics-api's
 * promql_loki/why_empty), as the person asking may read the metrics.
 *
 * It is asked only about a query that came back empty, so one with results
 * costs nothing more, and once in five minutes about the same one: a board
 * that refreshes every few seconds with a broken query on it does not ask with
 * every refresh, and two widgets with one query ask once. An answer that did
 * not come is no reason, and is not asked for again any sooner.
 */

// A query that came back empty, as it was run.
export interface EmptyPromQLQuery {
  // With the dashboard's variables filled in.
  query: string;
  startDate: Date;
  endDate: Date;
  // The time between two points, where whoever ran it chose one.
  stepInSeconds?: number | undefined;
  // Worked out once, at the end of the time range: a table's.
  isInstant?: boolean | undefined;
  // Which run it was, where someone pressed Run: each is asked about anew.
  run?: number | undefined;
}

export enum EmptyPromQLReasonKind {
  UnknownMetric = "UnknownMetric",
  NoData = "NoData",
  MissingLabels = "MissingLabels",
  NoMatch = "NoMatch",
  NoBucketLabel = "NoBucketLabel",
  ShortRange = "ShortRange",
  NothingMatched = "NothingMatched",
}

/*
 * A reason, with the names in it as the query writes them, or as a query has
 * to write them.
 */
export type EmptyPromQLReason =
  | {
      kind: EmptyPromQLReasonKind.UnknownMetric;
      metric: string;
      // Names that metrics have which are like it, the closest first.
      suggestions: Array<string>;
    }
  | {
      kind: EmptyPromQLReasonKind.NoData;
      metric: string;
      // How long before the time range it looks: "1w" for `offset 1w`.
      earlierBy: string | null;
    }
  | {
      kind: EmptyPromQLReasonKind.MissingLabels;
      metric: string;
      missing: Array<string>;
      // Those the metric has, the ones like the missing first.
      labels: Array<string>;
      // How many it has besides.
      moreLabels: number;
    }
  | {
      kind: EmptyPromQLReasonKind.NoMatch;
      metric: string;
      matchers: Array<string>;
    }
  | { kind: EmptyPromQLReasonKind.NoBucketLabel }
  | {
      kind: EmptyPromQLReasonKind.ShortRange;
      metric: string;
      functionName: string;
      range: string;
      // A range with enough points in it, where that is known.
      enough: string | null;
    }
  | { kind: EmptyPromQLReasonKind.NothingMatched };

const MINUTE_MS: number = 60 * 1000;

// How long an answer is kept.
export const EMPTY_PROMQL_REASONS_KEPT_FOR_MS: number = 5 * MINUTE_MS;

const readText: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  return typeof value === "string" && value ? value : null;
};

const readTexts: (value: unknown) => Array<string> = (
  value: unknown,
): Array<string> => {
  return Array.isArray(value)
    ? value.filter((text: unknown): text is string => {
        return readText(text) !== null;
      })
    : [];
};

/*
 * A reason as the server tells it. One this page has no words for, from a
 * server newer than the page, is left out.
 */
const readReason: (data: unknown) => EmptyPromQLReason | null = (
  data: unknown,
): EmptyPromQLReason | null => {
  const told: JSONObject = (data || {}) as JSONObject;
  const kind: unknown = told["kind"];

  if (kind === EmptyPromQLReasonKind.NoBucketLabel) {
    return { kind: EmptyPromQLReasonKind.NoBucketLabel };
  }

  if (kind === EmptyPromQLReasonKind.NothingMatched) {
    return { kind: EmptyPromQLReasonKind.NothingMatched };
  }

  // Every other reason is about a metric.
  const metric: string | null = readText(told["metric"]);

  if (!metric) {
    return null;
  }

  if (kind === EmptyPromQLReasonKind.UnknownMetric) {
    return {
      kind: EmptyPromQLReasonKind.UnknownMetric,
      metric,
      suggestions: readTexts(told["suggestions"]),
    };
  }

  if (kind === EmptyPromQLReasonKind.NoData) {
    return {
      kind: EmptyPromQLReasonKind.NoData,
      metric,
      earlierBy: readText(told["earlierBy"]),
    };
  }

  if (kind === EmptyPromQLReasonKind.MissingLabels) {
    const missing: Array<string> = readTexts(told["missing"]);

    return missing.length > 0
      ? {
          kind: EmptyPromQLReasonKind.MissingLabels,
          metric,
          missing,
          labels: readTexts(told["labels"]),
          moreLabels: Number(told["moreLabels"]) || 0,
        }
      : null;
  }

  if (kind === EmptyPromQLReasonKind.NoMatch) {
    const matchers: Array<string> = readTexts(told["matchers"]);

    return matchers.length > 0
      ? { kind: EmptyPromQLReasonKind.NoMatch, metric, matchers }
      : null;
  }

  if (kind === EmptyPromQLReasonKind.ShortRange) {
    const functionName: string | null = readText(told["function"]);
    const range: string | null = readText(told["range"]);

    return functionName && range
      ? {
          kind: EmptyPromQLReasonKind.ShortRange,
          metric,
          functionName,
          range,
          enough: readText(told["enough"]),
        }
      : null;
  }

  return null;
};

interface AskedQuery {
  askedAtMs: number;
  reasons: Promise<Array<EmptyPromQLReason>>;
}

const askedQueries: Map<string, AskedQuery> = new Map<string, AskedQuery>();

export default class EmptyPromQLQueryUtil {
  /*
   * What makes two questions the same one. A board that refreshes looks at a
   * later time with every refresh, so the end of the range counts by the
   * minutes an answer is kept for, and its length by the minute.
   */
  public static getKey(query: EmptyPromQLQuery): string {
    const startMs: number = query.startDate.getTime();
    const endMs: number = query.endDate.getTime();

    return JSON.stringify([
      ProjectUtil.getCurrentProjectId()?.toString() || "",
      query.query,
      Boolean(query.isInstant),
      query.stepInSeconds || 0,
      query.run || 0,
      Math.floor(endMs / EMPTY_PROMQL_REASONS_KEPT_FOR_MS),
      Math.round((endMs - startMs) / MINUTE_MS),
    ]);
  }

  /*
   * Why it came back empty, the most serious reason first. None where that
   * cannot be told, or the server could not be asked.
   */
  public static getReasons(
    query: EmptyPromQLQuery,
  ): Promise<Array<EmptyPromQLReason>> {
    const nowMs: number = OneUptimeDate.getCurrentDate().getTime();

    askedQueries.forEach((asked: AskedQuery, key: string): void => {
      if (nowMs - asked.askedAtMs >= EMPTY_PROMQL_REASONS_KEPT_FOR_MS) {
        askedQueries.delete(key);
      }
    });

    const key: string = this.getKey(query);
    const kept: AskedQuery | undefined = askedQueries.get(key);

    if (kept) {
      return kept.reasons;
    }

    const reasons: Promise<Array<EmptyPromQLReason>> = this.ask(query).catch(
      (): Array<EmptyPromQLReason> => {
        // They are a help: the widget says that it has no data without them.
        return [];
      },
    );

    askedQueries.set(key, { askedAtMs: nowMs, reasons });

    return reasons;
  }

  private static async ask(
    query: EmptyPromQLQuery,
  ): Promise<Array<EmptyPromQLReason>> {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.post<JSONObject>({
        url: URL.fromString(APP_API_URL.toString()).addRoute(
          "/telemetry/metrics/explain-empty-query",
        ),
        data: {
          query: query.query,
          startTime: query.startDate.toISOString(),
          endTime: query.endDate.toISOString(),
          ...(query.stepInSeconds
            ? { stepInSeconds: query.stepInSeconds }
            : {}),
          ...(query.isInstant ? { isInstant: true } : {}),
        },
        headers: ModelAPI.getCommonHeaders(),
      });

    if (response instanceof HTTPErrorResponse) {
      throw response;
    }

    const told: unknown = response.data["reasons"];
    const reasons: Array<EmptyPromQLReason> = [];

    for (const item of Array.isArray(told) ? told : []) {
      const reason: EmptyPromQLReason | null = readReason(item);

      if (reason) {
        reasons.push(reason);
      }
    }

    return reasons;
  }
}
