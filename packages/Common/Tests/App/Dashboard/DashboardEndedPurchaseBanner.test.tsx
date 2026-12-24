import "@testing-library/jest-dom";
import { afterEach, beforeEach, expect, jest, test } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";

/*
 * The banner over the pages of a project that is not active. One whose cloud
 * marketplace purchase has ended is told that, and led to the Billing page,
 * where it is paid for again (#18285): it has no invoice to pay. One with
 * unpaid invoices is still led to those.
 *
 * The real master page; the header, the menu, the footer and what else says
 * something above the pages have suites of their own.
 */

jest.mock("../../../UI/Config", () => {
  const config: Record<string, unknown> = {
    ...(jest.requireActual("../../../UI/Config") as Record<string, unknown>),
  };
  Object.defineProperty(config, "BILLING_ENABLED", {
    get: () => {
      return true;
    },
  });
  return config;
});

const nothing: () => unknown = (): unknown => {
  return {
    __esModule: true,
    default: (): null => {
      return null;
    },
  };
};

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Header/Header",
  () => {
    return nothing();
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NavBar/NavBar",
  () => {
    return nothing();
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Footer/Footer",
  () => {
    return nothing();
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/ServerImpact/ServerImpactBanner",
  () => {
    return nothing();
  },
);
jest.mock("../../../UI/Components/ServerSending/ServerSendingTopAlert", () => {
  return nothing();
});

import DashboardMasterPage from "../../../../App/FeatureSet/Dashboard/src/Components/MasterPage/MasterPage";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import Project from "../../../Models/DatabaseModels/Project";
import SubscriptionStatus from "../../../Types/Billing/SubscriptionStatus";
import CloudMarketplace from "../../../Types/Marketplace/CloudMarketplace";
import ObjectID from "../../../Types/ObjectID";
import ProjectUtil from "../../../UI/Utils/Project";
import { getJestSpyOn } from "../../Spy";

const PROJECT_ID: string = "8f2a1b3c-4d5e-4f60-9a7b-1c2d3e4f5a6b";

function page(
  status: SubscriptionStatus,
  marketplace?: CloudMarketplace,
): ReactElement {
  const project: Project = new Project();
  project.id = new ObjectID(PROJECT_ID);
  project.paymentProviderSubscriptionStatus = status;
  project.paymentProviderMeteredSubscriptionStatus = status;

  if (marketplace) {
    project.billingMarketplace = marketplace;
  }

  return (
    <MemoryRouter initialEntries={[`/dashboard/${PROJECT_ID}/home`]}>
      <DashboardMasterPage
        isLoading={false}
        projects={[project]}
        error=""
        onProjectSelected={() => {}}
        showProjectModal={false}
        onProjectModalClose={() => {}}
        selectedProject={project}
        hideNavBarOn={[]}
      >
        <div>Page body</div>
      </DashboardMasterPage>
    </MemoryRouter>
  );
}

function pathOf(pageMap: PageMap): string {
  return RouteMap[pageMap]!.toString().replace(":projectId", PROJECT_ID);
}

const ENDED: string =
  "Your project is not active because its purchase on AWS Marketplace has ended.";
const UNPAID: RegExp = /because some invoices are unpaid/;

beforeEach(() => {
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID(PROJECT_ID),
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

test("an ended marketplace purchase leads to the Billing page", () => {
  render(page(SubscriptionStatus.Canceled, CloudMarketplace.AWS));

  expect(screen.getByText(ENDED)).toBeInTheDocument();
  expect(screen.queryByText(UNPAID)).toBeNull();
  expect(
    screen.getByRole("link", {
      name: "Click here to choose how to pay for it.",
    }),
  ).toHaveAttribute("href", pathOf(PageMap.SETTINGS_BILLING));
});

test("unpaid invoices lead to the Invoices page", () => {
  render(page(SubscriptionStatus.Unpaid));

  expect(screen.queryByText(ENDED)).toBeNull();
  expect(screen.getByText(UNPAID)).toBeInTheDocument();
  expect(
    screen.getByRole("link", {
      name: "Click here to pay your unpaid invoices.",
    }),
  ).toHaveAttribute("href", pathOf(PageMap.SETTINGS_BILLING_INVOICES));
});

test("a project that is served has no banner", () => {
  render(page(SubscriptionStatus.Active, CloudMarketplace.AWS));

  expect(screen.queryByText(ENDED)).toBeNull();
  expect(screen.queryByText(UNPAID)).toBeNull();
});
