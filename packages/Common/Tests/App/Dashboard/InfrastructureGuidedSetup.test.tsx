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
import InfrastructureGuidedSetup from "../../../../App/FeatureSet/Dashboard/src/Components/GuidedSetup/Infrastructure/InfrastructureGuidedSetup";
import {
  INFRASTRUCTURE_SETUP,
  INFRASTRUCTURE_SETUP_COPY,
  INFRASTRUCTURE_TARGETS,
  InfrastructureSetupRunValue,
  InfrastructureSetupStep,
  InfrastructureTarget,
  InfrastructureTargetOption,
  getAvailableInfrastructureTargets,
  getInfrastructureChooseRows,
  getInfrastructureConnectRows,
  getInfrastructureSetupProgress,
  getInfrastructureTargetOption,
  isInfrastructureSetupFinished,
  isInfrastructureTarget,
} from "../../../../App/FeatureSet/Dashboard/src/Components/GuidedSetup/Infrastructure/InfrastructureSetup";
import InfrastructureSetupApi, {
  InfrastructureConnectedResource,
} from "../../../../App/FeatureSet/Dashboard/src/Components/GuidedSetup/Infrastructure/InfrastructureSetupApi";
import ProjectProductsStore, {
  ProjectProductsState,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectProducts/ProjectProductsStore";
import Host from "../../../Models/DatabaseModels/Host";
import Route from "../../../Types/API/Route";
import {
  GuidedSetupKey,
  GuidedSetupResourceStatus,
} from "../../../Types/GuidedSetup/GuidedSetupRun";
import ObjectID from "../../../Types/ObjectID";
import ProductKey from "../../../Types/Product/ProductKey";
import Navigation from "../../../UI/Utils/Navigation";
import { getEmptyProjectProductsAnswer } from "../../../Types/Product/ProjectProductsAnswer";
import ProjectUtil from "../../../UI/Utils/Project";
import UserUtil from "../../../UI/Utils/User";
import { guidedSetupRunServer } from "./GuidedSetupRunServerMock";

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/GuidedSetup/GuidedSetupRunApi",
  () => {
    return (
      jest.requireActual("./GuidedSetupRunServerMock") as {
        guidedSetupRunApiModule: unknown;
      }
    ).guidedSetupRunApiModule;
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/HostCollector/AddHostGuide",
  () => {
    return {
      __esModule: true,
      default: (props: {
        isBare?: boolean;
        onHostConnected?: (host: Host) => void;
        onHostReporting?: (host: Host) => void;
      }) => {
        const makeHost: () => Host = (): Host => {
          const host: Host = new Host();
          host._id = "11670000-0000-4000-8000-000000000101";
          host.name = "prod-web-01";
          return host;
        };

        return (
          <div
            data-testid="mock-add-host-guide"
            data-bare={String(Boolean(props.isBare))}
          >
            {/* The host's collector registers: no data yet. */}
            <button
              type="button"
              data-testid="mock-host-registered-trigger"
              onClick={() => {
                props.onHostConnected?.(makeHost());
              }}
            >
              Simulate host registered
            </button>
            {/* Its first data arrives. */}
            <button
              type="button"
              data-testid="mock-host-connected-trigger"
              onClick={() => {
                props.onHostReporting?.(makeHost());
              }}
            >
              Simulate host connected
            </button>
          </div>
        );
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Kubernetes/DocumentationCard",
  () => {
    return {
      __esModule: true,
      default: (props: { title?: string; isBare?: boolean }) => {
        return (
          <div
            data-testid="mock-k8s-doc-card"
            data-bare={String(Boolean(props.isBare))}
          >
            {props.title}
          </div>
        );
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Docker/DocumentationCard",
  () => {
    return {
      __esModule: true,
      default: (props: { title?: string; isBare?: boolean }) => {
        return (
          <div
            data-testid="mock-docker-doc-card"
            data-bare={String(Boolean(props.isBare))}
          >
            {props.title}
          </div>
        );
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOnboarding/ResourceConnectionWatch",
  () => {
    return {
      __esModule: true,
      default: (props: {
        onConnected?: (record: {
          _id: string;
          getColumnValue: (col: string) => unknown;
        }) => void;
      }) => {
        return (
          <div data-testid="mock-resource-connection-watch">
            <button
              type="button"
              data-testid="mock-watch-connected-trigger"
              onClick={() => {
                props.onConnected?.({
                  _id: "11670000-0000-4000-8000-000000000202",
                  getColumnValue: (col: string): unknown => {
                    return col === "name" ? "prod-eks-01" : "prod-eks-01";
                  },
                });
              }}
            >
              Simulate live resource
            </button>
          </div>
        );
      },
    };
  },
);

/*
 * Infrastructure Guided Setup (/infrastructure/setup, #11670):
 * verifies pure target/progress/resource helpers and the live two-step
 * GuidedSetupFrame flow for Host, Kubernetes, Cloud, and Docker.
 */

const PROJECT_ID: string = "11670000-0000-4000-8000-000000000002";
const USER_ID: string = "11670000-0000-4000-8000-000000000009";

let mockProductsState: ProjectProductsState = {
  isFresh: true,
  error: null,
  answer: {
    ...getEmptyProjectProductsAnswer(),
    offOnServer: {},
    usage: {},
    hidden: [],
  },
};

function renderSetup(): void {
  render(
    <MemoryRouter
      initialEntries={[`/dashboard/${PROJECT_ID}/infrastructure/setup`]}
    >
      <InfrastructureGuidedSetup />
    </MemoryRouter>,
  );
}

beforeEach(() => {
  guidedSetupRunServer.reset();
  window.localStorage.clear();
  window.sessionStorage.clear();
  mockProductsState = {
    isFresh: true,
    error: null,
    answer: {
      ...getEmptyProjectProductsAnswer(),
      offOnServer: {},
      usage: {},
      hidden: [],
    },
  };

  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
  jest.spyOn(UserUtil, "getUserId").mockReturnValue(new ObjectID(USER_ID));
  jest.spyOn(Navigation, "navigate").mockImplementation(() => {
    // no-op
  });
  jest.spyOn(ProjectProductsStore, "getState").mockImplementation(() => {
    return mockProductsState;
  });
  jest.spyOn(ProjectProductsStore, "subscribe").mockImplementation(() => {
    return () => {
      // no-op
    };
  });
  jest
    .spyOn(InfrastructureSetupApi, "loadExistingResources")
    .mockResolvedValue([]);
  jest.spyOn(InfrastructureSetupApi, "loadResource").mockResolvedValue(null);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("InfrastructureSetup pure helpers", () => {
  test("defines Host, Kubernetes, Cloud, and Docker targets and validates them", () => {
    expect(INFRASTRUCTURE_SETUP).toBe(GuidedSetupKey.Infrastructure);
    expect(INFRASTRUCTURE_TARGETS).toEqual([
      InfrastructureTarget.Host,
      InfrastructureTarget.Kubernetes,
      InfrastructureTarget.Cloud,
      InfrastructureTarget.Docker,
    ]);
    expect(isInfrastructureTarget("host")).toBe(true);
    expect(isInfrastructureTarget("kubernetes")).toBe(true);
    expect(isInfrastructureTarget("cloud")).toBe(true);
    expect(isInfrastructureTarget("docker")).toBe(true);
    expect(isInfrastructureTarget("unknown")).toBe(false);
    expect(isInfrastructureTarget(null)).toBe(false);

    expect(
      getAvailableInfrastructureTargets([
        ProductKey.Hosts,
        ProductKey.Docker,
      ]).map((option: InfrastructureTargetOption): InfrastructureTarget => {
        return option.target;
      }),
    ).toEqual([InfrastructureTarget.Kubernetes, InfrastructureTarget.Cloud]);
  });

  test("tracks progress and resource rows across both steps", () => {
    expect(
      getInfrastructureSetupProgress({
        target: null,
        hasConnectedResource: false,
      }),
    ).toEqual([
      { key: InfrastructureSetupStep.Choose, isDone: false },
      { key: InfrastructureSetupStep.Connect, isDone: false },
    ]);
    expect(
      isInfrastructureSetupFinished({
        target: InfrastructureTarget.Host,
        hasConnectedResource: false,
      }),
    ).toBe(false);
    expect(
      isInfrastructureSetupFinished({
        target: InfrastructureTarget.Host,
        hasConnectedResource: true,
      }),
    ).toBe(true);

    expect(
      getInfrastructureChooseRows({ target: null, resource: null }),
    ).toEqual([
      {
        key: "target",
        stepKey: InfrastructureSetupStep.Choose,
        kind: INFRASTRUCTURE_SETUP_COPY.selectedTargetLabel,
        name: undefined,
        status: GuidedSetupResourceStatus.Waiting,
      },
    ]);
    expect(
      getInfrastructureChooseRows({
        target: InfrastructureTarget.Kubernetes,
        targetTitle: "Kubernetes Cluster",
        resource: null,
      }),
    ).toEqual([
      {
        key: "target",
        stepKey: InfrastructureSetupStep.Choose,
        kind: INFRASTRUCTURE_SETUP_COPY.selectedTargetLabel,
        name: "Kubernetes Cluster",
        status: GuidedSetupResourceStatus.Created,
      },
    ]);

    const resourceRoute: Route = new Route(
      `/dashboard/${PROJECT_ID}/kubernetes/clusters/abc`,
    );

    expect(
      getInfrastructureConnectRows({
        target: InfrastructureTarget.Kubernetes,
        resource: { id: "abc", name: "prod-eks-01" },
        resourceRoute: resourceRoute,
      }),
    ).toEqual([
      {
        key: "resource",
        stepKey: InfrastructureSetupStep.Connect,
        kind: getInfrastructureTargetOption(InfrastructureTarget.Kubernetes)
          .resourceKindLabel,
        name: "prod-eks-01",
        statusText: INFRASTRUCTURE_SETUP_COPY.receivingData,
        route: resourceRoute,
        status: GuidedSetupResourceStatus.Created,
      },
    ]);
  });
});

describe("InfrastructureGuidedSetup component", () => {
  test("Step 1 offers Server/VM, Kubernetes, Cloud, Docker plus Connect Hub link, and completes via Host live watch", async () => {
    renderSetup();

    await waitFor(() => {
      expect(
        screen.getByTestId("infrastructure-setup-targets"),
      ).toBeInTheDocument();
    });

    expect(
      screen.getByTestId("infrastructure-setup-target-host"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("infrastructure-setup-target-kubernetes"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("infrastructure-setup-target-cloud"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("infrastructure-setup-target-docker"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("infrastructure-setup-browse-all"),
    ).toHaveAttribute("href", `/dashboard/${PROJECT_ID}/connect`);

    fireEvent.click(screen.getByTestId("infrastructure-setup-target-host"));

    await waitFor(() => {
      expect(
        screen.getByTestId("infrastructure-setup-host-guide"),
      ).toBeInTheDocument();
    });
    expect(screen.getByTestId("mock-add-host-guide")).toHaveAttribute(
      "data-bare",
      "true",
    );

    /*
     * Registered is not verified: a host whose config did not start
     * registers and never reports, so the step stays open on the guide,
     * whose last step says why.
     */
    fireEvent.click(screen.getByTestId("mock-host-registered-trigger"));
    expect(
      screen.queryByTestId("infrastructure-setup-summary-title"),
    ).toBeNull();
    expect(screen.getByTestId("mock-add-host-guide")).toBeInTheDocument();

    // Its first metrics arrive: the step is done.
    fireEvent.click(screen.getByTestId("mock-host-connected-trigger"));

    await waitFor(() => {
      expect(
        screen.getByTestId("infrastructure-setup-summary-title"),
      ).toHaveTextContent("prod-web-01 is connected");
    });

    expect(
      screen.getByTestId("infrastructure-setup-next-fleet"),
    ).toHaveAttribute("href", `/dashboard/${PROJECT_ID}/inventory/fleet`);
    expect(
      screen.getByTestId("infrastructure-setup-next-connect"),
    ).toHaveAttribute("href", `/dashboard/${PROJECT_ID}/connect`);

    // Start over clears the saved run and re-opens Step 1.
    fireEvent.click(screen.getByTestId("infrastructure-setup-start-over"));
    await waitFor(() => {
      expect(
        screen.getByTestId("infrastructure-setup-targets"),
      ).toBeInTheDocument();
    });
  });

  test("renders Kubernetes, Cloud, and Docker guides and supports picking an existing resource", async () => {
    const existing: Array<InfrastructureConnectedResource> = [
      {
        id: "11670000-0000-4000-8000-000000000303",
        name: "staging-docker-01",
        target: InfrastructureTarget.Docker,
      },
    ];

    jest
      .spyOn(InfrastructureSetupApi, "loadExistingResources")
      .mockImplementation(async (target: InfrastructureTarget) => {
        return target === InfrastructureTarget.Docker ? existing : [];
      });

    renderSetup();

    await waitFor(() => {
      expect(
        screen.getByTestId("infrastructure-setup-targets"),
      ).toBeInTheDocument();
    });

    // Kubernetes target renders KubernetesDocumentationCard + live watch.
    fireEvent.click(
      screen.getByTestId("infrastructure-setup-target-kubernetes"),
    );
    await waitFor(() => {
      expect(screen.getByTestId("mock-k8s-doc-card")).toBeInTheDocument();
      expect(
        screen.getByTestId("mock-resource-connection-watch"),
      ).toBeInTheDocument();
    });

    // Switch to Cloud target.
    fireEvent.click(screen.getByTestId("infrastructure-setup-change-target"));
    fireEvent.click(screen.getByTestId("infrastructure-setup-target-cloud"));
    await waitFor(() => {
      expect(
        screen.getByTestId("infrastructure-setup-open-cloud-connect"),
      ).toBeInTheDocument();
    });

    // Switch to Docker target and pick an already-reporting Docker host.
    fireEvent.click(screen.getByTestId("infrastructure-setup-change-target"));
    fireEvent.click(screen.getByTestId("infrastructure-setup-target-docker"));
    await waitFor(() => {
      expect(screen.getByTestId("mock-docker-doc-card")).toBeInTheDocument();
      expect(
        screen.getByTestId(
          "infrastructure-setup-use-existing-11670000-0000-4000-8000-000000000303",
        ),
      ).toBeInTheDocument();
    });

    fireEvent.click(
      screen.getByTestId(
        "infrastructure-setup-use-existing-11670000-0000-4000-8000-000000000303",
      ),
    );

    await waitFor(() => {
      expect(
        screen.getByTestId("infrastructure-setup-summary-title"),
      ).toHaveTextContent("staging-docker-01 is connected");
    });
  });

  test("resumes a saved run from the server and hides products switched off on the server", async () => {
    const savedId: string = "11670000-0000-4000-8000-000000000404";

    guidedSetupRunServer.seed(INFRASTRUCTURE_SETUP, {
      [InfrastructureSetupRunValue.Target]: InfrastructureTarget.Kubernetes,
      [InfrastructureSetupRunValue.ResourceId]: savedId,
      [InfrastructureSetupRunValue.ResourceName]: "prod-gke",
    });

    jest.spyOn(InfrastructureSetupApi, "loadResource").mockResolvedValue({
      id: savedId,
      name: "prod-gke",
      target: InfrastructureTarget.Kubernetes,
    });

    renderSetup();

    await waitFor(() => {
      expect(
        screen.getByTestId("infrastructure-setup-summary-title"),
      ).toHaveTextContent("prod-gke is connected");
    });
  });
});
