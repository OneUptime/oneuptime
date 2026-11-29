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
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import Project from "../../../Models/DatabaseModels/Project";
import Service from "../../../Models/DatabaseModels/Service";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import ObjectID from "../../../Types/ObjectID";
import API from "../../../UI/Utils/API/API";
import AnalyticsModelAPI from "../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import User from "../../../UI/Utils/User";
import ProfilesOverview from "../../../../App/FeatureSet/Dashboard/src/Components/Profiles/ProfilesOverview";
import { PROJECT_ID, goTo } from "./SideMenuHarness";

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Profiles/AggregatedFlamegraph",
  () => {
    return {
      __esModule: true,
      default: (props: { searchTerm?: string }) => {
        return (
          <div data-testid="mock-flamegraph">{props.searchTerm || ""}</div>
        );
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Profiles/DiffFlamegraph",
  () => {
    return {
      __esModule: true,
      default: () => {
        return <div data-testid="mock-diff-flamegraph" />;
      },
    };
  },
);

const SERVICE_ID: string = "60000000-0000-4000-8000-0000000000a1";

beforeEach(() => {
  goTo(`/dashboard/${PROJECT_ID}/profiles?serviceId=${SERVICE_ID}`);
  const project: Project = new Project();
  project._id = PROJECT_ID;
  jest.spyOn(ProjectUtil, "getCurrentProject").mockReturnValue(project);
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
  jest.spyOn(User, "isMasterAdmin").mockReturnValue(true);

  jest
    .spyOn(ModelAPI, "getList")
    .mockImplementation(
      async (args: Parameters<typeof ModelAPI.getList>[0]) => {
        if (args.modelType === Service) {
          const svc: Service = new Service();
          svc._id = SERVICE_ID;
          svc.name = "checkout";
          return { data: [svc], count: 1, skip: 0, limit: 10 };
        }
        return { data: [], count: 0, skip: 0, limit: 10 };
      },
    );

  jest.spyOn(AnalyticsModelAPI, "getList").mockResolvedValue({
    data: [],
    count: 0,
    skip: 0,
    limit: 10,
  });

  jest
    .spyOn(API, "post")
    .mockImplementation(async (args: Parameters<typeof API.post>[0]) => {
      const url: string = args.url.toString();
      if (url.includes("/telemetry/profiles/profile-types")) {
        return new HTTPResponse(
          200,
          {
            profileTypes: [
              { profileType: "cpu", unit: "nanoseconds", sampleCount: 900 },
            ],
          },
          {},
        );
      }
      if (url.includes("/telemetry/profiles/service-activity")) {
        return new HTTPResponse(
          200,
          {
            activity: [
              {
                primaryEntityId: SERVICE_ID,
                primaryEntityType: "OpenTelemetry",
                sampleCount: 900,
                profileCount: 10,
              },
            ],
          },
          {},
        );
      }
      if (url.includes("/telemetry/profiles/function-list")) {
        return new HTTPResponse(
          200,
          {
            functions: [
              {
                functionName: "parseOrder",
                fileName: "src/orders/parse.ts",
                lineNumber: 42,
                frameType: "",
                selfValue: 600,
                totalValue: 700,
                sampleCount: 600,
                ownValue: 600,
              },
              {
                functionName: "validateCart",
                fileName: "src/cart/validate.ts",
                lineNumber: 12,
                frameType: "",
                selfValue: 300,
                totalValue: 300,
                sampleCount: 300,
                ownValue: 300,
              },
            ],
            windowTotal: 1000,
            windowSampleCount: 1000,
            truncated: false,
          },
          {},
        );
      }
      return new HTTPResponse(200, { links: [], changes: [] }, {});
    });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("Profiles Explorer upgrades (#11684)", () => {
  test("offers shared TelemetryTimeRangePicker, live function/file filter, Traces/Logs cross-signal pivots, and standardized action bar", async () => {
    const navigateSpy: jest.SpiedFunction<typeof Navigation.navigate> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation(() => {});

    render(
      <MemoryRouter>
        <ProfilesOverview />
      </MemoryRouter>,
    );

    // Wait for functions to load
    await screen.findByText("validateCart");

    // 1. Shared TelemetryTimeRangePicker replaces fixed pills
    expect(screen.getByTestId("profiles-range-picker")).toBeInTheDocument();
    expect(screen.getByText("Past 1 Hour")).toBeInTheDocument();

    // 2. Function/file search filters the table AND highlights in the flamegraph
    const searchInput: HTMLElement = screen.getByTestId(
      "profiles-search-input",
    );
    fireEvent.change(searchInput, { target: { value: "validateCart" } });

    expect(screen.getByTestId("mock-flamegraph")).toHaveTextContent(
      "validateCart",
    );
    await waitFor(() => {
      expect(screen.queryByText("src/orders/parse.ts")).not.toBeInTheDocument();
    });
    expect(screen.getByText(/src\/cart\/validate\.ts/)).toBeInTheDocument();

    // 3. Cross-signal pivots carry serviceId + active custom time window
    const tracesPivot: HTMLElement = screen.getByTestId(
      "profiles-pivot-traces",
    );
    const logsPivot: HTMLElement = screen.getByTestId("profiles-pivot-logs");
    expect(tracesPivot.getAttribute("href")).toContain("/traces?");
    expect(tracesPivot.getAttribute("href")).toContain(SERVICE_ID);
    expect(logsPivot.getAttribute("href")).toContain("/logs?");
    expect(logsPivot.getAttribute("href")).toContain(SERVICE_ID);

    // 4. Standardized action bar: Create monitor, Add to dashboard, Declare incident
    expect(screen.getByTestId("profiles-create-monitor")).toBeInTheDocument();
    expect(screen.getByTestId("profiles-add-to-dashboard")).toBeInTheDocument();
    const declareBtn: HTMLElement = screen.getByTestId(
      "profiles-declare-incident",
    );
    fireEvent.click(declareBtn);

    expect(navigateSpy).toHaveBeenCalledTimes(1);
    const incidentUrl: string = navigateSpy.mock.calls[0]![0].toString();
    expect(incidentUrl).toContain("/incidents/create?");
    expect(incidentUrl).toContain(`serviceId=${SERVICE_ID}`);
    expect(incidentUrl).toContain("parseOrder");
  });
});
