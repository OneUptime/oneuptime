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
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import {
  advance,
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";

/*
 * A cloud a probe collects, on its pages: the Data Collection card on its Overview (collecting,
 * checking, partly collecting or not collecting: why, which services went without, and "Trust
 * this certificate" where that is the fix), and the one on its Settings page (how it is
 * connected, what it reads beyond the defaults, and the switch between a probe and the OpenStack
 * agent). While it checks, the Overview's card asks again every ten seconds only while its tab is
 * shown (#12692).
 *
 * Only the network and the signed-in user's permissions are stubbed: the permission gate is the
 * real one.
 */

const getItemMock: MockFunction = getJestMockFunction();
const updateByIdMock: MockFunction = getJestMockFunction();
const createMock: MockFunction = getJestMockFunction();
const getAllProbesMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
      updateById: (...args: Array<unknown>): unknown => {
        return updateByIdMock(...args);
      },
      create: (...args: Array<unknown>): unknown => {
        return createMock(...args);
      },
      getList: async (): Promise<{
        data: Array<unknown>;
        count: number;
        skip: number;
        limit: number;
      }> => {
        return { data: [], count: 0, skip: 0, limit: 0 };
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

jest.mock("../../../../App/FeatureSet/Dashboard/src/Utils/Probe", () => {
  return {
    __esModule: true,
    default: {
      getAllProbes: (...args: Array<unknown>): unknown => {
        return getAllProbesMock(...args);
      },
    },
  };
});

let permissionsForTest: Array<string> = [];

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return permissionsForTest;
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return false;
      },
      getUserId: (): null => {
        return null;
      },
    },
  };
});

import OpenStackCollectionStatusCard from "../../../../App/FeatureSet/Dashboard/src/Components/OpenStack/OpenStackCollectionStatusCard";
import OpenStackDataCollectionCard from "../../../../App/FeatureSet/Dashboard/src/Components/OpenStack/OpenStackDataCollectionCard";
import { OPENSTACK_STATUS_POLL_INTERVAL_IN_MS } from "../../../../App/FeatureSet/Dashboard/src/Components/OpenStack/OpenStackProbeCollectionView";
import OpenStackCloud from "../../../Models/DatabaseModels/OpenStackCloud";
import OpenStackCloudConnectionTest from "../../../Models/DatabaseModels/OpenStackCloudConnectionTest";
import Probe from "../../../Models/DatabaseModels/Probe";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import OpenStackCollectionErrorCode, {
  OpenStackCollectionErrorAdvice,
  OpenStackCollectionErrorUtil,
} from "../../../Types/OpenStack/OpenStackCollectionError";
import OpenStackCollectionMethod from "../../../Types/OpenStack/OpenStackCollectionMethod";
import OpenStackCollectionStatus from "../../../Types/OpenStack/OpenStackCollectionStatus";
import OpenStackConnectionTestStatus from "../../../Types/OpenStack/OpenStackConnectionTestStatus";
import { OpenStackCollectionSummary } from "../../../Types/OpenStack/OpenStackProbeCollection";
import { OpenStackServiceType } from "../../../Types/OpenStack/OpenStackResourceKind";
import Permission from "../../../Types/Permission";
import PermissionGate from "../../../UI/Utils/PermissionGate";

const CLOUD_ID: string = "7e7e7e7e-0000-4000-8000-000000000001";
const PROBE_ID: string = "7e7e7e7e-0000-4000-8000-000000000002";
const TEST_ID: string = "7e7e7e7e-0000-4000-8000-000000000003";
const FINGERPRINT: string =
  "AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89";
const OTHER_FINGERPRINT: string =
  "01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF";

let stored: Record<string, unknown> = {};

function cloud(): OpenStackCloud {
  const item: OpenStackCloud = new OpenStackCloud();
  item._id = CLOUD_ID;
  Object.assign(item, stored);
  return item;
}

function modelId(): ObjectID {
  return new ObjectID(CLOUD_ID);
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let index: number = 0; index < 10; index++) {
      await Promise.resolve();
    }
  });
}

const PROBE_COLLECTED: Record<string, unknown> = {
  collectionMethod: OpenStackCollectionMethod.Probe,
  authUrl: "https://keystone.example.com:5000",
  endpointInterface: "public",
  collectionRegions: ["RegionOne", "RegionTwo"],
  credentialKind: "applicationCredential",
  applicationCredentialId: "credential-id",
  isCredentialSet: true,
  collectionProbeId: new ObjectID(PROBE_ID),
  collectionProbe: { name: "Datacenter probe" },
  collectionIntervalInMinutes: 5,
};

function summary(
  overrides: Partial<OpenStackCollectionSummary> = {},
): OpenStackCollectionSummary {
  return {
    credentialKind: "applicationCredential",
    regionNames: ["RegionOne"],
    services: [],
    hypervisorCount: 2,
    instanceCount: 3,
    networkCount: 1,
    volumeCount: 4,
    projectCount: 5,
    warnings: [],
    ...overrides,
  };
}

beforeEach(() => {
  permissionsForTest = [Permission.ProjectAdmin];
  PermissionGate.clearPermissionPropsCache();
  stored = { ...PROBE_COLLECTED };

  getItemMock.mockReset();
  getItemMock.mockImplementation(async (): Promise<unknown> => {
    return cloud();
  });

  updateByIdMock.mockReset();
  updateByIdMock.mockImplementation(async (): Promise<unknown> => {
    return {};
  });

  createMock.mockReset();
  createMock.mockImplementation(async (): Promise<unknown> => {
    const test: OpenStackCloudConnectionTest =
      new OpenStackCloudConnectionTest();
    test._id = TEST_ID;
    return { data: test };
  });

  getAllProbesMock.mockReset();
  getAllProbesMock.mockImplementation(async (): Promise<unknown> => {
    const probe: Probe = new Probe();
    probe._id = PROBE_ID;
    probe.name = "Datacenter probe";
    probe.isGlobalProbe = false;
    return [probe];
  });
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
  resetTabVisibility();
});

describe("the Overview's Data Collection card", () => {
  test("says nothing for a cloud the OpenStack agent sends", async () => {
    stored = { collectionMethod: OpenStackCollectionMethod.Agent };

    const { container } = render(
      <OpenStackCollectionStatusCard modelId={modelId()} />,
    );
    await flush();

    expect(container).toBeEmptyDOMElement();
  });

  test("a cloud being collected: by which probe, from where, how often, and what it read", async () => {
    stored = {
      ...PROBE_COLLECTED,
      collectionStatus: OpenStackCollectionStatus.Succeeded,
      lastCollectionAt: new Date(),
      lastSuccessfulCollectionAt: new Date(),
      collectionSummary: summary({
        warnings: ["Keystone's list_limit cut the project list short."],
      }),
    };

    render(<OpenStackCollectionStatusCard modelId={modelId()} />);
    await flush();

    expect(screen.getByText("Collecting")).toBeInTheDocument();
    expect(
      screen.getByText(
        "Collected by Datacenter probe from https://keystone.example.com:5000, every 5 minutes. No agent runs for it.",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByText("The probe is collecting this cloud."),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("openstack-collection-inventory"),
    ).toHaveTextContent("2 hypervisors");
    expect(
      screen.getByText("Keystone's list_limit cut the project list short."),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("openstack-collection-services")).toBeNull();
  });

  test("a probe the reader cannot see, collecting every minute: 'its probe', and the count named", async () => {
    stored = {
      ...PROBE_COLLECTED,
      collectionProbe: undefined,
      collectionIntervalInMinutes: 1,
      collectionStatus: OpenStackCollectionStatus.Succeeded,
    };

    render(<OpenStackCollectionStatusCard modelId={modelId()} />);
    await flush();

    expect(
      screen.getByText(
        "Collected by its probe from https://keystone.example.com:5000, every 1 minute. No agent runs for it.",
      ),
    ).toBeInTheDocument();
  });

  test("partly collecting: says which services were not read, and why", async () => {
    stored = {
      ...PROBE_COLLECTED,
      collectionStatus: OpenStackCollectionStatus.PartiallySucceeded,
      collectionErrorCode: OpenStackCollectionErrorCode.ServiceOverloaded,
      collectionError: "Neutron kept answering HTTP 503.",
      collectionSummary: summary({
        services: [
          {
            service: OpenStackServiceType.Compute,
            regionName: "RegionOne",
            outcome: "Succeeded",
            durationInMs: 10,
            requestCount: 3,
          },
          {
            service: OpenStackServiceType.Network,
            regionName: "RegionOne",
            outcome: "BackingOff",
            errorMessage: "Neutron kept answering HTTP 503.",
            durationInMs: 10,
            requestCount: 3,
          },
          {
            service: OpenStackServiceType.Image,
            regionName: "RegionOne",
            outcome: "NotDeployed",
            durationInMs: 10,
            requestCount: 0,
          },
        ],
      }),
    };

    render(<OpenStackCollectionStatusCard modelId={modelId()} />);
    await flush();

    expect(screen.getByText("Partly collecting")).toBeInTheDocument();

    const rows: Array<HTMLElement> = screen.getAllByTestId(
      "openstack-collection-service",
    );

    expect(rows).toHaveLength(1);
    expect(rows[0]).toHaveAttribute("data-outcome", "BackingOff");
    expect(rows[0]).toHaveTextContent("Backing off");
    expect(rows[0]).toHaveTextContent("Networking (Neutron), RegionOne");
    expect(rows[0]).toHaveTextContent("Neutron kept answering HTTP 503.");

    // What it did read still counts for something.
    expect(
      screen.getByTestId("openstack-collection-inventory"),
    ).toHaveTextContent("3 instances");
  });

  test("not collecting: why, what to do, and the certificate, added to the rest in one click", async () => {
    stored = {
      ...PROBE_COLLECTED,
      trustedCertificateFingerprints: [OTHER_FINGERPRINT],
      collectionStatus: OpenStackCollectionStatus.Failed,
      collectionErrorCode: OpenStackCollectionErrorCode.UntrustedCertificate,
      collectionError:
        "nova.example.com's certificate is not trusted by the probe.",
      presentedCertificate: {
        fingerprint256: FINGERPRINT,
        subject: "CN=nova.example.com",
        issuer: "CN=Cloud CA",
        isSelfSigned: false,
        host: "nova.example.com",
        port: 8774,
      },
      collectionSummary: summary(),
    };

    render(<OpenStackCollectionStatusCard modelId={modelId()} />);
    await flush();

    expect(screen.getByText("Not collecting")).toBeInTheDocument();
    expect(
      screen.getByText("The API's certificate is not trusted"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        "nova.example.com's certificate is not trusted by the probe.",
      ),
    ).toBeInTheDocument();
    expect(screen.getByText("nova.example.com:8774")).toBeInTheDocument();
    // A failing collection's old counts are not news.
    expect(screen.queryByTestId("openstack-collection-inventory")).toBeNull();

    fireEvent.click(screen.getByTestId("openstack-trust-certificate-button"));
    await flush();

    expect(updateByIdMock).toHaveBeenCalledTimes(1);
    const call: { modelType: unknown; id: ObjectID; data: unknown } =
      updateByIdMock.mock.calls[0]![0] as {
        modelType: unknown;
        id: ObjectID;
        data: unknown;
      };
    expect(call.modelType).toBe(OpenStackCloud);
    expect(call.id.toString()).toBe(CLOUD_ID);
    expect(call.data).toEqual({
      trustedCertificateFingerprints: [OTHER_FINGERPRINT, FINGERPRINT],
    });
    // Read again, to show what the probe does with it.
    expect(getItemMock.mock.calls.length).toBeGreaterThanOrEqual(2);
  });

  test("a refused trust says why, and the card stays", async () => {
    updateByIdMock.mockImplementation(async (): Promise<unknown> => {
      throw new Error("Enter the credential's secret again.");
    });
    stored = {
      ...PROBE_COLLECTED,
      collectionStatus: OpenStackCollectionStatus.Failed,
      collectionErrorCode: OpenStackCollectionErrorCode.CertificateChanged,
      presentedCertificate: {
        fingerprint256: FINGERPRINT,
        subject: "CN=keystone.example.com",
        issuer: "CN=Cloud CA",
        isSelfSigned: false,
      },
    };

    render(<OpenStackCollectionStatusCard modelId={modelId()} />);
    await flush();

    fireEvent.click(screen.getByTestId("openstack-trust-certificate-button"));
    await flush();

    expect(screen.getByRole("alert")).toHaveTextContent(
      "Enter the credential's secret again.",
    );
    expect(
      screen.getByTestId("openstack-trust-certificate-button"),
    ).toBeInTheDocument();
  });

  test("a viewer sees the certificate but cannot trust it", async () => {
    permissionsForTest = [Permission.Viewer];
    PermissionGate.clearPermissionPropsCache();
    stored = {
      ...PROBE_COLLECTED,
      collectionStatus: OpenStackCollectionStatus.Failed,
      collectionErrorCode: OpenStackCollectionErrorCode.CertificateChanged,
      presentedCertificate: {
        fingerprint256: FINGERPRINT,
        subject: "CN=keystone.example.com",
        issuer: "CN=Cloud CA",
        isSelfSigned: false,
      },
    };

    render(<OpenStackCollectionStatusCard modelId={modelId()} />);
    await flush();

    expect(
      screen.getByTestId("openstack-presented-fingerprint"),
    ).toHaveTextContent(FINGERPRINT);
    expect(
      screen.queryByTestId("openstack-trust-certificate-button"),
    ).toBeNull();
  });

  test("a catalog on plain HTTP says to turn on TLS, with nothing to trust", async () => {
    stored = {
      ...PROBE_COLLECTED,
      collectionStatus: OpenStackCollectionStatus.Failed,
      collectionErrorCode: OpenStackCollectionErrorCode.InsecureEndpoint,
      collectionError:
        "The catalog puts Compute (Nova) on plain HTTP, such as http://10.0.0.1:8774.",
    };

    render(<OpenStackCollectionStatusCard modelId={modelId()} />);
    await flush();

    expect(
      screen.getByText("The catalog names a plain HTTP endpoint"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        "A credential's token is never sent unencrypted. Turn on TLS for that API, pick another endpoint interface, or use the OpenStack agent for this cloud.",
      ),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId("openstack-trust-certificate-button"),
    ).toBeNull();
  });

  test("checking: asks again until the probe has answered, and then stops", async () => {
    jest.useFakeTimers();
    tickOnTheInterval();

    stored = {
      ...PROBE_COLLECTED,
      collectionStatus: OpenStackCollectionStatus.Pending,
    };

    render(<OpenStackCollectionStatusCard modelId={modelId()} />);
    await flush();

    expect(screen.getByText("Checking")).toBeInTheDocument();
    expect(
      screen.getByText(
        "The probe collects this cloud with its new settings within a minute.",
      ),
    ).toBeInTheDocument();

    const firstReads: number = getItemMock.mock.calls.length;

    stored = {
      ...PROBE_COLLECTED,
      collectionStatus: OpenStackCollectionStatus.Succeeded,
    };

    await act(async () => {
      jest.advanceTimersByTime(OPENSTACK_STATUS_POLL_INTERVAL_IN_MS);
    });
    await flush();

    expect(getItemMock.mock.calls.length).toBe(firstReads + 1);
    expect(screen.getByText("Collecting")).toBeInTheDocument();

    await act(async () => {
      jest.advanceTimersByTime(OPENSTACK_STATUS_POLL_INTERVAL_IN_MS * 3);
    });
    await flush();

    expect(getItemMock.mock.calls.length).toBe(firstReads + 1);
  });

  /*
   * #12692: while it checked, the card asked every ten seconds on a setInterval of its own,
   * on and on in a tab left hidden. It asks through useVisibilityAwareInterval now.
   */
  describe("checking, only while the tab is shown", () => {
    const MINUTE_IN_MS: number = 60 * 1000;

    beforeEach(() => {
      jest.useFakeTimers();
      tickOnTheInterval();
      stored = {
        ...PROBE_COLLECTED,
        collectionStatus: OpenStackCollectionStatus.Pending,
      };
    });

    test("hidden for an hour it reads nothing; shown again, once at once, and again ten seconds later", async () => {
      render(<OpenStackCollectionStatusCard modelId={modelId()} />);
      await flush();

      expect(screen.getByText("Checking")).toBeInTheDocument();
      const firstReads: number = getItemMock.mock.calls.length;

      await setTabVisibility("hidden");
      await advance(60 * MINUTE_IN_MS);
      expect(getItemMock.mock.calls.length).toBe(firstReads);

      await setTabVisibility("visible");
      expect(getItemMock.mock.calls.length).toBe(firstReads + 1);

      await advance(OPENSTACK_STATUS_POLL_INTERVAL_IN_MS - 1000);
      expect(getItemMock.mock.calls.length).toBe(firstReads + 1);
      await advance(1000);
      expect(getItemMock.mock.calls.length).toBe(firstReads + 2);
    });

    test("a read that outlasts the ten seconds is left to land: none starts on top of it", async () => {
      render(<OpenStackCollectionStatusCard modelId={modelId()} />);
      await flush();

      const firstReads: number = getItemMock.mock.calls.length;
      let answer: () => void = (): void => {};

      getItemMock.mockImplementation((): Promise<unknown> => {
        return new Promise((resolve: (value: unknown) => void) => {
          answer = (): void => {
            resolve(cloud());
          };
        });
      });

      await advance(OPENSTACK_STATUS_POLL_INTERVAL_IN_MS);
      expect(getItemMock.mock.calls.length).toBe(firstReads + 1);

      // A minute goes by while it runs: not a read among it.
      await advance(MINUTE_IN_MS);
      expect(getItemMock.mock.calls.length).toBe(firstReads + 1);

      getItemMock.mockImplementation(async (): Promise<unknown> => {
        return cloud();
      });
      await act(async () => {
        answer();
      });
      await flush();

      // The next ten seconds read once more, not the six it skipped.
      await advance(OPENSTACK_STATUS_POLL_INTERVAL_IN_MS);
      expect(getItemMock.mock.calls.length).toBe(firstReads + 2);
    });
  });

  describe("a probe that stopped coming", () => {
    const MINUTE_IN_MS: number = 60 * 1000;

    test("what it last reported doesn't go on reading as how the cloud is", async () => {
      stored = {
        ...PROBE_COLLECTED,
        collectionStatus: OpenStackCollectionStatus.Succeeded,
        lastCollectionAt: new Date(Date.now() - 180 * MINUTE_IN_MS),
        nextCollectionAt: new Date(Date.now() - 175 * MINUTE_IN_MS),
      };

      render(<OpenStackCollectionStatusCard modelId={modelId()} />);
      await flush();

      expect(screen.getByText("Not collecting")).toBeInTheDocument();
      expect(
        screen.queryByText("The probe is collecting this cloud."),
      ).toBeNull();
      expect(
        screen.getByText("The probe did not pick this up"),
      ).toBeInTheDocument();
      expect(
        screen.getByTestId("openstack-collection-status"),
      ).toHaveTextContent(/and no probe has come for it\./);
      expect(
        screen.getByTestId("openstack-collection-status"),
      ).toHaveTextContent(
        "Check that the probe is connected on the Probes page.",
      );
      // No probe has come for it: what it is set to, not a promise.
      expect(
        screen.getByText(
          "Set to be collected by Datacenter probe from https://keystone.example.com:5000, every 5 minutes.",
        ),
      ).toBeInTheDocument();
      expect(screen.queryByText(/^Collected by /)).toBeNull();
    });

    test("a new cloud no probe ever came for stops saying Checking", async () => {
      stored = {
        ...PROBE_COLLECTED,
        collectionStatus: OpenStackCollectionStatus.Pending,
        nextCollectionAt: new Date(Date.now() - 20 * MINUTE_IN_MS),
      };

      render(<OpenStackCollectionStatusCard modelId={modelId()} />);
      await flush();

      expect(screen.queryByText("Checking")).toBeNull();
      expect(screen.getByText("Not collecting")).toBeInTheDocument();
    });

    test("it says so until the probe is back, which nobody has to reload to see", async () => {
      jest.useFakeTimers();
      tickOnTheInterval();

      stored = {
        ...PROBE_COLLECTED,
        collectionStatus: OpenStackCollectionStatus.Succeeded,
        nextCollectionAt: new Date(Date.now() - 60 * MINUTE_IN_MS),
      };

      render(<OpenStackCollectionStatusCard modelId={modelId()} />);
      await flush();

      expect(screen.getByText("Not collecting")).toBeInTheDocument();

      stored = {
        ...PROBE_COLLECTED,
        collectionStatus: OpenStackCollectionStatus.Succeeded,
        nextCollectionAt: new Date(Date.now() + MINUTE_IN_MS),
      };

      await act(async () => {
        jest.advanceTimersByTime(OPENSTACK_STATUS_POLL_INTERVAL_IN_MS);
      });
      await flush();

      expect(screen.getByText("Collecting")).toBeInTheDocument();
    });

    test("a collection running its full time budget is not that", async () => {
      stored = {
        ...PROBE_COLLECTED,
        collectionStatus: OpenStackCollectionStatus.Succeeded,
        nextCollectionAt: new Date(Date.now() - 10 * MINUTE_IN_MS),
      };

      render(<OpenStackCollectionStatusCard modelId={modelId()} />);
      await flush();

      expect(screen.getByText("Collecting")).toBeInTheDocument();
    });

    test("it asks for what tells it", async () => {
      render(<OpenStackCollectionStatusCard modelId={modelId()} />);
      await flush();

      expect(
        (getItemMock.mock.calls[0]![0] as { select: Record<string, unknown> })
          .select["nextCollectionAt"],
      ).toBe(true);
    });
  });

  /*
   * A cloud nothing may collect is set aside by the probes' claim a quarter of an hour at a time
   * (OneUptime issue #8042), so its nextCollectionAt keeps moving and is never overdue: the card
   * read "Collecting" for good. It says why from the cloud's own row, and promises no next time.
   */
  describe("a cloud no probe may collect", () => {
    const MINUTE_IN_MS: number = 60 * 1000;
    const PROJECT_ID: string = "7e7e7e7e-0000-4000-8000-000000000009";

    // As the set-aside leaves it: due again in a quarter of an hour, a last report of success.
    const SET_ASIDE: Record<string, unknown> = {
      ...PROBE_COLLECTED,
      projectId: new ObjectID(PROJECT_ID),
      collectionStatus: OpenStackCollectionStatus.Succeeded,
      lastCollectionAt: new Date(Date.now() - 600 * MINUTE_IN_MS),
      nextCollectionAt: new Date(Date.now() + 17 * MINUTE_IN_MS),
      collectionSummary: summary(),
    };

    /*
     * The description is what the cloud is set to, never "Collected by" beside Not collecting
     * (OneUptime issue #8326), and nothing at all when the probe or the address is what is
     * missing: the body says so.
     */
    test.each([
      [
        "with no credential",
        { isCredentialSet: false },
        "No credential is saved for this cloud.",
        "Save an application credential or a password in Settings, and test the connection.",
        "Set to be collected by Datacenter probe from https://keystone.example.com:5000, every 5 minutes.",
      ],
      [
        "with no Keystone address",
        { authUrl: undefined },
        "This cloud has no Keystone address.",
        "Enter Keystone's address in Settings, and test the connection.",
        null,
      ],
      [
        "with no probe",
        { collectionProbeId: undefined, collectionProbe: undefined },
        "No probe is set to collect this cloud.",
        "Pick one of this project's probes in Settings.",
        null,
      ],
      [
        "on another project's probe",
        {
          collectionProbe: {
            name: "Datacenter probe",
            isGlobalProbe: false,
            projectId: new ObjectID("7e7e7e7e-0000-4000-8000-00000000000a"),
          },
        },
        "This probe may not collect this cloud",
        "Pick a probe of this project's own. Shared OneUptime probes never receive OpenStack credentials.",
        "Set to be collected by Datacenter probe from https://keystone.example.com:5000, every 5 minutes.",
      ],
    ])(
      "%s: not collecting, why, the fix, no next collection, and no promise of one",
      async (
        _name: string,
        stop: Record<string, unknown>,
        title: string,
        nextStep: string,
        description: string | null,
      ) => {
        stored = { ...SET_ASIDE, ...stop };

        render(<OpenStackCollectionStatusCard modelId={modelId()} />);
        await flush();

        expect(screen.queryByText(/^Collected by /)).toBeNull();

        if (description) {
          expect(screen.getByText(description)).toBeInTheDocument();
        } else {
          expect(screen.queryByText(/^Set to be collected by /)).toBeNull();
        }

        const status: HTMLElement = screen.getByTestId(
          "openstack-collection-status",
        );

        expect(screen.getByText("Not collecting")).toBeInTheDocument();
        expect(screen.queryByText("Collecting")).toBeNull();
        expect(status).toHaveAttribute("data-tone", "Failing");
        expect(within(status).getByText(title)).toBeInTheDocument();
        expect(within(status).getByText(nextStep)).toBeInTheDocument();
        // Its last report's inventory is not what it is doing now.
        expect(
          screen.queryByTestId("openstack-collection-inventory"),
        ).toBeNull();
        expect(
          screen.getByTestId("openstack-next-collection"),
        ).toHaveTextContent("Not scheduled");
      },
    );

    test("a disconnected probe: named, and nothing collects the cloud until it is back", async () => {
      stored = {
        ...SET_ASIDE,
        collectionProbe: {
          name: "Datacenter probe",
          isGlobalProbe: false,
          projectId: new ObjectID(PROJECT_ID),
          connectionStatus: "disconnected",
        },
      };

      render(<OpenStackCollectionStatusCard modelId={modelId()} />);
      await flush();

      expect(screen.getByText("Not collecting")).toBeInTheDocument();
      expect(
        screen.getByText(
          "Nothing collects this cloud while Datacenter probe is disconnected.",
        ),
      ).toBeInTheDocument();
      expect(screen.getByTestId("openstack-next-collection")).toHaveTextContent(
        "Not scheduled",
      );
      expect(
        screen.getByText(
          "Set to be collected by Datacenter probe from https://keystone.example.com:5000, every 5 minutes.",
        ),
      ).toBeInTheDocument();
      expect(screen.queryByText(/^Collected by /)).toBeNull();
    });

    test("a probe the reader may not read, on a cloud with no credential: the setting, by 'its probe'", async () => {
      stored = {
        ...SET_ASIDE,
        isCredentialSet: false,
        collectionProbe: undefined,
        collectionIntervalInMinutes: 1,
      };

      render(<OpenStackCollectionStatusCard modelId={modelId()} />);
      await flush();

      expect(
        screen.getByText(
          "Set to be collected by its probe from https://keystone.example.com:5000, every 1 minute.",
        ),
      ).toBeInTheDocument();
    });

    /*
     * OneUptime issue #8324: the claim set an archived cloud aside while its Archived page said
     * it keeps collecting, as an archived vCenter does. It is collected now.
     */
    test("archived: still collected, so the card reads Collecting, by whom, and when next", async () => {
      const dueAt: Date = new Date(Date.now() + 2 * MINUTE_IN_MS);

      stored = {
        ...SET_ASIDE,
        isArchived: true,
        nextCollectionAt: dueAt,
      };

      render(<OpenStackCollectionStatusCard modelId={modelId()} />);
      await flush();

      expect(screen.getByText("Collecting")).toBeInTheDocument();
      expect(screen.queryByText("Not collecting")).toBeNull();
      expect(
        screen.getByText(
          "Collected by Datacenter probe from https://keystone.example.com:5000, every 5 minutes. No agent runs for it.",
        ),
      ).toBeInTheDocument();
      expect(screen.getByTestId("openstack-next-collection").textContent).toBe(
        OneUptimeDate.fromNow(dueAt),
      );
    });

    test("nothing to wait for: the card does not keep asking", async () => {
      jest.useFakeTimers();
      stored = { ...SET_ASIDE, isCredentialSet: false };

      render(<OpenStackCollectionStatusCard modelId={modelId()} />);
      await flush();

      const reads: number = getItemMock.mock.calls.length;

      await act(async () => {
        jest.advanceTimersByTime(OPENSTACK_STATUS_POLL_INTERVAL_IN_MS * 3);
      });
      await flush();

      expect(getItemMock.mock.calls.length).toBe(reads);
    });

    test("it asks for what decides whether a probe may collect it", async () => {
      render(<OpenStackCollectionStatusCard modelId={modelId()} />);
      await flush();

      const select: Record<string, unknown> = (
        getItemMock.mock.calls[0]![0] as { select: Record<string, unknown> }
      ).select;

      for (const column of [
        "projectId",
        "isCredentialSet",
        "authUrl",
        "collectionProbeId",
        "nextCollectionAt",
        "collectionIntervalInMinutes",
      ]) {
        expect(select[column]).toBe(true);
      }

      // Archiving stops nothing, so it is not asked for.
      expect(select["isArchived"]).toBeUndefined();

      expect(select["collectionProbe"]).toEqual({
        name: true,
        isGlobalProbe: true,
        projectId: true,
        connectionStatus: true,
      });
    });
  });

  describe("the next collection", () => {
    const MINUTE_IN_MS: number = 60 * 1000;

    test("due later, with a probe able to take it: when", async () => {
      const dueAt: Date = new Date(Date.now() + 2 * MINUTE_IN_MS);

      stored = {
        ...PROBE_COLLECTED,
        collectionStatus: OpenStackCollectionStatus.Succeeded,
        nextCollectionAt: dueAt,
      };

      render(<OpenStackCollectionStatusCard modelId={modelId()} />);
      await flush();

      expect(screen.getByTestId("openstack-next-collection").textContent).toBe(
        OneUptimeDate.fromNow(dueAt),
      );
    });

    test("never collected, with a probe able to take it: due now", async () => {
      render(<OpenStackCollectionStatusCard modelId={modelId()} />);
      await flush();

      expect(screen.getByTestId("openstack-next-collection")).toHaveTextContent(
        "Due now",
      );
    });

    test("overdue, with a probe able to take it: overdue", async () => {
      stored = {
        ...PROBE_COLLECTED,
        collectionStatus: OpenStackCollectionStatus.Succeeded,
        nextCollectionAt: new Date(Date.now() - 60 * MINUTE_IN_MS),
      };

      render(<OpenStackCollectionStatusCard modelId={modelId()} />);
      await flush();

      expect(screen.getByTestId("openstack-next-collection")).toHaveTextContent(
        "Overdue",
      );
    });
  });

  /*
   * Every way a collection can fail, on the card that says so: its title, what the probe wrote
   * and the one thing to do about it. A code with no words would show nothing helpful.
   */
  test.each(Object.values(OpenStackCollectionErrorCode))(
    "%s says what failed and what to do",
    async (code: OpenStackCollectionErrorCode) => {
      stored = {
        ...PROBE_COLLECTED,
        collectionStatus: OpenStackCollectionStatus.Failed,
        collectionErrorCode: code,
        collectionError: "What the probe wrote about keystone.example.com.",
      };

      render(<OpenStackCollectionStatusCard modelId={modelId()} />);
      await flush();

      const advice: OpenStackCollectionErrorAdvice =
        OpenStackCollectionErrorUtil.getAdvice(code);
      const status: HTMLElement = screen.getByTestId(
        "openstack-collection-status",
      );

      expect(screen.getByText("Not collecting")).toBeInTheDocument();
      expect(status).toHaveTextContent(advice.title);
      expect(status).toHaveTextContent(advice.nextStep);
      expect(status).toHaveTextContent(
        "What the probe wrote about keystone.example.com.",
      );
    },
  );

  test("a read that fails says so", async () => {
    getItemMock.mockImplementation(async (): Promise<unknown> => {
      throw new Error("The server is not answering.");
    });

    render(<OpenStackCollectionStatusCard modelId={modelId()} />);
    await flush();

    expect(
      screen.getByText("The server is not answering."),
    ).toBeInTheDocument();
  });

  test("never asks for the secret", async () => {
    render(<OpenStackCollectionStatusCard modelId={modelId()} />);
    await flush();

    const select: Record<string, unknown> = (
      getItemMock.mock.calls[0]![0] as { select: Record<string, unknown> }
    ).select;

    expect(select["credentialSecret"]).toBeUndefined();
  });
});

describe("the Settings page's Data Collection card", () => {
  test("a probe-collected cloud: how it is connected, never its secret", async () => {
    render(<OpenStackDataCollectionCard modelId={modelId()} />);
    await flush();

    expect(
      screen.getByText("https://keystone.example.com:5000"),
    ).toBeInTheDocument();
    expect(
      screen.getByText("Application credential credential-id"),
    ).toBeInTheDocument();
    expect(screen.getByText("Datacenter probe")).toBeInTheDocument();
    expect(screen.getByText("RegionOne, RegionTwo")).toBeInTheDocument();
    expect(
      screen.getByText("Any certificate from an authority the probe trusts"),
    ).toBeInTheDocument();
    expect(screen.getByText("5 minutes")).toBeInTheDocument();
    expect(screen.getByText("Saved")).toBeInTheDocument();

    // The secret is never asked for: nobody may read it.
    const select: Record<string, unknown> = (
      getItemMock.mock.calls[0]![0] as { select: Record<string, unknown> }
    ).select;
    expect(select["credentialSecret"]).toBeUndefined();

    expect(screen.getByText("Edit Connection")).toBeInTheDocument();
    expect(screen.getByText("Test Connection")).toBeInTheDocument();
    expect(screen.getByText("Use the OpenStack Agent")).toBeInTheDocument();
  });

  test("a password cloud says who it logs in as", async () => {
    stored = {
      ...PROBE_COLLECTED,
      credentialKind: "password",
      applicationCredentialId: undefined,
      keystoneUsername: "reader",
      projectName: "monitoring",
    };

    render(<OpenStackDataCollectionCard modelId={modelId()} />);
    await flush();

    expect(
      screen.getByText("User reader, on project monitoring"),
    ).toBeInTheDocument();
  });

  test("lists each certificate trusted, and says when the secret is missing", async () => {
    stored = {
      ...PROBE_COLLECTED,
      isCredentialSet: false,
      trustedCertificateFingerprints: [FINGERPRINT, OTHER_FINGERPRINT],
    };

    render(<OpenStackDataCollectionCard modelId={modelId()} />);
    await flush();

    expect(screen.getByText(FINGERPRINT)).toBeInTheDocument();
    expect(screen.getByText(OTHER_FINGERPRINT)).toBeInTheDocument();
    expect(screen.getByText("Not saved")).toBeInTheDocument();
  });

  test("switching to the OpenStack agent asks first, then forgets the secret", async () => {
    render(<OpenStackDataCollectionCard modelId={modelId()} />);
    await flush();

    fireEvent.click(screen.getByText("Use the OpenStack Agent"));
    await flush();

    expect(
      screen.getByText(
        "The probe stops collecting this cloud and its saved credential is deleted. Start the OpenStack agent first, so nothing is missed.",
      ),
    ).toBeInTheDocument();
    expect(updateByIdMock).not.toHaveBeenCalled();

    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    await flush();

    expect(updateByIdMock).toHaveBeenCalledTimes(1);
    expect(
      (updateByIdMock.mock.calls[0]![0] as { data: unknown }).data,
    ).toEqual({ collectionMethod: OpenStackCollectionMethod.Agent });
  });

  test("a refused switch says why, and stays open", async () => {
    updateByIdMock.mockImplementation(async (): Promise<unknown> => {
      throw new Error("You may not change this cloud.");
    });

    render(<OpenStackDataCollectionCard modelId={modelId()} />);
    await flush();

    fireEvent.click(screen.getByText("Use the OpenStack Agent"));
    await flush();
    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    await flush();

    expect(
      screen.getByText("You may not change this cloud."),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("modal-footer-submit-button"),
    ).toBeInTheDocument();
  });

  test("a cloud the agent sends offers to collect it with a probe instead", async () => {
    stored = { collectionMethod: OpenStackCollectionMethod.Agent };

    render(<OpenStackDataCollectionCard modelId={modelId()} />);
    await flush();

    expect(
      screen.getByText(
        "The OpenStack agent you run sends this cloud's data. Collect it with a probe instead, and no agent or machine of its own is needed.",
      ),
    ).toBeInTheDocument();
    expect(screen.getByText("Collect With a Probe")).toBeInTheDocument();
    expect(screen.queryByText("Edit Connection")).toBeNull();
    expect(screen.queryByTestId("openstack-collection-options")).toBeNull();
  });

  test("someone who may only read the cloud changes nothing here", async () => {
    permissionsForTest = [Permission.Viewer];
    PermissionGate.clearPermissionPropsCache();

    render(<OpenStackDataCollectionCard modelId={modelId()} />);
    await flush();

    expect(
      screen.getByText("https://keystone.example.com:5000"),
    ).toBeInTheDocument();
    expect(screen.queryByText("Edit Connection")).toBeNull();
    expect(screen.queryByText("Use the OpenStack Agent")).toBeNull();
    expect(screen.queryByText("Test Connection")).toBeNull();
    expect(
      within(screen.getByTestId("openstack-collection-options")).getByTestId(
        "openstack-option-project-limits",
      ),
    ).toHaveAttribute("aria-disabled", "true");
  });

  describe("what it reads beyond the defaults", () => {
    afterEach(() => {
      window.location.hash = "";
    });

    function foldOf(): HTMLElement {
      return screen.getByTestId("openstack-collection-options-fold");
    }

    function foldedItems(): Array<string> {
      return within(foldOf())
        .getAllByTestId("folded-section-item")
        .map((item: HTMLElement): string => {
          return item.textContent || "";
        });
    }

    test("starts folded, naming what is inside, because most clouds never need either", async () => {
      render(<OpenStackDataCollectionCard modelId={modelId()} />);
      await flush();

      expect(foldOf()).toHaveAttribute("data-collapsed", "true");
      expect(foldedItems()).toEqual(["Project limits", "Ports"]);
    });

    test("folded, what is on still says so: nothing in force is hidden", async () => {
      stored = {
        ...PROBE_COLLECTED,
        collectionOptions: { collectProjectLimits: true },
      };

      render(<OpenStackDataCollectionCard modelId={modelId()} />);
      await flush();

      expect(foldOf()).toHaveAttribute("data-collapsed", "true");
      expect(foldedItems()).toEqual(["Project limits: On", "Ports"]);
    });

    test("a setting left over from Swift's storage servers says so, and can be taken back out", async () => {
      stored = {
        ...PROBE_COLLECTED,
        collectionOptions: { swiftReconAddresses: ["10.0.0.5:6200"] },
      };

      render(<OpenStackDataCollectionCard modelId={modelId()} />);
      await flush();

      expect(foldedItems()).toEqual([
        "Project limits",
        "Ports",
        "Swift's storage servers: On",
      ]);
    });

    test("a link that names its place finds it open, which is how the Projects page sends people here", async () => {
      window.location.hash = "#collection-options";

      render(<OpenStackDataCollectionCard modelId={modelId()} />);
      await flush();

      expect(foldOf()).toHaveAttribute("data-collapsed", "false");
      expect(
        screen.getByTestId("openstack-collection-options"),
      ).toHaveAttribute("id", "collection-options");
    });

    test("folded by hand after that, it stays folded", async () => {
      window.location.hash = "#collection-options";

      render(<OpenStackDataCollectionCard modelId={modelId()} />);
      await flush();

      fireEvent.click(within(foldOf()).getByTestId("folded-section-header"));
      await flush();

      expect(foldOf()).toHaveAttribute("data-collapsed", "true");
    });

    test("a cloud the agent sends has no such thing to fold", async () => {
      stored = { collectionMethod: OpenStackCollectionMethod.Agent };

      render(<OpenStackDataCollectionCard modelId={modelId()} />);
      await flush();

      expect(
        screen.queryByTestId("openstack-collection-options-fold"),
      ).toBeNull();
    });

    test("Project limits, which the Projects page sends people here for, with what it costs", async () => {
      render(<OpenStackDataCollectionCard modelId={modelId()} />);
      await flush();

      const options: HTMLElement = screen.getByTestId(
        "openstack-collection-options",
      );

      expect(
        within(options).getByText(
          "Quotas and limits per project, for the Projects page. Costs four API calls per project, on every collection.",
        ),
      ).toBeInTheDocument();
      expect(
        within(options).getByText(
          "One series per port, and how many have no address or a load balancer that is down. Name networks or projects: listing every port can saturate Neutron.",
        ),
      ).toBeInTheDocument();

      // Nothing to save until something changes.
      expect(
        screen.queryByTestId("openstack-save-collection-options"),
      ).toBeNull();

      fireEvent.click(screen.getByTestId("openstack-option-project-limits"));

      fireEvent.click(screen.getByTestId("openstack-save-collection-options"));
      await flush();

      expect(updateByIdMock).toHaveBeenCalledTimes(1);
      expect(
        (updateByIdMock.mock.calls[0]![0] as { data: unknown }).data,
      ).toEqual({ collectionOptions: { collectProjectLimits: true } });
    });

    test("Ports can be scoped to networks and projects", async () => {
      render(<OpenStackDataCollectionCard modelId={modelId()} />);
      await flush();

      expect(screen.queryByTestId("openstack-option-port-networks")).toBeNull();

      fireEvent.click(screen.getByTestId("openstack-option-ports"));

      fireEvent.change(screen.getByTestId("openstack-option-port-networks"), {
        target: { value: "network-1, network-2" },
      });
      fireEvent.change(screen.getByTestId("openstack-option-port-projects"), {
        target: { value: "project-1" },
      });

      fireEvent.click(screen.getByTestId("openstack-save-collection-options"));
      await flush();

      expect(
        (updateByIdMock.mock.calls[0]![0] as { data: unknown }).data,
      ).toEqual({
        collectionOptions: {
          collectPorts: true,
          portNetworkIds: ["network-1", "network-2"],
          portProjectIds: ["project-1"],
        },
      });
    });

    test("too long a list is said before anything is sent, and the switch stays on", async () => {
      render(<OpenStackDataCollectionCard modelId={modelId()} />);
      await flush();

      fireEvent.click(screen.getByTestId("openstack-option-ports"));

      fireEvent.change(screen.getByTestId("openstack-option-port-networks"), {
        target: {
          value: Array.from(
            { length: 65 },
            (_value: unknown, index: number): string => {
              return `network-${index}`;
            },
          ).join(", "),
        },
      });

      fireEvent.click(screen.getByTestId("openstack-save-collection-options"));
      await flush();

      expect(updateByIdMock).not.toHaveBeenCalled();
      expect(screen.getByRole("alert")).toHaveTextContent(
        "Name at most 64 networks and projects to read ports from: each is a list on every collection.",
      );
      expect(
        screen.getByTestId("openstack-option-port-networks"),
      ).toBeInTheDocument();
    });

    test("what is saved shows on, and turning it off saves that", async () => {
      stored = {
        ...PROBE_COLLECTED,
        collectionOptions: {
          collectProjectLimits: true,
          collectPorts: true,
          portNetworkIds: ["network-1"],
        },
      };

      render(<OpenStackDataCollectionCard modelId={modelId()} />);
      await flush();

      expect(screen.getByTestId("openstack-option-port-networks")).toHaveValue(
        "network-1",
      );

      fireEvent.click(screen.getByTestId("openstack-option-project-limits"));
      fireEvent.click(screen.getByTestId("openstack-save-collection-options"));
      await flush();

      expect(
        (updateByIdMock.mock.calls[0]![0] as { data: unknown }).data,
      ).toEqual({
        collectionOptions: {
          collectPorts: true,
          portNetworkIds: ["network-1"],
        },
      });
    });

    test("a refusal from the server is said beside them", async () => {
      updateByIdMock.mockImplementation(async (): Promise<unknown> => {
        throw new Error("You may not change this cloud.");
      });

      render(<OpenStackDataCollectionCard modelId={modelId()} />);
      await flush();

      fireEvent.click(screen.getByTestId("openstack-option-project-limits"));
      fireEvent.click(screen.getByTestId("openstack-save-collection-options"));
      await flush();

      expect(screen.getByRole("alert")).toHaveTextContent(
        "You may not change this cloud.",
      );
    });
  });

  describe("Test Connection", () => {
    async function openTest(): Promise<void> {
      render(<OpenStackDataCollectionCard modelId={modelId()} />);
      await flush();

      fireEvent.click(screen.getByText("Test Connection"));
      await flush();
    }

    test("tests the saved settings with the saved credential", async () => {
      stored = {
        ...PROBE_COLLECTED,
        trustedCertificateFingerprints: [FINGERPRINT],
      };

      await openTest();

      fireEvent.click(screen.getByTestId("openstack-test-connection-button"));
      await flush();

      const created: OpenStackCloudConnectionTest = (
        createMock.mock.calls[0]![0] as {
          model: OpenStackCloudConnectionTest;
        }
      ).model;

      expect(created.openStackCloudId?.toString()).toBe(CLOUD_ID);
      expect(created.authUrl).toBe("https://keystone.example.com:5000");
      expect(created.endpointInterface).toBe("public");
      expect(created.collectionRegions).toEqual(["RegionOne", "RegionTwo"]);
      expect(created.probeId?.toString()).toBe(PROBE_ID);
      expect(created.trustedCertificateFingerprints).toEqual([FINGERPRINT]);
      expect(created.credentialSecret).toBeUndefined();
    });

    test("Use these regions saves the regions the catalog names", async () => {
      jest.useFakeTimers();

      stored = {
        ...PROBE_COLLECTED,
        trustedCertificateFingerprints: [OTHER_FINGERPRINT],
      };

      await openTest();

      getItemMock.mockImplementation(async (): Promise<unknown> => {
        const test: OpenStackCloudConnectionTest =
          new OpenStackCloudConnectionTest();
        test.status = OpenStackConnectionTestStatus.Failed;
        test.errorCode = OpenStackCollectionErrorCode.UntrustedCertificate;
        test.presentedCertificate = {
          fingerprint256: FINGERPRINT,
          subject: "CN=nova",
          issuer: "CN=Cloud CA",
          isSelfSigned: false,
        };
        test.summary = {
          credentialKind: "applicationCredential",
          roleNames: [],
          hasAccessRules: false,
          isUnrestricted: false,
          canProbablyWrite: false,
          regionsInCatalog: ["RegionOne", "RegionTwo", "RegionThree"],
          servicesByRegion: {},
          accessLevel: "Other",
          reads: [],
          warnings: [],
        };
        return test;
      });

      fireEvent.click(screen.getByTestId("openstack-test-connection-button"));
      await flush();
      await act(async () => {
        jest.advanceTimersByTime(2000);
      });
      await flush();

      fireEvent.click(screen.getByTestId("openstack-use-regions-button"));
      await flush();

      expect(
        (updateByIdMock.mock.calls[0]![0] as { data: unknown }).data,
      ).toEqual({
        collectionRegions: ["RegionOne", "RegionTwo", "RegionThree"],
      });
    });

    test("Trust this certificate adds it to what is trusted already", async () => {
      jest.useFakeTimers();

      stored = {
        ...PROBE_COLLECTED,
        trustedCertificateFingerprints: [OTHER_FINGERPRINT],
      };

      await openTest();

      getItemMock.mockImplementation(async (): Promise<unknown> => {
        const test: OpenStackCloudConnectionTest =
          new OpenStackCloudConnectionTest();
        test.status = OpenStackConnectionTestStatus.Failed;
        test.errorCode = OpenStackCollectionErrorCode.UntrustedCertificate;
        test.presentedCertificate = {
          fingerprint256: FINGERPRINT,
          subject: "CN=nova",
          issuer: "CN=Cloud CA",
          isSelfSigned: false,
        };
        return test;
      });

      fireEvent.click(screen.getByTestId("openstack-test-connection-button"));
      await flush();
      await act(async () => {
        jest.advanceTimersByTime(2000);
      });
      await flush();

      fireEvent.click(screen.getByTestId("openstack-trust-certificate-button"));
      await flush();

      expect(
        (updateByIdMock.mock.calls[0]![0] as { data: unknown }).data,
      ).toEqual({
        trustedCertificateFingerprints: [OTHER_FINGERPRINT, FINGERPRINT],
      });
    });
  });

  test("Edit Connection opens the form that keeps the saved secret", async () => {
    render(<OpenStackDataCollectionCard modelId={modelId()} />);
    await flush();

    fireEvent.click(screen.getByText("Edit Connection"));
    await flush();

    expect(getAllProbesMock).toHaveBeenCalled();
    expect(
      screen.getByText(
        "Changing the address or the probe, or trusting another certificate, needs the secret again: a saved credential is only sent where it was entered for.",
      ),
    ).toBeInTheDocument();
  });

  test("Collect With a Probe says to stop the agent after the first collection", async () => {
    stored = { collectionMethod: OpenStackCollectionMethod.Agent };

    render(<OpenStackDataCollectionCard modelId={modelId()} />);
    await flush();

    fireEvent.click(screen.getByText("Collect With a Probe"));
    await flush();

    expect(
      screen.getByText(
        "Enter Keystone's address, a read-only credential and a probe that reaches it. Stop the OpenStack agent after its first collection, or metrics double.",
      ),
    ).toBeInTheDocument();
  });
});
