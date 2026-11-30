import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";

type CapturedFormProps = {
  onBeforeCreate?: (
    item: Monitor,
    miscDataProps: Record<string, unknown>,
    formValues: Record<string, unknown>,
  ) => Promise<Monitor>;
};

let capturedForm: CapturedFormProps | null = null;

jest.mock("../../../UI/Components/Forms/ModelForm", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Components/Forms/ModelForm",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    default: (props: CapturedFormProps): React.ReactElement => {
      capturedForm = props;
      return <div data-testid="model-form" />;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/MonitorSteps",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="monitor-steps" />;
      },
    };
  },
);

jest.mock("../../../../App/FeatureSet/Dashboard/src/Utils/Probe", () => {
  return {
    __esModule: true,
    default: {
      getAllProbes: (): Promise<Array<Record<string, unknown>>> => {
        return Promise.resolve([]);
      },
    },
  };
});

import MonitorCreate from "../../../../App/FeatureSet/Dashboard/src/Pages/Monitor/Create";
import { SERVICE_MONITOR_QUERY_PARAM } from "../../../../App/FeatureSet/Dashboard/src/Components/Service/ServiceMonitorLinks";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import Project from "../../../Models/DatabaseModels/Project";
import Service from "../../../Models/DatabaseModels/Service";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import { standInForGlobalConfig } from "../../Helpers/GlobalConfigStandIn";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);

describe("MonitorCreate with ?serviceId= (#11677)", () => {
  beforeEach(() => {
    standInForGlobalConfig();
    capturedForm = null;
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    jest
      .spyOn(Navigation, "getQueryStringByName")
      .mockImplementation((paramName: string): string | null => {
        return paramName === SERVICE_MONITOR_QUERY_PARAM
          ? SERVICE_ID.toString()
          : null;
      });
    jest
      .spyOn(Navigation, "getQueryString")
      .mockReturnValue(
        `${SERVICE_MONITOR_QUERY_PARAM}=${SERVICE_ID.toString()}`,
      );

    const svc: Service = new Service();
    svc._id = SERVICE_ID.toString();
    svc.name = "Checkout API";

    jest
      .spyOn(ModelAPI, "getItem")
      .mockImplementation((args: { modelType: unknown }): Promise<never> => {
        if (args.modelType === Service) {
          return Promise.resolve(svc) as Promise<never>;
        }
        return Promise.resolve({
          doNotAddGlobalProbesByDefaultOnNewMonitors: false,
        }) as Promise<never>;
      });

    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [],
      count: 0,
      skip: 0,
      limit: 0,
    } as never);

    jest.spyOn(API, "get").mockResolvedValue(
      new HTTPResponse(
        200,
        {
          limit: null,
          activeMonitors: null,
        },
        {},
      ) as never,
    );
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("shows linked-service banner and pre-attaches the service in onBeforeCreate", async () => {
    const project: Project = new Project();
    project.id = PROJECT_ID;

    render(
      <MemoryRouter>
        <MonitorCreate
          pageRoute={new Route("/dashboard/monitors/create")}
          currentProject={project}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );

    const banner: HTMLElement = await screen.findByTestId(
      "monitor-create-linked-service-banner",
    );
    expect(banner).toHaveTextContent("Checkout API");

    await waitFor(() => {
      expect(capturedForm?.onBeforeCreate).toBeDefined();
    });

    const draft: Monitor = new Monitor();
    draft.name = "Checkout health check";
    draft.monitorType = MonitorType.API;

    const prepared: Monitor = await capturedForm!.onBeforeCreate!(
      draft,
      {},
      {},
    );

    expect(prepared.services).toHaveLength(1);
    expect(prepared.services![0]!.id?.toString()).toBe(SERVICE_ID.toString());
  });
});
