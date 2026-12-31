import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A CHIP THAT IS ON THE BAR ONLY ONCE IT FILTERS (#22009).
 *
 * The Monitors list filters by network site, and most projects have none: a
 * chip that leads nowhere would only be in their way. The facet is declared
 * all the same (isShownOnlyWhenSet), so an address a teammate shared, a
 * saved view or remembered filters that set it still filter the list - and
 * then the chip is there, to say so and to be cleared. It stays while the
 * page is open: a chip that went away with its last value would take the
 * list of values with it, under the pointer.
 *
 * These drive the real chip bar and its state (useResourceOwners).
 */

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

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      getUserId: () => {
        return null;
      },
      isMasterAdmin: (): boolean => {
        return false;
      },
    },
  };
});

import useResourceOwners, {
  ResourceFacet,
  UseResourceOwnersResult,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/useResourceOwners";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import Includes from "../../../Types/BaseDatabase/Includes";
import ObjectID from "../../../Types/ObjectID";
import { JSONObject } from "../../../Types/JSON";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import TableFilterUrlState from "../../../UI/Utils/TableFilterUrlState";

const LIST: string = "monitors-table";
const STORE: string = "33333333-3333-4333-8333-333333333333";
const OFFICE: string = "33333333-3333-4333-8333-333333333334";

const TYPE_FACET: ResourceFacet = {
  key: "monitorType",
  label: "Type",
  isMultiSelect: true,
  options: [{ value: "Website", label: "Website" }],
};

const SITE_FACET: ResourceFacet = {
  key: "monitorSite",
  queryField: "siteId",
  label: "Network Site",
  isMultiSelect: true,
  isShownOnlyWhenSet: true,
  options: [
    { value: STORE, label: "Store 042" },
    { value: OFFICE, label: "Head Office" },
  ],
};

let owners: UseResourceOwnersResult<Monitor>;

const Bar: (props: { site: ResourceFacet }) => ReactElement = (props: {
  site: ResourceFacet;
}): ReactElement => {
  owners = useResourceOwners<Monitor>({
    showOwnerFacet: false,
    showLabelsFacet: false,
    extraFacets: [TYPE_FACET, props.site],
    persistKey: LIST,
  });

  return <div>{owners.filterBar}</div>;
};

async function openPage(data?: {
  address?: JSONObject;
  site?: ResourceFacet;
}): Promise<void> {
  window.history.replaceState(
    null,
    "",
    data?.address
      ? `/dashboard/monitors?${TableFilterUrlState.getParamName(LIST, "facets")}=${encodeURIComponent(
          JSON.stringify(data.address),
        )}`
      : "/dashboard/monitors",
  );

  await act(async () => {
    render(<Bar site={data?.site || SITE_FACET} />);
  });
}

function facets(site: Array<string>, operator?: string): JSONObject {
  return {
    selectedOwnerKeys: [],
    selectedLabelIds: [],
    facetSelections: { monitorSite: site },
    ownerOperator: "is",
    labelOperator: "is",
    facetOperators: operator ? { monitorSite: operator } : {},
  };
}

// The chip's button, whatever is picked: "Network Site · Store 042".
function chip(label: string): HTMLElement | null {
  return screen.queryByRole("button", {
    name: new RegExp(`^${label}(?:$| ·)`),
  });
}

function filtersBySite(): Array<string> | null {
  const query: Record<string, unknown> = owners.mergeFiltersIntoQuery(
    {},
  ) as Record<string, unknown>;
  const value: unknown = query["siteId"];

  return value instanceof Includes
    ? value.values.map((id: unknown): string => {
        return String(id);
      })
    : null;
}

beforeEach(() => {
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID("11111111-1111-4111-8111-111111111111"));
  jest.spyOn(ModelAPI, "getList").mockResolvedValue({
    data: [],
    count: 0,
    skip: 0,
    limit: 10,
  } as never);
  Navigation.setNavigateHook(((): void => {}) as never);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("a chip shown only when set", () => {
  test("is not on the bar of a list nobody filters by it; the others are", async () => {
    await openPage();

    expect(chip("Type")).toBeInTheDocument();
    expect(chip("Network Site")).toBeNull();
    expect(filtersBySite()).toBeNull();
  });

  test("is there when the address sets it, and the list is filtered", async () => {
    await openPage({ address: facets([STORE]) });

    expect(chip("Network Site")).toHaveTextContent("Store 042");
    expect(filtersBySite()).toEqual([STORE]);
  });

  test("is there for a filter with no value too: at no site", async () => {
    await openPage({ address: facets([], "is_empty") });

    expect(chip("Network Site")).toBeInTheDocument();
  });

  test("comes with a saved view that sets it, and stays when the view is taken off", async () => {
    await openPage();

    await act(async () => {
      owners.restoreFacetState(facets([STORE, OFFICE]));
    });
    expect(chip("Network Site")).toBeInTheDocument();
    expect(filtersBySite()).toEqual([STORE, OFFICE]);

    await act(async () => {
      owners.restoreFacetState(null);
    });
    expect(chip("Network Site")).toBeInTheDocument();
    expect(filtersBySite()).toBeNull();
  });

  test("stays with its last value cleared, and is gone when the list is opened again", async () => {
    await openPage({ address: facets([STORE]) });

    await act(async () => {
      fireEvent.click(screen.getByTestId("facet-filter-bar-clear-all"));
    });
    expect(chip("Network Site")).toBeInTheDocument();
    expect(filtersBySite()).toBeNull();

    cleanup();
    await openPage();
    expect(chip("Network Site")).toBeNull();
  });

  test("a chip without the rule is always there", async () => {
    await openPage({ site: { ...SITE_FACET, isShownOnlyWhenSet: false } });

    expect(chip("Network Site")).toBeInTheDocument();
  });
});
