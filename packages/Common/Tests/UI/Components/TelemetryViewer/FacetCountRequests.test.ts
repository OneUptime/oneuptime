import { describe, expect, test } from "@jest/globals";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import { JSONObject } from "../../../../Types/JSON";
import {
  FacetCountAnswer,
  FacetCountRequestPart,
  planFacetCountRequests,
} from "../../../../UI/Components/TelemetryViewer/FacetCountPlan";
import {
  UncountedFacets,
  askFacetCounts,
  getUncountedFacets,
  requireFacetCounts,
} from "../../../../UI/Components/TelemetryViewer/FacetCountRequests";
import { TelemetryLoadErrorKind } from "../../../../UI/Utils/Telemetry/TelemetryLoadError";

/*
 * The counts of the filters come from several requests, and each may fail:
 * the others' counts stay, and the page names the ones that are missing.
 */

const PARTS: Array<FacetCountRequestPart> = planFacetCountRequests({
  facetKeys: ["primaryEntityId", "statusCode", "kind"],
  selectedFacetKeys: ["statusCode"],
});

const SHARED_COUNTS: JSONObject = {
  facets: {
    primaryEntityId: [{ value: "svc", count: 4 }],
    kind: [{ value: "SPAN_KIND_SERVER", count: 4 }],
  },
  timedOutFacets: [],
};

function failure(status: number, message: string): HTTPErrorResponse {
  return new HTTPErrorResponse(status, { error: message }, {});
}

// Asks for the plan's counts; the request for the chosen facet fails.
async function askWithFailure(error: unknown): Promise<FacetCountAnswer> {
  return askFacetCounts(
    PARTS,
    async (part: FacetCountRequestPart): Promise<{ data: JSONObject }> => {
      if (part.withoutSelectionOf) {
        throw error;
      }

      return { data: SHARED_COUNTS };
    },
  );
}

describe("askFacetCounts", () => {
  test("REGRESSION: a request that fails leaves the counts of the others", async () => {
    const answer: FacetCountAnswer = await askWithFailure(
      failure(500, "The query read too many rows."),
    );

    expect(answer).toEqual({
      facets: SHARED_COUNTS["facets"],
      timedOutFacets: [],
      failedFacets: { statusCode: "The query read too many rows." },
    });
  });

  test("a request stopped at the time limit names its facets as stopped", async () => {
    const answer: FacetCountAnswer = await askWithFailure(
      failure(504, "This query took too long."),
    );

    expect(answer).toEqual({
      facets: SHARED_COUNTS["facets"],
      timedOutFacets: ["statusCode"],
    });
  });

  test("every request failing is thrown, for the page to say", async () => {
    const error: HTTPErrorResponse = failure(400, "Invalid attribute key.");

    await expect(
      askFacetCounts(PARTS, async (): Promise<{ data: JSONObject }> => {
        throw error;
      }),
    ).rejects.toBe(error);
  });
});

describe("getUncountedFacets", () => {
  test("everything counted: nothing to say", () => {
    const uncounted: UncountedFacets = getUncountedFacets({
      timedOutFacets: [],
      failedFacets: {},
    });

    expect(uncounted.keys.size).toBe(0);
    expect(uncounted.notice).toBeUndefined();
  });

  test("a failure is said in the server's words, before a time limit", () => {
    const uncounted: UncountedFacets = getUncountedFacets({
      timedOutFacets: ["name"],
      failedFacets: { kind: "", statusCode: "Too many rows." },
    });

    expect([...uncounted.keys].sort()).toEqual(["kind", "name", "statusCode"]);
    expect(uncounted.notice).toEqual({
      kind: TelemetryLoadErrorKind.Failed,
      message: "Too many rows.",
    });
  });

  test("why nothing was counted at all comes first", () => {
    expect(
      getUncountedFacets({
        timedOutFacets: ["name"],
        facetError: {
          kind: TelemetryLoadErrorKind.Failed,
          message: "Invalid attribute key.",
        },
      }).notice?.message,
    ).toBe("Invalid attribute key.");
  });
});

describe("requireFacetCounts", () => {
  function thrownBy(data: JSONObject): HTTPErrorResponse {
    try {
      requireFacetCounts(data);
    } catch (error) {
      return error as HTTPErrorResponse;
    }

    throw new Error("Nothing was thrown.");
  }

  test("counts that are all there, of the newest rows or of all, are no error", () => {
    expect(() => {
      requireFacetCounts(SHARED_COUNTS);
      requireFacetCounts({ facets: {} });
      requireFacetCounts({ facets: {}, sampledFacets: { kind: 10000 } });
    }).not.toThrow();
  });

  test("a facet stopped at the time limit is an error of time", () => {
    expect(
      thrownBy({ facets: { kind: [] }, timedOutFacets: ["kind"] }).statusCode,
    ).toBe(504);
  });

  test("a facet that failed is an error with what the server said", () => {
    const error: HTTPErrorResponse = thrownBy({
      facets: { kind: [] },
      timedOutFacets: [],
      failedFacets: { kind: "Too many rows." },
    });

    expect(error.statusCode).toBe(500);
    expect(error.message).toBe("Too many rows.");
  });
});
