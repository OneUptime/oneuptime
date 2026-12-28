import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The traces explorer used to name every span entity through the Service
 * table alone. A RUM application's traces tab therefore read
 * "Service: 84858d6c-…" on its locked chip, "unknown service" on every row
 * and in the span panel, and a list of UUIDs in the analytics "Service"
 * split; the Insights tab's scope pill showed the raw id too.
 *
 * The display rules live in Components/Traces/TracesEntityDisplay and are
 * exercised in TracesEntityDisplay.test.ts. What is pinned here is the
 * wiring, which is where this fix can regress without a single thrown error:
 * a viewer that stops passing `entity` to its rows, or builds a chip without
 * going through resolveTraceChipDisplay, just quietly shows the UUID again.
 *
 * The App suite has no renderer (testEnvironment "node", no react), so the
 * sources are read comment-stripped and whitespace-squashed — a prettier
 * re-wrap cannot turn a real regression check into a red herring.
 */

const TRACES_DIR: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
  "Components",
  "Traces",
);

type ReadSourceFunction = (fileName: string) => string;

const readSource: ReadSourceFunction = (fileName: string): string => {
  return fs
    .readFileSync(path.join(TRACES_DIR, fileName), "utf8")
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/(^|[^:"'`])\/\/.*$/gm, "$1 ")
    .replace(/\s+/g, " ")
    .trim();
};

type CountFunction = (haystack: string, needle: string) => number;

const count: CountFunction = (haystack: string, needle: string): number => {
  return haystack.split(needle).length - 1;
};

const TRACES_VIEWER: string = readSource("TracesViewer.tsx");
const TRACE_ROW: string = readSource("TraceRow.tsx");
const SPAN_PANEL: string = readSource("SpanDetailsPanel.tsx");
const ANALYTICS_VIEW: string = readSource("TracesAnalyticsView.tsx");
const TRACES_DASHBOARD: string = readSource("TracesDashboard.tsx");
const ENTITY_DISPLAY: string = readSource("TracesEntityDisplay.ts");

describe("TracesViewer props contract", () => {
  test("declares scopeEntityType as the ServiceType of primaryEntityId", () => {
    expect(TRACES_VIEWER).toContain(
      'import ServiceType from "Common/Types/Telemetry/ServiceType";',
    );
    expect(TRACES_VIEWER).toContain(
      "scopeEntityType?: ServiceType | undefined;",
    );
  });

  test("declares the display-only attribute value override", () => {
    expect(TRACES_VIEWER).toContain(
      "attributeFilterDisplayValues?: Record<string, string> | undefined;",
    );
    // Still declares the key override it already had.
    expect(TRACES_VIEWER).toContain(
      "attributeFilterDisplayKeys?: Record<string, string> | undefined;",
    );
  });
});

describe("TracesViewer resolves entity names with one lookup", () => {
  test("calls useTelemetryEntityLookup exactly once, hinted with the scope type", () => {
    expect(TRACES_VIEWER).toContain(
      'import { TelemetryEntityLookup, useTelemetryEntityLookup, } from "Common/UI/Utils/Telemetry/UseTelemetryEntityNames";',
    );
    expect(count(TRACES_VIEWER, "useTelemetryEntityLookup(")).toBe(1);
    expect(count(TRACES_VIEWER, "useTelemetryEntityNames(")).toBe(0);
    expect(TRACES_VIEWER).toContain(
      "useTelemetryEntityLookup( entityIdsToResolve, { typeHints: entityTypeHints }, );",
    );
    // A chip naming a deleted service reads "No longer available" (#11213).
    expect(TRACES_VIEWER).toContain(
      "notFoundEntityIds: entityLookup.notFound,",
    );
    expect(TRACES_VIEWER).toContain(
      "buildTraceEntityTypeHints(scopeEntityId, props.scopeEntityType)",
    );
  });

  test("the lookup covers the scope id, the stored-query chips, user chips and span rows", () => {
    const start: number = TRACES_VIEWER.indexOf(
      "const entityIdsToResolve: Array<string> = useMemo(",
    );
    expect(start).toBeGreaterThan(-1);
    const block: string = TRACES_VIEWER.substring(start, start + 1200);

    expect(block).toContain("collectTraceEntityIdsToResolve({");
    expect(block).toContain(
      '{ facetKey: "primaryEntityId", value: scopeEntityId }',
    );
    expect(block).toContain("...(spanScope.chips as Array<SpanScopeChip>)");
    expect(block).toContain("...activeFilters");
    expect(block).toContain("span.primaryEntityId?.toString()");
    // Existing name sources keep precedence and are not re-looked-up.
    expect(block).toContain(
      'knownNames: [serviceNameMap, facetDisplayNames["primaryEntityId"]]',
    );
    // Span ids wait for their services' read, which names most of them.
    expect(block).toContain(
      "includeSpanEntityIds: spansWithServicesRead === spans",
    );
  });

  /*
   * The spans' and the Service facet's services are read by their ids, never
   * the project's first 10,000 services by name - nor its hosts and clusters
   * (#10921). The read settles whether it lands or fails
   * (TelemetryServicesOnPage keeps a failure to itself).
   */
  test("the spans' services are read by their ids, and the span ids wait for that read", () => {
    expect(TRACES_VIEWER).toContain(
      "const servicesOnPage: TelemetryServicesOnPage = useTelemetryServicesOnPage();",
    );
    expect(TRACES_VIEWER).toContain(
      "const [spansWithServicesRead, setSpansWithServicesRead] = useState<Array<Span> | null>(null);",
    );
    expect(TRACES_VIEWER).toContain(
      "void servicesOnPage.readServicesOf(serviceIdsOnPage).then(() => { if (isCurrent) { setSpansWithServicesRead(spans); } });",
    );
    expect(TRACES_VIEWER).toContain(
      '...(facetData["primaryEntityId"] || []).map( (facet: FacetValue): string => { return facet.value; }, ),',
    );
    expect(TRACES_VIEWER).not.toContain("LIMIT_PER_PROJECT");
    for (const model of [
      "Host",
      "DockerHost",
      "PodmanHost",
      "KubernetesCluster",
    ]) {
      expect(TRACES_VIEWER).not.toContain(`modelType: ${model},`);
    }
  });

  test("server facet display names are indexed for chips", () => {
    expect(TRACES_VIEWER).toContain("buildFacetDisplayNames(facetData)");
  });
});

describe("TracesViewer chips", () => {
  /*
   * The chip pipeline: the shared resolver, the locked chips (page scope,
   * stored query, attribute filters), then the merged bar — one contiguous
   * region, ending where the next concern starts.
   */
  const mergedStart: number = TRACES_VIEWER.indexOf(
    "const resolveChipDisplay: (chip: ActiveFilter) => ActiveFilter =",
  );
  const mergedEnd: number = TRACES_VIEWER.indexOf(
    "const handleCreateMetric:",
    mergedStart,
  );
  const MERGED: string = TRACES_VIEWER.substring(mergedStart, mergedEnd);

  test("the merged chip block is found", () => {
    expect(mergedStart).toBeGreaterThan(-1);
    expect(mergedEnd).toBeGreaterThan(mergedStart);
    expect(MERGED).toContain(
      "const mergedActiveFilters: Array<ActiveFilter> = useMemo(",
    );
  });

  test("every non-attribute chip goes through resolveTraceChipDisplay with the entity context", () => {
    expect(MERGED).toContain("return resolveTraceChipDisplay(chip, {");
    expect(MERGED).toContain("facetConfigs,");
    expect(MERGED).toContain("facetDisplayNames,");
    expect(MERGED).toContain("entityNames,");
    expect(MERGED).toContain("scopeEntityId,");
    expect(MERGED).toContain("scopeEntityType: props.scopeEntityType,");

    // The locked scope chip, the stored-query chips, and user chips.
    expect(MERGED).toContain(
      'resolveChipDisplay({ facetKey: "primaryEntityId", value: entityId,',
    );
    expect(MERGED).toContain(
      "resolveChipDisplay({ facetKey: chip.facetKey, value: chip.value, displayKey: chip.displayKey,",
    );
    expect(MERGED).toContain("...activeFilters.map(resolveChipDisplay)");
  });

  test("the old Service-only lookup is gone from the chip path", () => {
    expect(MERGED).not.toContain(
      "config?.valueDisplayMap?.[chip.value] || chip.value",
    );
    expect(MERGED).not.toContain(
      "let displayKey: string = config?.title || chip.facetKey;",
    );
  });

  test("locked attribute chips carry both display overrides and the unchanged value", () => {
    expect(MERGED).toContain("buildLockedAttributeChip({");
    expect(MERGED).toContain("displayKeys: props.attributeFilterDisplayKeys,");
    expect(MERGED).toContain(
      "displayValues: props.attributeFilterDisplayValues,",
    );
    expect(MERGED).not.toContain("displayValue: value, readOnly: true,");
  });

  test("the chips re-render when names, facets or the scope type change", () => {
    /*
     * The names live in the resolver's dependencies; the locked chips depend
     * on the resolver (and on the scope props), and the merged bar on the
     * locked chips — so a late name still reaches every chip.
     */
    const resolverDeps: string = MERGED.substring(
      0,
      MERGED.indexOf("const lockedChips: Array<ActiveFilter> = useMemo("),
    );

    for (const dependency of [
      "facetConfigs",
      "facetDisplayNames",
      "entityNames",
      "scopeEntityId",
      "props.scopeEntityType",
    ]) {
      expect(resolverDeps).toContain(`${dependency},`);
    }

    const lockedDeps: string = MERGED.substring(
      MERGED.indexOf("const lockedChips: Array<ActiveFilter> = useMemo("),
      MERGED.indexOf(
        "const mergedActiveFilters: Array<ActiveFilter> = useMemo(",
      ),
    );

    for (const dependency of [
      "props.primaryEntityId",
      "props.attributeFilters",
      "props.attributeFilterDisplayKeys",
      "props.attributeFilterDisplayValues",
      "spanScope",
      "activeFilters",
      "resolveChipDisplay",
    ]) {
      expect(lockedDeps).toContain(`${dependency},`);
    }

    expect(MERGED).toContain(
      "}, [ lockedChips, activeFilters, resolveChipDisplay, spanType, defaultSpanType, ]);",
    );
  });

  test("a sidebar chip seeds its value from the server facet displayName", () => {
    expect(TRACES_VIEWER).toContain(
      "facetData[facetKey]?.find((facet: FacetValue): boolean => { return facet.value === value; })?.displayName || value",
    );
    expect(TRACES_VIEWER).toContain(
      "[facetConfigs, facetData, defaultSpanType],",
    );
  });
});

describe("TracesViewer resource facets come from the shared catalog", () => {
  const facetConfigsStart: number = TRACES_VIEWER.indexOf(
    "const facetConfigs: Array<FacetConfig> = useMemo(",
  );
  const facetConfigsEnd: number = TRACES_VIEWER.indexOf(
    "const histogramSeries:",
    facetConfigsStart,
  );
  const FACET_CONFIGS: string = TRACES_VIEWER.substring(
    facetConfigsStart,
    facetConfigsEnd,
  );

  test("the facet config block is found", () => {
    expect(facetConfigsStart).toBeGreaterThan(-1);
    expect(facetConfigsEnd).toBeGreaterThan(facetConfigsStart);
  });

  test("imports the catalog keys and the shared config builder", () => {
    expect(TRACES_VIEWER).toContain(
      'import { RESOURCE_FACET_CATALOG_KEYS } from "Common/Types/Telemetry/ResourceFacetCatalog";',
    );
    expect(TRACES_VIEWER).toContain(
      'import { buildResourceFacetConfigs } from "Common/UI/Components/TelemetryViewer/ResourceFacetConfigs";',
    );
  });

  test("the facets request asks for Service, every catalog resource, then the span facets in their old order", () => {
    // isEntrySpan beside isRootSpan: the Span Type facet's Entry and Root counts.
    expect(TRACES_VIEWER).toContain(
      'facetKeys: [ "primaryEntityId", ...RESOURCE_FACET_CATALOG_KEYS, "statusCode", "kind", "isEntrySpan", "isRootSpan", "hasException", "name", ...Array.from(ATTRIBUTE_FACET_KEYS), ],',
    );
  });

  test("REGRESSION: resource facets are built from the catalog, not hand-written per type", () => {
    // Every value named by the server's facet displayName (#10921).
    expect(FACET_CONFIGS).toContain(
      "...buildResourceFacetConfigs({ basePriority: 2, }),",
    );
    for (const key of [
      "hostId",
      "dockerHostId",
      "podmanHostId",
      "kubernetesClusterId",
      "proxmoxClusterId",
      "vmwareVCenterId",
      "iotFleetId",
    ]) {
      expect(FACET_CONFIGS).not.toContain(`key: "${key}"`);
    }
  });

  test("Service stays first, always shown, with its icon; Status keeps its place after the resources", () => {
    expect(FACET_CONFIGS).toContain(
      'key: "primaryEntityId", title: "Service", icon: IconProp.SquareStack, valueDisplayMap: serviceNameMap, valueColorMap: serviceColorMap, priority: 1, serverSearchable: true, },',
    );
    expect(FACET_CONFIGS.indexOf('title: "Service"')).toBeLessThan(
      FACET_CONFIGS.indexOf("...buildResourceFacetConfigs({"),
    );
    expect(
      FACET_CONFIGS.indexOf("...buildResourceFacetConfigs({"),
    ).toBeLessThan(FACET_CONFIGS.indexOf('key: "statusCode"'));
    expect(FACET_CONFIGS).toContain(
      'key: "statusCode", title: "Status", valueDisplayMap: statusLabelMap, valueColorMap: statusColorMap, priority: 6,',
    );
    // Only resource facets fold away while empty.
    expect(FACET_CONFIGS).not.toContain("hideWhenEmpty");
  });

  test("resource selections never become Span column filters", () => {
    expect(TRACES_VIEWER).toContain(
      "for (const key of Object.keys(facetGroups)) { if (isResourceFacetKey(key)) { continue; }",
    );
    expect(TRACES_VIEWER).toContain(
      "collectResourceEntityFacetSelections(Object.entries(facetGroups));",
    );
    expect(TRACES_VIEWER).toContain(
      "collectResourceEntityFacetSelections(Object.entries(groups));",
    );
  });
});

describe("filtering is untouched", () => {
  test("queries, the URL and saved views still carry the chip's raw value", () => {
    // URL mirror.
    expect(TRACES_VIEWER).toContain("return [f.facetKey, f.value];");
    // Saved view capture.
    expect(TRACES_VIEWER).toContain(
      "filters: activeFilters.map((filter: ActiveFilter): [string, string] => { return [filter.facetKey, filter.value]; }),",
    );
    // The prop scope still filters by the id.
    expect(TRACES_VIEWER).toContain(
      "query.primaryEntityId = props.primaryEntityId;",
    );
    expect(TRACES_VIEWER).toContain(
      'applyScopeGroup("primaryEntityId", [ props.primaryEntityId.toString(), ]);',
    );
  });

  test("the chip resolver never rewrites facetKey or value", () => {
    expect(ENTITY_DISPLAY).not.toMatch(/facetKey:\s*display/);
    expect(ENTITY_DISPLAY).not.toMatch(/value:\s*display\.value,\s*readOnly/);
    // Its name, and whether it is gone or archived (#11213): nothing else.
    expect(ENTITY_DISPLAY).toContain(
      "return withTelemetryEntityChipMarks( { ...chip, displayKey: display.key, displayValue: display.value },",
    );
  });
});

describe("span rows and the span panel", () => {
  test("TracesViewer hands each row its Service or its resolved entity", () => {
    expect(TRACES_VIEWER).toContain(
      "getSpanEntity({ spanEntityId: span.primaryEntityId, serviceById, entityNames, });",
    );
    expect(TRACES_VIEWER).toContain(
      "<TraceRow span={span} service={service} entity={spanEntity.entity}",
    );
    expect(TRACES_VIEWER).toContain(
      "<SpanDetailsPanel span={span} service={service} entity={spanEntity.entity}",
    );
  });

  test("TraceRow names the entity through getSpanEntityDisplay", () => {
    expect(TRACE_ROW).toContain(
      "entity?: ResolvedTelemetryEntity | undefined;",
    );
    expect(TRACE_ROW).toContain(
      "getSpanEntityDisplay({ service, entity: props.entity, translator, });",
    );
    expect(TRACE_ROW).not.toContain('service?.name || "unknown service"');
  });

  test("SpanDetailsPanel names the entity and labels its type", () => {
    expect(SPAN_PANEL).toContain(
      "entity?: ResolvedTelemetryEntity | undefined;",
    );
    expect(SPAN_PANEL).toContain(
      "getSpanEntityDisplay({ service, entity: props.entity, translator, });",
    );
    expect(SPAN_PANEL).toContain(
      "{ label: entityDisplay.typeLabel, value: serviceName },",
    );
    expect(SPAN_PANEL).not.toContain('service?.name || "unknown service"');
    expect(SPAN_PANEL).not.toContain(
      '{ label: "Service", value: serviceName }',
    );
  });
});

describe("analytics split-by Service", () => {
  test("resolves the unnamed entity ids on screen and formats through the shared helper", () => {
    expect(count(ANALYTICS_VIEW, "useTelemetryEntityNames(")).toBe(1);
    expect(ANALYTICS_VIEW).toContain("collectTraceAnalyticsEntityIds({");
    expect(ANALYTICS_VIEW).toContain(
      "rows: [...timeseriesData, ...tableData],",
    );
    expect(ANALYTICS_VIEW).toContain("topList: topListData,");
    expect(ANALYTICS_VIEW).not.toContain(
      "return props.serviceNameMap[raw] || raw;",
    );
  });

  test("REGRESSION: timeseries series are keyed by raw group values, not by display label", () => {
    expect(ANALYTICS_VIEW).toContain(
      "pivotTraceAnalyticsTimeseries({ rows: timeseriesData, serviceNameMap: props.serviceNameMap, entityNames, metricLabel, translator, });",
    );
    // The old pivot joined display labels into the series key.
    expect(ANALYTICS_VIEW).not.toContain(
      "return displayGroupValue(key, value);",
    );
    expect(ANALYTICS_VIEW).not.toContain("pivotRow[seriesKey] = row.value;");
    // The unique label is what the legend keys and the chart series use.
    expect(ANALYTICS_VIEW).toContain(
      '<div key={key} className="flex items-center gap-1.5">',
    );
    expect(ANALYTICS_VIEW).toContain("dataKey={key}");
  });

  test("top list and table cells use per-dimension unique labels", () => {
    expect(ANALYTICS_VIEW).toContain(
      'buildTraceAnalyticsValueLabels({ key: groupByFields[0] || "",',
    );
    expect(ANALYTICS_VIEW).toContain(
      'topListLabels.get(item.value || "") || item.value',
    );
    expect(ANALYTICS_VIEW).toContain(
      'tableColumnLabels .get(key) ?.get(row.groupValues[key] || "")',
    );
    // Label memos re-run when names land, and when the language changes.
    expect(ANALYTICS_VIEW).toContain(
      "}, [ topListData, groupByFields, props.serviceNameMap, entityNames, translator.language, ]);",
    );
    expect(ANALYTICS_VIEW).toContain(
      "}, [tableData, props.serviceNameMap, entityNames, translator.language]);",
    );
    // An unsplit series is named for its measure in the reader's words (#5420).
    expect(ANALYTICS_VIEW).toContain(
      "}, [ timeseriesData, metricLabel, props.serviceNameMap, entityNames, translator.language, ]);",
    );
  });
});

describe("Insights tab", () => {
  test("a carried scope id without a Service row is named, not shown raw (#10764)", () => {
    // One lookup, for the recent trace rows; the scope's picker names its own.
    expect(count(TRACES_DASHBOARD, "useTelemetryEntityNames(")).toBe(1);
    expect(TRACES_DASHBOARD).not.toContain(
      "|| { value: serviceId, label: serviceId }",
    );
    expect(TRACES_DASHBOARD).toContain(
      "<TelemetryServiceScopePicker serviceIds={selectedServiceIds}",
    );
    expect(readSource("../Telemetry/TelemetryServiceScope.ts")).toContain(
      "TelemetryEntityNameResolver.resolve({ ids: others, projectId: projectId, entityTypes: TELEMETRY_SCOPE_OTHER_ENTITY_TYPES, });",
    );
  });

  test("recent trace rows fall back to the resolved entity name", () => {
    expect(TRACES_DASHBOARD).toContain(
      "getTraceEntityOptionLabel({ id: primaryEntityId, knownLabel: TelemetryServiceUtil.getServiceDisplayName( service?.name?.toString(), translator, ), entityNames, fallback: translator.translateTerm(UNKNOWN_RESOURCE_LABEL), });",
    );
  });

  test("the Insights read still filters by the selected ids", () => {
    expect(TRACES_DASHBOARD).toContain(
      "await fetchTracesInsights({ startTime: dateRange.startValue, endTime: dateRange.endValue, serviceIds: selectedServiceIds, })",
    );
  });
});
