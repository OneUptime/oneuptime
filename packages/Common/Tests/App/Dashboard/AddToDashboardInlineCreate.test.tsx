import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock } from "jest-mock";
import React from "react";
import Permission, { UserPermission } from "../../../Types/Permission";
import Toast, { ToastItem } from "../../../UI/Utils/Toast";

const OWNER_PERMISSIONS: Array<Permission> = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
  Permission.ProjectOwner,
];

const createMock: jest.Mock<any> = jest.fn() as jest.Mock<any>;

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: () => {
        return OWNER_PERMISSIONS;
      },
      getProjectPermissions: () => {
        return {
          permissions: OWNER_PERMISSIONS.map((permission: Permission) => {
            return {
              permission,
              labelIds: [],
              _type: "UserPermission",
            } as UserPermission;
          }),
        };
      },
      getGlobalPermissions: () => {
        return { globalPermissions: OWNER_PERMISSIONS };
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
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      create: (...args: Array<unknown>): unknown => {
        return createMock(...args);
      },
      getList: async () => {
        return { data: [], count: 0 };
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  const objectIdModule: { default: new (id: string) => unknown } =
    jest.requireActual("../../../Types/ObjectID") as {
      default: new (id: string) => unknown;
    };

  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): unknown => {
        return new objectIdModule.default(
          "55555555-5555-4555-8555-555555555555",
        );
      },
    },
  };
});

import AddToDashboardModal from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/AddToDashboardModal";
import MetricViewData from "../../../Types/Metrics/MetricViewData";
import Dashboard from "../../../Models/DatabaseModels/Dashboard";

const VIEW: MetricViewData = {
  startAndEndDate: null,
  queryConfigs: [
    {
      metricAliasData: {
        metricVariable: "a",
        title: "CPU Usage",
        description: "",
        legend: "",
        legendUnit: "",
      },
      metricQueryData: {
        filterData: {
          metricName: "system.cpu.utilization",
          aggegationType: "Avg",
        },
      },
    },
  ],
  formulaConfigs: [],
} as unknown as MetricViewData;

beforeEach(() => {
  createMock.mockReset();
  Toast.dismissAll();
});

afterEach(() => {
  cleanup();
  Toast.dismissAll();
});

describe("MetricExplorer AddToDashboardModal inline New Dashboard (#11891)", () => {
  test("creates a new dashboard inline with the metric chart already added", async () => {
    const createdId: string = "66666666-6666-4666-8666-666666666666";
    createMock.mockResolvedValue({
      data: {
        _id: createdId,
        name: "Checkout Metrics",
      },
    });

    const onClose: Mock<() => void> = jest.fn<() => void>();
    render(<AddToDashboardModal metricViewData={VIEW} onClose={onClose} />);

    // Switch to New Dashboard mode
    fireEvent.click(screen.getByTestId("add-to-dashboard-mode-new"));

    const input: HTMLElement = screen.getByTestId("new-metric-dashboard-name");
    fireEvent.change(input, { target: { value: "Checkout Metrics" } });

    await act(async () => {
      fireEvent.click(
        screen.getByRole("button", { name: "Create and Add Widget" }),
      );
    });

    await waitFor(() => {
      expect(createMock).toHaveBeenCalledTimes(1);
    });

    const createArg: { model: Dashboard } = createMock.mock.calls[0]![0] as {
      model: Dashboard;
    };
    expect(createArg.model.name).toBe("Checkout Metrics");
    expect(createArg.model.dashboardViewConfig?.components?.length).toBe(1);

    await waitFor(() => {
      expect(onClose).toHaveBeenCalledTimes(1);
    });

    const toasts: ReadonlyArray<ToastItem> = Toast.getToasts();
    expect(toasts.length).toBe(1);
    expect(toasts[0]?.title).toBe("Chart Added");
    expect(toasts[0]?.action?.title).toBe("Open Dashboard");
  });
});
