import "@testing-library/jest-dom";
// jest itself is the global one, as getJestSpyOn's spies are typed.
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import * as React from "react";
import {
  MemoryRouter,
  Outlet,
  Route as RouterRoute,
  Routes,
} from "react-router-dom";
import Route from "../../../Types/API/Route";
import {
  DataObservabilityCollector,
  DataObservabilityStoreRefusal,
  DataObservabilityStoreSettings,
  DataObservabilityTableErrors,
} from "../../../Types/DataObservability/DataObservabilityApiTypes";
import ObjectID from "../../../Types/ObjectID";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";
import { getJestSpyOn } from "../../Spy";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import DataObservabilityApi from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/DataObservabilityApi";
import TableErrorsCard from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/TableErrorsCard";
import StoreSettingsPage from "../../../../App/FeatureSet/Dashboard/src/Pages/DataObservability/View/Settings";
import { StoreViewOutletContext } from "../../../../App/FeatureSet/Dashboard/src/Pages/DataObservability/View/StoreViewContext";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";

jest.setTimeout(60000);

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

// The project's tables and their cost read a route of their own: pinned in WatchedTablesCost's tests.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/WatchedTablesCost",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);

/*
 * WHAT A LIMITED PERMISSION REACHES, SAID ON THE PAGES OF DATA OBSERVABILITY (#18867).
 *
 * Removing or deleting a database takes each of its tables along, so the
 * server refuses it to a permission that reaches only some of them: both
 * cards of the Settings page stay, with their button off and the reason.
 * The errors that name a table are of the services whose logs and exceptions
 * the reader may read; when some are left out, the card says so.
 *
 * Only the network and the signed-in user's permissions are stubbed.
 */

const STORE_ID: string = "18867000-0000-4000-8000-000000000001";
const TABLE_ID: string = "18867000-0000-4000-8000-000000000002";

const TABLES_OUT_OF_REACH: string =
  "Removing or deleting this database takes every one of its tables with it, and your permission does not reach all of them. Ask someone whose permission does.";
const PAUSE_INSTEAD: string =
  "To pause it and keep its history instead, use Stop Watching on its Overview.";
const SERVICES_LEFT_OUT: string =
  "Some services that write this table are left out: you need permission to read their logs and exceptions.";

function settingsOf(
  fields: Partial<DataObservabilityStoreSettings>,
): DataObservabilityStoreSettings {
  return {
    dataStoreId: STORE_ID,
    name: "Shop",
    kind: "PostgreSQL",
    isTableHealthEnabled: true,
    connection: {
      collector: DataObservabilityCollector.OneUptime,
      hasConnectionString: true,
      probe: null,
      probeConnectionVariable: null,
      databaseServer: null,
      databaseName: null,
      agentState: null,
    },
    uses: {
      tableCount: 2,
      checkCount: 0,
      monitorCount: 0,
      isContentScanned: false,
      findingCount: 0,
      issueCount: 0,
      scanCount: 0,
      ownerCount: 0,
      hasRecordOfProcessing: false,
      foundFrom: "Data Observability",
    },
    isDataSecurityRelyingOnIt: false,
    canEdit: true,
    connectionRefusal: null,
    canRemove: true,
    deleteRefusal: null,
    dataverseTables: null,
    ...fields,
  };
}

function StoreLayout(): React.ReactElement {
  const context: StoreViewOutletContext = {
    dataStoreId: new ObjectID(STORE_ID),
    store: null,
    refresh: (): void => {
      return;
    },
  };

  return <Outlet context={context} />;
}

const pageProps: PageComponentProps = {
  pageRoute: new Route(`/dashboard/${PROJECT_ID}/data-observability`),
  currentProject: null,
  hasPaymentMethod: true,
};

async function show(page: React.ReactElement): Promise<void> {
  await act(async () => {
    render(
      <MemoryRouter initialEntries={["/store/page"]}>
        <Routes>
          <RouterRoute path="/store" element={<StoreLayout />}>
            <RouterRoute path="page" element={page} />
          </RouterRoute>
        </Routes>
      </MemoryRouter>,
    );
  });

  for (let index: number = 0; index < 5; index++) {
    await act(async (): Promise<void> => {
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 0);
      });
    });
  }
}

async function openSettings(
  fields: Partial<DataObservabilityStoreSettings>,
): Promise<void> {
  getJestSpyOn(DataObservabilityApi, "getStoreSettings").mockResolvedValue(
    settingsOf(fields),
  );
  await show(<StoreSettingsPage {...pageProps} />);
}

async function openErrors(errors: DataObservabilityTableErrors): Promise<void> {
  getJestSpyOn(DataObservabilityApi, "getTableErrors").mockResolvedValue(
    errors,
  );
  await show(<TableErrorsCard dataAssetId={new ObjectID(TABLE_ID)} />);
}

beforeEach(() => {
  goTo(`/dashboard/${PROJECT_ID}/data-observability`);
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID(PROJECT_ID),
  );
  getJestSpyOn(PermissionGate, "check").mockReturnValue({ isAllowed: true });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("Removing or deleting a database, on its Settings page", () => {
  test("a permission that does not reach all of its tables: both buttons are off, with the reason", async () => {
    await openSettings({
      canRemove: false,
      removeRefusal: DataObservabilityStoreRefusal.TablesOutOfReach,
      deleteRefusal: DataObservabilityStoreRefusal.TablesOutOfReach,
    });

    expect(
      screen.getByRole("button", { name: /Remove from Data Observability/ }),
    ).toBeDisabled();
    expect(
      screen.getByRole("button", { name: /Delete Database/ }),
    ).toBeDisabled();
    expect(
      screen.getByTestId("data-observability-remove-words"),
    ).toHaveTextContent(TABLES_OUT_OF_REACH);
    expect(
      screen.getByTestId("data-observability-delete-refusal"),
    ).toHaveTextContent(TABLES_OUT_OF_REACH);
    expect(screen.queryByText(PAUSE_INSTEAD)).not.toBeInTheDocument();
  });

  test("a permission that reaches them all, or a server that does not say: both can be pressed", async () => {
    for (const fields of [{ removeRefusal: null }, {}]) {
      await openSettings(fields);

      expect(
        screen.getByRole("button", { name: /Remove from Data Observability/ }),
      ).toBeEnabled();
      expect(
        screen.getByRole("button", { name: /Delete Database/ }),
      ).toBeEnabled();
      expect(screen.getByText(PAUSE_INSTEAD)).toBeInTheDocument();
      cleanup();
    }
  });

  test("a database its reader may not change: neither card", async () => {
    await openSettings({
      canEdit: false,
      canRemove: false,
      removeRefusal: DataObservabilityStoreRefusal.NotPermitted,
      deleteRefusal: DataObservabilityStoreRefusal.NotPermitted,
    });

    expect(
      screen.queryByRole("button", { name: /Remove from Data Observability/ }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /Delete Database/ }),
    ).not.toBeInTheDocument();
  });
});

describe("Errors Naming This Table", () => {
  const none: DataObservabilityTableErrors = {
    services: ["checkout", "payroll"],
    exceptions: [],
    logs: [],
  };

  test("says that services are left out, also when there is nothing else to show", async () => {
    await openErrors({ ...none, servicesLeftOut: 1 });

    expect(screen.getByText("Errors Naming This Table")).toBeInTheDocument();
    expect(
      screen.getByTestId("table-errors-services-left-out"),
    ).toHaveTextContent(SERVICES_LEFT_OUT);
  });

  test("with no error and no service left out, or none said, shows nothing", async () => {
    for (const errors of [{ ...none, servicesLeftOut: 0 }, none]) {
      await openErrors(errors);

      expect(
        screen.queryByText("Errors Naming This Table"),
      ).not.toBeInTheDocument();
      cleanup();
    }
  });
});
