import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { RESOURCE_FACET_CATALOG_KEYS } from "Common/Types/Telemetry/ResourceFacetCatalog";
import { EXCEPTIONS_EXPLORER_FACET_KEYS } from "../../FeatureSet/Dashboard/src/Components/Exceptions/ExceptionsFacetCounts";

/*
 * Source wiring for entity names in the exceptions explorer, the profiles
 * table and the profile page.
 *
 * The naming rules themselves are unit-tested in
 * ExceptionsEntityChipDisplay.test.ts and ProfilesEntityDisplay.test.ts, and
 * rendered in Common/Tests/App/Dashboard. What those cannot catch is a
 * component quietly going back to its own Service-only lookup — the exact
 * shape of the bug where a RUM application page locked a chip reading
 * "Service: 84858d6c-…". So the plumbing is pinned here.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

type ReadSourceFunction = (...relativeParts: Array<string>) => string;

const readSource: ReadSourceFunction = (
  ...relativeParts: Array<string>
): string => {
  return fs
    .readFileSync(path.join(DASHBOARD_SRC, ...relativeParts), "utf8")
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/\/\/.*$/gm, " ")
    .replace(/\s+/g, " ")
    .trim();
};

const EXCEPTIONS_VIEWER: string = readSource(
  "Components",
  "Exceptions",
  "ExceptionsViewer.tsx",
);
const PROFILE_TABLE: string = readSource(
  "Components",
  "Profiles",
  "ProfileTable.tsx",
);
const PROFILE_VIEW: string = readSource(
  "Pages",
  "Profiles",
  "View",
  "Index.tsx",
);

type CountFunction = (source: string, needle: string) => number;

const count: CountFunction = (source: string, needle: string): number => {
  return source.split(needle).length - 1;
};

describe("ExceptionsViewer resource facets come from the shared catalog", () => {
  const facetConfigsStart: number = EXCEPTIONS_VIEWER.indexOf(
    "const facetConfigs: Array<FacetConfig> = useMemo(",
  );
  const facetConfigsEnd: number = EXCEPTIONS_VIEWER.indexOf(
    "const fetchFacets:",
    facetConfigsStart,
  );
  const FACET_CONFIGS: string = EXCEPTIONS_VIEWER.substring(
    facetConfigsStart,
    facetConfigsEnd,
  );

  test("the facet config block is found", () => {
    expect(facetConfigsStart).toBeGreaterThan(-1);
    expect(facetConfigsEnd).toBeGreaterThan(facetConfigsStart);
  });

  test("the resource key set is Service plus every catalog key", () => {
    expect(EXCEPTIONS_VIEWER).toContain(
      'import { RESOURCE_FACET_CATALOG_KEYS } from "Common/Types/Telemetry/ResourceFacetCatalog";',
    );
    expect(EXCEPTIONS_VIEWER).toContain(
      'const RESOURCE_FACET_KEYS: Set<string> = new Set<string>([ "primaryEntityId", ...RESOURCE_FACET_CATALOG_KEYS, ]);',
    );
  });

  test("every resource selection joins the one primaryEntityId id list, never a column literal", () => {
    expect(EXCEPTIONS_VIEWER).toContain(
      "RESOURCE_FACET_KEYS.has(facetKey) || isExceptionAttributeFacetKey(facetKey)",
    );
    expect(EXCEPTIONS_VIEWER).toContain(
      "for (const facetKey of RESOURCE_FACET_KEYS) { for (const value of facetGroups[facetKey] || []) { ids.add(value); } }",
    );
  });

  test("the facets request asks for Service, every catalog resource, then type and environment", () => {
    expect(EXCEPTIONS_EXPLORER_FACET_KEYS).toEqual([
      "primaryEntityId",
      ...RESOURCE_FACET_CATALOG_KEYS,
      "exceptionType",
      "environment",
    ]);
    /*
     * Planned over that list (FacetCountPlan): a facet with a value chosen
     * is counted in a request of its own, the rest together.
     */
    expect(EXCEPTIONS_VIEWER).toContain(
      "planFacetCountRequests({ facetKeys: EXCEPTIONS_EXPLORER_FACET_KEYS,",
    );
    expect(EXCEPTIONS_VIEWER).toContain("facetKeys: [...part.facetKeys],");
  });

  test("REGRESSION: resource facets are built from the catalog, not hand-written per type", () => {
    expect(EXCEPTIONS_VIEWER).toContain(
      'import { buildResourceFacetConfigs } from "Common/UI/Components/TelemetryViewer/ResourceFacetConfigs";',
    );
    // Every value named by the server's facet displayName (#10921).
    expect(FACET_CONFIGS).toContain(
      "...buildResourceFacetConfigs({ basePriority: 2, }),",
    );
    for (const key of [
      "hostId",
      "dockerHostId",
      "podmanHostId",
      "kubernetesClusterId",
      "cephClusterId",
      "serverlessFunctionId",
    ]) {
      expect(FACET_CONFIGS).not.toContain(`key: "${key}"`);
    }
  });

  test("Service first with its icon; Exception Type, Environment and Error Class keep their priorities", () => {
    expect(FACET_CONFIGS).toContain(
      'key: "primaryEntityId", title: "Service", icon: IconProp.SquareStack, valueDisplayMap: serviceNameMap, valueColorMap: serviceColorMap, priority: 1, serverSearchable: true, },',
    );
    expect(FACET_CONFIGS).toContain(
      'key: "exceptionType", title: "Exception Type", priority: 6, }',
    );
    expect(FACET_CONFIGS).toContain(
      'key: "environment", title: "Environment", priority: 7, }',
    );
    expect(FACET_CONFIGS).toContain(
      'key: EXCEPTION_ERROR_CLASS_COLUMN, title: "Error Class", valueDisplayMap: ERROR_CLASS_DISPLAY_NAMES, priority: 8, }',
    );
    expect(
      FACET_CONFIGS.indexOf("...buildResourceFacetConfigs({"),
    ).toBeLessThan(FACET_CONFIGS.indexOf('key: "exceptionType"'));
    expect(FACET_CONFIGS).not.toContain("hideWhenEmpty");
  });
});

describe("ExceptionsViewer names every entity chip", () => {
  test("declares the scopeEntityType prop from the shared contract", () => {
    expect(EXCEPTIONS_VIEWER).toContain(
      "scopeEntityType?: ServiceType | undefined;",
    );
    expect(EXCEPTIONS_VIEWER).toContain(
      'import ServiceType from "Common/Types/Telemetry/ServiceType";',
    );
  });

  test("resolves names with ONE useTelemetryEntityLookup call", () => {
    expect(EXCEPTIONS_VIEWER).toContain(
      'import { TelemetryEntityLookup, useTelemetryEntityLookup, } from "Common/UI/Utils/Telemetry/UseTelemetryEntityNames";',
    );
    expect(count(EXCEPTIONS_VIEWER, "useTelemetryEntityLookup(")).toBe(1);
    expect(count(EXCEPTIONS_VIEWER, "useTelemetryEntityNames(")).toBe(0);
    expect(EXCEPTIONS_VIEWER).toContain(
      "useTelemetryEntityLookup( entityChipIds, { typeHints: entityTypeHints }, )",
    );
    // A chip naming a deleted service reads "No longer available" (#11213).
    expect(EXCEPTIONS_VIEWER).toContain("notFound: entityLookup.notFound,");
  });

  test("the ids cover the page scope, the host's stored scope and the user's chips", () => {
    // The page's id, read by value (issue #4709).
    expect(EXCEPTIONS_VIEWER).toContain(
      "const primaryEntityId: ObjectID | undefined = useStableValue( props.primaryEntityId, );",
    );
    expect(EXCEPTIONS_VIEWER).toContain(
      "const scopeEntityId: string | undefined = primaryEntityId?.toString();",
    );
    expect(EXCEPTIONS_VIEWER).toContain(
      "[...hostScope.chips, ...activeFilters]",
    );
    expect(EXCEPTIONS_VIEWER).toContain(
      "collectExceptionEntityChipIds({ scopeEntityId, scopeEntityType: props.scopeEntityType, chips: entityChipRefs, knownIds: knownEntityChipIds, isKnownIdsPending: !haveFacetsAnswered, })",
    );
  });

  test("ids the chip's own facet already names are not sent to the resolver", () => {
    expect(EXCEPTIONS_VIEWER).toContain(
      "buildExceptionKnownChipIds({ facetConfigs, facetDisplayNames })",
    );
    // Known names must exist before the ids are collected from them.
    expect(
      EXCEPTIONS_VIEWER.indexOf("buildExceptionKnownChipIds({"),
    ).toBeLessThan(
      EXCEPTIONS_VIEWER.indexOf("collectExceptionEntityChipIds({"),
    );
    expect(
      EXCEPTIONS_VIEWER.indexOf(
        "buildExceptionFacetDisplayNames(mergedFacetData)",
      ),
    ).toBeLessThan(EXCEPTIONS_VIEWER.indexOf("buildExceptionKnownChipIds({"));
  });

  /*
   * The facets name most chips, from Postgres by id: chip ids wait for
   * their first answer, which settles whether it lands or fails. The page
   * read the project's first 10,000 services, hosts and clusters instead,
   * and named nothing past them (#10921). The answer is the newest read's:
   * an older one's names never reach the sidebar (#13476).
   */
  test("chip ids are held until the facets first answer, even when they fail", () => {
    expect(EXCEPTIONS_VIEWER).toContain(
      "const [haveFacetsAnswered, setHaveFacetsAnswered] = useState<boolean>(false);",
    );
    expect(EXCEPTIONS_VIEWER).toMatch(
      /\} finally \{ if \(isNewest\(\)\) \{ setFacetLoading\(false\); setHaveFacetsAnswered\(true\); \} \}/,
    );
    const memoDeps: RegExpMatchArray | null = EXCEPTIONS_VIEWER.match(
      /isKnownIdsPending: !haveFacetsAnswered, \}\); \}, \[([^\]]*)\]\);/,
    );
    expect(memoDeps).not.toBeNull();
    for (const dep of [
      "scopeEntityId",
      "props.scopeEntityType",
      "entityChipRefs",
      "knownEntityChipIds",
      "haveFacetsAnswered",
    ]) {
      expect(memoDeps![1]!).toContain(dep);
    }
    expect(EXCEPTIONS_VIEWER).not.toContain("LIMIT_PER_PROJECT");
    for (const model of [
      "Host",
      "DockerHost",
      "PodmanHost",
      "KubernetesCluster",
    ]) {
      expect(EXCEPTIONS_VIEWER).not.toContain(`modelType: ${model},`);
    }
  });

  test("the rows' and the Service facet's services are read by their ids; a typed name is searched for", () => {
    expect(EXCEPTIONS_VIEWER).toContain(
      "const servicesOnPage: TelemetryServicesOnPage = useTelemetryServicesOnPage();",
    );
    expect(EXCEPTIONS_VIEWER).toContain(
      "void servicesOnPage.readServicesOf(serviceIdsOnPage);",
    );
    expect(EXCEPTIONS_VIEWER).toContain(
      "const serviceNameSearch: ServiceNameSearch = useServiceNameSearch( parsedSearch.fieldPredicates[EXCEPTION_SERVICE_COLUMN] || NO_PREDICATES, );",
    );
    expect(EXCEPTIONS_VIEWER).toContain(
      "(parsedSearch.fieldPredicates[EXCEPTION_SERVICE_COLUMN] || []).length > 0 && serviceNameSearch.isSearching;",
    );
  });

  test("the page's scope type is passed as the resolver hint", () => {
    expect(EXCEPTIONS_VIEWER).toContain(
      "buildExceptionEntityTypeHints({ scopeEntityId, scopeEntityType: props.scopeEntityType, chips: entityChipRefs, })",
    );
  });

  test("every chip is re-derived through the shared display helper", () => {
    expect(EXCEPTIONS_VIEWER).toContain("return resolveExceptionChipDisplay({");
    expect(EXCEPTIONS_VIEWER).toContain(
      "facetDisplayNames: facetDisplayNames[chip.facetKey],",
    );
    expect(EXCEPTIONS_VIEWER).toContain(
      "scopeEntityType: props.scopeEntityType,",
    );
    expect(EXCEPTIONS_VIEWER).toContain(
      "buildExceptionFacetDisplayNames(mergedFacetData)",
    );
  });

  test("the chip labels update when names or facets land", () => {
    const memoDeps: RegExpMatchArray | null = EXCEPTIONS_VIEWER.match(
      /return \[\.\.\.base, \.\.\.activeFilters\.map\(resolveDisplay\)\]; \}, \[([^\]]*)\]\);/,
    );
    expect(memoDeps).not.toBeNull();
    const deps: string = memoDeps![1]!;
    for (const dep of [
      "primaryEntityId",
      "props.scopeEntityType",
      "hostScope",
      "activeFilters",
      "facetConfigs",
      "entityNames",
      "facetDisplayNames",
    ]) {
      expect(deps).toContain(dep);
    }
  });

  test("the old Service-title-only derivation is gone", () => {
    /*
     * `config?.title || chip.displayKey` for a primaryEntityId chip is what
     * forced "Service" onto a RUM application.
     */
    expect(EXCEPTIONS_VIEWER).not.toContain(
      ": config?.title || chip.displayKey || chip.facetKey; const displayValue: string = config?.valueDisplayMap?.[chip.value] ||",
    );
  });

  test("the facet include falls back to the server facet displayName", () => {
    expect(EXCEPTIONS_VIEWER).toContain(
      "getExceptionFacetIncludeDisplayValue({ value, config, facetValues: mergedFacetData[facetKey], })",
    );
    expect(EXCEPTIONS_VIEWER).toContain("[facetConfigs, mergedFacetData],");
  });

  test("filtering still uses the raw id", () => {
    expect(EXCEPTIONS_VIEWER).toContain("q.primaryEntityId = primaryEntityId;");
    expect(EXCEPTIONS_VIEWER).toContain(
      "histogramResourceIds.push(primaryEntityId.toString());",
    );
    // The page's own entity, in every facet count's services.
    expect(EXCEPTIONS_VIEWER).toContain(
      "pageEntityId: primaryEntityId?.toString(),",
    );
    expect(EXCEPTIONS_VIEWER).toContain("return [f.facetKey, f.value];");
  });
});

describe("ProfileTable names every source", () => {
  test("the local, incomplete type-label switch is gone", () => {
    expect(PROFILE_TABLE).not.toContain("function getEntityTypeLabel");
    expect(PROFILE_TABLE).not.toContain("switch (entityType)");
    expect(PROFILE_TABLE).not.toContain('"Docker host"');
  });

  test("captures the loaded page's sources from the table's own fetch", () => {
    expect(PROFILE_TABLE).toContain(
      "onFetchSuccess={(profiles: Array<Profile>) => { void handleProfilesFetched(profiles); }}",
    );
    /*
     * The page's services are read by their ids first (#10764), and what
     * they do not name - a host too (#10921) - goes to the resolver.
     */
    expect(PROFILE_TABLE).toContain("await servicesOnPage.readServicesOf(");
    expect(PROFILE_TABLE).toContain(
      "const knownIds: Set<string> = new Set<string>();",
    );
    expect(PROFILE_TABLE).toContain(
      "collectProfileEntityRefs({ profiles, knownIds: knownIds, })",
    );
  });

  test("one type-hinted resolver call covers the cells and the deep-link chip", () => {
    expect(count(PROFILE_TABLE, "useTelemetryEntityNames(")).toBe(1);
    expect(PROFILE_TABLE).toContain(
      "useTelemetryEntityNames( entityIdsToResolve, { typeHints: entityTypeHints }, )",
    );
    expect(PROFILE_TABLE).toContain(
      "buildProfileEntityTypeHints(unnamedEntityRefs)",
    );
    expect(PROFILE_TABLE).toContain("ids.push(serviceIdFilter);");
  });

  test("REGRESSION: no list of the project's hosts is read: a host is named by its id (#10921)", () => {
    // The first 10,000 hosts by name, read to name host-level profiles.
    expect(PROFILE_TABLE).not.toContain("modelType: Host");
    expect(PROFILE_TABLE).not.toContain("LIMIT_PER_PROJECT");
    expect(PROFILE_TABLE).not.toContain("hosts.find(");
    // Nothing to wait for before the table is drawn.
    expect(PROFILE_TABLE).not.toContain("isPageLoading");
  });

  test("the Source column uses the shared display helper, its kind in the reader's words", () => {
    expect(PROFILE_TABLE).toContain(
      "getProfileEntityDisplay({ entityId, entityType, nameMap: entityNames, })",
    );
    expect(PROFILE_TABLE).toContain(
      "<ServiceElement service={telemetryService} />",
    );
    // The resolver's kind label is English: looked up where it is drawn.
    expect(PROFILE_TABLE).toContain(
      "{translator.translateText(source.typeLabel)}",
    );
    expect(PROFILE_TABLE).toContain(
      "{translator.translateText(source.primary)}",
    );
    expect(PROFILE_TABLE).not.toContain("{source.typeLabel}");
  });

  test("REGRESSION: the ?serviceId= chip is not an 8-character id prefix", () => {
    expect(PROFILE_TABLE).not.toContain(
      "`${serviceIdFilter.substring(0, 8)}…`",
    );
    expect(PROFILE_TABLE).toContain("getProfileServiceFilterChipDisplay({");
    // The key is a type label ("Service", "Host"), shown in the reader's language.
    expect(PROFILE_TABLE).toContain(
      "{translator.translateText(serviceFilterChip.key)}",
    );
    expect(PROFILE_TABLE).toContain("{serviceFilterChip.value}");
  });

  test("REGRESSION: the ?serviceId= chip of a host is named by the resolver, and only a service read by its id skips the lookup", () => {
    // No host list to name it from: the resolver reads the Host by its id.
    expect(PROFILE_TABLE).not.toContain("serviceFilterListNames");
    expect(PROFILE_TABLE).not.toContain("hostName:");
    expect(count(PROFILE_TABLE, "serviceName: deepLinkedServiceName,")).toBe(2);
    expect(PROFILE_TABLE).not.toContain(
      "serviceIdFilter && !knownEntityIds.has(serviceIdFilter)",
    );
    expect(PROFILE_TABLE).toContain(
      "if (serviceIdFilter && !isChipNamedByServices) { ids.push(serviceIdFilter); }",
    );
  });

  test("the deep link still filters by the raw id", () => {
    expect(PROFILE_TABLE).toContain(
      "baseQuery.primaryEntityId = new ObjectID(serviceIdFilter);",
    );
  });
});

describe("profile page summary card names its source", () => {
  test("the local type-label switch is gone", () => {
    expect(PROFILE_VIEW).not.toContain("function getEntityTypeLabel");
    expect(PROFILE_VIEW).not.toContain('return "Resource";');
  });

  test("resolves the entity with its type as a hint", () => {
    expect(count(PROFILE_VIEW, "useTelemetryEntityNames(")).toBe(1);
    expect(PROFILE_VIEW).toContain(
      "useTelemetryEntityNames( entityIds, { typeHints: entityTypeHints }, )",
    );
    expect(PROFILE_VIEW).toContain(
      "entityId && isKnownProfileEntityType(entityType) ? { [entityId]: entityType } : {}",
    );
  });

  test("REGRESSION: the card prints the name, keeping the id only as a fallback and tooltip", () => {
    expect(PROFILE_VIEW).not.toContain("{p.primaryEntityId.toString()}");
    expect(PROFILE_VIEW).toContain(
      '{source.isResolved ? ( entityRoute ? ( <Link to={entityRoute} className="text-indigo-600 hover:text-indigo-800 hover:underline" dataTestId="profile-entity-link" > {source.primary} </Link> ) : ( source.primary ) ) : ( entityId )}',
    );
    // Its kind, a key, in the reader's words (#10921).
    expect(PROFILE_VIEW).toContain(
      "{translator.translateText(source.typeLabel)}",
    );
    expect(PROFILE_VIEW).toContain("title={entityId}");
  });

  test("the baseline diff still scopes by the raw id", () => {
    expect(PROFILE_VIEW).toContain("? [new ObjectID(primaryEntityIdValue)]");
  });
});
