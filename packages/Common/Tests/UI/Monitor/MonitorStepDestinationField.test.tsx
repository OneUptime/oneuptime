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
import React, { ReactElement, useState } from "react";
import { MemoryRouter } from "react-router-dom";
import MonitorStepForm from "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/MonitorStep";
import {
  getMonitorDestinationFieldCopy,
  REQUIRE_LDAP_ANSWER_COPY,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/Form/Monitor/MonitorDestinationFieldCopy";
import Hostname from "../../../Types/API/Hostname";
import URL from "../../../Types/API/URL";
import IP from "../../../Types/IP/IP";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import Port from "../../../Types/Port";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";

/*
 * The address field a new probe check's criteria step opens on, as the real
 * MonitorStep form draws it: a name, one line of help with an example, and
 * the example inside the empty box (MonitorDestinationFieldCopy). The help
 * used to ask "Whats the URL of the website you want to monitor?", a Port
 * monitor's said it would ping the host, and an SSL Certificate monitor's
 * field was a bare "URL" with no help at all.
 *
 * The same mocks as MonitorStepRetrySettings.test.tsx: the criteria, the test
 * button and the other monitor types' editors need not load.
 */

/*
 * Keep the real form, inputs and details renderer; unrelated criteria and
 * live previews do not need to fetch or render to exercise retry editing.
 */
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

/*
 * These type-specific editors are never rendered by the probe monitor types
 * below. Avoid loading their telemetry explorers and code editor in this suite.
 */
jest.mock("../../../UI/Components/CodeEditor/CodeEditor", () => {
  return {
    __esModule: true,
    default: () => {
      return null;
    },
  };
});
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
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/MetricMonitor/MetricMonitorStepForm",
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
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/KubernetesMonitor/KubernetesMonitorStepForm",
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
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/DockerMonitor/DockerMonitorStepForm",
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
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/HostMonitor/HostMonitorStepForm",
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
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/PodmanMonitor/PodmanMonitorStepForm",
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
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/ProxmoxMonitor/ProxmoxMonitorStepForm",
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
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/OpenStackMonitor/OpenStackMonitorStepForm",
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
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/VMwareMonitor/VMwareMonitorStepForm",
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
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/XcpNgMonitor/XcpNgMonitorStepForm",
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
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/IoTMonitor/IoTMonitorStepForm",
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
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/DockerSwarmMonitor/DockerSwarmMonitorStepForm",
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
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/CephMonitor/CephMonitorStepForm",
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
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/NetworkDeviceMonitor/NetworkDeviceMonitorStepForm",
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
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/SqlMonitor/SqlMonitorStepForm",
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
const DESTINATION_TYPES: Array<MonitorType> = [
  MonitorType.Website,
  MonitorType.API,
  MonitorType.SSLCertificate,
  MonitorType.Ping,
  MonitorType.IP,
  MonitorType.Port,
];

interface EditorOptions {
  value?: MonitorStep;
  isAddressAskedFirst?: boolean;
  onChange?: (step: MonitorStep) => void;
}

function editor(
  monitorType: MonitorType,
  options: EditorOptions = {},
): ReactElement {
  return (
    <MemoryRouter>
      <MonitorStepForm
        value={options.value || new MonitorStep()}
        monitorType={monitorType}
        isAddressAskedFirst={options.isAddressAskedFirst}
        onChange={options.onChange}
        monitorStatusDropdownOptions={[]}
        incidentSeverityDropdownOptions={[]}
        alertSeverityDropdownOptions={[]}
        userDropdownOptions={[]}
        allMonitorSteps={new MonitorSteps()}
        probes={[]}
      />
    </MemoryRouter>
  );
}

function stepWith(data: {
  destination: URL | IP | Hostname;
  port?: Port;
}): MonitorStep {
  const step: MonitorStep = new MonitorStep();
  step.setMonitorDestination(data.destination);

  if (data.port) {
    step.setPort(data.port);
  }

  return step;
}

/*
 * The form as the page around it holds it: what it hands on is what it is
 * drawn from next. Returns how the step stands.
 */
function drawAndEdit(
  monitorType: MonitorType,
  options: EditorOptions & { value: MonitorStep },
): () => MonitorStep {
  let current: MonitorStep = options.value;

  const Page: () => ReactElement = (): ReactElement => {
    const [step, setStep] = useState<MonitorStep>(options.value);

    current = step;

    return editor(monitorType, { ...options, value: step, onChange: setStep });
  };

  render(<Page />);

  return (): MonitorStep => {
    return current;
  };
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

describe("the address field of a new probe check", () => {
  test.each(DESTINATION_TYPES)(
    "%s: named, with one line of help and the example in the empty box",
    async (monitorType: MonitorType) => {
      const copy: ReturnType<typeof getMonitorDestinationFieldCopy> =
        getMonitorDestinationFieldCopy(monitorType);

      render(editor(monitorType));

      const label: HTMLElement = await screen.findByText(copy!.title, {
        selector: "label, label *, span, p, div",
      });

      expect(label).toBeInTheDocument();
      expect(screen.getByText(copy!.description)).toBeInTheDocument();

      const input: HTMLElement = await waitFor((): HTMLElement => {
        return screen.getByPlaceholderText(copy!.placeholder);
      });

      expect(input).toHaveValue("");
      expect(screen.queryByText(/whats/i)).not.toBeInTheDocument();
    },
  );

  test("a Port monitor's port field says what to type, with 443 in the box", async () => {
    render(editor(MonitorType.Port));

    expect(
      await screen.findByText("The TCP or UDP port to check, like 443."),
    ).toBeInTheDocument();
    expect(screen.getByPlaceholderText("443")).toBeInTheDocument();
    expect(
      screen.queryByText(/ping/i, { selector: "p" }),
    ).not.toBeInTheDocument();
  });

  test("an SSL Certificate monitor's field is a Website URL with help, no bare URL", async () => {
    render(editor(MonitorType.SSLCertificate));

    expect(await screen.findByText("Website URL")).toBeInTheDocument();
    expect(
      screen.getByText(
        "The site whose certificate to check, like https://example.com.",
      ),
    ).toBeInTheDocument();
  });

  test("the criteria card says what criteria are, and how they are checked", async () => {
    render(editor(MonitorType.Website));

    expect(
      await screen.findByText(
        "When this monitor changes status, declares an incident or creates an alert. They are checked from top to bottom, and the first one that matches decides.",
      ),
    ).toBeInTheDocument();
    expect(
      screen.queryByText(
        "Add Monitoring Criteria for this monitor. Monitor different properties.",
      ),
    ).not.toBeInTheDocument();
  });

  /*
   * The box used to have no name: its label was drawn beside it but pointed
   * at nothing, so a screen reader read "edit text", and the journey budgets
   * (packages/E2E/Journeys) could not find "Website URL" by its label.
   */
  test.each(DESTINATION_TYPES)(
    "%s: the box is named by its label and described by its help",
    async (monitorType: MonitorType) => {
      const copy: ReturnType<typeof getMonitorDestinationFieldCopy> =
        getMonitorDestinationFieldCopy(monitorType);

      render(editor(monitorType));

      const input: HTMLElement = await screen.findByLabelText(copy!.title, {
        exact: false,
      });

      expect(input).toBe(screen.getByPlaceholderText(copy!.placeholder));
      expect(input).toHaveAccessibleDescription(copy!.description);
    },
  );
});

/*
 * #7463: Create Monitor asks the address with the type, on What to Monitor.
 * Its Criteria step's Monitor Target then says what the step checks, and
 * keeps only the type's other settings: no second box for the address, and
 * no second Port box.
 */
describe("Monitor Target, when the address was asked with the type", () => {
  function target(): HTMLElement {
    return screen.getByTestId("monitor-target-address");
  }

  test.each([
    [
      MonitorType.Website,
      URL.fromString("https://example.com/shop"),
      "https://example.com/shop",
    ],
    [
      MonitorType.API,
      URL.fromString("https://api.example.com/health"),
      "https://api.example.com/health",
    ],
    // A bare host's URL, as it was typed: no slash before the full stop.
    [
      MonitorType.SSLCertificate,
      URL.fromString("https://example.com"),
      "https://example.com",
    ],
    [
      MonitorType.Ping,
      Hostname.fromString("router.example.com"),
      "router.example.com",
    ],
    [MonitorType.IP, IP.fromString("192.168.1.1"), "192.168.1.1"],
    [
      MonitorType.NTP,
      Hostname.fromString("time.example.com"),
      "time.example.com",
    ],
  ] as Array<[MonitorType, URL | IP | Hostname, string]>)(
    "%s says what it checks, and asks no address again",
    async (
      monitorType: MonitorType,
      destination: URL | IP | Hostname,
      shown: string,
    ) => {
      const copy: ReturnType<typeof getMonitorDestinationFieldCopy> =
        getMonitorDestinationFieldCopy(monitorType);

      render(
        editor(monitorType, {
          value: stepWith({ destination }),
          isAddressAskedFirst: true,
        }),
      );

      await screen.findByText("Monitor Target");

      expect(target()).toHaveTextContent(`Checks ${shown}.`, {
        normalizeWhitespace: true,
      });
      // An address reads left to right, on a right-to-left page too.
      expect(target().querySelector("[dir='ltr']")).toHaveTextContent(shown);
      expect(
        screen.queryByPlaceholderText(copy!.placeholder),
      ).not.toBeInTheDocument();
      expect(screen.queryByText(copy!.description)).not.toBeInTheDocument();
      // The fold under the address went with it, to What to Monitor.
      expect(
        screen.queryByText("Bypass caches on every check"),
      ).not.toBeInTheDocument();
    },
  );

  test("a Port monitor says its host and port, and asks neither again", async () => {
    render(
      editor(MonitorType.Port, {
        value: stepWith({
          destination: Hostname.fromString("db.example.com"),
          port: new Port(5432),
        }),
        isAddressAskedFirst: true,
      }),
    );

    await screen.findByText("Monitor Target");

    expect(target()).toHaveTextContent("Checks db.example.com:5432.");
    expect(screen.queryByPlaceholderText("443")).not.toBeInTheDocument();
    expect(
      screen.queryByText("The TCP or UDP port to check, like 443."),
    ).not.toBeInTheDocument();
  });

  test("an API keeps its request type, and More fields keep the rest", async () => {
    render(
      editor(MonitorType.API, {
        value: stepWith({
          destination: URL.fromString("https://api.example.com/health"),
        }),
        isAddressAskedFirst: true,
      }),
    );

    await screen.findByText("Monitor Target");

    expect(screen.getByText("API Request Type")).toBeInTheDocument();
    expect(
      screen.getAllByTestId("monitor-step-more-fields").length,
    ).toBeGreaterThan(0);
  });

  test("a saved monitor's Criteria page still asks the address in the box", async () => {
    render(
      editor(MonitorType.Website, {
        value: stepWith({ destination: URL.fromString("https://example.com") }),
      }),
    );

    expect(
      await screen.findByPlaceholderText("https://example.com"),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId("monitor-target-address"),
    ).not.toBeInTheDocument();
    expect(
      screen.getByText("Bypass caches on every check"),
    ).toBeInTheDocument();
  });
});

/*
 * A saved monitor's step holds the port its box shows. The box used to hand
 * on only what was a port and to keep silent of the rest: a monitor was saved
 * with the last port that stood there, 7000 for a typed 70000 and 5 for an
 * emptied box.
 */
describe("what is typed in a port's box", () => {
  async function portBox(monitorType: MonitorType): Promise<HTMLElement> {
    await screen.findByText("Monitor Target");

    if (monitorType === MonitorType.NTP) {
      fireEvent.click(screen.getByRole("button", { name: "More fields" }));
    }

    return screen.getByLabelText(/^Port/);
  }

  function type(box: HTMLElement, value: string): void {
    fireEvent.change(box, { target: { value } });
  }

  describe.each([
    [MonitorType.Port, "Enter a port from 1 to 65535."],
    [
      MonitorType.NTP,
      "Enter a port from 1 to 65535, or leave it empty for 123.",
    ],
  ])("%s", (monitorType: MonitorType, error: string) => {
    test.each([
      ["70000", undefined, true],
      ["0", undefined, true],
      ["-1", undefined, true],
      ["1.5", undefined, true],
      ["", undefined, false],
      ["1", 1, false],
      ["636", 636, false],
      ["65535", 65535, false],
    ])(
      "%s: the step holds the port %s, and the box says that it is none: %s",
      async (value: string, port: number | undefined, isRefused: boolean) => {
        const step: () => MonitorStep = drawAndEdit(monitorType, {
          value: stepWith({
            destination: Hostname.fromString("dc01.corp.example.com"),
            port: new Port(5432),
          }),
        });

        const box: HTMLElement = await portBox(monitorType);
        expect(box).toHaveValue(
          monitorType === MonitorType.NTP ? 5432 : "5432",
        );

        type(box, value);

        expect(step().data?.monitorDestinationPort?.toNumber()).toBe(port);

        if (isRefused) {
          expect(screen.getByText(error)).toBeInTheDocument();
        } else {
          expect(screen.queryByText(error)).not.toBeInTheDocument();
        }

        // The rest of the step stays as it was.
        expect(step().data?.monitorDestination?.toString()).toBe(
          "dc01.corp.example.com",
        );
      },
    );
  });

  test("key by key: the last port on the way to what is none is not kept", async () => {
    const step: () => MonitorStep = drawAndEdit(MonitorType.Port, {
      value: stepWith({
        destination: Hostname.fromString("dc01.corp.example.com"),
      }),
    });

    const box: HTMLElement = await portBox(MonitorType.Port);
    const held: Array<number | undefined> = [];

    for (const value of ["7", "70", "700", "7000", "70000", "7000", ""]) {
      type(box, value);
      expect(box).toHaveValue(value);
      held.push(step().data?.monitorDestinationPort?.toNumber());
    }

    // Saving a step without a port says that it is required (MonitorStep.test.ts).
    expect(held).toEqual([7, 70, 700, 7000, undefined, 7000, undefined]);
  });

  test("letters are no part of a port", async () => {
    const step: () => MonitorStep = drawAndEdit(MonitorType.Port, {
      value: stepWith({
        destination: Hostname.fromString("dc01.corp.example.com"),
        port: new Port(389),
      }),
    });

    const box: HTMLElement = await portBox(MonitorType.Port);

    type(box, "389/tcp");

    expect(step().data?.monitorDestinationPort).toBeUndefined();
    expect(box).toHaveValue("389/tcp");
    expect(box).toHaveAccessibleDescription(
      "The TCP or UDP port to check, like 443. Enter a port from 1 to 65535.",
    );
  });
});

/*
 * A directory server that hangs still accepts connections, so a Port monitor
 * of a directory's port can require an LDAP answer as well (#14359).
 */
describe("the LDAP answer that a Port monitor can require", () => {
  function directory(data: {
    port?: number | undefined;
    isRequired?: boolean | undefined;
  }): MonitorStep {
    const step: MonitorStep = stepWith({
      destination: Hostname.fromString("dc01.corp.example.com"),
    });

    if (data.port !== undefined) {
      step.setPort(new Port(data.port));
    }

    if (data.isRequired !== undefined) {
      step.setRequireLdapAnswer(data.isRequired);
    }

    return step;
  }

  function checkbox(): HTMLElement | null {
    return screen.queryByRole("checkbox", {
      name: REQUIRE_LDAP_ANSWER_COPY.title,
    });
  }

  describe.each([
    ["in the form's own boxes", false],
    ["with the type, on Create Monitor", true],
  ])("the address asked %s", (_where: string, isAddressAskedFirst: boolean) => {
    test.each([389, 636, 3268, 3269])(
      "port %s, a directory's: offered, turned off, and explained",
      async (port: number) => {
        drawAndEdit(MonitorType.Port, {
          value: directory({ port }),
          isAddressAskedFirst,
        });

        await screen.findByText("Monitor Target");

        expect(checkbox()).not.toBeChecked();
        expect(checkbox()).toHaveAccessibleDescription(
          REQUIRE_LDAP_ANSWER_COPY.description,
        );
      },
    );

    test.each([undefined, 38, 88, 443, 3389, 6360])(
      "port %s, not a directory's: not offered",
      async (port: number | undefined) => {
        drawAndEdit(MonitorType.Port, {
          value: directory({ port, isRequired: false }),
          isAddressAskedFirst,
        });

        await screen.findByText("Monitor Target");

        expect(checkbox()).not.toBeInTheDocument();
      },
    );

    test("a directory on a port of its own: offered while it is on, to turn it off", async () => {
      const step: () => MonitorStep = drawAndEdit(MonitorType.Port, {
        value: directory({ port: 10389, isRequired: true }),
        isAddressAskedFirst,
      });

      await screen.findByText("Monitor Target");

      expect(checkbox()).toBeChecked();

      fireEvent.click(checkbox()!);

      expect(step().data?.requireLdapAnswer).toBe(false);
      expect(checkbox()).not.toBeInTheDocument();
    });
  });

  test("a directory's port typed: offered, and the step keeps what is ticked", async () => {
    const step: () => MonitorStep = drawAndEdit(MonitorType.Port, {
      value: directory({}),
    });

    const box: HTMLElement = await screen.findByPlaceholderText("443");

    for (const [value, isOffered] of [
      ["3", false],
      ["38", false],
      ["389", true],
    ] as Array<[string, boolean]>) {
      fireEvent.change(box, { target: { value } });
      expect([value, Boolean(checkbox())]).toEqual([value, isOffered]);
    }

    // Offered is not on: a port alone changes nothing of the check.
    expect(step().data?.requireLdapAnswer).toBeUndefined();

    fireEvent.click(checkbox()!);

    expect(checkbox()).toBeChecked();
    expect(step().data).toMatchObject({ requireLdapAnswer: true });
    expect(step().data?.monitorDestinationPort?.toNumber()).toBe(389);

    fireEvent.click(checkbox()!);

    expect(checkbox()).not.toBeChecked();
    expect(step().data?.requireLdapAnswer).toBe(false);
  });

  test("another port typed once it is on: it stays on, and shown", async () => {
    const step: () => MonitorStep = drawAndEdit(MonitorType.Port, {
      value: directory({ port: 636, isRequired: true }),
    });

    const box: HTMLElement = await screen.findByPlaceholderText("443");

    for (const value of ["63", "", "10636", "1063699"]) {
      fireEvent.change(box, { target: { value } });
      expect([value, step().data?.requireLdapAnswer]).toEqual([value, true]);
      expect(checkbox()).toBeChecked();
    }
  });

  test.each([
    MonitorType.Ping,
    MonitorType.IP,
    MonitorType.NTP,
    MonitorType.SSLCertificate,
    MonitorType.Website,
  ])("%s: never offered", async (monitorType: MonitorType) => {
    drawAndEdit(monitorType, {
      value: directory({ port: 389, isRequired: true }),
    });

    await screen.findByText("Monitor Target");

    expect(checkbox()).not.toBeInTheDocument();
  });
});
