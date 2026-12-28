import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { MonitorRecommendationResourceType } from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";

/*
 * The recommendations feature is eight copies of the same wiring — a page
 * component, a side-menu entry — plus three shared components underneath them.
 * None of it is reachable from a unit test: the App suite runs in a plain Node
 * environment with no renderer, so a prop that is never passed, an import that
 * was dropped, or a catch that starts re-throwing produces no failure anywhere.
 * The symptom reaches the user instead, and it is always silent: a page that
 * says "No telemetry yet" for a cluster that has been reporting for months, a
 * side menu that renders nothing because one entry threw, a badge that reads
 * "0" forever.
 *
 * So these read the sources and assert the exact expressions, the same way
 * NetworkSitePageInvariants.test.ts pins the Network pages. Sources are
 * whitespace-squashed first so prettier re-wrapping a line cannot turn a real
 * regression check into a red herring, and the negative assertions read a
 * comment-stripped copy so that a comment explaining why something was removed
 * cannot fail the very test that checks it is gone.
 *
 * The per-resource loops are driven from Object.values() of the enum, not from
 * a hand-kept list, so a ninth resource type added to the catalog fails here
 * until its page and its menu entry exist.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

function squash(text: string): string {
  return text.replace(/\s+/g, " ");
}

function stripComments(text: string): string {
  return text.replace(/\/\*[\s\S]*?\*\//g, " ").replace(/\/\/.*$/gm, " ");
}

function readSourceAt(absolutePath: string): string {
  return squash(fs.readFileSync(absolutePath, "utf8"));
}

function readCodeAt(absolutePath: string): string {
  return squash(stripComments(fs.readFileSync(absolutePath, "utf8")));
}

function readSource(...relativeParts: Array<string>): string {
  return readSourceAt(path.join(DASHBOARD_SRC, ...relativeParts));
}

function readCode(...relativeParts: Array<string>): string {
  return readCodeAt(path.join(DASHBOARD_SRC, ...relativeParts));
}

// What reading a resource with one type's definition shares (#12734): the fetch the tab and the count both use.
const SHARED_CODE: string = readCode(
  "Components",
  "Recommendations",
  "ResourceTypes",
  "RecommendationResourceShared.ts",
);

function findSideMenuFiles(directory: string): Array<string> {
  const found: Array<string> = [];

  const entries: Array<fs.Dirent> = fs.readdirSync(directory, {
    withFileTypes: true,
  });

  for (const entry of entries) {
    const fullPath: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      found.push(...findSideMenuFiles(fullPath));
    } else if (entry.name === "SideMenu.tsx") {
      found.push(fullPath);
    }
  }

  return found;
}

const SIDE_MENU_FILES: Array<string> = findSideMenuFiles(DASHBOARD_SRC);

const ALL_RESOURCE_TYPES: Array<MonitorRecommendationResourceType> =
  Object.values(MonitorRecommendationResourceType);

/*
 * The resource types whose Recommendations are a TAB of the record's own
 * page, with no route or side menu of their own: an App Platforms app's page
 * is one route with tabs, and its header's Set up alerts opens the tab. See
 * "an App Platforms app's Recommendations are a tab of its page" below.
 */
type TabHostedResourceType = MonitorRecommendationResourceType.CloudApp;

const TAB_HOSTED_RESOURCE_TYPES: Array<TabHostedResourceType> = [
  MonitorRecommendationResourceType.CloudApp,
];

/*
 * The resource types whose record is a ROW of a list, with no page of its
 * own to hang a Recommendations entry on: an Esper connection is a row on
 * Inventory > Managed Devices, and its row's Set up alerts opens a
 * Recommendations page of its own (#9835). See "an Esper connection's
 * Recommendations are opened from its row" below.
 */
type RowHostedResourceType =
  MonitorRecommendationResourceType.DeviceManagementConnection;

const ROW_HOSTED_RESOURCE_TYPES: Array<RowHostedResourceType> = [
  MonitorRecommendationResourceType.DeviceManagementConnection,
];

// Every resource type with pages of its own: a View folder and a side menu.
type RoutedResourceType = Exclude<
  MonitorRecommendationResourceType,
  TabHostedResourceType | RowHostedResourceType
>;

const ROUTED_RESOURCE_TYPES: Array<RoutedResourceType> =
  ALL_RESOURCE_TYPES.filter(
    (
      resourceType: MonitorRecommendationResourceType,
    ): resourceType is RoutedResourceType => {
      return ![
        ...(TAB_HOSTED_RESOURCE_TYPES as Array<string>),
        ...(ROW_HOSTED_RESOURCE_TYPES as Array<string>),
      ].includes(resourceType);
    },
  );

/*
 * Resource type -> the folder its pages live in. This is the one thing that
 * cannot be derived: seven folders are named for the enum member and the
 * eighth is not (IoTDevice lives in Pages/IoT). Typing it as a Record over the
 * enum means a new member fails to compile here until it is added.
 */
const PAGE_FOLDER_BY_RESOURCE_TYPE: Record<RoutedResourceType, string> = {
  [MonitorRecommendationResourceType.Kubernetes]: "Kubernetes",
  [MonitorRecommendationResourceType.Host]: "Host",
  [MonitorRecommendationResourceType.Docker]: "Docker",
  [MonitorRecommendationResourceType.DockerSwarm]: "DockerSwarm",
  [MonitorRecommendationResourceType.Podman]: "Podman",
  [MonitorRecommendationResourceType.Proxmox]: "Proxmox",
  [MonitorRecommendationResourceType.OpenStack]: "OpenStack",
  [MonitorRecommendationResourceType.VMware]: "VMware",
  [MonitorRecommendationResourceType.XcpNg]: "XcpNg",
  [MonitorRecommendationResourceType.Ceph]: "Ceph",
  [MonitorRecommendationResourceType.StorageArray]: "StorageArray",
  [MonitorRecommendationResourceType.IoTDevice]: "IoT",
  [MonitorRecommendationResourceType.RumApplication]: "Rum",
  [MonitorRecommendationResourceType.Service]: "Service",
  [MonitorRecommendationResourceType.DatabaseServer]: "Database",
  // A database's own pages in Data Observability (Pages/DataObservability/View).
  [MonitorRecommendationResourceType.DataStore]: "DataObservability",
  // A pipeline's own pages (Pages/DataPipeline/View), under Data Observability's address.
  [MonitorRecommendationResourceType.DataPipeline]: "DataPipeline",
  // A cloud resource's own pages in Cloud (Pages/Cloud/View).
  [MonitorRecommendationResourceType.CloudResource]: "Cloud",
  // A serverless function's own pages (Pages/Serverless/View).
  [MonitorRecommendationResourceType.ServerlessFunction]: "Serverless",
  // A queue's own pages (Pages/MessageQueue/View).
  [MonitorRecommendationResourceType.MessageQueue]: "MessageQueue",
};

/*
 * The sources name the enum MEMBER (`MonitorRecommendationResourceType.Ceph`)
 * while the loop carries the enum VALUE ("Ceph"). They happen to be spelled
 * the same for all eight today, so the member name is looked up rather than
 * assumed — otherwise the day someone gives a member a value that differs from
 * its name, every assertion below would start searching the source for a
 * symbol that does not exist and fail for the wrong reason.
 */
function memberNameOf(resourceType: MonitorRecommendationResourceType): string {
  const entry: [string, MonitorRecommendationResourceType] | undefined = (
    Object.entries(MonitorRecommendationResourceType) as Array<
      [string, MonitorRecommendationResourceType]
    >
  ).find((candidate: [string, MonitorRecommendationResourceType]) => {
    return candidate[1] === resourceType;
  });

  return entry![0];
}

type ResourceCase = [MonitorRecommendationResourceType, string, string];

const RESOURCE_CASES: Array<ResourceCase> = ROUTED_RESOURCE_TYPES.map(
  (resourceType: RoutedResourceType): ResourceCase => {
    return [
      resourceType,
      memberNameOf(resourceType),
      PAGE_FOLDER_BY_RESOURCE_TYPE[resourceType],
    ];
  },
);

describe("the resource-type table this file loops over", () => {
  /*
   * Everything below is a `test.each` over RESOURCE_CASES. If the table were
   * ever empty or short, every one of those tests would pass by never running.
   */
  test("covers every member of the enum", () => {
    expect(ALL_RESOURCE_TYPES.length).toBe(22);
    expect(
      RESOURCE_CASES.length +
        TAB_HOSTED_RESOURCE_TYPES.length +
        ROW_HOSTED_RESOURCE_TYPES.length,
    ).toBe(ALL_RESOURCE_TYPES.length);

    for (const resourceCase of RESOURCE_CASES) {
      expect(
        fs.existsSync(path.join(DASHBOARD_SRC, "Pages", resourceCase[2])),
      ).toBe(true);
    }
  });
});

/*
 * An App Platforms app's Recommendations: a tab of its page, not a route.
 * The tab hands the shared shell the app the page shows - the shell would
 * otherwise read a route param that is not the app's - and Set up alerts in
 * the header opens it, for an app whose telemetry can be told apart.
 */
describe("an App Platforms app's Recommendations are a tab of its page", () => {
  const APP_PAGE: string = readCode("Pages", "AppPlatforms", "View", "App.tsx");

  test("the app page renders the shared shell for the app, as a tab", () => {
    expect(APP_PAGE).toContain(
      'import RecommendationsPage from "../../../Components/Recommendations/RecommendationsPage";',
    );
    expect(APP_PAGE).toContain(
      squash(
        "{ name: CloudAppTabName.Recommendations, children: ( <RecommendationsPage resourceType={MonitorRecommendationResourceType.CloudApp} resourceId={appId} /> ), }",
      ),
    );
    expect(APP_PAGE).toContain(
      "const appId: ObjectID = Navigation.getLastParamAsObjectID(0);",
    );
  });

  test("the shell reads the resource it is handed before the route's", () => {
    expect(
      readCode("Components", "Recommendations", "RecommendationsPageBody.tsx"),
    ).toContain(
      squash(
        "const modelId: ObjectID = props.resourceId || Navigation.getLastParamAsObjectID(1);",
      ),
    );
  });

  test("Set up alerts opens the tab for a scoped app, and the service's page otherwise", () => {
    expect(APP_PAGE).toContain(
      squash(
        "onSetUpAlerts={ isScoped ? (): void => { setTabRequest({ name: CloudAppTabName.Recommendations, count: (tabRequest?.count || 0) + 1, }); } : undefined }",
      ),
    );
    expect(APP_PAGE).toContain(
      squash(
        "const alertsRoute: Route | undefined = !isScoped && loaded.serviceId",
      ),
    );
    // The tabs are drawn again on each request, on the tab asked for.
    expect(APP_PAGE).toContain(
      squash("initialTabName={tabRequest?.name || requestedTab || undefined}"),
    );
  });

  test("no side menu badges a tab-hosted type", () => {
    for (const resourceType of TAB_HOSTED_RESOURCE_TYPES) {
      const member: string = memberNameOf(resourceType);

      for (const file of SIDE_MENU_FILES) {
        expect(readCodeAt(file)).not.toContain(
          `resourceType={MonitorRecommendationResourceType.${member}}`,
        );
      }
    }
  });
});

/*
 * An Esper connection's Recommendations: a page of its own under Inventory >
 * Managed Devices, opened from the connection's row - the connection has no
 * page of its own, so no side menu of its own either. The page reads the
 * connection from its route as every routed page does (its route is pinned
 * in MonitorRecommendationRoutes.test.ts), and Managed Devices stays marked
 * in Inventory's menu while it is open.
 */
describe("an Esper connection's Recommendations are opened from its row", () => {
  const PAGE: string = readCode(
    "Pages",
    "Inventory",
    "ManagedDeviceConnectionRecommendations.tsx",
  );
  const TABLE: string = readCode(
    "Components",
    "DeviceManagement",
    "DeviceManagementConnectionsTable.tsx",
  );

  test("the page renders the shared shell for an Esper connection, and fetches nothing itself", () => {
    expect(PAGE).toContain(
      'import RecommendationsPage from "../../Components/Recommendations/RecommendationsPage";',
    );
    expect(PAGE).toContain(
      squash(
        "<RecommendationsPage resourceType={ MonitorRecommendationResourceType.DeviceManagementConnection } />",
      ),
    );
    expect(PAGE).not.toContain("ModelAPI");
    expect(PAGE).not.toContain("resourceIdentifier");
  });

  test("Inventory mounts it", () => {
    const routes: string = readCode("Routes", "InventoryRoutes.tsx");

    expect(routes).toContain(
      'import ManagedDeviceConnectionRecommendations from "../Pages/Inventory/ManagedDeviceConnectionRecommendations";',
    );
    expect(routes).toContain(
      squash(
        'path={ InventoryRoutePath[ PageMap.INVENTORY_MANAGED_DEVICE_CONNECTION_RECOMMENDATIONS ] || "" }',
      ),
    );
    expect(routes).toContain("<ManagedDeviceConnectionRecommendations");
  });

  test("each connection's row opens its own", () => {
    const action: string = TABLE.split('title: "Set up alerts",')[1]!.split(
      "title:",
    )[0]!;

    expect(action).toContain(
      "Navigation.navigate(getConnectionRecommendationsRoute(item.id!));",
    );
    expect(TABLE).toContain(
      squash(
        "RouteMap[ PageMap.INVENTORY_MANAGED_DEVICE_CONNECTION_RECOMMENDATIONS ] as Route, { modelId: connectionId },",
      ),
    );
  });

  test("Managed Devices stays marked in Inventory's menu while it is open", () => {
    const menu: string = readCode("Pages", "Inventory", "SideMenu.tsx");

    expect(menu).toContain(
      squash(
        "const isOnConnectionRecommendations: boolean = Navigation.isOnThisPage( connectionRecommendationsRoute, );",
      ),
    );

    const entry: string = menu
      .split('title: "Managed Devices",')[1]!
      .split("icon:")[0]!;

    expect(entry).toContain(
      squash(
        "activeRoute: isOnConnectionRecommendations ? connectionRecommendationsRoute : undefined,",
      ),
    );
  });

  test("no side menu badges a row-hosted type", () => {
    for (const resourceType of ROW_HOSTED_RESOURCE_TYPES) {
      const member: string = memberNameOf(resourceType);

      for (const file of SIDE_MENU_FILES) {
        expect(readCodeAt(file)).not.toContain(
          `resourceType={MonitorRecommendationResourceType.${member}}`,
        );
      }
    }
  });
});

/*
 * Each of the eight `View/Recommendations.tsx` files used to fetch its own
 * model and read its own identifier column before handing three props down.
 * Eight copies meant eight chances to forget the column in the `select`, and a
 * forgotten select does not error — the identifier comes back undefined and the
 * page renders its "No telemetry yet" empty state on a resource that has been
 * reporting for months. The fetch and the select now live once, in
 * RecommendationsPage (its body, RecommendationsPageBody, which the page loads
 * when it is drawn: #12704), so these assert both halves: the page delegates, and the
 * fetch it used to do is really gone rather than left behind as a second
 * source of truth.
 */
describe("every resource type routes its Recommendations page through the shared shell", () => {
  test.each(RESOURCE_CASES)(
    "%s renders RecommendationsPage for its own resource type",
    (
      _resourceType: MonitorRecommendationResourceType,
      memberName: string,
      folder: string,
    ) => {
      const source: string = readSource(
        "Pages",
        folder,
        "View",
        "Recommendations.tsx",
      );

      expect(source).toContain(
        'from "../../../Components/Recommendations/RecommendationsPage"',
      );
      expect(source).toContain("<RecommendationsPage");

      /*
       * The resource type is the ONLY thing that distinguishes these eight
       * files. Passing the wrong member compiles, renders, and silently offers
       * a Podman host the Ceph recommendations.
       */
      expect(source).toContain(
        squash(
          `resourceType={MonitorRecommendationResourceType.${memberName}}`,
        ),
      );
    },
  );

  test.each(RESOURCE_CASES)(
    "%s no longer fetches its own resource",
    (
      _resourceType: MonitorRecommendationResourceType,
      _memberName: string,
      folder: string,
    ) => {
      const code: string = readCode(
        "Pages",
        folder,
        "View",
        "Recommendations.tsx",
      );

      /*
       * A page that keeps its own getItem keeps its own `select` with it, and
       * the whole point of the refactor was that the identifier column is
       * chosen in one place. A second fetch would not conflict loudly — it
       * would just be the one that is missing a column.
       */
      expect(code).not.toContain("ModelAPI.getItem");
      expect(code).not.toContain("ModelAPI");
      expect(code).not.toContain("resourceIdentifier");
    },
  );

  /*
   * ...and the one place the fetch moved to still does all of it. Without
   * this, the eight assertions above would keep passing against a shell that
   * had quietly stopped selecting anything.
   */
  test("the shell does the fetch, with the registry's select, and hands the row id down", () => {
    const shell: string = readSource(
      "Components",
      "Recommendations",
      "RecommendationsPageBody.tsx",
    );

    expect(shell).toContain(
      squash(
        "await fetchRecommendationResource({ definition: loadedDefinition, resourceId: modelId, })",
      ),
    );
    // The fetch the tab and the side-menu count share, with the registry's select.
    expect(SHARED_CODE).toContain(
      squash(
        "await ModelAPI.getItem({ modelType: data.definition.modelType, id: data.resourceId, select: getResourceSelect(data.definition), })",
      ),
    );
    // A type whose row the person cannot read says how to read it.
    expect(SHARED_CODE).toContain(
      squash(
        "if (data.definition.loadResource) { return await data.definition.loadResource(data.resourceId); }",
      ),
    );
    expect(shell).toContain(
      squash(
        "readResourceIdentity({ definition: definition, model: resource, })",
      ),
    );

    /*
     * The row id, not the identifier string: dismissals are scoped to it, so a
     * shell that stopped passing it would make every dismissal land on the
     * wrong resource — or fail validation, depending on the day.
     */
    expect(shell).toContain("resourceId={modelId}");
    expect(shell).toContain("resourceIdentifier={resourceIdentifier}");
    expect(shell).toContain("resourceDisplayName={resourceDisplayName}");
  });

  /*
   * The shell also reads what narrows the catalog, from the same fetched row.
   * Dropping this does not break the page — it renders a service's
   * language-agnostic recommendations and looks entirely normal — while the
   * badge next to it, which reads the context itself, counts the full set.
   * Two views of the same number disagreeing, with nothing on screen to say
   * which is right.
   */
  test("the shell reads the recommendation context and passes it down", () => {
    const shell: string = readCode(
      "Components",
      "Recommendations",
      "RecommendationsPageBody.tsx",
    );

    expect(shell).toContain(
      squash(
        "await loadResourceContext({ definition: loadedDefinition, model: item, })",
      ),
    );
    expect(shell).toContain("resourceContext={resourceContext}");
  });

  /*
   * One resource type's entries, as the side-menu count loads them (#12734):
   * the whole catalog or registry would bring every type's alert templates
   * to a page that offers one type's.
   */
  test("the shell loads its resource type's entries, not the whole catalog or registry", () => {
    const shell: string = readCode(
      "Components",
      "Recommendations",
      "RecommendationsPageBody.tsx",
    );

    expect(shell).toContain(
      squash(
        "await Promise.all([ loadRecommendationResourceDefinition(props.resourceType), loadResourceTypeDefinition(props.resourceType), ])",
      ),
    );
    expect(shell).toContain("catalogDefinition={catalogDefinition}");
    expect(shell).not.toContain("RecommendationResourceRegistry.");
    expect(shell).not.toContain("MonitorRecommendationCatalog.");

    const list: string = readCode(
      "Components",
      "Recommendations",
      "MonitorRecommendations.tsx",
    );

    expect(list).not.toMatch(
      /import [^;]*? from "Common\/Types\/Monitor\/Recommendation\/MonitorRecommendationCatalog";/,
    );
  });

  test("the page component narrows its catalog call by that context", () => {
    const page: string = readCode(
      "Components",
      "Recommendations",
      "MonitorRecommendations.tsx",
    );

    // The type's catalog entry the tab loaded and handed down (#12734).
    expect(page).toContain(
      squash(
        "const definition: MonitorRecommendationResourceTypeDefinition | undefined = props.catalogDefinition;",
      ),
    );
    expect(page).toContain(
      squash(
        "const recommendations: Array<MonitorRecommendation> = definition ? definition.getRecommendations(props.resourceContext) : [];",
      ),
    );

    /*
     * Categories from the same call as the cards. Deriving them from the
     * unfiltered catalog would render section headings for runtimes this
     * service does not use.
     */
    expect(page).toContain(
      squash("getRecommendationCategories(recommendations)"),
    );
  });
});

/*
 * The side-menu entry is what tells a user there is anything to look at. It
 * has to be the badged component (a plain SideMenuItem renders a link with no
 * count, which is the pre-feature behaviour and looks like nothing changed),
 * and it has to be told which resource it is describing and which row to count
 * dismissals for.
 */
describe("every resource type badges its Recommendations side-menu entry", () => {
  test.each(RESOURCE_CASES)(
    "%s uses RecommendationsSideMenuItem, scoped to the resource in view",
    (
      _resourceType: MonitorRecommendationResourceType,
      memberName: string,
      folder: string,
    ) => {
      const source: string = readSource(
        "Pages",
        folder,
        "View",
        "SideMenu.tsx",
      );

      expect(source).toContain(
        'from "../../../Components/Recommendations/RecommendationsSideMenuItem"',
      );
      expect(source).toContain("<RecommendationsSideMenuItem");

      const element: string = source
        .split("<RecommendationsSideMenuItem")[1]!
        .split("/>")[0]!;

      expect(element).toContain(squash('title: "Recommendations",'));
      expect(element).toContain(
        `resourceType={MonitorRecommendationResourceType.${memberName}}`,
      );

      /*
       * props.modelId is the id of the resource whose page the menu is
       * decorating. Anything else — a project id, a hardcoded value — produces
       * a badge that counts a different resource's dismissals and therefore
       * disagrees with the page it links to.
       */
      expect(element).toContain("resourceId={props.modelId}");
    },
  );

  /*
   * The badge is easy to skip: the entry works without it, so a ninth page —
   * or a merge that resolves in favour of the old file — reintroduces a plain
   * item and nothing complains. This sweeps every side menu in the dashboard
   * rather than only the eight, because the failure is exactly "one of them
   * was missed".
   */
  test("no side menu anywhere still renders a plain Recommendations item", () => {
    const offenders: Array<string> = [];
    let elementsExamined: number = 0;

    for (const file of SIDE_MENU_FILES) {
      const chunks: Array<string> = readCodeAt(file).split("<SideMenuItem");

      for (const chunk of chunks.slice(1)) {
        elementsExamined = elementsExamined + 1;

        if (chunk.split("/>")[0]!.includes('title: "Recommendations"')) {
          offenders.push(path.relative(DASHBOARD_SRC, file));
        }
      }
    }

    /*
     * A guard on the sweep itself: if the split ever stopped matching, the
     * loop above would pass by examining nothing at all.
     */
    expect(SIDE_MENU_FILES.length).toBeGreaterThan(20);
    expect(elementsExamined).toBeGreaterThan(50);

    expect(offenders).toEqual([]);
  });

  /*
   * The component's resourceType prop is typed, so a menu that imports the
   * component without the enum cannot compile — but the App suite never
   * type-checks these .tsx files, so that error would first appear in a
   * production build. Checking the two imports travel together catches it
   * here.
   */
  test("every side menu that badges recommendations also imports the resource type enum", () => {
    const badgedMenus: Array<string> = SIDE_MENU_FILES.filter(
      (file: string) => {
        return readCodeAt(file).includes("RecommendationsSideMenuItem");
      },
    );

    /*
     * One per resource type with a page of its own: no more (a stray
     * wiring), no fewer (a missed one). A tab-hosted type has no menu.
     */
    expect(badgedMenus.length).toBe(ROUTED_RESOURCE_TYPES.length);

    for (const file of badgedMenus) {
      expect(readCodeAt(file)).toContain(
        'import { MonitorRecommendationResourceType } from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";',
      );
    }
  });
});

/*
 * The badge issues five network calls to compute a number nobody asked for.
 * Every one of them can fail — a permissions gap, a project with no severities
 * configured, an offline tab — and the entry is rendered inside SideMenu next
 * to Overview, Metrics, Logs and the rest. An unhandled throw from here does
 * not degrade the badge, it unmounts the whole navigation and strands the user
 * on a page with no way out. Losing the count is the only acceptable failure.
 */
describe("the Recommendations side-menu badge cannot break the menu", () => {
  const BADGE_CODE: string = readCode(
    "Components",
    "Recommendations",
    "RecommendationsSideMenuItem.tsx",
  );

  /*
   * What it counts, which the badge loads with its first count rather than
   * with the page (#12704), and which loads the resource's type alone: the
   * catalog's and the registry's entries for it, with its alert templates
   * and no other type's (#12734). It answers undefined, no count, on every
   * failure.
   */
  const COUNT_CODE: string = readCode(
    "Components",
    "Recommendations",
    "RecommendationsSideMenuCount.ts",
  );

  test("every network call that computes the count is inside the try", () => {
    const tryBody: string = BADGE_CODE.split("try {")[1]!.split("} catch")[0]!;

    // Loading what counts, and the count, which make the network calls.
    expect(tryBody).toContain(
      squash('await import( "./RecommendationsSideMenuCount" )'),
    );
    expect(tryBody).toContain("await countActionableRecommendations({");
    // Including the write: a throw from the state setter is still a throw.
    expect(tryBody).toContain("setCount(");

    const countTryBody: string =
      COUNT_CODE.split("try {")[1]!.split("} catch")[0]!;

    // Loading the type's two entries is a download too.
    expect(countTryBody).toContain(
      squash(
        "await Promise.all([ loadRecommendationResourceDefinition(data.resourceType), loadResourceTypeDefinition(data.resourceType), ])",
      ),
    );
    expect(countTryBody).toContain(
      squash(
        "await fetchRecommendationResource({ definition: resourceDefinition, resourceId: data.resourceId, })",
      ),
    );
    expect(countTryBody).toContain("await loadResourceContext({");
    expect(countTryBody).toContain(
      "MonitorRecommendationCoverageApi.getCoveredRecommendationMonitorIds({",
    );
    expect(countTryBody).toContain(
      "RecommendationDismissalUtil.getDismissals({",
    );
    expect(COUNT_CODE.split("} catch")[1]!).toContain("return undefined;");
  });

  /*
   * Order, not just presence. For a service the catalog's answer depends on
   * the fetched row, so consulting the catalog first would badge every service
   * with the language-agnostic count while the page listed the full set.
   */
  test("the badge fetches the resource before it asks the catalog", () => {
    const loadIndex: number = COUNT_CODE.indexOf(
      "loadResourceTypeDefinition(data.resourceType)",
    );
    const fetchIndex: number = COUNT_CODE.indexOf(
      "await fetchRecommendationResource({",
    );
    const contextIndex: number = COUNT_CODE.indexOf(
      "await loadResourceContext({",
    );
    const catalogIndex: number = COUNT_CODE.indexOf(
      "definition.getRecommendations(",
    );

    // Loading what the catalog offers the type is not asking it.
    expect(loadIndex).toBeGreaterThan(-1);
    expect(fetchIndex).toBeGreaterThan(loadIndex);
    expect(contextIndex).toBeGreaterThan(fetchIndex);
    expect(catalogIndex).toBeGreaterThan(contextIndex);
  });

  test("the badge narrows its catalog call by the context it just read", () => {
    expect(COUNT_CODE).toContain(
      squash("definition.getRecommendations(resourceContext)"),
    );
    // Read with the registry's definition of the type, as the page reads it.
    expect(COUNT_CODE).toContain(
      squash(
        "await loadResourceContext({ definition: resourceDefinition, model: resource, })",
      ),
    );
  });

  /*
   * One resource type's entries, not the catalog's and the registry's every
   * type (#12734): either whole would bring every type's alert templates to
   * a page that counts one resource's.
   */
  test("the badge loads its resource type's entries, not the whole catalog or registry", () => {
    const imports: Array<string> = Array.from(
      COUNT_CODE.matchAll(/import [^;]*? from "([^"]+)";/g),
    ).map((match: RegExpMatchArray): string => {
      return match[1]!;
    });

    expect(imports).toEqual(
      expect.arrayContaining([
        "Common/Types/Monitor/Recommendation/MonitorRecommendationCatalogLoader",
        "./RecommendationResourceRegistryLoader",
        "./ResourceTypes/RecommendationResourceShared",
      ]),
    );
    expect(
      imports.filter((imported: string): boolean => {
        return (
          imported.endsWith("/MonitorRecommendationCatalog") ||
          imported.endsWith("/RecommendationResourceRegistry") ||
          (imported.includes("/Catalog/") &&
            !imported.endsWith("/CatalogShared")) ||
          (imported.includes("/ResourceTypes/") &&
            imported.endsWith("RecommendationResource")) ||
          imported.endsWith("AlertTemplates")
        );
      }),
    ).toEqual([]);
  });

  test("the catch swallows rather than re-raising or surfacing an error", () => {
    /*
     * The handler runs no statements at all — matched with an optional binding
     * so naming the error is still allowed. Asserted positively because the
     * three negatives below would all pass against an extraction that had
     * silently stopped finding the handler.
     */
    expect(BADGE_CODE).toMatch(/\} catch (\(\w+\) )?\{ \}/);

    const catchBody: string = BADGE_CODE.split("} catch")[1]!.split("}, [")[0]!;

    expect(catchBody).not.toContain("throw");
    expect(catchBody).not.toContain("setError");
    /*
     * Not even a fallback count. Writing a number here would badge whatever
     * the failed computation happened to leave behind.
     */
    expect(catchBody).not.toContain("setCount");
  });

  test("the component has no error state to render at all", () => {
    /*
     * A red error where a number should be is barely better than a crash —
     * the page behind the entry works either way, so there is nothing to
     * report and nowhere sensible to report it.
     */
    expect(BADGE_CODE).not.toContain("setError");
    expect(BADGE_CODE).not.toContain("ErrorMessage");
    expect(BADGE_CODE).not.toContain("throw ");
  });

  /*
   * The whole value of this badge is that it can reach zero — a number that
   * only ever counts up is ignored within a week. "0" sitting in a warning
   * pill next to a menu entry reads as an unread count, not as "done", so a
   * cleared list has to render as no pill at all.
   */
  test("a zero count renders no badge", () => {
    expect(BADGE_CODE).toContain("useState<number | undefined>(undefined)");
    expect(BADGE_CODE).toContain(squash("badge={count ? count : undefined}"));
    // Passing the count straight through is the defect: 0 is a rendered badge.
    expect(BADGE_CODE).not.toContain("badge={count}");
  });
});

/*
 * Dismissals are scoped to the resource ROW, not to the identifier string, so
 * that a cluster renamed after a dismissal keeps its dismissals. That only
 * holds if every call site actually passes the row id — and the read and the
 * write have to agree, or a dismissal is recorded against one scope and looked
 * up in another, which presents as "Dismiss did nothing" and repeats forever.
 */
describe("MonitorRecommendations scopes dismissals to the resource row", () => {
  const PAGE_CODE: string = readCode(
    "Components",
    "Recommendations",
    "MonitorRecommendations.tsx",
  );

  test("the row id is a declared prop", () => {
    expect(PAGE_CODE).toContain("resourceId: ObjectID;");
  });

  test("the dismissal read is scoped by it", () => {
    const call: string = PAGE_CODE.split(
      "RecommendationDismissalUtil.getDismissals({",
    )[1]!.split("})")[0]!;

    expect(call).toContain("resourceType: props.resourceType,");
    expect(call).toContain("resourceId: props.resourceId,");
    expect(call).toContain("recommendationType: RecommendationType.Monitor,");
  });

  test("the dismissal write is scoped by the same three things", () => {
    const call: string = PAGE_CODE.split(
      "RecommendationDismissalUtil.dismiss({",
    )[1]!.split("})")[0]!;

    expect(call).toContain("resourceType: props.resourceType,");
    expect(call).toContain("resourceId: props.resourceId,");
    expect(call).toContain(
      "recommendationId: dismissTarget.recommendation.recommendationId,",
    );
    /*
     * Read off the recommendation rather than hardcoded, so the kind-agnostic
     * dismissal table keeps working when a second recommendation kind lands.
     */
    expect(call).toContain(
      "recommendationType: dismissTarget.recommendation.recommendationType,",
    );
  });

  /*
   * A card can be ticked for creation and then dismissed. If dismissing left
   * it ticked, the footer would keep counting it, and pressing Create would
   * build a monitor for the exact thing the user just said they did not want —
   * with no card on screen to explain where it came from.
   */
  test("dismissing a card drops it from the pending-create selection", () => {
    const confirmBody: string = PAGE_CODE.split(
      "const confirmDismiss:",
    )[1]!.split("type RestoreFunction")[0]!;

    expect(confirmBody).toContain(
      "const selected: Set<string> = new Set<string>(selectedRecommendationIds);",
    );
    expect(confirmBody).toContain(
      "selected.delete(dismissTarget.recommendation.recommendationId);",
    );
    expect(confirmBody).toContain("setSelectedRecommendationIds(selected);");

    /*
     * And only after the write resolved. Clearing first would deselect the
     * card on a dismissal that then failed, leaving the user with a card still
     * on screen that is no longer in the batch they think they queued.
     */
    const writeIndex: number = confirmBody.indexOf(
      "RecommendationDismissalUtil.dismiss({",
    );
    const deleteIndex: number = confirmBody.indexOf("selected.delete(");
    const setIndex: number = confirmBody.indexOf(
      "setSelectedRecommendationIds(selected);",
    );

    expect(writeIndex).toBeGreaterThan(-1);
    expect(writeIndex).toBeLessThan(deleteIndex);
    expect(deleteIndex).toBeLessThan(setIndex);
  });
});

/*
 * `?search=` seeds the search box and `?status=` the status filter, so
 * another page can link straight to a slice of the list: the Replay Health
 * page's "Set up alerts" opens a RUM application's Recommendations on
 * `?search=budget&status=All`, its session replay storage budget alerts
 * whether or not they exist yet. Unseeded, that link still lands on a page
 * that works - the whole list under an empty box - so nothing else would
 * fail.
 */
describe("MonitorRecommendations seeds its search and status from the URL", () => {
  const PAGE_CODE: string = readCode(
    "Components",
    "Recommendations",
    "MonitorRecommendations.tsx",
  );

  const initialFilterState: string = PAGE_CODE.split(
    "useState<RecommendationFilterState>(",
  )[1]!.split("const [hasOnCallPolicies")[0]!;

  test("the page reads ?search= and ?status= through the house Navigation util", () => {
    expect(PAGE_CODE).toContain(
      'import Navigation from "Common/UI/Utils/Navigation";',
    );
    expect(initialFilterState).toContain(
      squash('searchText: Navigation.getQueryStringByName("search") || "",'),
    );
    expect(initialFilterState).toContain(
      squash(
        'const statusFromUrl: string | null = Navigation.getQueryStringByName("status");',
      ),
    );
  });

  test("the URL is read lazily, for the first render only", () => {
    // A lazy initializer: re-renders do not read the URL again.
    expect(initialFilterState.trimStart()).toMatch(
      /^\(\): RecommendationFilterState => \{/,
    );
    /*
     * Three reads in all: search and status in the initial filter state,
     * and select in the initial selection (below) - nowhere else.
     */
    expect(PAGE_CODE.split("Navigation.getQueryStringByName(").length - 1).toBe(
      3,
    );
    expect(
      initialFilterState.split("Navigation.getQueryStringByName(").length - 1,
    ).toBe(2);
  });

  test("status takes only a filter the page knows, and otherwise opens where it always did", () => {
    expect(initialFilterState).toContain(
      squash(
        "status: Object.values(RecommendationStatusFilter).includes( statusFromUrl as RecommendationStatusFilter, ) ? (statusFromUrl as RecommendationStatusFilter) : RecommendationStatusFilter.Available,",
      ),
    );
    expect(initialFilterState).toContain(
      "severity: RecommendationSeverityFilter.All,",
    );
  });

  test("the seeded text is what the box shows and what the list is filtered by", () => {
    const toolbar: string = readCode(
      "Components",
      "Recommendations",
      "RecommendationToolbar.tsx",
    );

    // A box that did not show the seeded word would hide why cards are missing.
    expect(toolbar).toContain("value={props.filterState.searchText}");
    expect(PAGE_CODE).toContain("filterState={filterState}");
    expect(PAGE_CODE).toContain(
      squash(
        "RecommendationFilterUtil.filter({ viewModels: viewModels, filterState: filterState, })",
      ),
    );
  });
});

/*
 * `?select=<id>,<id>` ticks recommendations as the page opens, so a link
 * can hand over a batch one button away from created: an ESXi host's "Turn
 * on N alerts" opens its vCenter's Recommendations with the host alerts not
 * yet on ticked. Read once, lazily, through the shared parser; what is
 * counted and created stays getSelectableViewModels' answer, so a ticked id
 * that is created or dismissed by then is never created twice.
 */
describe("MonitorRecommendations seeds its selection from the URL", () => {
  const PAGE_CODE: string = readCode(
    "Components",
    "Recommendations",
    "MonitorRecommendations.tsx",
  );

  const initialSelection: string = PAGE_CODE.split(
    "const [selectedRecommendationIds, setSelectedRecommendationIds] = useState< Set<string> >(",
  )[1]!.split("const [filterState, setFilterState]")[0]!;

  test("the selection starts from ?select=, parsed by RecommendationFilterUtil", () => {
    expect(PAGE_CODE).toContain(
      squash(
        'import RecommendationFilterUtil, { RECOMMENDATION_SELECTION_QUERY_PARAM, } from "./RecommendationFilterUtil";',
      ),
    );
    expect(initialSelection).toContain(
      squash(
        "return RecommendationFilterUtil.parseSelectionQuery( Navigation.getQueryStringByName(RECOMMENDATION_SELECTION_QUERY_PARAM), );",
      ),
    );
  });

  test("it is a lazy initializer, read for the first render only", () => {
    expect(initialSelection.trimStart()).toMatch(/^\(\): Set<string> => \{/);
  });

  test("the first ticked card is brought into view once the list is drawn, once, and kept there while the page settles", () => {
    /*
     * The page opened at the scroll position the link was clicked from (an
     * ESXi host's "Turn on N alerts" sits far down the host's page), with
     * the ticked cards out of sight. The browser suites VMwareHostPage and
     * KubernetesEvents check the card is in view; this pins how.
     */
    const effect: string = PAGE_CODE.split(
      "const hasShownLinkedSelection",
    )[1]!.split("if (isLoading) {")[0]!;

    expect(PAGE_CODE.split("const hasShownLinkedSelection").length).toBe(2);
    expect(effect).toContain(
      squash(
        "if (isLoading || hasShownLinkedSelection.current) { return; } hasShownLinkedSelection.current = true;",
      ),
    );
    // What the link ticked: nothing can be ticked by hand before the list.
    expect(effect).toContain(
      "const linked: Set<string> = selectedRecommendationIds;",
    );
    /*
     * Kept in view while the page settles, not scrolled to once: the list
     * is drawn before the styles of its grid and its cards arrive, and a
     * card at the end of the list (a cluster's Warning Events) ended under
     * the window's bottom edge once they did.
     */
    expect(PAGE_CODE).toContain(
      squash(
        'import { bringPageAnchorIntoView, givePageAnchorFocus, } from "Common/UI/Utils/PageAnchor";',
      ),
    );
    expect(effect).toContain(
      squash(
        'stopShowingLinkedSelection.current = bringPageAnchorIntoView(firstCard, { block: "center", });',
      ),
    );
    expect(effect).not.toContain(".scrollIntoView(");
    /*
     * And given the keyboard's focus when nothing holds it: Tab goes on
     * from the ticked card, not from the top of the page. The card takes
     * it, never its select button (a Space meant to scroll would untick
     * it), and it is not tinted: being ticked is its mark.
     */
    expect(effect).toContain("givePageAnchorFocus(firstCard);");
    expect(effect).not.toContain("markPageAnchorLanded(");
    expect(effect).not.toContain(".focus(");
    // And let go of when the page goes away.
    expect(effect).toContain(
      squash(
        "useEffect(() => { return () => { stopShowingLinkedSelection.current?.(); stopShowingLinkedSelection.current = null; }; }, []);",
      ),
    );
    expect(effect).toContain("}, [isLoading]);");
    /*
     * Cards are matched by comparing their own ids: no selector is built
     * from the address, which a pasted link could fill with anything.
     */
    expect(effect).not.toContain("Navigation.getQueryStringByName(");
    expect(effect).toContain(
      squash(
        'return linked.has( (card.getAttribute("data-testid") || "").slice(prefix.length), );',
      ),
    );
  });

  test("what is counted and created is still the selectable ones only", () => {
    expect(PAGE_CODE).toContain(
      squash(
        "const selectedRecommendations: Array<RecommendationViewModel> = RecommendationFilterUtil.getSelectableViewModels({ viewModels: viewModels, selectedRecommendationIds: selectedRecommendationIds, });",
      ),
    );
  });

  test("the parameter is select", () => {
    expect(
      readCode("Components", "Recommendations", "RecommendationFilterUtil.ts"),
    ).toContain(
      squash(
        'export const RECOMMENDATION_SELECTION_QUERY_PARAM: string = "select";',
      ),
    );
  });
});

/*
 * Every shipped template sets both createIncidents and createAlerts, so an
 * untouched batch opens two records and two notification fan-outs for one
 * threshold breach. The create form exists to let the user say otherwise, and
 * what it OPENS on is what most batches will be created with — a default of
 * Both would simply preserve the defect for everyone who does not read the
 * radio group.
 */
describe("the create side-over opens on a single record", () => {
  const SIDE_OVER_CODE: string = readCode(
    "Components",
    "Recommendations",
    "MonitorRecommendationCreateSideOver.tsx",
  );

  test("notificationMode starts at Alert", () => {
    expect(SIDE_OVER_CODE).toContain(
      squash(
        "useState<MonitorRecommendationNotificationMode>( MonitorRecommendationNotificationMode.Alert, )",
      ),
    );
  });

  test("and that choice is what the submit hands back", () => {
    /*
     * A default nobody reads is not a default. If the settings object stopped
     * carrying notificationMode, MonitorRecommendationUtil would fall through
     * to "leave the templates alone" — which is both-records again, with the
     * radio group still showing Alert.
     */
    const submitBody: string = SIDE_OVER_CODE.split(
      "const notificationSettings: MonitorRecommendationNotificationSettings =",
    )[1]!.split("};")[0]!;

    expect(submitBody).toContain("notificationMode: notificationMode,");
    expect(SIDE_OVER_CODE).toContain("initialValue={notificationMode}");
  });
});
