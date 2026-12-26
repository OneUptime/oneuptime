import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import { JSONObject } from "../../../Types/JSON";
import TelemetryLoadErrorUtil, {
  TelemetryLoadError,
  TelemetryLoadErrorKind,
} from "../../Utils/Telemetry/TelemetryLoadError";
import {
  FacetCountAnswer,
  FacetCountRequestPart,
  mergeFacetCountAnswers,
  readFacetCountAnswer,
} from "./FacetCountPlan";

/*
 * Sending the requests of a plan (FacetCountPlan), and what to say of the
 * facets whose count did not come back.
 */

// The answer of a request that failed with `error`.
const withoutCounts: (
  facetKeys: ReadonlyArray<string>,
  error: unknown,
) => FacetCountAnswer = (
  facetKeys: ReadonlyArray<string>,
  error: unknown,
): FacetCountAnswer => {
  const reason: TelemetryLoadError = TelemetryLoadErrorUtil.fromError(error);

  if (reason.kind === TelemetryLoadErrorKind.TimedOut) {
    return { facets: {}, timedOutFacets: [...facetKeys] };
  }

  return {
    facets: {},
    timedOutFacets: [],
    failedFacets: Object.fromEntries(
      facetKeys.map((key: string): [string, string] => {
        return [key, reason.message];
      }),
    ),
  };
};

/*
 * The answer to a plan; `ask` sends one of its requests. A request that fails
 * takes no other's counts with it: its facets are named as the server names
 * the ones it could not count. Only when every request fails is there nothing
 * to show, and the first failure is thrown.
 */
export const askFacetCounts: (
  parts: ReadonlyArray<FacetCountRequestPart>,
  ask: (part: FacetCountRequestPart) => Promise<{ data: JSONObject }>,
) => Promise<FacetCountAnswer> = async (
  parts: ReadonlyArray<FacetCountRequestPart>,
  ask: (part: FacetCountRequestPart) => Promise<{ data: JSONObject }>,
): Promise<FacetCountAnswer> => {
  const results: Array<PromiseSettledResult<{ data: JSONObject }>> =
    await Promise.allSettled(parts.map(ask));

  const failures: Array<PromiseRejectedResult> = results.filter(
    (
      result: PromiseSettledResult<{ data: JSONObject }>,
    ): result is PromiseRejectedResult => {
      return result.status === "rejected";
    },
  );

  if (failures.length > 0 && failures.length === results.length) {
    throw failures[0]!.reason;
  }

  return mergeFacetCountAnswers(
    parts,
    results.map(
      (
        result: PromiseSettledResult<{ data: JSONObject }>,
        index: number,
      ): FacetCountAnswer => {
        return result.status === "fulfilled"
          ? readFacetCountAnswer(result.value.data)
          : withoutCounts(parts[index]!.facetKeys, result.reason);
      },
    ),
  );
};

// The facets of a sidebar that have no counts.
export interface UncountedFacets {
  keys: Set<string>;
  // What the note above the facets says, when a count is missing.
  notice: TelemetryLoadError | undefined;
}

export const getUncountedFacets: (data: {
  timedOutFacets?: ReadonlyArray<string> | undefined;
  failedFacets?: Record<string, string> | undefined;
  // Why no facet was counted at all.
  facetError?: TelemetryLoadError | undefined;
}) => UncountedFacets = (data: {
  timedOutFacets?: ReadonlyArray<string> | undefined;
  failedFacets?: Record<string, string> | undefined;
  facetError?: TelemetryLoadError | undefined;
}): UncountedFacets => {
  const timedOut: ReadonlyArray<string> = data.timedOutFacets || [];
  const failed: Record<string, string> = data.failedFacets || {};
  const failedKeys: Array<string> = Object.keys(failed);

  let notice: TelemetryLoadError | undefined = data.facetError;

  if (!notice && failedKeys.length > 0) {
    notice = {
      kind: TelemetryLoadErrorKind.Failed,
      // The note has words of its own where the server said none.
      message: Object.values(failed).find(Boolean) || "",
    };
  }

  if (!notice && timedOut.length > 0) {
    notice = { kind: TelemetryLoadErrorKind.TimedOut, message: "" };
  }

  return { keys: new Set<string>([...timedOut, ...failedKeys]), notice };
};

// As the server says it of a request that ends there.
const TIMED_OUT_MESSAGE: string =
  "This query took too long and was stopped before it finished. Try a shorter time range or more specific filters.";

/*
 * For a page with no place to say that a count is missing: a facet that was
 * not counted is an error to it, and never a count of 0.
 */
export const requireFacetCounts: (data: JSONObject) => void = (
  data: JSONObject,
): void => {
  const notice: TelemetryLoadError | undefined = getUncountedFacets(
    readFacetCountAnswer(data),
  ).notice;

  if (notice?.kind === TelemetryLoadErrorKind.TimedOut) {
    throw new HTTPErrorResponse(504, { error: TIMED_OUT_MESSAGE }, {});
  }

  if (notice) {
    throw new HTTPErrorResponse(500, { error: notice.message }, {});
  }
};
