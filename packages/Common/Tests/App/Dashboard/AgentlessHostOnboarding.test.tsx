import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { Mock } from "jest-mock";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import AddAgentlessHostForm, {
  formatBytesGiB,
} from "../../../../App/FeatureSet/Dashboard/src/Components/HostCollector/AddAgentlessHostForm";
import AddHostModal from "../../../../App/FeatureSet/Dashboard/src/Components/HostCollector/AddHostModal";
import BulkAddAgentlessHostsForm from "../../../../App/FeatureSet/Dashboard/src/Components/HostCollector/BulkAddAgentlessHostsForm";
import HostProbeCollectionCard, {
  getProbeStatusLabel,
  getProbeStatusPillClassName,
  getProbeStatusPillTone,
} from "../../../../App/FeatureSet/Dashboard/src/Components/HostCollector/HostProbeCollectionCard";
import HostCredentialProfiles, {
  getAuthMethodLabel,
  getSavedSecretSummary,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Host/CredentialProfiles";
import Host from "../../../Models/DatabaseModels/Host";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import HostConnectionTest from "../../../Models/DatabaseModels/HostConnectionTest";
import HostCredentialProfile from "../../../Models/DatabaseModels/HostCredentialProfile";
import Probe from "../../../Models/DatabaseModels/Probe";
import Project from "../../../Models/DatabaseModels/Project";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import HostCollectionErrorCode from "../../../Types/HostCollection/HostCollectionErrorCode";
import HostCollectionMethod from "../../../Types/HostCollection/HostCollectionMethod";
import HostCollectionProtocol from "../../../Types/HostCollection/HostCollectionProtocol";
import HostCollectionStatus from "../../../Types/HostCollection/HostCollectionStatus";
import HostConnectionTestStatus from "../../../Types/HostCollection/HostConnectionTestStatus";
import HostCredentialAuthMethod from "../../../Types/HostCollection/HostCredentialAuthMethod";
import { JSONObject } from "../../../Types/JSON";
import { NO_BREAK_SPACE } from "../../../Types/NoBreakSpaces";
import ObjectID from "../../../Types/ObjectID";
import {
  EMPTY_VALUE_MARK,
  EMPTY_VALUE_TEST_ID,
} from "../../../UI/Components/Detail/EmptyValue";
import { PillTone } from "../../../UI/Components/Pill/PillTone";
import { TABLE_EMPTY_VALUE_TEST_ID } from "../../../UI/Components/Table/TableEmptyValue";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionUtil from "../../../UI/Utils/Permission";
import ProjectUtil from "../../../UI/Utils/Project";
import Permission from "../../../Types/Permission";

jest.mock("../../../UI/Components/Markdown.tsx/LazyMarkdownViewer", () => {
  return {
    __esModule: true,
    default: (props: { text: string }): React.ReactElement => {
      return React.createElement("div", {}, props.text);
    },
  };
});

const PROJECT_ID: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-000000000001",
);
const PROBE_1_ID: ObjectID = new ObjectID(
  "20000000-0000-4000-8000-000000000001",
);
const PROBE_2_ID: ObjectID = new ObjectID(
  "20000000-0000-4000-8000-000000000002",
);
const SSH_PROFILE_ID: ObjectID = new ObjectID(
  "30000000-0000-4000-8000-000000000001",
);
const WINRM_PROFILE_ID: ObjectID = new ObjectID(
  "30000000-0000-4000-8000-000000000002",
);
const HOST_ID: ObjectID = new ObjectID("40000000-0000-4000-8000-000000000001");
const TEST_ID: ObjectID = new ObjectID("50000000-0000-4000-8000-000000000001");

function makeModelResponse<T extends BaseModel>(model: T): HTTPResponse<T> {
  const response: HTTPResponse<T> = new HTTPResponse<T>(200, {}, {});
  response.data = model;
  return response;
}

function makeProbe(id: ObjectID, name: string): Probe {
  const probe: Probe = new Probe();
  probe._id = id.toString();
  probe.name = name;
  return probe;
}

function makeProfile(input: {
  id: ObjectID;
  name: string;
  protocol?: HostCollectionProtocol | undefined;
  authMethod?: HostCredentialAuthMethod | undefined;
  username?: string | undefined;
  isSshPrivateKeySet?: boolean | undefined;
  isPasswordSet?: boolean | undefined;
}): HostCredentialProfile {
  const profile: HostCredentialProfile = new HostCredentialProfile();
  profile._id = input.id.toString();
  profile.name = input.name;
  if (input.protocol) {
    profile.protocol = input.protocol;
  }
  if (input.authMethod) {
    profile.authMethod = input.authMethod;
  }
  if (input.username) {
    profile.username = input.username;
  }
  profile.isSshPrivateKeySet = Boolean(input.isSshPrivateKeySet);
  profile.isPasswordSet = Boolean(input.isPasswordSet);
  return profile;
}

function mockProbesAndProfiles(
  probes: Array<Probe>,
  profiles: Array<HostCredentialProfile>,
  // The hosts the project has.
  hosts: Array<Host> = [],
): void {
  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);

  // A new list on each answer, as the API gives one.
  jest.spyOn(ModelAPI, "getList").mockImplementation((async (
    args: Parameters<typeof ModelAPI.getList>[0],
  ): Promise<unknown> => {
    if (args.modelType === Probe) {
      // The instance's own probes, which it has none of, have their own route.
      const found: Array<Probe> = args.requestOptions?.overrideRequestUrl
        ? []
        : [...probes];

      return {
        data: found,
        count: found.length,
        skip: 0,
        limit: 100,
      };
    }

    if (args.modelType === HostCredentialProfile) {
      return {
        data: [...profiles],
        count: profiles.length,
        skip: 0,
        limit: 200,
      };
    }

    const query: Record<string, unknown> = (args.query || {}) as Record<
      string,
      unknown
    >;
    const found: Array<Host> = hosts.filter((host: Host): boolean => {
      return (
        args.modelType === Host &&
        host.hostIdentifier === query["hostIdentifier"]
      );
    });

    return {
      data: found,
      count: found.length,
      skip: 0,
      limit: 100,
    };
  }) as typeof ModelAPI.getList);
}

describe("Agentless Host Onboarding UI (#13575, #13667)", () => {
  afterEach(() => {
    cleanup();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  test("AddHostModal switches cleanly between Collector (default) and Agentless modes with no raw selects", async () => {
    mockProbesAndProfiles([], []);

    const { container } = render(
      <MemoryRouter>
        <AddHostModal onClose={() => {}} />
      </MemoryRouter>,
    );

    const collectorTab: HTMLElement = screen.getByRole("tab", {
      name: /Install Collector/i,
    });
    const agentlessTab: HTMLElement = screen.getByRole("tab", {
      name: /Monitor Without an Agent/i,
    });

    expect(collectorTab).toHaveAttribute("aria-selected", "true");
    expect(agentlessTab).toHaveAttribute("aria-selected", "false");

    fireEvent.click(agentlessTab);

    expect(agentlessTab).toHaveAttribute("aria-selected", "true");
    expect(screen.getByTestId("add-agentless-host-form")).toBeInTheDocument();
    expect(screen.getByText("Linux / BSD (SSH)")).toBeInTheDocument();
    expect(screen.getByText("Windows (WinRM / WMI)")).toBeInTheDocument();
    expect(screen.getByText("SNMP (v2c / v3)")).toBeInTheDocument();
    expect(screen.getByText("Bare-Metal BMC (Redfish)")).toBeInTheDocument();
    expect(container.querySelectorAll("select")).toHaveLength(0);

    // Switch to Bulk import (CSV / list) and preview pasted hosts.
    const bulkBtn: HTMLElement = screen.getByRole("button", {
      name: /Bulk import/i,
    });
    fireEvent.click(bulkBtn);
    expect(
      screen.getByTestId("bulk-add-agentless-hosts-form"),
    ).toBeInTheDocument();
    expect(container.querySelectorAll("select")).toHaveLength(0);

    const textarea: HTMLElement = screen.getByTestId("bulk-hosts-textarea");
    fireEvent.change(textarea, {
      target: { value: "10.0.1.10\n10.0.1.11\n" },
    });
    expect(screen.getByTestId("bulk-hosts-preview")).toHaveTextContent(
      /Ready to import: 2 hosts/i,
    );
  });

  test("formatBytesGiB uses a no-break space and reader-locale decimals", () => {
    expect(formatBytesGiB(undefined)).toBe("");
    expect(formatBytesGiB(0)).toBe("");
    expect(formatBytesGiB(-1024)).toBe("");

    const sixteenGiB: number = 16 * 1024 * 1024 * 1024;
    expect(formatBytesGiB(sixteenGiB, "en")).toBe(`16.0${NO_BREAK_SPACE}GiB`);
    expect(formatBytesGiB(sixteenGiB, "de")).toBe(`16,0${NO_BREAK_SPACE}GiB`);
  });

  test("AddAgentlessHostForm uses shared Dropdowns, a More fields fold, and completes TOFU + save flow", async () => {
    const probes: Array<Probe> = [
      makeProbe(PROBE_1_ID, "US East Probe"),
      makeProbe(PROBE_2_ID, "EU West Probe"),
    ];
    const profiles: Array<HostCredentialProfile> = [
      makeProfile({
        id: SSH_PROFILE_ID,
        name: "Prod Linux SSH",
        protocol: HostCollectionProtocol.SSH,
        authMethod: HostCredentialAuthMethod.SshKey,
        username: "oneuptime",
      }),
      makeProfile({
        id: WINRM_PROFILE_ID,
        name: "Prod Windows WinRM",
        protocol: HostCollectionProtocol.WinRM,
        authMethod: HostCredentialAuthMethod.WinRmNtlm,
        username: "svc-monitor",
      }),
    ];
    mockProbesAndProfiles(probes, profiles);

    const onHostCreated: Mock<(host: Host) => void> = jest.fn();

    const { container } = render(
      <MemoryRouter>
        <AddAgentlessHostForm onHostCreated={onHostCreated} />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(screen.getByText("US East Probe")).toBeInTheDocument();
      expect(
        screen.getByText("Prod Linux SSH (oneuptime)"),
      ).toBeInTheDocument();
    });

    // Never renders raw <select> elements or an "Advanced" fold title.
    expect(container.querySelectorAll("select")).toHaveLength(0);
    expect(screen.queryByText("Advanced")).not.toBeInTheDocument();

    const moreFieldsButton: HTMLElement = screen.getByRole("button", {
      name: /More fields/i,
    });
    expect(moreFieldsButton).toHaveAttribute("aria-expanded", "false");
    expect(moreFieldsButton).toHaveTextContent(/Port 22, poll every 1m/i);

    // Switching protocol to WinRM updates default port (5986) and filters credential profiles.
    fireEvent.click(
      screen.getByRole("button", { name: /Windows \(WinRM \/ WMI\)/i }),
    );
    await waitFor(() => {
      expect(
        screen.getByText("Prod Windows WinRM (svc-monitor)"),
      ).toBeInTheDocument();
    });
    expect(moreFieldsButton).toHaveTextContent(/Port 5986, poll every 1m/i);

    // Switch back to SSH and open More fields to edit poll interval.
    fireEvent.click(
      screen.getByRole("button", { name: /Linux \/ BSD \(SSH\)/i }),
    );
    await waitFor(() => {
      expect(
        screen.getByText("Prod Linux SSH (oneuptime)"),
      ).toBeInTheDocument();
    });
    fireEvent.click(moreFieldsButton);
    expect(moreFieldsButton).toHaveAttribute("aria-expanded", "true");

    const numberInputs: NodeListOf<HTMLInputElement> =
      container.querySelectorAll('input[type="number"]');
    expect(numberInputs.length).toBeGreaterThanOrEqual(2);
    fireEvent.change(numberInputs[1]!, { target: { value: "5" } });
    fireEvent.click(moreFieldsButton);
    expect(moreFieldsButton).toHaveTextContent(/Port 22, poll every 5m/i);

    // Test validation when address is empty.
    fireEvent.click(screen.getByRole("button", { name: /Test Connection/i }));
    expect(
      screen.getByText(/Enter the host's IP address or DNS hostname first/i),
    ).toBeInTheDocument();

    // Fill address and test connection with TOFU untrusted identity -> trust -> success.
    const addressInput: HTMLElement = screen.getByPlaceholderText(
      /10\.0\.1\.25 or web-01\.internal/i,
    );
    fireEvent.change(addressInput, { target: { value: "10.0.1.25" } });

    jest.useFakeTimers();

    const createdTest: HostConnectionTest = new HostConnectionTest();
    createdTest.id = TEST_ID;

    const tofuResult: HostConnectionTest = new HostConnectionTest();
    tofuResult.id = TEST_ID;
    tofuResult.status = HostConnectionTestStatus.Failed;
    tofuResult.errorCode = HostCollectionErrorCode.HostKeyUntrusted;
    tofuResult.errorMessage = "Host key is not yet trusted.";
    tofuResult.presentedIdentity = {
      kind: "ssh-host-key",
      fingerprint256: "SHA256:abcdef123456",
      sshFingerprint: "SHA256:abcdef123456",
      keyType: "ssh-ed25519",
    };

    const successResult: HostConnectionTest = new HostConnectionTest();
    successResult.id = TEST_ID;
    successResult.status = HostConnectionTestStatus.Succeeded;
    successResult.summary = {
      hostname: "web-01.internal",
      osDescription: "Ubuntu 24.04",
      cpuCores: 8,
      totalMemoryBytes: 16 * 1024 * 1024 * 1024,
    };

    const createdHost: Host = new Host();
    createdHost.id = HOST_ID;
    createdHost.name = "web-01.internal";

    jest.spyOn(ModelAPI, "create").mockImplementation((async (
      args: Parameters<typeof ModelAPI.create>[0],
    ): Promise<unknown> => {
      if (args.modelType === HostConnectionTest) {
        return makeModelResponse(createdTest);
      }

      return makeModelResponse(createdHost);
    }) as typeof ModelAPI.create);

    const getItemSpy: jest.SpiedFunction<typeof ModelAPI.getItem> = jest
      .spyOn(ModelAPI, "getItem")
      .mockResolvedValueOnce(tofuResult)
      .mockResolvedValueOnce(successResult);

    fireEvent.click(screen.getByRole("button", { name: /Test Connection/i }));
    await act(async () => {
      await jest.advanceTimersByTimeAsync(1600);
    });

    expect(screen.getByTestId("agentless-tofu-card")).toBeInTheDocument();
    expect(screen.getByText(/SHA256:abcdef123456/)).toBeInTheDocument();
    expect(screen.getByText(/Key Type: ssh-ed25519/)).toBeInTheDocument();

    // Trust fingerprint & re-test -> succeeds with no-break GiB RAM.
    fireEvent.click(
      screen.getByRole("button", { name: /Trust this fingerprint & re-test/i }),
    );
    await act(async () => {
      await jest.advanceTimersByTimeAsync(1600);
    });

    expect(getItemSpy).toHaveBeenCalledTimes(2);
    const successCard: HTMLElement = screen.getByTestId(
      "agentless-test-success",
    );
    expect(successCard).toHaveTextContent("Connection succeeded");
    expect(successCard.textContent).toContain(`RAM: 16.0${NO_BREAK_SPACE}GiB`);

    // Save & start monitoring.
    fireEvent.click(
      screen.getByRole("button", { name: /Save & Start Monitoring/i }),
    );
    await act(async () => {
      await jest.runAllTimersAsync();
    });

    expect(onHostCreated).toHaveBeenCalledWith(createdHost);
  });

  test("AddAgentlessHostForm, for a machine that is called as another host is: says so, and adds it under its address", async () => {
    const web01: Host = new Host();
    web01.id = HOST_ID;
    web01.name = "Web 1";
    web01.hostIdentifier = "web-01";
    mockProbesAndProfiles(
      [makeProbe(PROBE_1_ID, "US East Probe")],
      [
        makeProfile({
          id: SSH_PROFILE_ID,
          name: "Prod Linux SSH",
          protocol: HostCollectionProtocol.SSH,
          authMethod: HostCredentialAuthMethod.SshKey,
        }),
      ],
      [web01],
    );
    const testRun: HostConnectionTest = new HostConnectionTest();
    testRun.id = TEST_ID;
    testRun.status = HostConnectionTestStatus.Succeeded;
    testRun.summary = { hostname: "WEB-01" };
    jest.spyOn(ModelAPI, "getItem").mockResolvedValue(testRun);
    const created: Array<Host> = [];
    jest.spyOn(ModelAPI, "create").mockImplementation((async (
      args: Parameters<typeof ModelAPI.create>[0],
    ): Promise<unknown> => {
      if (args.modelType === Host) {
        created.push(args.model as Host);
      }
      return makeModelResponse(args.modelType === Host ? args.model : testRun);
    }) as typeof ModelAPI.create);

    render(
      <MemoryRouter>
        <AddAgentlessHostForm onHostCreated={() => {}} />
      </MemoryRouter>,
    );
    await screen.findByText("US East Probe");
    fireEvent.change(
      screen.getByPlaceholderText(/10\.0\.1\.25 or web-01\.internal/i),
      { target: { value: "10.0.1.26" } },
    );
    fireEvent.click(screen.getByRole("button", { name: /Test Connection/i }));
    await screen.findByTestId("agentless-test-success", {}, { timeout: 5000 });
    fireEvent.click(
      screen.getByRole("button", { name: /Save & Start Monitoring/i }),
    );

    const notice: HTMLElement = await screen.findByTestId("agentless-namesake");
    expect(notice).toHaveTextContent(
      "OneUptime has the host Web 1 already. If it is this machine, switch it to a probe on its Settings page instead of adding it again.",
    );
    expect(within(notice).getByRole("link", { name: "Web 1" })).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID.toString()}/host/${HOST_ID.toString()}/settings`,
    );
    expect(created).toHaveLength(0);

    fireEvent.click(
      within(notice).getByRole("button", { name: "Add as 10.0.1.26" }),
    );
    await waitFor(() => {
      expect(created).toHaveLength(1);
    });
    expect(created[0]!.hostIdentifier).toBe("10.0.1.26");
    expect(created[0]!.name).toBe("10.0.1.26");
    expect(created[0]!.collectionAddress).toBe("10.0.1.26");
  });

  test("BulkAddAgentlessHostsForm uses shared Dropdowns, More fields fold, and imports hosts with friendly error reporting", async () => {
    mockProbesAndProfiles(
      [makeProbe(PROBE_1_ID, "US East Probe")],
      [
        makeProfile({
          id: SSH_PROFILE_ID,
          name: "Prod Linux SSH",
          protocol: HostCollectionProtocol.SSH,
          authMethod: HostCredentialAuthMethod.SshKey,
        }),
      ],
    );

    const onImportComplete: Mock<(count: number) => void> = jest.fn();

    const { container } = render(
      <MemoryRouter>
        <BulkAddAgentlessHostsForm onImportComplete={onImportComplete} />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(screen.getByText("US East Probe")).toBeInTheDocument();
      expect(screen.getByText("Prod Linux SSH")).toBeInTheDocument();
    });

    expect(container.querySelectorAll("select")).toHaveLength(0);
    expect(screen.queryByText("Advanced")).not.toBeInTheDocument();

    const moreFieldsButton: HTMLElement = screen.getByRole("button", {
      name: /More fields/i,
    });
    expect(moreFieldsButton).toHaveTextContent(/Poll every 1m/i);

    const textarea: HTMLElement = screen.getByTestId("bulk-hosts-textarea");
    fireEvent.change(textarea, {
      target: {
        value:
          "10.0.1.10,web-01\n10.0.1.10,web-01-dup\n10.0.1.11,web-02,99999\n10.0.1.12,web-03",
      },
    });

    const preview: HTMLElement = screen.getByTestId("bulk-hosts-preview");
    expect(preview).toHaveTextContent(/Ready to import: 2 hosts/i);
    expect(preview).toHaveTextContent(/1 duplicate skipped/i);
    expect(preview).toHaveTextContent(/1 invalid line/i);
    expect(preview).toHaveTextContent(/Line 3:/i);

    const createdHost: Host = new Host();
    createdHost._id = HOST_ID.toString();

    jest
      .spyOn(ModelAPI, "create")
      .mockResolvedValueOnce(makeModelResponse(createdHost))
      .mockRejectedValueOnce(new Error("Host already exists."));

    fireEvent.click(screen.getByRole("button", { name: /Import 2 Hosts/i }));

    await waitFor(() => {
      expect(screen.getByText("Imported 1 host.")).toBeInTheDocument();
      expect(
        screen.getByText(/1 failed: 10\.0\.1\.12 \(Host already exists\.\)/),
      ).toBeInTheDocument();
    });
    expect(onImportComplete).toHaveBeenCalledWith(1);
  });

  test("HostProbeCollectionCard renders quiet EmptyValues, localized poll interval, and shared Pill for probe hosts", async () => {
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);

    const probeHost: Host = new Host();
    probeHost._id = HOST_ID.toString();
    probeHost.collectionMethod = HostCollectionMethod.Probe;
    probeHost.collectionStatus = HostCollectionStatus.UntrustedIdentity;
    probeHost.collectionAddress = "10.0.1.25";
    probeHost.collectionPort = 22;
    probeHost.collectionIntervalInMinutes = 5;
    probeHost.collectionErrorCode = HostCollectionErrorCode.HostKeyUntrusted;
    probeHost.collectionErrorMessage = "Host key fingerprint changed.";
    probeHost.presentedIdentity = {
      kind: "ssh-host-key",
      fingerprint256: "SHA256:newfingerprint",
      sshFingerprint: "SHA256:newfingerprint",
    };

    jest.spyOn(ModelAPI, "getItem").mockResolvedValue(probeHost);
    const updateSpy: jest.SpiedFunction<typeof ModelAPI.updateById> = jest
      .spyOn(ModelAPI, "updateById")
      .mockResolvedValue(makeModelResponse(probeHost));
    const postSpy: jest.SpiedFunction<typeof API.post> = jest
      .spyOn(API, "post")
      .mockResolvedValue(new HTTPResponse<JSONObject>(200, {}, {}));

    render(
      <MemoryRouter>
        <HostProbeCollectionCard hostId={HOST_ID} />
      </MemoryRouter>,
    );

    const card: HTMLElement = await screen.findByTestId(
      "host-probe-collection-card",
    );

    expect(card).toHaveTextContent("Paused (Untrusted identity)");
    expect(card).toHaveTextContent("Every 5 minutes");
    expect(card).toHaveTextContent("Never");
    expect(card).toHaveTextContent(
      `Collection error (${HostCollectionErrorCode.HostKeyUntrusted})`,
    );
    expect(card).toHaveTextContent(
      "Presented fingerprint: SHA256:newfingerprint",
    );

    // Missing collectionProtocol and collectionProbe draw quiet EmptyValues, never raw "-".
    const emptyValues: Array<HTMLElement> =
      within(card).getAllByTestId(EMPTY_VALUE_TEST_ID);
    expect(emptyValues).toHaveLength(2);
    for (const emptyEl of emptyValues) {
      expect(emptyEl).toHaveTextContent(EMPTY_VALUE_MARK);
    }

    // Trusting the new fingerprint updates the host and schedules a retry.
    fireEvent.click(
      screen.getByRole("button", { name: /Trust new fingerprint & retry/i }),
    );
    await waitFor(() => {
      expect(updateSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          id: HOST_ID,
          data: { trustedIdentityFingerprint: "SHA256:newfingerprint" },
        }),
      );
      expect(postSpy).toHaveBeenCalled();
    });
  });

  test("HostProbeCollectionCard switch-to-probe fold uses shared Dropdowns and no raw selects", async () => {
    mockProbesAndProfiles(
      [makeProbe(PROBE_1_ID, "US East Probe")],
      [
        makeProfile({
          id: SSH_PROFILE_ID,
          name: "Prod Linux SSH",
          protocol: HostCollectionProtocol.SSH,
          authMethod: HostCredentialAuthMethod.SshKey,
        }),
      ],
    );

    const collectorHost: Host = new Host();
    collectorHost._id = HOST_ID.toString();
    collectorHost.hostIdentifier = "app-01.internal";
    collectorHost.collectionMethod = HostCollectionMethod.Collector;

    jest.spyOn(ModelAPI, "getItem").mockResolvedValue(collectorHost);

    const { container } = render(
      <MemoryRouter>
        <HostProbeCollectionCard hostId={HOST_ID} />
      </MemoryRouter>,
    );

    const switchFoldButton: HTMLElement = await screen.findByRole("button", {
      name: /Switch to Agentless \(Probe\) Monitoring/i,
    });
    fireEvent.click(switchFoldButton);

    expect(container.querySelectorAll("select")).toHaveLength(0);
    expect(screen.getByLabelText("Protocol")).toBeInTheDocument();
    expect(screen.getByLabelText("Probe")).toBeInTheDocument();
    expect(screen.getByLabelText("Credential Profile")).toBeInTheDocument();

    // Clicking switch without picking a credential profile shows validation error.
    fireEvent.click(
      screen.getByRole("button", { name: /^Switch to Agentless \(Probe\)$/i }),
    );
    expect(
      screen.getByText(
        /Enter the host address and select both a probe and a credential profile/i,
      ),
    ).toBeInTheDocument();
  });

  test("maps probe collection statuses to readable labels, PillTones, and Theme.css-safe classes", () => {
    expect(getProbeStatusLabel(HostCollectionStatus.Succeeded)).toBe(
      "Collecting",
    );
    expect(getProbeStatusLabel(HostCollectionStatus.Pending)).toBe("Pending");
    expect(getProbeStatusLabel(HostCollectionStatus.AuthFailed)).toBe(
      "Paused (Auth failed)",
    );
    expect(getProbeStatusLabel(HostCollectionStatus.UntrustedIdentity)).toBe(
      "Paused (Untrusted identity)",
    );
    expect(getProbeStatusLabel(HostCollectionStatus.Failed)).toBe("Failed");
    expect(getProbeStatusLabel(HostCollectionStatus.Paused)).toBe("Paused");
    expect(getProbeStatusLabel(undefined)).toBe("Pending");

    expect(getProbeStatusPillTone(HostCollectionStatus.Succeeded)).toBe(
      PillTone.Success,
    );
    expect(getProbeStatusPillTone(HostCollectionStatus.Pending)).toBe(
      PillTone.Info,
    );
    expect(getProbeStatusPillTone(HostCollectionStatus.AuthFailed)).toBe(
      PillTone.Danger,
    );
    expect(getProbeStatusPillTone(HostCollectionStatus.UntrustedIdentity)).toBe(
      PillTone.Danger,
    );
    expect(getProbeStatusPillTone(HostCollectionStatus.Failed)).toBe(
      PillTone.Danger,
    );
    expect(getProbeStatusPillTone(HostCollectionStatus.Paused)).toBe(
      PillTone.Paused,
    );
    expect(getProbeStatusPillTone(undefined)).toBe(PillTone.Neutral);

    expect(
      getProbeStatusPillClassName(HostCollectionStatus.Succeeded),
    ).toContain("bg-green-50");
    expect(
      getProbeStatusPillClassName(HostCollectionStatus.AuthFailed),
    ).toContain("bg-red-50");
  });

  test("CredentialProfiles helper functions map auth methods with EMPTY_VALUE_MARK and summarize saved secrets", () => {
    expect(getAuthMethodLabel(HostCredentialAuthMethod.SshKey)).toBe(
      "SSH Private Key",
    );
    expect(getAuthMethodLabel(HostCredentialAuthMethod.SshPassword)).toBe(
      "SSH Password",
    );
    expect(getAuthMethodLabel(HostCredentialAuthMethod.WinRmNtlm)).toBe(
      "WinRM NTLM",
    );
    expect(getAuthMethodLabel(HostCredentialAuthMethod.WinRmBasic)).toBe(
      "WinRM Basic",
    );
    expect(getAuthMethodLabel(HostCredentialAuthMethod.SnmpV2c)).toBe(
      "SNMPv2c",
    );
    expect(getAuthMethodLabel(HostCredentialAuthMethod.SnmpV3)).toBe("SNMPv3");
    expect(getAuthMethodLabel(HostCredentialAuthMethod.RedfishBasic)).toBe(
      "Redfish Basic",
    );
    expect(getAuthMethodLabel(undefined)).toBe(EMPTY_VALUE_MARK);

    const emptyProfile: HostCredentialProfile = new HostCredentialProfile();
    expect(getSavedSecretSummary(emptyProfile)).toBe("");

    const fullProfile: HostCredentialProfile = new HostCredentialProfile();
    fullProfile.isSshPrivateKeySet = true;
    fullProfile.isSshPassphraseSet = true;
    fullProfile.isPasswordSet = true;
    fullProfile.isSnmpCommunitySet = true;
    fullProfile.isSnmpV3AuthKeySet = true;
    fullProfile.isSnmpV3PrivKeySet = true;
    expect(getSavedSecretSummary(fullProfile)).toBe(
      "SSH Key, Passphrase, Password, Community, Auth Key, Priv Key",
    );
  });

  test("HostCredentialProfiles renders quiet TableEmptyValues, no always-on info banner, and a stepped create form", async () => {
    const completeProfile: HostCredentialProfile = makeProfile({
      id: SSH_PROFILE_ID,
      name: "Prod Linux SSH",
      protocol: HostCollectionProtocol.SSH,
      authMethod: HostCredentialAuthMethod.SshKey,
      username: "oneuptime",
      isSshPrivateKeySet: true,
    });
    const incompleteProfile: HostCredentialProfile = makeProfile({
      id: WINRM_PROFILE_ID,
      name: "Incomplete Profile",
    });

    mockProbesAndProfiles([], [completeProfile, incompleteProfile]);
    jest
      .spyOn(PermissionUtil, "getAllPermissions")
      .mockReturnValue([Permission.ProjectOwner]);
    jest.spyOn(PermissionUtil, "getProjectPermissions").mockReturnValue({
      projectId: PROJECT_ID,
      permissions: [
        {
          permission: Permission.ProjectOwner,
          labelIds: [],
          _type: "UserPermission",
        },
      ],
      _type: "UserTenantAccessPermission",
    });

    const currentProject: Project = new Project();
    currentProject.id = PROJECT_ID;

    render(
      <MemoryRouter>
        <HostCredentialProfiles
          pageRoute={new Route("/hosts/credentials")}
          currentProject={currentProject}
          hasPaymentMethod={false}
        />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(screen.getByText("Prod Linux SSH")).toBeInTheDocument();
      expect(screen.getByText("Incomplete Profile")).toBeInTheDocument();
    });

    // Write-only encryption note lives in the card description, not an always-on info banner.
    expect(
      screen.queryByText("Write-only encrypted credentials."),
    ).not.toBeInTheDocument();
    expect(
      screen.getByText(
        /Secrets are encrypted at rest and never returned to the dashboard or API/i,
      ),
    ).toBeInTheDocument();

    // Complete row renders protocol Pill and auth method label.
    expect(screen.getByText("Linux / BSD (SSH)")).toBeInTheDocument();
    expect(screen.getByText("SSH Private Key")).toBeInTheDocument();
    expect(screen.getByText("SSH Key")).toBeInTheDocument();

    // Incomplete row renders quiet TableEmptyValues (never raw "-").
    const tableEmptyValues: Array<HTMLElement> = screen.getAllByTestId(
      TABLE_EMPTY_VALUE_TEST_ID,
    );
    expect(tableEmptyValues.length).toBeGreaterThanOrEqual(4);

    // Open Create modal and verify stepped form (Basic Info -> Credentials).
    fireEvent.click(
      screen.getByRole("button", { name: /Create Host Credential Profile/i }),
    );

    const dialog: HTMLElement = await screen.findByRole("dialog");
    expect(within(dialog).getByText("Basic Info")).toBeInTheDocument();
    expect(within(dialog).getByText("Credentials")).toBeInTheDocument();

    // SNMPv3 Security step is hidden unless SNMPv3 is picked.
    expect(
      within(dialog).queryByText("SNMPv3 Security"),
    ).not.toBeInTheDocument();

    // Description folds under More fields on Basic Info.
    expect(
      await within(dialog).findByRole("button", { name: /More fields/i }),
    ).toBeInTheDocument();
  });
});

/*
 * In a browser getCurrentProjectId() makes a new ObjectID on every call
 * (TabProject.toProjectId), so an effect that lists it among what it
 * depends on runs again on every render. Each of these asks for the probes
 * and credential profiles and draws what it gets - a render - so with the
 * project's ObjectID there it asked for them again, without end: the host's
 * Settings page never finished loading (MoreSettingsOneCard), and each form
 * went back to loading its options as soon as it had them.
 */
describe("the agentless host forms and collection card ask for the probes and credential profiles, then stop", () => {
  // The project's and the instance's.
  const LISTS_OF_PROBES: number = 2;

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  // How many times a list was asked for, by the model it lists.
  function askedFor(modelType: unknown): number {
    return (
      ModelAPI.getList as unknown as Mock<typeof ModelAPI.getList>
    ).mock.calls.filter(
      (call: Parameters<typeof ModelAPI.getList>): boolean => {
        return call[0].modelType === modelType;
      },
    ).length;
  }

  async function settle(): Promise<void> {
    await act(async () => {
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 250);
      });
    });
  }

  function aNewProjectIdOnEveryCall(): void {
    mockProbesAndProfiles([makeProbe(PROBE_1_ID, "US East Probe")], []);
    jest
      .spyOn(ProjectUtil, "getCurrentProjectId")
      .mockImplementation((): ObjectID => {
        return new ObjectID(PROJECT_ID.toString());
      });
  }

  test("AddAgentlessHostForm asks once for each", async () => {
    aNewProjectIdOnEveryCall();

    render(
      <MemoryRouter>
        <AddAgentlessHostForm onHostCreated={jest.fn()} />
      </MemoryRouter>,
    );

    await screen.findByText("US East Probe");
    await settle();

    expect(askedFor(Probe)).toBe(LISTS_OF_PROBES);
    expect(askedFor(HostCredentialProfile)).toBe(1);
  });

  test("BulkAddAgentlessHostsForm asks once for each", async () => {
    aNewProjectIdOnEveryCall();

    render(
      <MemoryRouter>
        <BulkAddAgentlessHostsForm onImportComplete={jest.fn()} />
      </MemoryRouter>,
    );

    await screen.findByText("US East Probe");
    await settle();

    expect(askedFor(Probe)).toBe(LISTS_OF_PROBES);
    expect(askedFor(HostCredentialProfile)).toBe(1);
  });

  test("HostProbeCollectionCard, on a host its collector reports, stops asking once it has them", async () => {
    aNewProjectIdOnEveryCall();

    const collectorHost: Host = new Host();
    collectorHost._id = HOST_ID.toString();
    collectorHost.collectionMethod = HostCollectionMethod.Collector;
    collectorHost.hostIpAddresses = "10.0.1.25";
    jest.spyOn(ModelAPI, "getItem").mockResolvedValue(collectorHost);

    render(
      <MemoryRouter>
        <HostProbeCollectionCard hostId={HOST_ID} />
      </MemoryRouter>,
    );

    // It offers to switch the host to a probe, with the probes to pick from.
    fireEvent.click(
      await screen.findByRole("button", {
        name: /Switch to Agentless \(Probe\) Monitoring/i,
      }),
    );
    await screen.findByText("US East Probe");
    await settle();

    expect(askedFor(Probe)).toBe(LISTS_OF_PROBES);
    expect(askedFor(HostCredentialProfile)).toBe(1);
  });
});
