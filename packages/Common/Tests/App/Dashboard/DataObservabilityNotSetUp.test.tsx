import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render } from "@testing-library/react";
import * as React from "react";
import { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";

/*
 * A CHECK, A RECONCILIATION OR A DATA PRODUCT WITHOUT ITS MONITOR SAYS SO
 * (#18808).
 *
 * Saving one makes its monitor, for everybody and with their permissions.
 * One whose saver may not make monitors, or that was saved before a save
 * made one, tells nobody of what it finds. It gets no monitor by itself, as
 * a monitor may page people: its list says that nobody is told yet, and
 * offers to set it up. Only the props the lists hand to ModelTable are
 * under test, so the table is captured instead of rendered.
 */

const mockCapturedTableProps: Array<Record<string, unknown>> = [];

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: Record<string, unknown>): null => {
      mockCapturedTableProps.push(props);
      return null;
    },
  };
});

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

import DataObservabilityApi from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/DataObservabilityApi";
import DataCheckTable from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/DataCheckTable";
import DbtTestTable from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/DbtTestTable";
import DataProductsPage from "../../../../App/FeatureSet/Dashboard/src/Pages/DataObservability/DataProducts";
import ReconciliationsPage from "../../../../App/FeatureSet/Dashboard/src/Pages/DataObservability/Reconciliations";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import DataCheck from "../../../Models/DatabaseModels/DataCheck";
import DataProduct from "../../../Models/DatabaseModels/DataProduct";
import DataReconciliation from "../../../Models/DatabaseModels/DataReconciliation";
import Route from "../../../Types/API/Route";
import {
  DataCheckAlertCondition,
  DataCheckType,
} from "../../../Types/DataObservability/DataCheckType";
import { DataProductStatus } from "../../../Types/DataObservability/DataProductFreshness";
import { DataReconciliationStatus } from "../../../Types/DataObservability/DataReconciliation";
import ObjectID from "../../../Types/ObjectID";
import ProjectUtil from "../../../UI/Utils/Project";
import { getJestSpyOn } from "../../Spy";
import { PROJECT_ID, goTo } from "./SideMenuHarness";

interface CapturedColumn {
  title?: string;
  getElement?: (item: unknown) => ReactElement;
}

interface CapturedAction {
  title: string;
  isVisible?: (item: unknown) => boolean;
  onClick: (
    item: unknown,
    onCompleteAction: () => void,
    onError: (error: Error) => void,
    context?: { refresh: () => void },
  ) => Promise<void>;
}

const RECORD: string = "18808000-0000-4000-8000-000000000001";
const MADE: ObjectID = new ObjectID("18808000-0000-4000-8000-000000000002");
const NO_ALERT_YET: string = "Nobody is told yet: its alert is not set up.";
const NO_CHECKS_YET: string =
  "Nobody is told yet: its checks and monitor are not set up.";
const NO_MONITOR_YET: string =
  "No monitor yet, so nobody is told when it is late.";

const pageProps: PageComponentProps = {
  pageRoute: new Route(`/dashboard/${PROJECT_ID}/data-observability`),
  currentProject: null,
  hasPaymentMethod: true,
};

function check(fields: Partial<DataCheck>): DataCheck {
  return Object.assign(new DataCheck(), {
    _id: RECORD,
    name: "Too many",
    checkType: DataCheckType.RowCount,
    isEnabled: true,
    alertCondition: DataCheckAlertCondition.Above,
    alertThreshold: 10,
    ...fields,
  });
}

function reconciliation(
  fields: Partial<DataReconciliation>,
): DataReconciliation {
  return Object.assign(new DataReconciliation(), {
    _id: RECORD,
    name: "Orders match",
    status: DataReconciliationStatus.Waiting,
    statusMessage: "Waiting for both sides to be read.",
    ...fields,
  });
}

function product(fields: Partial<DataProduct>): DataProduct {
  return Object.assign(new DataProduct(), {
    _id: RECORD,
    name: "Revenue",
    status: DataProductStatus.OnTime,
    ...fields,
  });
}

async function open(list: ReactElement): Promise<Record<string, unknown>> {
  await act(async () => {
    render(<MemoryRouter>{list}</MemoryRouter>);
  });
  expect(mockCapturedTableProps.length).toBeGreaterThan(0);
  return mockCapturedTableProps[mockCapturedTableProps.length - 1]!;
}

// What the column `title` draws of a record, as text.
function drawn(
  list: Record<string, unknown>,
  title: string,
  item: unknown,
): string {
  const column: CapturedColumn | undefined = (
    list["columns"] as Array<CapturedColumn>
  ).find((candidate: CapturedColumn): boolean => {
    return candidate.title === title;
  });
  expect(column).toBeDefined();
  const { container } = render(
    <MemoryRouter>{column!.getElement!(item)}</MemoryRouter>,
  );
  const text: string = container.textContent || "";
  cleanup();
  return text;
}

function action(list: Record<string, unknown>, title: string): CapturedAction {
  const found: CapturedAction | undefined = (
    list["actionButtons"] as Array<CapturedAction>
  ).find((candidate: CapturedAction): boolean => {
    return candidate.title === title;
  });
  expect(found).toBeDefined();
  return found!;
}

// Presses a row's action: whether it ended, was refreshed, and with which error.
async function press(
  button: CapturedAction,
  item: unknown,
): Promise<{ isDone: boolean; isRefreshed: boolean; error: string | null }> {
  const outcome: {
    isDone: boolean;
    isRefreshed: boolean;
    error: string | null;
  } = { isDone: false, isRefreshed: false, error: null };
  await button.onClick(
    item,
    () => {
      outcome.isDone = true;
    },
    (error: Error) => {
      outcome.error = error.message;
    },
    {
      refresh: () => {
        outcome.isRefreshed = true;
      },
    },
  );
  return outcome;
}

beforeEach(() => {
  goTo(`/dashboard/${PROJECT_ID}/data-observability`);
  mockCapturedTableProps.length = 0;
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID(PROJECT_ID),
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("a check that should alert", () => {
  test("without its monitor: the list says that nobody is told, and sets it up", async () => {
    const list: Record<string, unknown> = await open(<DataCheckTable />);
    const setUp: CapturedAction = action(list, "Set Up Alert");

    for (const [fields, isMissing] of [
      [{}, true],
      [{ monitorId: MADE }, false],
      [{ isEnabled: false }, false],
      [{ alertCondition: undefined }, false],
    ] as Array<[Partial<DataCheck>, boolean]>) {
      const item: DataCheck = check(fields);
      expect(drawn(list, "Alert", item).includes(NO_ALERT_YET)).toBe(isMissing);
      expect(setUp.isVisible!(item)).toBe(isMissing);
    }

    const sync: jest.SpiedFunction<typeof DataObservabilityApi.syncCheckAlert> =
      jest.spyOn(DataObservabilityApi, "syncCheckAlert");
    sync.mockResolvedValue({ monitorId: MADE.toString() });
    expect(await press(setUp, check({}))).toEqual({
      isDone: true,
      isRefreshed: true,
      error: null,
    });
    expect(sync.mock.calls[0]![0].toString()).toBe(RECORD);

    sync.mockRejectedValue(new Error("You may not create monitors."));
    expect(await press(setUp, check({}))).toEqual({
      isDone: false,
      isRefreshed: false,
      error: "You may not create monitors.",
    });
  });

  test("a dbt test set to alert says so only once it has its monitor", async () => {
    const list: Record<string, unknown> = await open(<DbtTestTable />);
    const alert: CapturedAction = action(list, "Alert on Failures");

    for (const [fields, says, isOffered] of [
      [{}, NO_ALERT_YET, true],
      [{ monitorId: MADE }, "Alerts on failures", false],
      [{ alertCondition: undefined }, "", true],
    ] as Array<[Partial<DataCheck>, string, boolean]>) {
      const item: DataCheck = check(fields);
      const text: string = drawn(list, "Last Run", item);
      expect(text.includes(NO_ALERT_YET)).toBe(says === NO_ALERT_YET);
      expect(text.includes("Alerts on failures")).toBe(
        says === "Alerts on failures",
      );
      expect(alert.isVisible!(item)).toBe(isOffered);
    }
  });
});

describe("a reconciliation", () => {
  test("without its two checks or its monitor: its Status says so in place of Waiting's reason", async () => {
    const list: Record<string, unknown> = await open(
      <ReconciliationsPage {...pageProps} />,
    );
    const setUp: CapturedAction = action(list, "Set Up Checks and Monitor");
    const whole: Partial<DataReconciliation> = {
      sourceDataCheckId: MADE,
      targetDataCheckId: MADE,
      monitorId: MADE,
    };

    for (const [fields, isMissing] of [
      [{}, true],
      [{ ...whole, monitorId: undefined }, true],
      [{ ...whole, targetDataCheckId: undefined }, true],
      [whole, false],
    ] as Array<[Partial<DataReconciliation>, boolean]>) {
      const item: DataReconciliation = reconciliation(fields);
      const status: string = drawn(list, "Status", item);
      expect(status.includes(NO_CHECKS_YET)).toBe(isMissing);
      expect(status.includes("Waiting for both sides to be read.")).toBe(
        !isMissing,
      );
      expect(setUp.isVisible!(item)).toBe(isMissing);
    }

    const sync: jest.SpiedFunction<
      typeof DataObservabilityApi.syncReconciliation
    > = jest.spyOn(DataObservabilityApi, "syncReconciliation");
    sync.mockResolvedValue({
      sourceDataCheckId: MADE.toString(),
      targetDataCheckId: MADE.toString(),
      monitorId: MADE.toString(),
    });
    expect(await press(setUp, reconciliation({}))).toEqual({
      isDone: true,
      isRefreshed: true,
      error: null,
    });
    expect(sync.mock.calls[0]![0].toString()).toBe(RECORD);
  });
});

describe("a data product", () => {
  test("without its monitor says that nobody is told when it is late", async () => {
    const list: Record<string, unknown> = await open(
      <DataProductsPage {...pageProps} />,
    );

    expect(drawn(list, "Status", product({}))).toContain(NO_MONITOR_YET);
    expect(drawn(list, "Status", product({ monitorId: MADE }))).not.toContain(
      NO_MONITOR_YET,
    );
  });
});
