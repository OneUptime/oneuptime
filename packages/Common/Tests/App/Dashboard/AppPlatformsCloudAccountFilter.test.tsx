import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import * as React from "react";
import { Location, MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { PROJECT_ID } from "./SideMenuHarness";

/*
 * APP PLATFORMS' LISTS, BY CLOUD ACCOUNT (#5702's follow-up).
 *
 * All Environments and All Apps have a Cloud Account chip: an environment
 * is in the account its telemetry names (cloud.account.id), an app in its
 * environment's. Cloud's Overview counts the environments and apps in the
 * accounts Cloud reads and links to each list with the chip set to those
 * accounts, so the list holds exactly what was counted - visibly, and the
 * chip can be cleared.
 *
 * The lists' table is captured, so the query each list asks with is read
 * exactly; the chips above it are drawn as the page hands them over.
 */

const modelTableMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: unknown) => {
      modelTableMock(props);
      return <div data-testid="model-table" />;
    },
  };
});

import AppPlatformEnvironments from "../../../../App/FeatureSet/Dashboard/src/Pages/AppPlatforms/Environments";
import AppPlatformsApps from "../../../../App/FeatureSet/Dashboard/src/Pages/AppPlatforms/Apps";
import CloudAppsTable, {
  getAllAppsEnvironmentQuery,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AppPlatforms/CloudAppsTable";
import {
  APPS_ENVIRONMENT_RELATION,
  APP_PLATFORMS_APPS_TABLE_ID,
  APP_PLATFORMS_ENVIRONMENTS_TABLE_ID,
  CLOUD_ACCOUNT_FACET_KEY,
  CLOUD_ACCOUNT_FACET_LABEL,
  CLOUD_ACCOUNT_FACET_OPERATORS,
  getAppsCloudAccountFacet,
  getAppsCloudAccountQueryValue,
  getCloudAccountFacetOptions,
  getEnvironmentsCloudAccountFacet,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AppPlatforms/AppPlatformsAccountFacet";
import { fetchEnvironmentCloudAccountOptions } from "../../../../App/FeatureSet/Dashboard/src/Components/AppPlatforms/AppPlatformsAccountOptions";
import {
  getAppPlatformsAppsRoute,
  getAppPlatformsEnvironmentsRoute,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AppPlatforms/AppPlatformsListRoutes";
import {
  FacetColumnQuery,
  buildFacetColumnQuery,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FacetColumnQuery";
import {
  FilterChipDropdownOption,
  FilterOperator,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDropdownTypes";
import { ResourceFacet } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/ResourceFacet";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import CloudResource from "../../../Models/DatabaseModels/CloudResource";
import Route from "../../../Types/API/Route";
import Includes from "../../../Types/BaseDatabase/Includes";
import IncludesNoneOrNull from "../../../Types/BaseDatabase/IncludesNoneOrNull";
import IsNull from "../../../Types/BaseDatabase/IsNull";
import NotNull from "../../../Types/BaseDatabase/NotNull";
import { CloudResourceKind } from "../../../Types/Cloud/CloudResourceKind";
import {
  CountByGroupResult,
  CountByGroupRow,
} from "../../../Types/Database/CountByGroup";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import TableFilterUrlState from "../../../UI/Utils/TableFilterUrlState";
import { getJestSpyOn } from "../../Spy";

type Props = Record<string, any>;

const AWS_ACCOUNT: string = "123456789012";
const OTHER_AWS_ACCOUNT: string = "999999999999";
const GCP_PROJECT: string = "shop-prod";

const ECS_PROD: string = "71000000-0000-4000-8000-000000000001";
const ECS_STAGING: string = "71000000-0000-4000-8000-000000000002";
const CLOUD_RUN: string = "71000000-0000-4000-8000-000000000003";
const NO_ACCOUNT: string = "71000000-0000-4000-8000-000000000004";

function environmentRow(
  id: string,
  provider: string,
  accountId: string | undefined,
  name: string,
): CloudResource {
  const row: CloudResource = new CloudResource();
  Object.assign(row, {
    _id: id,
    name,
    cloudProvider: provider,
    cloudAccountId: accountId,
    cloudRegion: "us-east-1",
    cloudPlatform: provider === "gcp" ? "gcp_cloud_run" : "aws_ecs",
    cloudResourceKind: CloudResourceKind.Environment,
  });
  return row;
}

const ROWS: Array<CloudResource> = [
  environmentRow(ECS_PROD, "aws", AWS_ACCOUNT, "AWS ECS · us-east-1 · prod"),
  environmentRow(
    ECS_STAGING,
    "aws",
    OTHER_AWS_ACCOUNT,
    "AWS ECS · us-east-1 · staging",
  ),
  environmentRow(CLOUD_RUN, "gcp", GCP_PROJECT, "GCP Cloud Run · shop"),
  environmentRow(NO_ACCOUNT, "aws", undefined, "AWS ECS · us-east-1"),
];

/*
 * The environments by cloud and account, as the server's grouped count
 * answers them: each pair once, with how many environments hold it - the
 * NULL account its own group.
 */
function groupsOf(rows: Array<CloudResource>): CountByGroupResult {
  const groups: Map<string, CountByGroupRow> = new Map<
    string,
    CountByGroupRow
  >();

  for (const row of rows) {
    const provider: string | null = (row.cloudProvider as string) ?? null;
    const accountId: string | null = row.cloudAccountId ?? null;
    const key: string = JSON.stringify([provider, accountId]);
    const group: CountByGroupRow = groups.get(key) || {
      values: { cloudProvider: provider, cloudAccountId: accountId },
      count: 0,
    };

    group.count++;
    groups.set(key, group);
  }

  return { groups: Array.from(groups.values()), hasMore: false };
}

// Opens a URL - its query string included - as the browser would.
function goToUrl(url: string): void {
  window.history.pushState({}, "", url);
  const parsed: URL = new URL(url, "https://x.test");
  Navigation.setLocation({
    pathname: parsed.pathname,
    search: parsed.search,
    hash: "",
    state: null,
    key: "test",
  } as Location);
}

async function renderPage(
  Page: React.FunctionComponent<PageComponentProps>,
  url: string,
): Promise<void> {
  goToUrl(url);
  await act(async () => {
    render(
      <MemoryRouter initialEntries={[url]}>
        <Page
          pageRoute={new Route(url)}
          currentProject={null}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );
  });
}

function lastTableProps(): Props {
  expect(modelTableMock).toHaveBeenCalled();
  return modelTableMock.mock.calls[
    modelTableMock.mock.calls.length - 1
  ]![0] as Props;
}

// What an Includes holds, as strings.
function valuesOf(value: unknown): Array<string> {
  expect(value).toBeInstanceOf(Includes);
  return ((value as Includes).values as Array<unknown>).map(
    (item: unknown): string => {
      return String(item);
    },
  );
}

beforeEach(() => {
  modelTableMock.mockReset();
  TableFilterUrlState.resetClaimedKeys();
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID(PROJECT_ID),
  );
  getJestSpyOn(ModelAPI, "count").mockResolvedValue(ROWS.length as never);
  getJestSpyOn(ModelAPI, "getList").mockResolvedValue({
    data: ROWS,
    count: ROWS.length,
    skip: 0,
    limit: 100,
  } as never);
  getJestSpyOn(ModelAPI, "countByGroup").mockResolvedValue(
    groupsOf(ROWS) as never,
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  goToUrl("/");
});

describe("the accounts the chip offers", () => {
  test("each account once, as its telemetry names it, under its cloud; an environment naming none offers none", () => {
    const options: Array<FilterChipDropdownOption> =
      getCloudAccountFacetOptions([
        ...ROWS,
        // The same account again, and one spelled with spaces around it.
        environmentRow(
          "71000000-0000-4000-8000-000000000005",
          "aws",
          ` ${AWS_ACCOUNT} `,
          "x",
        ),
      ]);

    expect(
      options.map((option: FilterChipDropdownOption) => {
        return [option.value, option.label, option.group];
      }),
    ).toEqual([
      [AWS_ACCOUNT, AWS_ACCOUNT, "AWS"],
      [OTHER_AWS_ACCOUNT, OTHER_AWS_ACCOUNT, "AWS"],
      [GCP_PROJECT, GCP_PROJECT, "Google Cloud"],
    ]);
  });

  test("an account of a cloud OneUptime has no name for is listed under no heading", () => {
    expect(
      getCloudAccountFacetOptions([
        { cloudProvider: "", cloudAccountId: "acct-1" },
      ]),
    ).toEqual([{ value: "acct-1", label: "acct-1", icon: expect.anything() }]);
  });
});

/*
 * All Apps' chip filters an app through the environment it runs in, which
 * the database joins (#12685): the chip's accounts are added to the list's
 * own filter on the environment. It wrote the ids of the environments in
 * those accounts instead - worked out from the first 10,000 environments
 * the page had read - as an IN list.
 */
describe("the apps the chip keeps to: through their environment", () => {
  const facet: ResourceFacet = getAppsCloudAccountFacet(
    fetchEnvironmentCloudAccountOptions,
  );
  const environmentsFacet: ResourceFacet = getEnvironmentsCloudAccountFacet(
    async (): Promise<Array<FilterChipDropdownOption>> => {
      return [];
    },
  );

  // What the chip writes into All Apps' query, over the list's own filter.
  function chipQuery(
    values: Array<string>,
    operator: FilterOperator,
    existingValue: unknown = getAllAppsEnvironmentQuery(),
  ): FacetColumnQuery | null {
    return buildFacetColumnQuery({
      facet,
      operator,
      values,
      existingValue,
    });
  }

  test("'is' adds the accounts picked to the list's filter on the environment", () => {
    const written: FacetColumnQuery = chipQuery(
      [AWS_ACCOUNT, GCP_PROJECT],
      "is",
    )!;

    expect(written.field).toBe("cloudResource");

    const environment: JSONObject = written.value as JSONObject;

    // Archived environments stay out, and only App Platforms' own count.
    expect(Object.keys(environment).sort()).toEqual([
      "cloudAccountId",
      "cloudResourceKind",
      "isArchived",
    ]);
    expect(environment["isArchived"]).toBe(false);
    expect(environment["cloudResourceKind"]).toBe(
      CloudResourceKind.Environment,
    );
    expect(valuesOf(environment["cloudAccountId"])).toEqual([
      AWS_ACCOUNT,
      GCP_PROJECT,
    ]);
  });

  /*
   * As All Environments' chip asks it of an environment: "is not" keeps an
   * environment whose account column holds nothing, as every "is not"
   * keeps an empty value (#10581). The same chip set the same way keeps
   * the same environments on both lists; All Apps' own list of ids left
   * such an environment out, so the two lists disagreed.
   */
  test("the same pick asks the same of an environment on both lists", () => {
    const picks: Array<[Array<string>, FilterOperator]> = [
      [[AWS_ACCOUNT], "is"],
      [[AWS_ACCOUNT, GCP_PROJECT], "is"],
      [[AWS_ACCOUNT], "is_not"],
      [[AWS_ACCOUNT, OTHER_AWS_ACCOUNT, GCP_PROJECT], "is_not"],
    ];

    for (const [values, operator] of picks) {
      const onAnApp: JSONObject | undefined = getAppsCloudAccountQueryValue(
        values,
        operator,
      );

      expect(onAnApp).toEqual({
        cloudAccountId: environmentsFacet.toQueryValue!(values, operator),
      });
    }

    expect(
      (chipQuery([AWS_ACCOUNT], "is_not")!.value as JSONObject)[
        "cloudAccountId"
      ],
    ).toBeInstanceOf(IncludesNoneOrNull);
  });

  test("a pick of nothing asks nothing; 'is empty' asks about the environment's account, never whether the app has an environment", () => {
    expect(chipQuery([], "is")).toBeNull();
    expect(chipQuery([], "is_not")).toBeNull();

    // Only a hand-edited address asks these.
    const empty: JSONObject = chipQuery([], "is_empty")!.value as JSONObject;
    const notEmpty: JSONObject = chipQuery([], "is_not_empty")!
      .value as JSONObject;

    expect(empty["cloudAccountId"]).toBeInstanceOf(IsNull);
    expect(empty["isArchived"]).toBe(false);
    expect(notEmpty["cloudAccountId"]).toBeInstanceOf(NotNull);
    expect(notEmpty["cloudResourceKind"]).toBe(CloudResourceKind.Environment);
  });

  test("the list's own filter is copied, never changed: the next read starts from it again", () => {
    const listFilter: JSONObject = getAllAppsEnvironmentQuery() as JSONObject;

    chipQuery([AWS_ACCOUNT], "is", listFilter);

    expect(listFilter).toEqual({
      isArchived: false,
      cloudResourceKind: CloudResourceKind.Environment,
    });
    // And each read gets a filter of its own.
    expect(getAllAppsEnvironmentQuery()).not.toBe(getAllAppsEnvironmentQuery());
  });
});

/*
 * Both chips offer the accounts the environments are in, from one grouped
 * count of them by cloud and account (#12685): each account once, however
 * many environments hold it. They read every environment's cloud and
 * account, the first 10,000, and an account whose environments were all
 * past those was never offered.
 */
describe("the accounts the chips read", () => {
  test("one grouped count of App Platforms' unarchived environments by cloud and account, and no list of them", async () => {
    const options: Array<FilterChipDropdownOption> =
      await fetchEnvironmentCloudAccountOptions();

    const counts: Array<Props> = (
      ModelAPI.countByGroup as unknown as MockFunction
    ).mock.calls.map((call: Array<unknown>): Props => {
      return call[0] as Props;
    });

    expect(counts).toHaveLength(1);
    expect(counts[0]!["modelType"]).toBe(CloudResource);
    expect(counts[0]!["query"]).toEqual({
      isArchived: false,
      cloudResourceKind: CloudResourceKind.Environment,
    });
    expect(counts[0]!["groupBy"]).toEqual(["cloudProvider", "cloudAccountId"]);
    expect(ModelAPI.getList).not.toHaveBeenCalled();

    // Each account once, under its cloud; the environment naming none offers none.
    expect(
      options.map((option: FilterChipDropdownOption) => {
        return [option.value, option.group];
      }),
    ).toEqual([
      [AWS_ACCOUNT, "AWS"],
      [OTHER_AWS_ACCOUNT, "AWS"],
      [GCP_PROJECT, "Google Cloud"],
    ]);
  });

  test("an account however many environments hold is offered once, as their telemetry names it", async () => {
    getJestSpyOn(ModelAPI, "countByGroup").mockResolvedValue({
      groups: [
        {
          values: { cloudProvider: "aws", cloudAccountId: AWS_ACCOUNT },
          count: 12437,
        },
        {
          values: { cloudProvider: "gcp", cloudAccountId: GCP_PROJECT },
          count: 3,
        },
        { values: { cloudProvider: null, cloudAccountId: null }, count: 40 },
      ],
      hasMore: false,
    } as never);

    expect(
      (await fetchEnvironmentCloudAccountOptions()).map(
        (option: FilterChipDropdownOption) => {
          return option.value;
        },
      ),
    ).toEqual([AWS_ACCOUNT, GCP_PROJECT]);
  });
});

describe("the chip on each list", () => {
  test("All Environments filters its own column, one of the accounts or none of them", () => {
    const facet: ResourceFacet = getEnvironmentsCloudAccountFacet(
      async (): Promise<Array<FilterChipDropdownOption>> => {
        return [];
      },
    );

    expect(facet.key).toBe(CLOUD_ACCOUNT_FACET_KEY);
    expect(facet.key).toBe("cloudAccountId");
    expect(facet.label).toBe(CLOUD_ACCOUNT_FACET_LABEL);
    expect(facet.isMultiSelect).toBe(true);
    expect(facet.supportedOperators).toEqual(CLOUD_ACCOUNT_FACET_OPERATORS);
    expect(facet.queryField).toBeUndefined();

    const is: unknown = facet.toQueryValue!([AWS_ACCOUNT, GCP_PROJECT], "is");
    expect(valuesOf(is)).toEqual([AWS_ACCOUNT, GCP_PROJECT]);
    // An environment in no account is in none of them either (#10581).
    expect(facet.toQueryValue!([AWS_ACCOUNT], "is_not")).toBeInstanceOf(
      IncludesNoneOrNull,
    );
  });

  test("All Apps filters an app through its environment, offering the accounts All Environments' chip offers", () => {
    const facet: ResourceFacet = getAppsCloudAccountFacet(
      fetchEnvironmentCloudAccountOptions,
    );

    expect(facet.key).toBe(CLOUD_ACCOUNT_FACET_KEY);
    expect(facet.label).toBe(CLOUD_ACCOUNT_FACET_LABEL);
    expect(facet.queryField).toBe(APPS_ENVIRONMENT_RELATION);
    expect(facet.queryField).toBe("cloudResource");
    expect(facet.supportedOperators).toEqual(["is", "is_not"]);
    // Read once when the list opens, as All Environments reads them.
    expect(facet.options).toBeUndefined();
    expect(facet.fetchOptions).toBe(fetchEnvironmentCloudAccountOptions);
    expect(
      valuesOf(
        (facet.toQueryValue!([GCP_PROJECT], "is") as JSONObject)[
          "cloudAccountId"
        ],
      ),
    ).toEqual([GCP_PROJECT]);
  });
});

describe("links into the lists", () => {
  test("carry the chip in each list's own URL namespace, read back as the list reads it", () => {
    const environments: Route = getAppPlatformsEnvironmentsRoute([
      AWS_ACCOUNT,
      GCP_PROJECT,
    ]);
    const apps: Route = getAppPlatformsAppsRoute([AWS_ACCOUNT]);

    goToUrl(environments.toString());
    expect(new URL(environments.toString(), "https://x.test").pathname).toBe(
      `/dashboard/${PROJECT_ID}/app-platforms/environments`,
    );
    expect(
      TableFilterUrlState.read(APP_PLATFORMS_ENVIRONMENTS_TABLE_ID, "facets"),
    ).toEqual({
      facetSelections: { cloudAccountId: [AWS_ACCOUNT, GCP_PROJECT] },
      facetOperators: { cloudAccountId: "is" },
    });

    goToUrl(apps.toString());
    expect(new URL(apps.toString(), "https://x.test").pathname).toBe(
      `/dashboard/${PROJECT_ID}/app-platforms/apps`,
    );
    expect(
      TableFilterUrlState.read(APP_PLATFORMS_APPS_TABLE_ID, "facets"),
    ).toEqual({
      facetSelections: { cloudAccountId: [AWS_ACCOUNT] },
      facetOperators: { cloudAccountId: "is" },
    });
  });

  test("no account, no chip: the whole list; an account named twice or blank is said once", () => {
    expect(getAppPlatformsEnvironmentsRoute([]).toString()).toBe(
      `/dashboard/${PROJECT_ID}/app-platforms/environments`,
    );
    expect(getAppPlatformsAppsRoute(["", "  "]).toString()).toBe(
      `/dashboard/${PROJECT_ID}/app-platforms/apps`,
    );

    goToUrl(
      getAppPlatformsAppsRoute([AWS_ACCOUNT, ` ${AWS_ACCOUNT}`]).toString(),
    );
    expect(
      (
        TableFilterUrlState.read(APP_PLATFORMS_APPS_TABLE_ID, "facets") as {
          facetSelections: JSONObject;
        }
      ).facetSelections,
    ).toEqual({ cloudAccountId: [AWS_ACCOUNT] });
  });
});

describe("All Environments", () => {
  test("opened from Cloud's Overview: the first read is already of those accounts' environments", async () => {
    await renderPage(
      AppPlatformEnvironments,
      getAppPlatformsEnvironmentsRoute([AWS_ACCOUNT, GCP_PROJECT]).toString(),
    );

    await waitFor(() => {
      expect(modelTableMock).toHaveBeenCalled();
    });

    // Every query the table was handed, from its first: none without the chip.
    for (const call of modelTableMock.mock.calls) {
      const query: JSONObject = (call[0] as Props)["query"];

      expect(valuesOf(query[CLOUD_ACCOUNT_FACET_KEY])).toEqual([
        AWS_ACCOUNT,
        GCP_PROJECT,
      ]);
      expect(query["cloudResourceKind"]).toBe("environment");
      expect(query["isArchived"]).toBe(false);
    }
  });

  test("the chip is drawn set, above the rows, and the text filter it replaces is gone", async () => {
    await renderPage(
      AppPlatformEnvironments,
      getAppPlatformsEnvironmentsRoute([AWS_ACCOUNT]).toString(),
    );

    await waitFor(() => {
      expect(modelTableMock).toHaveBeenCalled();
    });

    const props: Props = lastTableProps();

    render(<MemoryRouter>{props["topContent"]}</MemoryRouter>);

    expect(
      await screen.findByText((_content: string, element: Element | null) => {
        return (
          element?.tagName === "SPAN" &&
          (element.textContent || "").replace(/\s+/g, " ").trim() ===
            `Cloud Account · ${AWS_ACCOUNT}`
        );
      }),
    ).toBeInTheDocument();

    const filtered: Array<string> = (props["filters"] as Array<Props>).map(
      (filter: Props): string => {
        return Object.keys(filter["field"])[0]!;
      },
    );
    expect(filtered).not.toContain("cloudAccountId");
    expect(filtered).toEqual(
      expect.arrayContaining(["cloudPlatform", "cloudProvider", "cloudRegion"]),
    );
  });

  test("opened without one: the whole list, the chip offering the accounts its environments are in", async () => {
    await renderPage(
      AppPlatformEnvironments,
      `/dashboard/${PROJECT_ID}/app-platforms/environments`,
    );

    await waitFor(() => {
      expect(modelTableMock).toHaveBeenCalled();
    });

    expect(lastTableProps()["query"][CLOUD_ACCOUNT_FACET_KEY]).toBeUndefined();

    /*
     * The accounts are counted once, of the environments the list holds
     * (#12685), never read: nothing asks for a list of environments.
     */
    await waitFor(() => {
      expect(ModelAPI.countByGroup).toHaveBeenCalledTimes(1);
    });

    const count: Props = (ModelAPI.countByGroup as unknown as MockFunction).mock
      .calls[0]![0] as Props;

    expect(count["query"]).toEqual({
      isArchived: false,
      cloudResourceKind: CloudResourceKind.Environment,
    });
    expect(count["groupBy"]).toEqual(["cloudProvider", "cloudAccountId"]);

    const reads: Array<Props> = (
      ModelAPI.getList as unknown as MockFunction
    ).mock.calls.map((call: Array<unknown>): Props => {
      return call[0] as Props;
    });

    expect(
      reads.find((read: Props) => {
        return Boolean(read["select"]?.["cloudAccountId"]);
      }),
    ).toBeUndefined();
  });
});

describe("All Apps", () => {
  test("opened from Cloud's Overview: the apps of those accounts' environments, archived ones still left out", async () => {
    await renderPage(
      AppPlatformsApps,
      getAppPlatformsAppsRoute([AWS_ACCOUNT, GCP_PROJECT]).toString(),
    );

    await waitFor(() => {
      expect(modelTableMock).toHaveBeenCalled();
    });

    // Every query the table was handed, from its first: none without the chip.
    for (const call of modelTableMock.mock.calls) {
      const query: JSONObject = (call[0] as Props)["query"];
      const environment: JSONObject = query["cloudResource"] as JSONObject;

      expect(Object.keys(query)).toEqual(["cloudResource"]);
      expect(environment["isArchived"]).toBe(false);
      expect(environment["cloudResourceKind"]).toBe(
        CloudResourceKind.Environment,
      );
      expect(valuesOf(environment["cloudAccountId"])).toEqual([
        AWS_ACCOUNT,
        GCP_PROJECT,
      ]);
    }

    expect(lastTableProps()["topContent"]).toBeTruthy();
  });

  test("opened without one: every environment's apps, through their environment, the chip offered above them", async () => {
    await renderPage(
      AppPlatformsApps,
      `/dashboard/${PROJECT_ID}/app-platforms/apps`,
    );

    await waitFor(() => {
      expect(modelTableMock).toHaveBeenCalled();
    });

    const props: Props = lastTableProps();

    // No list of environment ids: the environment each app runs in.
    expect(props["query"]).toEqual({
      cloudResource: {
        isArchived: false,
        cloudResourceKind: CloudResourceKind.Environment,
      },
    });
    // Each row reads where its environment is, through the same relation.
    expect(props["selectMoreFields"]["cloudResource"]).toEqual({
      cloudPlatform: true,
      cloudAccountId: true,
      cloudRegion: true,
    });

    render(<MemoryRouter>{props["topContent"]}</MemoryRouter>);
    expect(await screen.findByText("Cloud Account")).toBeInTheDocument();
  });

  test("the page counts the environments, and never reads them", async () => {
    await renderPage(
      AppPlatformsApps,
      `/dashboard/${PROJECT_ID}/app-platforms/apps`,
    );

    await waitFor(() => {
      expect(modelTableMock).toHaveBeenCalled();
      expect(ModelAPI.countByGroup).toHaveBeenCalledTimes(1);
    });

    const counts: Array<Props> = (
      ModelAPI.count as unknown as MockFunction
    ).mock.calls.map((call: Array<unknown>): Props => {
      return call[0] as Props;
    });

    expect(counts).toHaveLength(1);
    expect(counts[0]!["modelType"]).toBe(CloudResource);
    expect(counts[0]!["query"]).toEqual({
      isArchived: false,
      cloudResourceKind: CloudResourceKind.Environment,
    });
    // The page's reads before the table's own: none lists an environment.
    expect(ModelAPI.getList).not.toHaveBeenCalled();
  });

  test("a project with no environment yet sees the showcase, and no list", async () => {
    getJestSpyOn(ModelAPI, "count").mockResolvedValue(0 as never);

    await renderPage(
      AppPlatformsApps,
      `/dashboard/${PROJECT_ID}/app-platforms/apps`,
    );

    await waitFor(() => {
      expect(ModelAPI.count).toHaveBeenCalledTimes(1);
    });

    expect(modelTableMock).not.toHaveBeenCalled();
    expect(ModelAPI.countByGroup).not.toHaveBeenCalled();
  });

  test("an environment's own Apps tab has one environment and no chip, whatever the address says", () => {
    goToUrl(getAppPlatformsAppsRoute([OTHER_AWS_ACCOUNT]).toString());

    render(
      <MemoryRouter>
        <CloudAppsTable
          id="app-platforms-environment-apps-table"
          environment={ROWS[0]!}
        />
      </MemoryRouter>,
    );

    const props: Props = lastTableProps();

    expect(String(props["query"]["cloudResourceId"])).toBe(ECS_PROD);
    expect(props["topContent"]).toBeUndefined();
  });
});
