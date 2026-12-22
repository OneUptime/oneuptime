import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, waitFor } from "@testing-library/react";
import * as React from "react";
import { Location, MemoryRouter } from "react-router-dom";
import { PROJECT_ID } from "./SideMenuHarness";

/*
 * ALL APPS FINDS ITS APPS THROUGH THEIR ENVIRONMENT (#12685).
 *
 * All Apps read every unarchived environment first - the first 10,000, by
 * name - and asked for their apps by id: an IN list of up to 10,000
 * environment ids, sent again with every page, sort and count of the list.
 * Its Cloud Account chip narrowed that to another IN list, of the
 * environments in the accounts picked. An app of an environment past the
 * first 10,000 was never listed, and nothing said so.
 *
 * Now the list asks for the apps of App Platforms' unarchived environments
 * through the environment each runs in, which the database joins; the chip
 * adds the account to that filter; its accounts come from one grouped
 * count; and the page asks how many environments there are, not for them.
 *
 * Rendered with nothing between the page and the network but API.fetch,
 * which answers from a project kept in memory - 12,437 environments, past
 * the 10,000 the page could read - each query matched as Postgres matches
 * it: a filter through a relation by the related row, IncludesNoneOrNull
 * as NOT IN or NULL. The table stands in for ModelTable by sending the
 * read ModelTable sends: the page's query, through ModelAPI.getList, and
 * the rows it answers handed to onFetchSuccess.
 */

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
      };
    },
  };
});

// What the table's read answered: how many apps the list holds.
const mockTable: { count: number | null; rows: Array<unknown> } = {
  count: null,
  rows: [],
};

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  const ReactInModule: typeof React = jest.requireActual(
    "react",
  ) as typeof React;
  const ModelAPIInModule: {
    getList: (data: Record<string, unknown>) => Promise<{
      data: Array<unknown>;
      count: number;
    }>;
  } = (
    jest.requireActual("../../../UI/Utils/ModelAPI/ModelAPI") as {
      default: never;
    }
  ).default;
  const JSONFunctionsInModule: {
    serialize: (value: unknown) => unknown;
  } = (jest.requireActual("../../../Types/JSONFunctions") as { default: never })
    .default;

  return {
    __esModule: true,
    default: (props: Record<string, unknown>) => {
      // A new query is a new read, as ModelTable reads again.
      const queryKey: string = JSON.stringify(
        JSONFunctionsInModule.serialize(props["query"]),
      );

      ReactInModule.useEffect(() => {
        let ignore: boolean = false;

        ModelAPIInModule.getList({
          modelType: props["modelType"],
          query: props["query"],
          select: {
            _id: true,
            name: true,
            ...(props["selectMoreFields"] as Record<string, unknown>),
          },
          sort: { [props["sortBy"] as string]: props["sortOrder"] },
          skip: 0,
          limit: 10,
        }).then((result: { data: Array<unknown>; count: number }) => {
          if (ignore) {
            return;
          }

          mockTable.count = result.count;
          mockTable.rows = result.data;
          (props["onFetchSuccess"] as (rows: Array<unknown>) => void)(
            result.data,
          );
        });

        return () => {
          ignore = true;
        };
      }, [queryKey]);

      return ReactInModule.createElement("div", {
        "data-testid": "model-table",
      });
    },
  };
});

import CloudApp from "../../../Models/DatabaseModels/CloudApp";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import Includes from "../../../Types/BaseDatabase/Includes";
import IncludesNoneOrNull from "../../../Types/BaseDatabase/IncludesNoneOrNull";
import IsNull from "../../../Types/BaseDatabase/IsNull";
import NotNull from "../../../Types/BaseDatabase/NotNull";
import { CountByGroupRow } from "../../../Types/Database/CountByGroup";
import { JSONObject } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import ObjectID from "../../../Types/ObjectID";
import API from "../../../UI/Utils/API/API";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import TableFilterUrlState from "../../../UI/Utils/TableFilterUrlState";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";
import { getJestSpyOn } from "../../Spy";
import AppPlatformsApps from "../../../../App/FeatureSet/Dashboard/src/Pages/AppPlatforms/Apps";
import { APP_PLATFORMS_APPS_TABLE_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/AppPlatforms/AppPlatformsAccountFacet";
import { fetchEnvironmentCloudAccountOptions } from "../../../../App/FeatureSet/Dashboard/src/Components/AppPlatforms/AppPlatformsAccountOptions";
import { getAppPlatformsAppsRoute } from "../../../../App/FeatureSet/Dashboard/src/Components/AppPlatforms/AppPlatformsListRoutes";
import { FilterChipDropdownOption } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDropdownTypes";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";

type Row = Record<string, unknown>;

// The project's accounts: most environments in the first.
const BIG_ACCOUNT: string = "123456789012";
const ACCOUNTS: Array<{ provider: string; accountId: string }> = [
  { provider: "aws", accountId: BIG_ACCOUNT },
  { provider: "aws", accountId: "210987654321" },
  { provider: "gcp", accountId: "shop-prod" },
  { provider: "azure", accountId: "8c5e2b7a-3f91-4d06-b4a8-6e1f0c9d2b57" },
];
const PLATFORM_BY_PROVIDER: Record<string, string> = {
  aws: "aws_ecs",
  gcp: "gcp_cloud_run",
  azure: "azure_container_apps",
};
const REGIONS: Array<string> = ["us-east-1", "europe-west1", "eastus"];

// The page read at most this many environments, and asked for their apps.
const OLD_READ_LIMIT: number = 10000;

// Every environment id starts so: no request may carry one.
const ENVIRONMENT_ID_PREFIX: string = "00000001-0000-4000-8000-";

function idOf(prefix: number, n: number): string {
  return `${String(prefix).padStart(8, "0")}-0000-4000-8000-${String(n).padStart(12, "0")}`;
}

interface Project {
  environments: Array<Row>;
  apps: Array<Row>;
}

let project: Project = { environments: [], apps: [] };
let environmentsById: Map<string, Row> = new Map<string, Row>();

/*
 * A project of `environments` rows in the table: App Platforms'
 * environments, archived ones, and Cloud's own resources (which share the
 * table), in four accounts and none; each environment with up to three
 * apps. The same rows for the same seed, and the first rows of a larger
 * project are a smaller one's rows: a project of 40 is the first 40 of
 * 12,437.
 */
function makeProject(data: { environments: number; seed: number }): Project {
  const random: SeededRandom = seededRandom(data.seed);
  const made: Project = { environments: [], apps: [] };

  for (let n: number = 0; n < data.environments; n++) {
    const accountRoll: number = random();
    const account: { provider: string; accountId: string } | null =
      accountRoll < 0.05
        ? null
        : accountRoll < 0.65
          ? ACCOUNTS[0]!
          : ACCOUNTS[1 + random(ACCOUNTS.length - 1)]!;
    const provider: string = account ? account.provider : "aws";
    const environment: Row = {
      _id: idOf(1, n),
      name: `env-${String(n).padStart(5, "0")}`,
      cloudResourceKind: random() < 0.92 ? "environment" : "resource",
      isArchived: random() < 0.05,
      cloudProvider: provider,
      cloudAccountId: account ? account.accountId : null,
      cloudPlatform: PLATFORM_BY_PROVIDER[provider],
      cloudRegion: REGIONS[random(REGIONS.length)],
    };

    made.environments.push(environment);

    const appCount: number = random(4);

    for (let a: number = 0; a < appCount; a++) {
      const name: string = `app-${String(n).padStart(5, "0")}-${a}`;

      made.apps.push({
        _id: idOf(2, n * 10 + a),
        name,
        cloudResourceId: environment["_id"],
        cloudPlatform: environment["cloudPlatform"],
        telemetryAttributes: { "service.name": name },
      });
    }
  }

  return made;
}

function useProject(made: Project): void {
  project = made;
  environmentsById = new Map<string, Row>(
    made.environments.map((environment: Row): [string, Row] => {
      return [environment["_id"] as string, environment];
    }),
  );
}

// An IN list's values, as a set: thousands of ids are matched against each row.
const includedValues: WeakMap<
  Includes | IncludesNoneOrNull,
  Set<string>
> = new WeakMap<Includes | IncludesNoneOrNull, Set<string>>();

function valuesOf(list: Includes | IncludesNoneOrNull): Set<string> {
  let values: Set<string> | undefined = includedValues.get(list);

  if (!values) {
    values = new Set<string>(
      (list.values as Array<unknown>).map((each: unknown): string => {
        return String(each);
      }),
    );
    includedValues.set(list, values);
  }

  return values;
}

/*
 * A query matched as Postgres matches it, for the operators All Apps' reads
 * use - and Includes, for the reads it used to make. Anything else is a
 * read this test does not know, and fails it.
 */
function matches(row: Row, query: Row): boolean {
  for (const [field, wanted] of Object.entries(query)) {
    const value: unknown = row[field];

    if (field === "cloudResource") {
      const related: Row | undefined = environmentsById.get(
        row["cloudResourceId"] as string,
      );

      if (!related || !matches(related, wanted as Row)) {
        return false;
      }

      continue;
    }

    if (wanted instanceof Includes) {
      if (value === null || !valuesOf(wanted).has(String(value))) {
        return false;
      }

      continue;
    }

    // NOT IN, or NULL: an empty column is kept.
    if (wanted instanceof IncludesNoneOrNull) {
      if (value !== null && valuesOf(wanted).has(String(value))) {
        return false;
      }

      continue;
    }

    if (wanted instanceof IsNull) {
      if (value !== null && value !== undefined) {
        return false;
      }

      continue;
    }

    if (wanted instanceof NotNull) {
      if (value === null || value === undefined) {
        return false;
      }

      continue;
    }

    if (
      typeof wanted === "string" ||
      typeof wanted === "boolean" ||
      typeof wanted === "number"
    ) {
      if (value !== wanted) {
        return false;
      }

      continue;
    }

    throw new Error(`This test does not know the filter on ${field}.`);
  }

  return true;
}

// The rows a request asks for, its query read as the server reads it.
function matching(rows: Array<Row>, body: JSONObject): Array<Row> {
  const query: Row = JSONFunctions.deserialize(
    (body["query"] || {}) as JSONObject,
  ) as Row;

  return rows.filter((row: Row): boolean => {
    return matches(row, query);
  });
}

// GROUP BY as Postgres groups: by each value, NULL its own group, largest first.
function groupsOf(
  rows: Array<Row>,
  groupBy: Array<string>,
): Array<CountByGroupRow> {
  const groups: Map<string, CountByGroupRow> = new Map<
    string,
    CountByGroupRow
  >();

  for (const row of rows) {
    const values: Record<string, string | null> = {};

    for (const column of groupBy) {
      values[column] = (row[column] as string | null) ?? null;
    }

    const key: string = JSON.stringify(values);
    const group: CountByGroupRow = groups.get(key) || { values, count: 0 };

    group.count++;
    groups.set(key, group);
  }

  return Array.from(groups.values()).sort(
    (first: CountByGroupRow, second: CountByGroupRow): number => {
      return second.count - first.count;
    },
  );
}

// An app as the list's read answers it: its own columns, and its environment's through the relation.
function appAsAnswered(app: Row): JSONObject {
  const environment: Row = environmentsById.get(
    app["cloudResourceId"] as string,
  )!;

  return {
    ...(app as JSONObject),
    cloudResource: {
      _id: environment["_id"] as string,
      cloudPlatform: environment["cloudPlatform"] as string,
      cloudAccountId: environment["cloudAccountId"] as string | null,
      cloudRegion: environment["cloudRegion"] as string,
    },
  };
}

interface SentRequest {
  path: string;
  body: string;
}

let sent: Array<SentRequest> = [];

function pathOf(url: unknown): string {
  return String(url)
    .replace(/^[a-z]+:\/\/[^/]+/, "")
    .replace(/\?.*$/, "");
}

// A page of rows by name, as a list read answers: the rows asked for, and how many match.
function listOf(
  rows: Array<Row>,
  params: Record<string, string> | undefined,
  toJSON: (row: Row) => JSONObject,
): HTTPResponse<JSONObject> {
  const sorted: Array<Row> = [...rows].sort(
    (first: Row, second: Row): number => {
      return String(first["name"]).localeCompare(String(second["name"]));
    },
  );
  const skip: number = Number(params?.["skip"] || 0);
  const limit: number = Number(params?.["limit"] || 10);

  return new HTTPResponse<JSONObject>(
    200,
    {
      data: sorted.slice(skip, skip + limit).map(toJSON),
      count: sorted.length,
      skip,
      limit,
    },
    {},
  );
}

function standInForTheServer(): void {
  jest.spyOn(API, "fetch").mockImplementation((async (options: {
    url: unknown;
    data?: JSONObject;
    params?: Record<string, string>;
  }): Promise<HTTPResponse<JSONObject>> => {
    const path: string = pathOf(options.url);
    const body: JSONObject = options.data || {};

    sent.push({ path, body: JSON.stringify(options.data ?? null) });

    switch (path) {
      case "/api/cloud-resource/count":
        return new HTTPResponse<JSONObject>(
          200,
          { count: matching(project.environments, body).length },
          {},
        );
      case "/api/cloud-resource/count-by-group":
        return new HTTPResponse<JSONObject>(
          200,
          {
            groups: groupsOf(
              matching(project.environments, body),
              body["groupBy"] as Array<string>,
            ) as unknown as Array<JSONObject>,
            hasMore: false,
          },
          {},
        );
      case "/api/cloud-app/get-list":
        return listOf(
          matching(project.apps, body),
          options.params,
          appAsAnswered,
        );
      // The read the page made before: the environments, the first 10,000.
      case "/api/cloud-resource/get-list":
        return listOf(
          matching(project.environments, body),
          options.params,
          (environment: Row): JSONObject => {
            return environment as JSONObject;
          },
        );
      default:
        // The instances and the numbers of the rows on the page: none.
        return new HTTPResponse<JSONObject>(
          200,
          { data: [], count: 0, skip: 0, limit: 10 },
          {},
        );
    }
  }) as never);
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

async function openAllApps(url: string): Promise<void> {
  goToUrl(url);

  await act(async () => {
    render(
      <MemoryRouter initialEntries={[url]}>
        <AppPlatformsApps
          {...({
            pageRoute: new Route(url),
            currentProject: null,
            hasPaymentMethod: true,
          } as unknown as PageComponentProps)}
        />
      </MemoryRouter>,
    );
  });

  // The list's rows, and their instances asked for: every read is sent.
  await waitFor(() => {
    expect(mockTable.count).not.toBeNull();
    expect(requestsTo("/api/cloud-resource-instance/get-list")).toHaveLength(1);
  });
}

function requestsTo(path: string): Array<SentRequest> {
  return sent.filter((request: SentRequest): boolean => {
    return request.path === path;
  });
}

// The list's read: the query All Apps asked with.
function listQuery(): JSONObject {
  const reads: Array<SentRequest> = requestsTo("/api/cloud-app/get-list");

  expect(reads).toHaveLength(1);

  return (JSON.parse(reads[0]!.body) as { query: JSONObject }).query;
}

function allAppsUrl(): string {
  return getAppPlatformsAppsRoute().toString();
}

// App Platforms' unarchived environments, as the old read and the new filter both keep them.
function listedEnvironments(): Array<Row> {
  return project.environments.filter((environment: Row): boolean => {
    return (
      environment["cloudResourceKind"] === "environment" &&
      environment["isArchived"] === false
    );
  });
}

function appsOf(environments: Array<Row>): Array<Row> {
  const ids: Set<unknown> = new Set<unknown>(
    environments.map((environment: Row): unknown => {
      return environment["_id"];
    }),
  );

  return project.apps.filter((app: Row): boolean => {
    return ids.has(app["cloudResourceId"]);
  });
}

// What All Apps asked before: the ids of the first 10,000 environments, by name.
function oldListQuery(): JSONObject {
  const firstIds: Array<ObjectID> = listedEnvironments()
    .sort((first: Row, second: Row): number => {
      return String(first["name"]).localeCompare(String(second["name"]));
    })
    .slice(0, OLD_READ_LIMIT)
    .map((environment: Row): ObjectID => {
      return new ObjectID(environment["_id"] as string);
    });

  return JSONFunctions.serialize({
    cloudResourceId: new Includes(firstIds),
  } as JSONObject);
}

const LARGE: Project = makeProject({ environments: 12437, seed: 12685 });
const SMALL: Project = makeProject({ environments: 40, seed: 12685 });

beforeEach(() => {
  sent = [];
  mockTable.count = null;
  mockTable.rows = [];
  TableFilterUrlState.resetClaimedKeys();
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID(PROJECT_ID),
  );
  standInForTheServer();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  goToUrl("/");
});

describe("All Apps over a project of 12,437 environments", () => {
  test("lists every app of every unarchived environment, those past the first 10,000 too", async () => {
    useProject(LARGE);
    await openAllApps(allAppsUrl());

    const listed: Array<Row> = appsOf(listedEnvironments());

    expect(listedEnvironments().length).toBeGreaterThan(OLD_READ_LIMIT);
    expect(mockTable.count).toBe(listed.length);

    // The old IN list held the first 10,000 environments' ids: fewer apps.
    const oldQuery: Row = JSONFunctions.deserialize(oldListQuery()) as Row;
    const oldListed: number = project.apps.filter((app: Row): boolean => {
      return matches(app, oldQuery);
    }).length;

    expect(oldListed).toBeLessThan(listed.length);
    expect(listed.length - oldListed).toBeGreaterThan(1000);

    // Each row names where it runs, read through the relation.
    const first: CloudApp = mockTable.rows[0] as CloudApp;

    expect(first.cloudResource?.cloudRegion).toBe(
      environmentsById.get(String(first.cloudResourceId))!["cloudRegion"],
    );
  });

  test("no request carries an environment's id, and nothing reads the environments", async () => {
    useProject(LARGE);
    await openAllApps(allAppsUrl());

    expect(listQuery()).toEqual({
      cloudResource: { isArchived: false, cloudResourceKind: "environment" },
    });

    for (const request of sent) {
      expect(request.body).not.toContain(ENVIRONMENT_ID_PREFIX);
    }

    // The page counts them, and the chip counts their accounts: no list.
    expect(requestsTo("/api/cloud-resource/get-list")).toHaveLength(0);
    expect(requestsTo("/api/cloud-resource/count")).toHaveLength(1);
  });

  test("sends the same requests, byte for byte in size, for 40 environments as for 12,437", async () => {
    useProject(SMALL);
    await openAllApps(allAppsUrl());

    const forForty: Array<string> = sent
      .map((request: SentRequest): string => {
        return `${request.path} ${request.body.length}`;
      })
      .sort();

    cleanup();
    sent = [];
    mockTable.count = null;
    TableFilterUrlState.resetClaimedKeys();

    useProject(LARGE);
    await openAllApps(allAppsUrl());

    const forAll: Array<string> = sent
      .map((request: SentRequest): string => {
        return `${request.path} ${request.body.length}`;
      })
      .sort();

    expect(forAll).toEqual(forForty);

    for (const request of sent) {
      expect(request.body.length).toBeLessThan(2000);
    }

    // Before: the list's query alone held 10,000 ids.
    expect(JSON.stringify(oldListQuery()).length).toBeGreaterThan(350000);
  });
});

describe("the Cloud Account chip, over 12,437 environments", () => {
  test("set from Cloud's Overview: every app of the account's environments, asked by the account", async () => {
    useProject(LARGE);
    await openAllApps(getAppPlatformsAppsRoute([BIG_ACCOUNT]).toString());

    const inTheAccount: Array<Row> = listedEnvironments().filter(
      (environment: Row): boolean => {
        return environment["cloudAccountId"] === BIG_ACCOUNT;
      },
    );

    expect(mockTable.count).toBe(appsOf(inTheAccount).length);
    expect(listQuery()).toEqual({
      cloudResource: {
        isArchived: false,
        cloudResourceKind: "environment",
        cloudAccountId: { _type: "Includes", value: [BIG_ACCOUNT] },
      },
    });
    expect(requestsTo("/api/cloud-app/get-list")[0]!.body.length).toBeLessThan(
      1000,
    );
  });

  test("'is not': every other account's apps, and those of environments that name no account, as All Environments keeps them", async () => {
    useProject(LARGE);

    const url: string = getAppPlatformsAppsRoute()
      .addQueryParams(
        TableFilterUrlState.getLinkQueryParams(APP_PLATFORMS_APPS_TABLE_ID, {
          facets: {
            facetSelections: { cloudAccountId: [BIG_ACCOUNT] },
            facetOperators: { cloudAccountId: "is_not" },
          },
        }),
      )
      .toString();

    await openAllApps(url);

    const elsewhere: Array<Row> = listedEnvironments().filter(
      (environment: Row): boolean => {
        return environment["cloudAccountId"] !== BIG_ACCOUNT;
      },
    );

    expect(
      elsewhere.some((environment: Row): boolean => {
        return environment["cloudAccountId"] === null;
      }),
    ).toBe(true);
    expect(mockTable.count).toBe(appsOf(elsewhere).length);
  });

  test("offers each account once, from one grouped count of the environments", async () => {
    useProject(LARGE);
    await openAllApps(allAppsUrl());

    const counts: Array<SentRequest> = requestsTo(
      "/api/cloud-resource/count-by-group",
    );

    expect(counts).toHaveLength(1);
    expect(JSON.parse(counts[0]!.body)).toEqual({
      query: { isArchived: false, cloudResourceKind: "environment" },
      groupBy: ["cloudProvider", "cloudAccountId"],
    });

    const options: Array<FilterChipDropdownOption> =
      await fetchEnvironmentCloudAccountOptions();

    expect(
      options.map((option: FilterChipDropdownOption): string => {
        return option.value as string;
      }),
    ).toEqual([
      BIG_ACCOUNT,
      "210987654321",
      "8c5e2b7a-3f91-4d06-b4a8-6e1f0c9d2b57",
      "shop-prod",
    ]);
  });
});
