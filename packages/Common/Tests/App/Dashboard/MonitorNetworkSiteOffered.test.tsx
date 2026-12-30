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
import React from "react";
import { MemoryRouter } from "react-router-dom";

/*
 * A MONITOR'S NETWORK SITE IS OFFERED WHERE THE PROJECT USES NETWORK (#22009).
 *
 * Most projects have no network sites. For them the Monitors list keeps the
 * chips, columns and bulk actions it had, and the monitor forms the fields
 * they had. Which projects use Network is what the products menu knows
 * already (ProjectProductsStore): a site or a device there, and the product
 * not hidden.
 *
 * What is set always shows, whatever that says: a monitor at a site names it
 * and its Edit form asks it, a site's own page keeps the bulk actions, and
 * "Create Monitor" there has the field.
 *
 * These render the real list, details card and Create Monitor page, and read
 * what each hands the table and the forms.
 */

let mockPermissions: Array<Permission> = [];

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
      };
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: () => {
        return mockPermissions;
      },
      getProjectPermissions: () => {
        return null;
      },
      getGlobalPermissions: () => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: () => {
        return false;
      },
      getUserId: () => {
        return null;
      },
    },
  };
});

interface CapturedTable {
  columns: Array<{ title: string; isHiddenByDefault?: boolean }>;
  bulkActions: { buttons: Array<{ title?: string } | string> };
  selectMoreFields: Record<string, unknown>;
}

interface CapturedCard {
  formFields: Array<{ title: string }>;
  modelDetailProps: {
    fields: Array<{ title: string; showIf?: (item: Monitor) => boolean }>;
    onItemLoaded: (item: Monitor) => void;
  };
}

interface CapturedForm {
  fields: Array<{ title?: string; field?: Record<string, unknown> }>;
  initialValues: Record<string, unknown>;
}

let capturedTable: CapturedTable | null = null;
let capturedFacets: Array<ResourceFacet> = [];
let capturedCard: CapturedCard | null = null;
let capturedForm: CapturedForm | null = null;

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: CapturedTable): null => {
      capturedTable = props;
      return null;
    },
  };
});

// The chips' own reads - owners, labels, options - are not this suite's.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/useResourceOwners",
  () => {
    const actual: Record<string, unknown> = jest.requireActual(
      "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/useResourceOwners",
    ) as Record<string, unknown>;

    return {
      ...actual,
      __esModule: true,
      default: (options: { extraFacets?: Array<ResourceFacet> }) => {
        capturedFacets = options.extraFacets || [];

        return {
          getOwnersForResource: (): Array<never> => {
            return [];
          },
          isLoadingOwners: false,
          onResourcesFetched: (): void => {},
          filterBar: null,
          mergeFiltersIntoQuery: (
            base: Record<string, unknown> | undefined,
          ): Record<string, unknown> => {
            return base || {};
          },
          facetSaveState: {},
          facetSelections: {},
          facetOperators: {},
          setFacetSelection: (): void => {},
          restoreFacetState: (): void => {},
        };
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/CustomFields/useCustomFieldFacets",
  () => {
    return {
      __esModule: true,
      default: () => {
        return { facets: [], isLoading: false };
      },
    };
  },
);

jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return {
    __esModule: true,
    default: (props: CapturedCard): null => {
      capturedCard = props;
      return null;
    },
  };
});

jest.mock("../../../UI/Components/Forms/ModelForm", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Components/Forms/ModelForm",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    default: (props: CapturedForm): null => {
      capturedForm = props;
      return null;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/MonitorSteps",
  () => {
    return {
      __esModule: true,
      default: (): null => {
        return null;
      },
    };
  },
);

jest.mock("../../../../App/FeatureSet/Dashboard/src/Utils/Probe", () => {
  return {
    __esModule: true,
    default: {
      getAllProbes: async (): Promise<Array<never>> => {
        return [];
      },
    },
  };
});

import MonitorTable from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorTable";
import MonitorOverviewDetailsCard from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/Overview/MonitorOverviewDetailsCard";
import { MONITOR_SITE_QUERY_PARAM } from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorSiteField";
import { MONITOR_SITE_FACET_KEY } from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorFacets";
import { ResourceFacet } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/ResourceFacet";
import MonitorCreate from "../../../../App/FeatureSet/Dashboard/src/Pages/Monitor/Create";
import ProjectProducts from "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectProducts/ProjectProductsStore";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import NetworkSite from "../../../Models/DatabaseModels/NetworkSite";
import Project from "../../../Models/DatabaseModels/Project";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import ProductKey from "../../../Types/Product/ProductKey";
import { ProductUsage } from "../../../Types/Product/ProductUsage";
import { ServerProductOffReason } from "../../../Types/Product/ServerProductOffReason";
import {
  ProjectProductsAnswer,
  getEmptyProjectProductsAnswer,
} from "../../../Types/Product/ProjectProductsAnswer";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import { standInForGlobalConfig } from "../../Helpers/GlobalConfigStandIn";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const SITE_ID: string = "33333333-3333-4333-8333-333333333333";
const SITE: string = "Network Site";
const SITE_ACTIONS: Array<string> = ["Set Network Site", "Clear Network Site"];

// What the products store may say of Network: four projects without it.
const ANSWERS_WITHOUT_NETWORK: Array<
  [name: string, answer: ProjectProductsAnswer | null]
> = [
  ["the store has no answer yet", null],
  [
    "the project has no site and no device",
    {
      ...getEmptyProjectProductsAnswer(),
      usage: { [ProductKey.Network]: ProductUsage.NotSetUp },
    },
  ],
  [
    "the project hides Network",
    {
      ...getEmptyProjectProductsAnswer(),
      hidden: [ProductKey.Network],
      usage: { [ProductKey.Network]: ProductUsage.InUse },
    },
  ],
  [
    "Network is off on this server",
    {
      ...getEmptyProjectProductsAnswer(),
      offOnServer: { [ProductKey.Network]: ServerProductOffReason.SwitchedOff },
      usage: { [ProductKey.Network]: ProductUsage.InUse },
    },
  ],
];

const WITH_NETWORK: ProjectProductsAnswer = {
  ...getEmptyProjectProductsAnswer(),
  usage: { [ProductKey.Network]: ProductUsage.InUse },
};

function answer(products: ProjectProductsAnswer | null): void {
  if (products) {
    act(() => {
      ProjectProducts.setAnswer(PROJECT_ID, products);
    });
  }
}

function titlesOf(items: Array<{ title?: string } | string>): Array<string> {
  return items.map((item: { title?: string } | string): string => {
    return typeof item === "string" ? item : (item.title || "").trim();
  });
}

async function drawList(
  query: Record<string, unknown> = {},
): Promise<{ chip: ResourceFacet | undefined; table: CapturedTable }> {
  await act(async () => {
    render(
      <MemoryRouter>
        <MonitorTable query={query as never} />
      </MemoryRouter>,
    );
  });
  await waitFor(() => {
    expect(capturedTable).not.toBeNull();
  });

  return readList();
}

function readList(): { chip: ResourceFacet | undefined; table: CapturedTable } {
  return {
    chip: capturedFacets.find((facet: ResourceFacet): boolean => {
      return facet.key === MONITOR_SITE_FACET_KEY;
    }),
    table: capturedTable!,
  };
}

function siteActionsOf(table: CapturedTable): Array<string> {
  return titlesOf(table.bulkActions.buttons).filter(
    (title: string): boolean => {
      return SITE_ACTIONS.includes(title);
    },
  );
}

function drawCard(): CapturedCard {
  render(
    <MonitorOverviewDetailsCard
      monitorId={MONITOR_ID}
      refresher={false}
      onSaveSuccess={(): void => {}}
    />,
  );

  return capturedCard!;
}

async function drawCreate(params: Record<string, string>): Promise<void> {
  jest
    .spyOn(Navigation, "getQueryStringByName")
    .mockImplementation((name: string): string | null => {
      return params[name] || null;
    });

  const project: Project = new Project();
  project.id = PROJECT_ID;

  await act(async () => {
    render(
      <MemoryRouter>
        <MonitorCreate
          pageRoute={new Route("/dashboard/monitors/create")}
          currentProject={project}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );
  });
  await waitFor(() => {
    expect(capturedForm).not.toBeNull();
  });
}

function doesCreateAskSite(): boolean {
  return capturedForm!.fields.some(
    (field: { field?: Record<string, unknown> }): boolean => {
      return Boolean(field.field?.["site"]);
    },
  );
}

function monitorAtSite(): Monitor {
  const site: NetworkSite = new NetworkSite();
  site._id = SITE_ID;
  site.name = "Store 042";
  const monitor: Monitor = new Monitor();
  monitor.site = site;
  return monitor;
}

beforeEach(() => {
  mockPermissions = [Permission.ProjectOwner];
  capturedTable = null;
  capturedFacets = [];
  capturedCard = null;
  capturedForm = null;
  window.localStorage.clear();
  ProjectProducts.reset();
  ProjectProducts.setFetcher(async (): Promise<null> => {
    return null;
  });
  standInForGlobalConfig();
  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  jest.spyOn(ModelAPI, "getItem").mockResolvedValue(null);
  jest.spyOn(ModelAPI, "getList").mockResolvedValue({
    data: [],
    count: 0,
    skip: 0,
    limit: 10,
  } as never);
  jest.spyOn(ModelAPI, "count").mockResolvedValue(0);
  jest
    .spyOn(ModelAPI, "countByGroup")
    .mockResolvedValue({ groups: [], hasMore: false });
  jest
    .spyOn(API, "get")
    .mockResolvedValue(
      new HTTPResponse(200, { limit: null, activeMonitors: null }, {}) as never,
    );
  Navigation.setLocation({
    pathname: `/dashboard/${PROJECT_ID.toString()}/monitors`,
  } as unknown as Parameters<typeof Navigation.setLocation>[0]);
});

afterEach(() => {
  cleanup();
  ProjectProducts.setFetcher(null);
  ProjectProducts.reset();
  jest.restoreAllMocks();
});

describe.each(ANSWERS_WITHOUT_NETWORK)(
  "%s",
  (_name: string, products: ProjectProductsAnswer | null) => {
    beforeEach(() => {
      answer(products);
    });

    test("the list keeps the chips, columns and bulk actions it had", async () => {
      const { chip, table } = await drawList();

      expect(chip?.isShownOnlyWhenSet).toBe(true);
      expect(titlesOf(table.columns)).not.toContain(SITE);
      expect(siteActionsOf(table)).toEqual([]);
    });

    test("a filter by site that is set still filters, and its chip can be drawn", async () => {
      const { chip } = await drawList();

      // Declared: the address, a saved view or remembered filters set it.
      expect(chip?.queryField).toBe("siteId");
      expect(chip?.supportedOperators).toContain("is_empty");
    });

    test("a site's own page has its bulk actions", async () => {
      const { chip, table } = await drawList({
        siteId: new ObjectID(SITE_ID),
      });

      expect(siteActionsOf(table)).toEqual(SITE_ACTIONS);
      expect(chip).toBeUndefined();
      expect(titlesOf(table.columns)).not.toContain(SITE);
    });

    test("Edit asks the site of a monitor that is at one, and of no other", () => {
      const card: CapturedCard = drawCard();
      expect(titlesOf(card.formFields)).not.toContain(SITE);

      act(() => {
        card.modelDetailProps.onItemLoaded(monitorAtSite());
      });
      expect(titlesOf(capturedCard!.formFields)).toContain(SITE);

      // Taken from its site, and read again after the save.
      act(() => {
        capturedCard!.modelDetailProps.onItemLoaded(new Monitor());
      });
      expect(titlesOf(capturedCard!.formFields)).not.toContain(SITE);
    });

    test("Create Monitor asks no site, unless a site's page opened it", async () => {
      await drawCreate({});
      expect(doesCreateAskSite()).toBe(false);

      cleanup();
      capturedForm = null;
      await drawCreate({ [MONITOR_SITE_QUERY_PARAM]: SITE_ID });
      await waitFor(() => {
        expect(capturedForm!.initialValues["site"]).toBe(SITE_ID);
      });
      expect(doesCreateAskSite()).toBe(true);
    });
  },
);

describe("the project uses Network", () => {
  test("the list offers the chip, the column a reader can turn on, and both bulk actions", async () => {
    answer(WITH_NETWORK);
    const { chip, table } = await drawList();

    expect(chip?.isShownOnlyWhenSet).toBe(false);
    expect(
      table.columns.find((column: { title: string }): boolean => {
        return column.title === SITE;
      })?.isHiddenByDefault,
    ).toBe(true);
    expect(siteActionsOf(table)).toEqual(SITE_ACTIONS);
  });

  test("the answer can land after the list: the column then has its sites, asked for from the first read", async () => {
    const before: CapturedTable = (await drawList()).table;
    expect(titlesOf(before.columns)).not.toContain(SITE);
    expect(before.selectMoreFields["site"]).toEqual({ _id: true, name: true });

    answer(WITH_NETWORK);

    const after: CapturedTable = readList().table;
    expect(titlesOf(after.columns)).toContain(SITE);
    expect(siteActionsOf(after)).toEqual(SITE_ACTIONS);
    expect(after.selectMoreFields).toEqual(before.selectMoreFields);
  });

  test("the forms ask the site", async () => {
    answer(WITH_NETWORK);

    expect(titlesOf(drawCard().formFields)).toContain(SITE);
    cleanup();
    await drawCreate({});
    expect(doesCreateAskSite()).toBe(true);
  });

  test("an answer that changes nothing here does not draw the form a person fills in again", async () => {
    answer(WITH_NETWORK);
    await drawCreate({});
    const drawn: CapturedForm = capturedForm!;

    answer({ ...WITH_NETWORK, pinned: [ProductKey.Logs] });

    expect(capturedForm).toBe(drawn);
  });

  test("for a reader who may not see sites, there is nothing of them", async () => {
    mockPermissions = [Permission.ReadProjectMonitor];
    answer(WITH_NETWORK);
    const { chip, table } = await drawList();

    expect(chip).toBeUndefined();
    expect(titlesOf(table.columns)).not.toContain(SITE);
    expect(siteActionsOf(table)).toEqual([]);
    expect(Object.keys(table.selectMoreFields)).not.toContain("site");
    cleanup();

    const card: CapturedCard = drawCard();
    act(() => {
      card.modelDetailProps.onItemLoaded(monitorAtSite());
    });
    expect(titlesOf(capturedCard!.formFields)).not.toContain(SITE);
    expect(titlesOf(capturedCard!.modelDetailProps.fields)).not.toContain(SITE);
  });
});

describe("a monitor at a site", () => {
  test.each([
    ["in a project that uses Network", WITH_NETWORK],
    ["in one that hides it", ANSWERS_WITHOUT_NETWORK[2]![1]],
  ])(
    "names the site in its details %s",
    (_name: string, products: ProjectProductsAnswer | null) => {
      answer(products);
      const row:
        | { title: string; showIf?: (item: Monitor) => boolean }
        | undefined = drawCard().modelDetailProps.fields.find(
        (field: { title: string }): boolean => {
          return field.title === SITE;
        },
      );

      expect(row?.showIf?.(monitorAtSite())).toBe(true);
      expect(row?.showIf?.(new Monitor())).toBe(false);
    },
  );
});
