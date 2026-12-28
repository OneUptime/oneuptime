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
  within,
} from "@testing-library/react";
import React, { ReactElement, Suspense, useState } from "react";
import { MemoryRouter } from "react-router-dom";
import MonitorStepForm from "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/MonitorStep";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";

/*
 * A MONITOR'S STEP DOWNLOADS THE FORM OF ITS TYPE WHEN IT DRAWS IT (#12633).
 *
 * MonitorStep imported all 27 types' forms, so a monitor's Criteria page,
 * Create, Monitor templates and a template's page downloaded every one to
 * draw one. The infrastructure monitors' forms, which bring their setup
 * guides and every type's alert templates, and the Metrics form are each
 * loaded the first time a step of their type is drawn now
 * (LazyMonitorStepForms; App/Tests/Dashboard/MonitorStepFormsLoadedWhenDrawn
 * names which, and why the others stay in the page).
 *
 * The real MonitorStep, with each form in its place: the ones loaded when
 * drawn count each time their module is loaded, and say they are there
 * with the props they were drawn with. The criteria, the test button and
 * the live previews need not load, as in MonitorStepCardsAsSections.
 */

/*
 * How many times each form loaded when drawn has been loaded, by its type.
 * A form MonitorStep imported itself would be loaded with it, before this
 * line runs: this file would then fail to run, "Cannot access 'mockLoaded'
 * before initialization".
 */
const mockLoaded: Record<string, number> = {};

// A form loaded when drawn, standing in for the real one: counted as its module loads.
function mockLoadedForm(type: string): unknown {
  mockLoaded[type] = (mockLoaded[type] || 0) + 1;

  const ReactInFactory: typeof React = jest.requireActual(
    "react",
  ) as typeof React;

  return {
    __esModule: true,
    default: (props: { monitorName?: string | undefined }): ReactElement => {
      return ReactInFactory.createElement(
        "div",
        { "data-testid": `${type}-form` },
        `${type} form for ${props.monitorName || "no name"}`,
      );
    },
  };
}

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/KubernetesMonitor/KubernetesMonitorStepForm",
  () => {
    return mockLoadedForm("Kubernetes");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/DockerMonitor/DockerMonitorStepForm",
  () => {
    return mockLoadedForm("Docker");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/HostMonitor/HostMonitorStepForm",
  () => {
    return mockLoadedForm("Host");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/PodmanMonitor/PodmanMonitorStepForm",
  () => {
    return mockLoadedForm("Podman");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/ProxmoxMonitor/ProxmoxMonitorStepForm",
  () => {
    return mockLoadedForm("Proxmox");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/OpenStackMonitor/OpenStackMonitorStepForm",
  () => {
    return mockLoadedForm("OpenStack");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/VMwareMonitor/VMwareMonitorStepForm",
  () => {
    return mockLoadedForm("VMware");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/XcpNgMonitor/XcpNgMonitorStepForm",
  () => {
    return mockLoadedForm("XcpNg");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/IoTMonitor/IoTMonitorStepForm",
  () => {
    return mockLoadedForm("IoT");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/DockerSwarmMonitor/DockerSwarmMonitorStepForm",
  () => {
    return mockLoadedForm("DockerSwarm");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/CephMonitor/CephMonitorStepForm",
  () => {
    return mockLoadedForm("Ceph");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/StorageArrayMonitor/StorageArrayMonitorStepForm",
  () => {
    return mockLoadedForm("StorageArray");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/NetworkDeviceMonitor/NetworkDeviceMonitorStepForm",
  () => {
    return mockLoadedForm("NetworkDevice");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/MetricMonitor/MetricMonitorStepForm",
  () => {
    return mockLoadedForm("Metric");
  },
);

/*
 * The forms in the page are loaded with MonitorStep, before this file's
 * own lines run: each says it is there, and counts nothing.
 */
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/SqlMonitor/SqlMonitorStepForm",
  () => {
    const ReactInFactory: typeof React = jest.requireActual(
      "react",
    ) as typeof React;

    return {
      __esModule: true,
      default: (): ReactElement => {
        return ReactInFactory.createElement("div", {
          "data-testid": "Sql-form",
        });
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/LogMonitor/LogMonitorStepFrom",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/SecurityEventsMonitor/SecurityEventsMonitorStepForm",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/TraceMonitor/TraceMonitorStepForm",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/LlmMonitor/LlmMonitorStepForm",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/ExceptionMonitor/ExceptionMonitorStepForm",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/ProfileMonitor/ProfileMonitorStepForm",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/DnsMonitor/DnsMonitorStepForm",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/DatabaseMonitor/DatabaseMonitorStepForm",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/DomainMonitor/DomainMonitorStepForm",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/DnssecMonitor/DnssecMonitorStepForm",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/ExternalStatusPageMonitor/ExternalStatusPageMonitorStepForm",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/ProbeStatusMonitor/ProbeStatusMonitorStepForm",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/MonitorCriteria",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/MonitorTest",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorSteps/MonitorCriteria",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorSteps/MonitorStepMetricPreview",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);
jest.mock("../../../UI/Components/CodeEditor/CodeEditor", () => {
  return {
    __esModule: true,
    default: () => {
      return null;
    },
  };
});

function step(monitorType: MonitorType): ReactElement {
  return (
    <MonitorStepForm
      value={new MonitorStep()}
      monitorType={monitorType}
      monitorName="Checkout API"
      onChange={() => {}}
      monitorStatusDropdownOptions={[]}
      incidentSeverityDropdownOptions={[]}
      alertSeverityDropdownOptions={[]}
      userDropdownOptions={[]}
      allMonitorSteps={new MonitorSteps()}
      probes={[]}
    />
  );
}

function editor(monitorType: MonitorType): ReactElement {
  return <MemoryRouter>{step(monitorType)}</MemoryRouter>;
}

// The card MonitorStep draws a type's form in, by its title.
function cardTitled(title: string): HTMLElement {
  return screen.getByText(title).closest("[data-testid='card']") as HTMLElement;
}

// What has been loaded since a test began.
function loadedSince(before: Record<string, number>): Record<string, number> {
  const since: Record<string, number> = {};

  for (const [type, count] of Object.entries(mockLoaded)) {
    if (count !== (before[type] || 0)) {
      since[type] = count - (before[type] || 0);
    }
  }

  return since;
}

beforeEach(() => {
  jest.spyOn(ModelAPI, "getList").mockResolvedValue({
    data: [],
    count: 0,
    skip: 0,
    limit: 50,
  } as never);
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID("99999999-9999-4999-8999-999999999999"));
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

/*
 * Each case draws types no case before it drew: a form, once loaded, is
 * there at once for the rest of the file, as for the rest of a visit.
 */
describe("a monitor's step, of a type whose form is loaded when drawn", () => {
  test("draws its card at once, the fields' skeleton in it, then the form; no other type's form is downloaded", async () => {
    const before: Record<string, number> = { ...mockLoaded };

    render(editor(MonitorType.Kubernetes));

    const card: HTMLElement = cardTitled("Kubernetes Monitor Configuration");

    expect(
      within(card).getByRole("status", { name: "Loading" }),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("Kubernetes-form")).not.toBeInTheDocument();

    // Drawn with the props MonitorStep draws it with.
    expect(await screen.findByTestId("Kubernetes-form")).toHaveTextContent(
      "Kubernetes form for Checkout API",
    );
    expect(within(card).getByTestId("Kubernetes-form")).toBeInTheDocument();
    expect(
      within(card).queryByRole("status", { name: "Loading" }),
    ).not.toBeInTheDocument();
    expect(loadedSince(before)).toEqual({ Kubernetes: 1 });
  });

  test("changing the type downloads the new type's form, once; one downloaded before is there at once", async () => {
    const before: Record<string, number> = { ...mockLoaded };
    const view: ReturnType<typeof render> = render(editor(MonitorType.Docker));

    await screen.findByTestId("Docker-form");

    view.rerender(editor(MonitorType.Podman));

    expect(
      within(cardTitled("Podman Monitor Configuration")).getByRole("status", {
        name: "Loading",
      }),
    ).toBeInTheDocument();
    await screen.findByTestId("Podman-form");

    view.rerender(editor(MonitorType.Docker));

    // Loaded already: no skeleton, and not downloaded again.
    expect(screen.getByTestId("Docker-form")).toBeInTheDocument();
    expect(loadedSince(before)).toEqual({ Docker: 1, Podman: 1 });
  });

  test("while it downloads, the rest of the form stays as it is: nothing above the step waits for it, and what was typed is kept", async () => {
    const Create: () => ReactElement = (): ReactElement => {
      const [monitorType, setMonitorType] = useState<MonitorType>(
        MonitorType.SQLQuery,
      );

      return (
        <MemoryRouter>
          <Suspense fallback={<p data-testid="page-waits">Loading page</p>}>
            <input aria-label="Monitor name" />
            <button
              type="button"
              onClick={() => {
                setMonitorType(MonitorType.Ceph);
              }}
            >
              Ceph
            </button>
            {step(monitorType)}
          </Suspense>
        </MemoryRouter>
      );
    };

    render(<Create />);

    const name: HTMLInputElement = screen.getByLabelText(
      "Monitor name",
    ) as HTMLInputElement;

    fireEvent.change(name, { target: { value: "Checkout API" } });
    fireEvent.click(screen.getByRole("button", { name: "Ceph" }));

    // The Ceph card is there, its fields' skeleton in it, and the page around it as it was.
    expect(
      within(cardTitled("Ceph Monitor Configuration")).getByRole("status", {
        name: "Loading",
      }),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("page-waits")).not.toBeInTheDocument();
    expect(name).toBeVisible();
    expect(name.value).toBe("Checkout API");

    await screen.findByTestId("Ceph-form");

    expect(screen.queryByTestId("page-waits")).not.toBeInTheDocument();
    expect(screen.getByLabelText("Monitor name")).toBe(name);
    expect(name.value).toBe("Checkout API");
  });
});

describe("a monitor's step, of a type whose form is in the page", () => {
  test("draws the form at once, with no skeleton", () => {
    render(editor(MonitorType.SQLQuery));

    const card: HTMLElement = cardTitled("SQL Query Monitor Configuration");

    expect(within(card).getByTestId("Sql-form")).toBeInTheDocument();
    expect(
      within(card).queryByRole("status", { name: "Loading" }),
    ).not.toBeInTheDocument();
  });
});
