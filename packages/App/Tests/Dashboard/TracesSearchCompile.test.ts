import { describe, expect, test } from "@jest/globals";
import EqualTo from "Common/Types/BaseDatabase/EqualTo";
import GreaterThan from "Common/Types/BaseDatabase/GreaterThan";
import GreaterThanOrEqual from "Common/Types/BaseDatabase/GreaterThanOrEqual";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import Includes from "Common/Types/BaseDatabase/Includes";
import LessThan from "Common/Types/BaseDatabase/LessThan";
import LessThanOrEqual from "Common/Types/BaseDatabase/LessThanOrEqual";
import NotEqual from "Common/Types/BaseDatabase/NotEqual";
import Search from "Common/Types/BaseDatabase/Search";
import Wildcard from "Common/Types/BaseDatabase/Wildcard";
import { JSONObject, ObjectType } from "Common/Types/JSON";
import { SpanStatus } from "Common/Models/AnalyticsModels/Span";
import { buildSearchTokenValue } from "Common/Types/Telemetry/TelemetrySearchQuery";
import {
  ParsedTraceSearch,
  TraceAttributeFilters,
  TraceDurationFilter,
  TraceSearchChip,
  applyTraceDurationToPayload,
  compileTraceAttributeFilters,
  getTraceChipFacetKey,
  getTraceChosenFacetKeys,
  hasTraceDurationFilter,
  isTraceFieldOfFacet,
  parseTraceSearch,
  resolveTraceSearchChip,
  toSpanKind,
  toSpanStatusCode,
  toTraceDurationFilter,
  toTraceDurationQueryValue,
} from "../../FeatureSet/Dashboard/src/Components/Traces/TracesSearchCompile";

/*
 * The traces explorer runs on two transports — a Query<Span> for the list and
 * a JSON body for the histogram / facets — and used to build them from two
 * different readings of the search bar. These tests pin the property that
 * replaced that: one token list, compiled once, so a filter cannot narrow the
 * table under a chart that keeps counting the rows it hides.
 */

/** Compile a search string alone, with no chips and no page scope. */
function compileSearch(search: string): TraceAttributeFilters {
  const parsed: ParsedTraceSearch = parseTraceSearch(search);

  return compileTraceAttributeFilters({
    chipValues: {},
    parsed: parsed.attributeFilters,
    legacyContainsChips: {},
    scope: {},
  });
}

/** Compile one `attributes.<key>` chip, as a facet click would produce it. */
function compileChip(key: string, value: string): TraceAttributeFilters {
  return compileTraceAttributeFilters({
    chipValues: { [key]: [value] },
    parsed: [],
    legacyContainsChips: {},
    scope: {},
  });
}

describe("attribute operators reach BOTH transports", () => {
  test("@k:a* is a wildcard on the list query and on the wire", () => {
    const compiled: TraceAttributeFilters = compileSearch("@k:a*");

    expect(compiled.queryAttributes["k"]).toBeInstanceOf(Wildcard);
    expect((compiled.queryAttributes["k"] as Wildcard<string>).values).toEqual([
      "a*",
    ]);
    expect(compiled.payloadAttributes["k"]).toEqual({
      _type: ObjectType.Wildcard,
      value: ["a*"],
    });
  });

  test("-@k:v excludes rather than dropping the negation", () => {
    const compiled: TraceAttributeFilters = compileSearch("-@k:v");

    expect(compiled.queryAttributes["k"]).toBeInstanceOf(NotEqual);
    expect((compiled.queryAttributes["k"] as NotEqual<string>).value).toBe("v");
    expect(compiled.payloadAttributes["k"]).toEqual({
      _type: ObjectType.NotEqual,
      value: "v",
    });
  });

  test("@k:>100 compares numerically, not as the string '>100'", () => {
    const compiled: TraceAttributeFilters = compileSearch("@k:>100");

    expect(compiled.queryAttributes["k"]).toBeInstanceOf(GreaterThan);
    expect(
      (compiled.queryAttributes["k"] as GreaterThan<number | string>).value,
    ).toBe(100);
    expect(compiled.payloadAttributes["k"]).toEqual({
      _type: ObjectType.GreaterThan,
      value: 100,
    });
  });

  test("@k:(a OR b) is an any-of list", () => {
    const compiled: TraceAttributeFilters = compileSearch("@k:(a OR b)");

    expect(compiled.queryAttributes["k"]).toBeInstanceOf(Includes);
    expect((compiled.queryAttributes["k"] as Includes).values).toEqual([
      "a",
      "b",
    ]);
    expect(compiled.payloadAttributes["k"]).toEqual({
      _type: ObjectType.Includes,
      value: ["a", "b"],
    });
  });

  test("@k:~text still means contains, and no longer rides attributeSearches", () => {
    const compiled: TraceAttributeFilters = compileSearch("@k:~text");

    expect(compiled.queryAttributes["k"]).toBeInstanceOf(Search);
    expect(compiled.payloadAttributes["k"]).toEqual({
      _type: ObjectType.Search,
      value: "text",
    });
    expect(compiled.payloadAttributeSearches).toEqual({});
  });

  test("a plain value stays a plain equality on both transports", () => {
    const compiled: TraceAttributeFilters = compileSearch("@http.method:GET");

    expect(compiled.queryAttributes["http.method"]).toBe("GET");
    expect(compiled.payloadAttributes["http.method"]).toBe("GET");
  });
});

describe("every filter on one attribute applies", () => {
  const RANGE_ON_THE_WIRE: Array<JSONObject> = [
    { _type: ObjectType.GreaterThanOrEqual, value: 500 },
    { _type: ObjectType.LessThanOrEqual, value: 599 },
  ];

  // The list's conditions as the request to the server writes them.
  function onTheWire(value: unknown): unknown {
    return JSON.parse(JSON.stringify(value));
  }

  test("two typed halves are a range, on the list and on the wire", () => {
    const compiled: TraceAttributeFilters = compileSearch(
      "@http.status_code:>=500 @http.status_code:<=599",
    );

    expect(compiled.queryAttributes["http.status_code"]).toStrictEqual([
      new GreaterThanOrEqual(500),
      new LessThanOrEqual(599),
    ]);
    expect(compiled.payloadAttributes["http.status_code"]).toEqual(
      RANGE_ON_THE_WIRE,
    );
  });

  test("so are a chip and a typed half", () => {
    const compiled: TraceAttributeFilters = compileTraceAttributeFilters({
      chipValues: { "http.status_code": [">=500"] },
      parsed: parseTraceSearch("@http.status_code:<=599").attributeFilters,
      legacyContainsChips: {},
      scope: {},
    });

    expect(compiled.queryAttributes["http.status_code"]).toStrictEqual([
      new GreaterThanOrEqual(500),
      new LessThanOrEqual(599),
    ]);
    expect(compiled.payloadAttributes["http.status_code"]).toEqual(
      RANGE_ON_THE_WIRE,
    );
  });

  test("a two-sided pattern keeps both its sides", () => {
    const compiled: TraceAttributeFilters = compileSearch("@k:a* @k:*z");

    expect(compiled.queryAttributes["k"]).toStrictEqual([
      new Wildcard(["a*"]),
      new Wildcard(["*z"]),
    ]);
    expect(compiled.payloadAttributes["k"]).toEqual([
      { _type: ObjectType.Wildcard, value: ["a*"] },
      { _type: ObjectType.Wildcard, value: ["*z"] },
    ]);
  });

  test("a chip's plain value stays beside what is typed", () => {
    /*
     * The typed filter took the chip's place, and the chip stayed above the
     * results as if it were applied.
     */
    const compiled: TraceAttributeFilters = compileTraceAttributeFilters({
      chipValues: { "http.status_code": ["503"] },
      parsed: parseTraceSearch("@http.status_code:>=500").attributeFilters,
      legacyContainsChips: {},
      scope: {},
    });

    expect(compiled.payloadAttributes["http.status_code"]).toEqual([
      { _type: ObjectType.EqualTo, value: "503" },
      { _type: ObjectType.GreaterThanOrEqual, value: 500 },
    ]);
    expect(onTheWire(compiled.queryAttributes["http.status_code"])).toEqual(
      compiled.payloadAttributes["http.status_code"],
    );
  });

  test("a saved view's contains chip stays beside what is typed", () => {
    const compiled: TraceAttributeFilters = compileTraceAttributeFilters({
      chipValues: {},
      parsed: parseTraceSearch("@db.statement:SELECT*").attributeFilters,
      legacyContainsChips: { "db.statement": "users" },
      scope: {},
    });

    expect(compiled.queryAttributes["db.statement"]).toStrictEqual([
      new Wildcard(["SELECT*"]),
      new Search("users"),
    ]);
    // The endpoints AND the two fields.
    expect(compiled.payloadAttributes["db.statement"]).toEqual({
      _type: ObjectType.Wildcard,
      value: ["SELECT*"],
    });
    expect(compiled.payloadAttributeSearches).toEqual({
      "db.statement": "users",
    });
  });
});

describe("attributeSearches is legacy-only", () => {
  test("a saved view's contains chip still travels as attributeSearches", () => {
    const compiled: TraceAttributeFilters = compileTraceAttributeFilters({
      chipValues: {},
      parsed: [],
      legacyContainsChips: { "db.statement": "SELECT" },
      scope: {},
    });

    expect(compiled.queryAttributes["db.statement"]).toBeInstanceOf(Search);
    expect(compiled.payloadAttributeSearches).toEqual({
      "db.statement": "SELECT",
    });
    expect(compiled.payloadAttributes["db.statement"]).toBeUndefined();
  });

  test("a contains chip on the page's own attribute applies beside its scope", () => {
    const compiled: TraceAttributeFilters = compileTraceAttributeFilters({
      chipValues: {},
      parsed: [],
      legacyContainsChips: { "resource.host.name": "prod" },
      scope: { "resource.host.name": "prod-01" },
    });

    expect(compiled.queryAttributes["resource.host.name"]).toStrictEqual([
      new EqualTo("prod-01"),
      new Search("prod"),
    ]);
    // The endpoints AND the two fields.
    expect(compiled.payloadAttributes["resource.host.name"]).toBe("prod-01");
    expect(compiled.payloadAttributeSearches).toEqual({
      "resource.host.name": "prod",
    });
  });
});

describe("a filter on the attribute the page is scoped by", () => {
  test("applies beside the page's value, on both transports", () => {
    /*
     * The page's value took its place without a word: the Traces of web-01
     * listed every span of web-01 under a filter for web-02.
     */
    const compiled: TraceAttributeFilters = compileTraceAttributeFilters({
      chipValues: { "resource.host.name": ["web-*"] },
      parsed: parseTraceSearch("@resource.host.name:web-02").attributeFilters,
      legacyContainsChips: {},
      scope: { "resource.host.name": "web-01" },
    });

    expect(compiled.queryAttributes["resource.host.name"]).toStrictEqual([
      new EqualTo("web-01"),
      new Wildcard(["web-*"]),
      new EqualTo("web-02"),
    ]);
    expect(compiled.payloadAttributes["resource.host.name"]).toEqual([
      { _type: ObjectType.EqualTo, value: "web-01" },
      { _type: ObjectType.Wildcard, value: ["web-*"] },
      { _type: ObjectType.EqualTo, value: "web-02" },
    ]);
  });

  test("applies beside a scope that only the list reads", () => {
    const compiled: TraceAttributeFilters = compileTraceAttributeFilters({
      chipValues: {},
      parsed: parseTraceSearch("@http.route:*/new @env:prod").attributeFilters,
      legacyContainsChips: {},
      scope: {},
      listOnlyScope: {
        "http.route": new Search("checkout") as never,
        env: ["prod", "staging"],
        "db.system": ["mysql", "postgresql"],
      },
    });

    expect(compiled.queryAttributes).toStrictEqual({
      "http.route": [new Search("checkout"), new Wildcard(["*/new"])],
      env: [new Includes(["prod", "staging"]), new EqualTo("prod")],
      "db.system": ["mysql", "postgresql"],
    });
    // The chart and the counts read what was typed.
    expect(compiled.payloadAttributes).toEqual({
      "http.route": { _type: ObjectType.Wildcard, value: ["*/new"] },
      env: "prod",
    });
  });
});

describe("a sidebar value keeps whatever the data holds", () => {
  test("a literal * in a facet value stays literal on both transports", () => {
    const chipValue: string = buildSearchTokenValue("/api/*");
    const compiled: TraceAttributeFilters = compileChip(
      "http.route",
      chipValue,
    );

    expect(compiled.queryAttributes["http.route"]).toBe("/api/*");
    expect(compiled.payloadAttributes["http.route"]).toBe("/api/*");
  });

  test("a facet value with spaces round-trips through the chip", () => {
    const chipValue: string = buildSearchTokenValue("SELECT wp_options");
    const compiled: TraceAttributeFilters = compileChip(
      "db.statement",
      chipValue,
    );

    expect(compiled.queryAttributes["db.statement"]).toBe("SELECT wp_options");
  });

  test("two chips on one key both apply instead of overwriting", () => {
    const compiled: TraceAttributeFilters = compileTraceAttributeFilters({
      chipValues: { "http.method": ["GET", "POST"] },
      parsed: [],
      legacyContainsChips: {},
      scope: {},
    });

    expect(
      (compiled.queryAttributes["http.method"] as Includes).values,
    ).toEqual(["GET", "POST"]);
  });
});

describe("typed and chipped known fields compile identically", () => {
  test("status:error is submitted as text, not chipped as a string", () => {
    const chip: TraceSearchChip | null = resolveTraceSearchChip(
      "status",
      "error",
    );
    const parsed: ParsedTraceSearch = parseTraceSearch("status:error");

    expect(chip).toBeNull();
    expect(parsed.fieldFilters).toEqual({ statusCode: ["error"] });
    expect(toSpanStatusCode("error")).toBe(SpanStatus.Error);
    // The facet sidebar hands back the numeric string ClickHouse returns.
    expect(toSpanStatusCode(String(SpanStatus.Error))).toBe(SpanStatus.Error);
  });

  test("kind:server is submitted as text and mapped to the OTel enum", () => {
    const chip: TraceSearchChip | null = resolveTraceSearchChip(
      "kind",
      "server",
    );
    const parsed: ParsedTraceSearch = parseTraceSearch("kind:server");

    expect(chip).toBeNull();
    expect(parsed.fieldFilters).toEqual({ kind: ["server"] });
    expect(toSpanKind("server")).toBe("SPAN_KIND_SERVER");
    // An already-mapped value (a facet click) survives unchanged.
    expect(toSpanKind("SPAN_KIND_SERVER")).toBe("SPAN_KIND_SERVER");
  });

  test("duration:>500 is submitted as text and read once for both transports", () => {
    const chip: TraceSearchChip | null = resolveTraceSearchChip(
      "duration",
      ">500",
    );
    const parsed: ParsedTraceSearch = parseTraceSearch("duration:>500");

    expect(chip).toBeNull();
    expect(parsed.fieldFilters).toEqual({ durationUnixNano: [">500"] });

    const duration: TraceDurationFilter = toTraceDurationFilter(">500");

    expect(duration).toEqual({ minDurationNano: 500 * 1_000_000 });
  });

  test("duration:<200 and duration:200 read as an upper bound and an exact", () => {
    expect(toTraceDurationFilter("<200")).toEqual({
      maxDurationNano: 200 * 1_000_000,
    });
    expect(toTraceDurationFilter("200")).toEqual({
      exactDurationNano: 200 * 1_000_000,
    });
  });

  test("a duration naming no number yields no bound at all", () => {
    expect(toTraceDurationFilter(">")).toEqual({});
    expect(toTraceDurationFilter("fast")).toEqual({});
    expect(toTraceDurationFilter(">=")).toEqual({});
    expect(toTraceDurationFilter("<=soon")).toEqual({});
  });

  /*
   * Regression (#9714): the grammar accepts `duration:>=5000`, but the
   * parser read it as `>` followed by "=5000", which is no number, so the
   * search bar showed a filter that applied nothing.
   */
  test("duration:>=N and duration:<=N read as inclusive bounds", () => {
    const parsed: ParsedTraceSearch = parseTraceSearch("duration:>=5000");

    expect(parsed.fieldFilters).toEqual({ durationUnixNano: [">=5000"] });
    expect(toTraceDurationFilter(">=5000")).toEqual({
      atLeastDurationNano: 5000 * 1_000_000,
    });
    expect(toTraceDurationFilter("<=200")).toEqual({
      atMostDurationNano: 200 * 1_000_000,
    });
    expect(toTraceDurationFilter(" >= 2.5 ")).toEqual({
      atLeastDurationNano: 2.5 * 1_000_000,
    });
  });

  test("each bound becomes the span list's comparison for its column", () => {
    const atLeast: unknown = toTraceDurationQueryValue(
      toTraceDurationFilter(">=5000"),
    );
    expect(atLeast).toBeInstanceOf(GreaterThanOrEqual);
    expect((atLeast as GreaterThanOrEqual<number>).value).toBe(
      5000 * 1_000_000,
    );

    expect(
      toTraceDurationQueryValue(toTraceDurationFilter(">500")),
    ).toBeInstanceOf(GreaterThan);
    expect(
      toTraceDurationQueryValue(toTraceDurationFilter("<200")),
    ).toBeInstanceOf(LessThan);
    expect(
      toTraceDurationQueryValue(toTraceDurationFilter("<=200")),
    ).toBeInstanceOf(LessThanOrEqual);
    expect(toTraceDurationQueryValue(toTraceDurationFilter("750"))).toBe(
      750 * 1_000_000,
    );
    expect(toTraceDurationQueryValue({})).toBeUndefined();
  });

  test("an inclusive floor and ceiling together are one BETWEEN", () => {
    const between: unknown = toTraceDurationQueryValue({
      atLeastDurationNano: 1,
      atMostDurationNano: 9,
    });

    expect(between).toBeInstanceOf(InBetween);
    expect((between as InBetween<number>).startValue).toBe(1);
    expect((between as InBetween<number>).endValue).toBe(9);
  });

  test("the payload carries each bound under its own key, and nothing else", () => {
    const payload: JSONObject = { serviceIds: ["a"] };

    applyTraceDurationToPayload(payload, toTraceDurationFilter(">=5000"));

    expect(payload).toEqual({
      serviceIds: ["a"],
      atLeastDurationNano: 5000 * 1_000_000,
    });

    const strict: JSONObject = {};
    applyTraceDurationToPayload(strict, toTraceDurationFilter("<200"));
    expect(strict).toEqual({ maxDurationNano: 200 * 1_000_000 });

    const none: JSONObject = {};
    applyTraceDurationToPayload(none, toTraceDurationFilter("fast"));
    expect(none).toEqual({});
  });

  test("hasTraceDurationFilter is true for any bound, and false for none", () => {
    expect(hasTraceDurationFilter(null)).toBe(false);
    expect(hasTraceDurationFilter(undefined)).toBe(false);
    expect(hasTraceDurationFilter({})).toBe(false);
    expect(hasTraceDurationFilter({ atLeastDurationNano: NaN })).toBe(false);
    expect(hasTraceDurationFilter({ atLeastDurationNano: 0 })).toBe(true);
    expect(hasTraceDurationFilter({ exactDurationNano: 5 })).toBe(true);
  });

  test("an unmapped known field still chips, through its column alias", () => {
    expect(resolveTraceSearchChip("service", "651a0000000000000000")).toEqual({
      facetKey: "primaryEntityId",
      value: "651a0000000000000000",
    });
    expect(resolveTraceSearchChip("name", '"SELECT wp_options"')).toEqual({
      facetKey: "name",
      value: "SELECT wp_options",
    });
  });

  test("a value carrying grammar is never chipped, whatever the field", () => {
    expect(resolveTraceSearchChip("k", "a*")).toBeNull();
    expect(resolveTraceSearchChip("k", ">100")).toBeNull();
    expect(resolveTraceSearchChip("k", "~text")).toBeNull();
    expect(resolveTraceSearchChip("k", "(a OR b)")).toBeNull();
    expect(resolveTraceSearchChip("k", "*")).toBeNull();
  });

  test("an attribute chip is written back as a grammar token", () => {
    const chip: TraceSearchChip | null = resolveTraceSearchChip(
      "http.route",
      '"/api/v1"',
    );

    expect(chip).toEqual({
      facetKey: "attributes.http.route",
      value: "/api/v1",
    });
  });

  test("a typed @k:a* and a hand-written a* chip compile to the same filter", () => {
    const typed: TraceAttributeFilters = compileSearch("@k:a*");
    const chipped: TraceAttributeFilters = compileChip("k", "a*");

    expect(chipped.payloadAttributes["k"]).toEqual(
      typed.payloadAttributes["k"] as JSONObject,
    );
  });
});

describe("the rest of the search string", () => {
  test("free text is the span-name search, with quotes resolved", () => {
    const parsed: ParsedTraceSearch = parseTraceSearch(
      'checkout "SELECT wp_options"',
    );

    expect(parsed.freeText).toBe("checkout SELECT wp_options");
    expect(parsed.fieldFilters).toEqual({});
    expect(parsed.attributeFilters).toEqual([]);
  });

  test("an any-of list on a known field fans out into its values", () => {
    expect(parseTraceSearch("status:(ok OR error)").fieldFilters).toEqual({
      statusCode: ["ok", "error"],
    });
  });

  test("prose containing a colon stays prose", () => {
    const parsed: ParsedTraceSearch = parseTraceSearch(
      "timeout at 12:30 on https://example.com",
    );

    expect(parsed.fieldFilters).toEqual({});
    expect(parsed.freeText).toBe("timeout at 12:30 on https://example.com");
  });

  test("a field name followed by a space still finds its value", () => {
    expect(parseTraceSearch("name: POST").fieldFilters).toEqual({
      name: ["POST"],
    });
  });
});

/*
 * A facet with a value chosen is counted without its own selection
 * (FacetCountPlan). These say which facet a chip chooses in and whether a
 * typed field filters on it; the viewer's wiring is rendered in Common's
 * ExplorerFacetMultiSelect.
 */
describe("the facet a traces chip chooses in", () => {
  const ATTRIBUTE_FACETS: ReadonlySet<string> = new Set<string>([
    "resource.host.name",
    "resource.service.instance.id",
  ]);

  test("a column chip counts its column's facet; a Service chip the Service facet", () => {
    expect(getTraceChipFacetKey("statusCode", ATTRIBUTE_FACETS)).toBe(
      "statusCode",
    );
    expect(getTraceChipFacetKey("kind", ATTRIBUTE_FACETS)).toBe("kind");
    expect(getTraceChipFacetKey("serviceId", ATTRIBUTE_FACETS)).toBe(
      "primaryEntityId",
    );
    expect(getTraceChipFacetKey("primaryEntityId", ATTRIBUTE_FACETS)).toBe(
      "primaryEntityId",
    );
  });

  test("an attribute chip counts its attribute facet only when the sidebar lists one", () => {
    expect(
      getTraceChipFacetKey("attributes.resource.host.name", ATTRIBUTE_FACETS),
    ).toBe("resource.host.name");
    expect(
      getTraceChipFacetKey("attributes.http.route", ATTRIBUTE_FACETS),
    ).toBeNull();
    expect(
      getTraceChipFacetKey("attributeSearches.http.route", ATTRIBUTE_FACETS),
    ).toBeNull();
  });

  test("the chosen facets: the reader's chips, each facet once, never the page's", () => {
    expect(
      getTraceChosenFacetKeys(
        [
          { facetKey: "statusCode" },
          { facetKey: "statusCode" },
          { facetKey: "attributes.resource.host.name" },
          { facetKey: "primaryEntityId", readOnly: true },
          { facetKey: "traceId" },
        ],
        ATTRIBUTE_FACETS,
      ).sort(),
    ).toEqual(["resource.host.name", "statusCode", "traceId"]);
  });

  test("a facet with one value to choose is not asked for on its own", () => {
    expect(
      getTraceChosenFacetKeys([{ facetKey: "hasException" }], ATTRIBUTE_FACETS),
    ).toEqual([]);
  });

  test("a typed field filters on its own facet; service: on the Service facet", () => {
    expect(isTraceFieldOfFacet("statusCode", "statusCode")).toBe(true);
    expect(isTraceFieldOfFacet("kind", "statusCode")).toBe(false);
    expect(isTraceFieldOfFacet("primaryEntityId", "primaryEntityId")).toBe(
      true,
    );
    expect(isTraceFieldOfFacet("serviceId", "primaryEntityId")).toBe(true);
    expect(isTraceFieldOfFacet("statusCode", "primaryEntityId")).toBe(false);
  });
});
