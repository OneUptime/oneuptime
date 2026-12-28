import "@testing-library/jest-dom";
// jest itself is the global one, as getJestSpyOn's spies are typed.
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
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
  DataObservabilityDataverseTables,
  DataObservabilityStoreSettings,
} from "../../../Types/DataObservability/DataObservabilityApiTypes";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";
import Toast from "../../../UI/Utils/Toast";
import { getJestSpyOn } from "../../Spy";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import DataObservabilityApi from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/DataObservabilityApi";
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
 * TABLES TO WATCH, ON A DATAVERSE ENVIRONMENT'S SETTINGS PAGE (#12552).
 *
 * A Dataverse environment's collection watches its core tables and its
 * own custom tables, and never Microsoft's hundreds of others - one
 * customer's watched 334 of them, billed, and Dataverse refused to count
 * some. A table of Microsoft's that matters, such as Field Service's Work
 * Orders, is named here by its logical name: the card shows the ones
 * named, and the ones the connection string names, read only; Edit Tables
 * sends what was written, as written, and says back what the server
 * refused. Any other database watches every table: no card.
 *
 * Only the network and the signed-in user's permissions are stubbed.
 */

const STORE_ID: string = "12552000-0000-4000-8000-000000000001";

function settingsOf(
  fields: Partial<DataObservabilityStoreSettings> = {},
): DataObservabilityStoreSettings {
  return {
    dataStoreId: STORE_ID,
    name: "contoso",
    kind: "Microsoft Dataverse",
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
      tableCount: 14,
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
    dataverseTables: { watched: [], namedInConnection: [] },
    ...fields,
  };
}

let reads: Array<DataObservabilityStoreSettings> = [];
let refreshes: number = 0;

function StoreLayout(): React.ReactElement {
  const context: StoreViewOutletContext = {
    dataStoreId: new ObjectID(STORE_ID),
    store: null,
    refresh: (): void => {
      refreshes++;
    },
  };

  return <Outlet context={context} />;
}

const pageProps: PageComponentProps = {
  pageRoute: new Route(`/dashboard/${PROJECT_ID}/data-observability`),
  currentProject: null,
  hasPaymentMethod: true,
};

async function settle(): Promise<void> {
  for (let index: number = 0; index < 5; index++) {
    await act(async (): Promise<void> => {
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 0);
      });
    });
  }
}

async function openSettings(
  ...settings: Array<DataObservabilityStoreSettings>
): Promise<void> {
  reads = settings;
  getJestSpyOn(DataObservabilityApi, "getStoreSettings").mockImplementation(
    async (): Promise<DataObservabilityStoreSettings> => {
      // Each read the next answer, the last one kept.
      return reads.length > 1 ? reads.shift()! : reads[0]!;
    },
  );

  await act(async () => {
    render(
      <MemoryRouter initialEntries={["/store/settings"]}>
        <Routes>
          <RouterRoute path="/store" element={<StoreLayout />}>
            <RouterRoute
              path="settings"
              element={<StoreSettingsPage {...pageProps} />}
            />
          </RouterRoute>
        </Routes>
      </MemoryRouter>,
    );
  });
  await settle();
}

function card(): HTMLElement {
  return screen.getByTestId("dataverse-tables");
}

function chipsOf(testId: string): Array<string> {
  return Array.from(
    within(card()).getByTestId(testId).querySelectorAll("code"),
  ).map((chip: Element): string => {
    return chip.textContent || "";
  });
}

function dialog(): HTMLElement {
  return screen.getByTestId("modal");
}

async function openEditTables(): Promise<void> {
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: /Edit Tables/ }));
  });
  await settle();
}

async function write(text: string): Promise<void> {
  await act(async () => {
    fireEvent.change(dialog().querySelector("textarea")!, {
      target: { value: text },
    });
  });
}

async function save(): Promise<void> {
  await act(async () => {
    fireEvent.click(
      within(dialog()).getByRole("button", { name: /Save Tables/ }),
    );
  });
  await settle();
}

const TABLES: DataObservabilityDataverseTables = {
  watched: ["msdyn_workorder", "msdyn_customerasset"],
  namedInConnection: ["systemuser"],
};

describe("Tables to Watch, on a Dataverse environment's Settings page", () => {
  let updateSpy: jest.SpyInstance;

  beforeEach(() => {
    goTo(`/dashboard/${PROJECT_ID}/data-observability`);
    refreshes = 0;
    getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
      new ObjectID(PROJECT_ID),
    );
    getJestSpyOn(PermissionGate, "check").mockReturnValue({ isAllowed: true });
    getJestSpyOn(Toast, "success").mockImplementation((): void => {
      return;
    });
    updateSpy = getJestSpyOn(DataObservabilityApi, "updateStore");
    updateSpy.mockResolvedValue(undefined);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("says what is watched by default, and shows the tables named here and in the connection string", async () => {
    await openSettings(settingsOf({ dataverseTables: TABLES }));

    expect(screen.getByText("Tables to Watch")).toBeInTheDocument();
    expect(
      screen.getByText(
        "Dataverse's core tables, such as account and incident, and your own custom tables are watched. Name any other table here to watch it too.",
      ),
    ).toBeInTheDocument();
    expect(chipsOf("dataverse-tables-named")).toEqual([
      "msdyn_workorder",
      "msdyn_customerasset",
    ]);
    expect(chipsOf("dataverse-tables-in-connection")).toEqual(["systemuser"]);
    expect(
      within(card()).getByText("Watched too. Change Connection changes these."),
    ).toBeInTheDocument();
  });

  test("none named says how to name one, and says nothing of a connection string that names none", async () => {
    await openSettings(settingsOf());

    expect(
      within(card()).getByText(
        "None yet. Name a table, such as msdyn_workorder, to watch it.",
      ),
    ).toBeInTheDocument();
    expect(
      within(card()).queryByText("Named in the Connection String"),
    ).not.toBeInTheDocument();
    expect(
      within(card()).queryByTestId("dataverse-tables-in-connection"),
    ).not.toBeInTheDocument();
  });

  test("Edit Tables starts from the tables named, a name a line, and sends what was written", async () => {
    await openSettings(
      settingsOf({ dataverseTables: TABLES }),
      settingsOf({
        dataverseTables: {
          watched: [
            "msdyn_workorder",
            "msdyn_customerasset",
            "msdyn_agreement",
          ],
          namedInConnection: ["systemuser"],
        },
      }),
    );
    await openEditTables();

    expect(within(dialog()).getByText("Edit Tables to Watch")).toBeVisible();
    expect(
      within(dialog()).getByText(
        "Name each table by its logical name, as Power Apps shows it. A table no longer watched is forgotten, with its checks and history.",
      ),
    ).toBeInTheDocument();
    expect(dialog().querySelector("textarea")!.value).toBe(
      "msdyn_workorder\nmsdyn_customerasset",
    );

    await write("msdyn_workorder\nmsdyn_customerasset\nMSDYN_Agreement");
    await save();

    expect(updateSpy).toHaveBeenCalledTimes(1);
    expect(String(updateSpy.mock.calls[0]![0])).toBe(STORE_ID);
    expect(updateSpy.mock.calls[0]![1]).toEqual({
      watchedTables: "msdyn_workorder\nmsdyn_customerasset\nMSDYN_Agreement",
    });
    // Saved: the dialog closes, the page and its layout read again, and says so.
    expect(screen.queryByTestId("modal")).not.toBeInTheDocument();
    expect(refreshes).toBe(1);
    expect(Toast.success).toHaveBeenCalledWith("Changes saved");
    expect(chipsOf("dataverse-tables-named")).toEqual([
      "msdyn_workorder",
      "msdyn_customerasset",
      "msdyn_agreement",
    ]);
  });

  test("emptied, it sends no table, leaving only the default ones", async () => {
    await openSettings(settingsOf({ dataverseTables: TABLES }));
    await openEditTables();
    await write("");
    await save();

    expect(updateSpy.mock.calls[0]![1]).toEqual({ watchedTables: "" });
  });

  test("what the server refuses is said in the dialog, which stays open with what was written", async () => {
    updateSpy.mockRejectedValue(
      new BadDataException(
        `"Work Order" is not a table's logical name. Name each table by its logical name, as Power Apps shows it, such as msdyn_workorder.`,
      ),
    );

    await openSettings(settingsOf());
    await openEditTables();
    await write("Work Order");
    await save();

    expect(
      within(dialog()).getByText(
        `"Work Order" is not a table's logical name. Name each table by its logical name, as Power Apps shows it, such as msdyn_workorder.`,
      ),
    ).toBeInTheDocument();
    expect(dialog().querySelector("textarea")!.value).toBe("Work Order");
    expect(refreshes).toBe(0);
  });

  test("someone who may not edit the database sees the tables, and no Edit Tables", async () => {
    await openSettings(
      settingsOf({ dataverseTables: TABLES, canEdit: false, canRemove: false }),
    );

    expect(chipsOf("dataverse-tables-named")).toEqual([
      "msdyn_workorder",
      "msdyn_customerasset",
    ]);
    expect(
      screen.queryByRole("button", { name: /Edit Tables/ }),
    ).not.toBeInTheDocument();
  });

  test("any other database watches every table: no Tables to Watch", async () => {
    await openSettings(
      settingsOf({ kind: "PostgreSQL", dataverseTables: null }),
    );

    expect(screen.getByText("Connection")).toBeInTheDocument();
    expect(screen.queryByText("Tables to Watch")).not.toBeInTheDocument();
    expect(screen.queryByTestId("dataverse-tables")).not.toBeInTheDocument();
  });
});
