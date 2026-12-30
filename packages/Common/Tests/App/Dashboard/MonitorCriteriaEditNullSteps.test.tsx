import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  cleanup,
  configure,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React, { Component, ErrorInfo, ReactNode } from "react";
import MonitorCriteriaPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Monitor/View/Criteria";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import ProbeUtil from "../../../../App/FeatureSet/Dashboard/src/Utils/Probe";
import ProjectUser from "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectUser";
import RouteMap from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import WhoIsToldApi from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/Overview/WhoIsToldApi";
import OnCallTestPageApi from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallTestPage/OnCallTestPageApi";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import Route from "../../../Types/API/Route";
import Color from "../../../Types/Color";
import { JSONObject } from "../../../Types/JSON";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import { WhoIsToldResult } from "../../../Types/Monitor/WhoIsTold";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ModelListCache from "../../../UI/Utils/ModelListCache";
import PermissionUtil from "../../../UI/Utils/Permission";
import ProjectUtil from "../../../UI/Utils/Project";
import UserUtil from "../../../UI/Utils/User";
import { goTo, PROJECT_ID } from "./SideMenuHarness";

/*
 * Stub only heavy leaf sub-editors that pull in dozens of unrelated monitor-type
 * forms and editors; keep MonitorCriteriaPage, CardModelDetail, ModelFormModal,
 * ModelForm, BasicModelForm, BasicForm, Validation, MonitorStepsViewer,
 * MonitorStepsForm, and MonitorSteps.getValidationError completely real.
 */
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/MonitorStep",
  () => {
    return {
      __esModule: true,
      default: (): ReactNode => {
        return <div data-testid="monitor-step-editor-stub" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/MonitorTest",
  () => {
    return {
      __esModule: true,
      getCheckingProbeIds: (): Promise<Array<string>> => {
        return Promise.resolve([]);
      },
      default: (): ReactNode => {
        return null;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/VMwareLegacySwapMonitorNotice",
  () => {
    return {
      __esModule: true,
      default: (): ReactNode => {
        return null;
      },
    };
  },
);

/*
 * Regression test for editing criteria on a non-Manual monitor created via API
 * without monitorSteps (stored as NULL in Postgres).
 *
 * Opening "Edit Criteria" loads `{ monitorSteps: null }` into ModelForm ->
 * BasicForm, which runs Validation.validate -> Criteria.customValidation ->
 * MonitorSteps.getValidationError(null, monitorType) immediately on mount,
 * before MonitorStepsForm finishes fetching project statuses/severities and
 * seeding default steps. Previously MonitorSteps.getValidationError dereferenced
 * `value.data` without checking `value`, throwing:
 *   TypeError: Cannot read properties of null (reading 'data')
 * and crashing the Criteria page into its ErrorBoundary.
 */

configure({ asyncUtilTimeout: 15000 });

const MONITOR_ID: string = "38ea8a0b-5cf3-42d0-b791-00362a565f12";
const CRITERIA_PATH: string = `/dashboard/${PROJECT_ID}/monitors/${MONITOR_ID}/criteria`;
const ONLINE_STATUS_ID: string = "d93ef113-ed7a-4d84-8018-4893f08c2c55";
const OFFLINE_STATUS_ID: string = "b02f76eb-9500-4c78-8b2f-a4e39716dba0";
const INCIDENT_SEVERITY_ID: string = "36f56fde-273b-48f7-8395-d0c918ee40db";
const ALERT_SEVERITY_ID: string = "5ac0fc66-9fe3-4f5b-8062-1c55b906827b";

const PAGE_PROPS: PageComponentProps = {
  pageRoute: RouteMap[PageMap.MONITOR_VIEW_CRITERIA] as Route,
  currentProject: null,
  hasPaymentMethod: true,
} as unknown as PageComponentProps;

const EMPTY_WHO_IS_TOLD: WhoIsToldResult = {
  monitorId: MONITOR_ID,
  monitorName: "TerraBlue Ingestion",
  checkedAt: new Date().toISOString(),
  criteria: [],
  channels: {
    isBillingEnabled: false,
    isSmsOn: false,
    isCallOn: false,
    isWhatsAppOn: false,
    isTelegramOn: false,
    hasOwnTwilioForSms: false,
    hasOwnTwilioForCalls: false,
    serverCanSendEmail: true,
    serverCanSendSms: false,
    serverCanCall: false,
  },
  breaks: [],
};

interface BoundaryState {
  error: Error | null;
}

class TestErrorBoundary extends Component<
  { children: ReactNode },
  BoundaryState
> {
  public override state: BoundaryState = { error: null };

  public static getDerivedStateFromError(error: Error): BoundaryState {
    return { error };
  }

  public override componentDidCatch(_error: Error, _info: ErrorInfo): void {
    // Captured in state for assertion.
  }

  public override render(): ReactNode {
    if (this.state.error) {
      return <div data-testid="caught-crash">{this.state.error.message}</div>;
    }

    return this.props.children;
  }
}

function listOf<T>(data: Array<T>): unknown {
  return { data, count: data.length, skip: 0, limit: 50 };
}

function buildStatus(
  id: string,
  name: string,
  flags: Partial<MonitorStatus>,
): MonitorStatus {
  const status: MonitorStatus = new MonitorStatus();
  status._id = id;
  status.name = name;
  status.color = new Color("#16a34a");
  Object.assign(status, flags);
  return status;
}

describe("Monitor Criteria page when monitorSteps is null in the database", () => {
  let storedSteps: MonitorSteps | null = null;
  let savedMonitors: Array<Monitor> = [];
  let failStatusListFetch: boolean = false;

  beforeEach(() => {
    storedSteps = null;
    savedMonitors = [];
    failStatusListFetch = false;
    ModelListCache.invalidateAll();

    goTo(CRITERIA_PATH);

    jest
      .spyOn(ProjectUtil, "getCurrentProjectId")
      .mockReturnValue(new ObjectID(PROJECT_ID));

    jest
      .spyOn(PermissionUtil, "getAllPermissions")
      .mockReturnValue([
        Permission.ProjectOwner,
        Permission.User,
        Permission.Public,
      ]);
    jest.spyOn(PermissionUtil, "getProjectPermissions").mockReturnValue(null);
    jest.spyOn(PermissionUtil, "getGlobalPermissions").mockReturnValue({
      globalPermissions: [
        Permission.ProjectOwner,
        Permission.User,
        Permission.Public,
      ],
    } as never);

    jest.spyOn(UserUtil, "isMasterAdmin").mockReturnValue(false);
    jest
      .spyOn(UserUtil, "getUserId")
      .mockReturnValue(new ObjectID("11111111-1111-4111-8111-111111111111"));

    jest.spyOn(ProbeUtil, "getAllProbes").mockResolvedValue([]);
    jest
      .spyOn(ProjectUser, "fetchProjectUsersAsDropdownOptions")
      .mockResolvedValue([]);
    jest
      .spyOn(WhoIsToldApi, "getForMonitor")
      .mockResolvedValue(EMPTY_WHO_IS_TOLD);
    jest.spyOn(OnCallTestPageApi, "lastFireDrill").mockResolvedValue(null);

    jest.spyOn(ModelAPI, "getItem").mockImplementation(async () => {
      const monitor: Monitor = new Monitor();
      monitor._id = MONITOR_ID;
      monitor.name = "TerraBlue Ingestion";
      monitor.monitorType = MonitorType.IncomingRequest;
      /*
       * Replicate Postgres returning NULL for monitorSteps on a monitor
       * created via API without steps.
       */
      (monitor as unknown as JSONObject)["monitorSteps"] = storedSteps as never;
      return monitor as never;
    });

    jest
      .spyOn(ModelAPI, "getList")
      .mockImplementation(
        async (request: { modelType: unknown }): Promise<never> => {
          if (request.modelType === MonitorStatus) {
            if (failStatusListFetch) {
              throw new Error("Could not load monitor statuses");
            }

            return listOf([
              buildStatus(ONLINE_STATUS_ID, "Operational", {
                isOperationalState: true,
                priority: 1,
              }),
              buildStatus(OFFLINE_STATUS_ID, "Offline", {
                isOfflineState: true,
                priority: 2,
              }),
            ]) as never;
          }

          if (request.modelType === IncidentSeverity) {
            const sev: IncidentSeverity = new IncidentSeverity();
            sev._id = INCIDENT_SEVERITY_ID;
            sev.name = "Critical Incident";
            sev.color = new Color("#dc2626");
            return listOf([sev]) as never;
          }

          if (request.modelType === AlertSeverity) {
            const sev: AlertSeverity = new AlertSeverity();
            sev._id = ALERT_SEVERITY_ID;
            sev.name = "High";
            sev.color = new Color("#ea580c");
            return listOf([sev]) as never;
          }

          return listOf([]) as never;
        },
      );

    jest
      .spyOn(ModelAPI, "createOrUpdate")
      .mockImplementation(async (request: { model: unknown }) => {
        const model: Monitor = request.model as Monitor;
        savedMonitors.push(model);
        storedSteps = model.monitorSteps || null;
        return { data: model } as never;
      });
  });

  afterEach(() => {
    cleanup();
    ModelListCache.invalidateAll();
    jest.restoreAllMocks();
  });

  test("opens Edit Criteria without crashing, seeds default Incoming Request criteria, and saves cleanly", async () => {
    render(
      <TestErrorBoundary>
        <MonitorCriteriaPage {...PAGE_PROPS} />
      </TestErrorBoundary>,
    );

    await waitFor(() => {
      expect(screen.getByText("No criteria are set yet.")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: "Edit Criteria" }));

    const dialog: HTMLElement = await screen.findByRole("dialog");

    // Must not trip the ErrorBoundary with `Cannot read properties of null (reading 'data')`.
    expect(screen.queryByTestId("caught-crash")).toBeNull();

    // MonitorStepsForm loads statuses/severities and seeds default criteria into the form.
    await waitFor(() => {
      expect(
        within(dialog).getByRole("button", { name: "More fields" }),
      ).toBeInTheDocument();
    });

    expect(
      within(dialog).getByTestId("monitor-default-status-summary"),
    ).toHaveTextContent("Operational");

    // Saving persists the seeded Incoming Request steps cleanly.
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Save Changes" }),
    );

    await waitFor(() => {
      expect(savedMonitors).toHaveLength(1);
    });

    const savedSteps: MonitorSteps | undefined = savedMonitors[0]!.monitorSteps;
    expect(savedSteps).toBeInstanceOf(MonitorSteps);
    expect(savedSteps?.data?.defaultMonitorStatusId?.toString()).toBe(
      ONLINE_STATUS_ID,
    );
    expect(savedSteps?.data?.monitorStepsInstanceArray).toHaveLength(1);
    expect(
      MonitorSteps.getValidationError(savedSteps, MonitorType.IncomingRequest),
    ).toBeNull();
  });

  test("shows a validation error instead of crashing if saving while monitorSteps is still null", async () => {
    render(
      <TestErrorBoundary>
        <MonitorCriteriaPage {...PAGE_PROPS} />
      </TestErrorBoundary>,
    );

    await waitFor(() => {
      expect(screen.getByText("No criteria are set yet.")).toBeInTheDocument();
    });

    // Fail the status lookup inside MonitorStepsForm so monitorSteps stays null.
    failStatusListFetch = true;

    fireEvent.click(screen.getByRole("button", { name: "Edit Criteria" }));

    const dialog: HTMLElement = await screen.findByRole("dialog");

    await waitFor(() => {
      expect(
        within(dialog).getByText("Could not load monitor statuses"),
      ).toBeInTheDocument();
    });

    expect(screen.queryByTestId("caught-crash")).toBeNull();

    fireEvent.click(
      within(dialog).getByRole("button", { name: "Save Changes" }),
    );

    await waitFor(() => {
      expect(
        within(dialog).getByText("Monitor Steps is required"),
      ).toBeInTheDocument();
    });

    expect(savedMonitors).toHaveLength(0);
    expect(screen.queryByTestId("caught-crash")).toBeNull();
  });
});
