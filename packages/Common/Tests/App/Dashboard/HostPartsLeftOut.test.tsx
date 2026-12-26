import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import fs from "fs";
import path from "path";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import AddAgentlessHostForm from "../../../../App/FeatureSet/Dashboard/src/Components/HostCollector/AddAgentlessHostForm";
import HostProbeCollectionCard from "../../../../App/FeatureSet/Dashboard/src/Components/HostCollector/HostProbeCollectionCard";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Host from "../../../Models/DatabaseModels/Host";
import HostConnectionTest from "../../../Models/DatabaseModels/HostConnectionTest";
import HostCredentialProfile from "../../../Models/DatabaseModels/HostCredentialProfile";
import Probe from "../../../Models/DatabaseModels/Probe";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import HostCollectionMethod from "../../../Types/HostCollection/HostCollectionMethod";
import HostCollectionProtocol from "../../../Types/HostCollection/HostCollectionProtocol";
import HostCollectionStatus from "../../../Types/HostCollection/HostCollectionStatus";
import { getHostCollectionWarnings } from "../../../Types/HostCollection/HostCollectionWarnings";
import HostConnectionTestStatus from "../../../Types/HostCollection/HostConnectionTestStatus";
import HostCredentialAuthMethod from "../../../Types/HostCollection/HostCredentialAuthMethod";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { createTranslator, Translator } from "../../../Types/Translator";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionUtil from "../../../UI/Utils/Permission";
import ProjectUtil from "../../../UI/Utils/Project";

/*
 * What a probe could not read of a host is said where somebody looks for it:
 * in the result of the connection test, before the host is there, and on the
 * host's own card, next to the switch that leaves it out.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-000000000001",
);
const HOST_ID: ObjectID = new ObjectID("40000000-0000-4000-8000-000000000001");
const PROBE_ID: string = "20000000-0000-4000-8000-000000000001";
const PROFILE_ID: string = "30000000-0000-4000-8000-000000000001";
const TEST_ID: ObjectID = new ObjectID("50000000-0000-4000-8000-000000000001");

const SERVICES: string =
  "Services: Windows does not let this account read them. Use an administrator's account, or switch off Collect service states.";
const COUNTERS: string =
  "CPU usage, network traffic and disk activity: Windows gives this account no performance counters. Add it to the group Performance Monitor Users.";
const SERVICES_SWITCH: string = "Collect service states";

function answer<T extends BaseModel>(model: T): HTTPResponse<T> {
  const response: HTTPResponse<T> = new HTTPResponse<T>(200, {}, {});
  response.data = model;
  return response;
}

function windowsHost(): Host {
  const host: Host = new Host();
  host._id = HOST_ID.toString();
  host.collectionMethod = HostCollectionMethod.Probe;
  host.collectionProtocol = HostCollectionProtocol.WinRM;
  host.collectionStatus = HostCollectionStatus.Succeeded;
  host.collectionAddress = "10.0.2.20";
  host.collectionPort = 5986;
  host.collectionOptions = { collectProcesses: true, collectServices: true };
  host.collectionSummary = { warnings: [SERVICES, COUNTERS] };
  return host;
}

function signInAsOwner(): void {
  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  jest
    .spyOn(PermissionUtil, "getAllPermissions")
    .mockReturnValue([Permission.ProjectOwner]);
}

async function drawCard(): Promise<HTMLElement> {
  render(
    <MemoryRouter>
      <HostProbeCollectionCard hostId={HOST_ID} />
    </MemoryRouter>,
  );

  return await screen.findByTestId("host-probe-collection-card");
}

describe("What a probe could not read of a host", () => {
  afterEach(() => {
    cleanup();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  test("is on the host's card, and services leave it once they are switched off", async () => {
    signInAsOwner();
    const host: Host = windowsHost();
    jest
      .spyOn(ModelAPI, "getItem")
      .mockImplementation((async (): Promise<Host> => {
        return host;
      }) as typeof ModelAPI.getItem);
    const saved: jest.SpiedFunction<typeof ModelAPI.updateById> = jest
      .spyOn(ModelAPI, "updateById")
      .mockImplementation((async (
        args: Parameters<typeof ModelAPI.updateById>[0],
      ): Promise<unknown> => {
        host.collectionOptions = args.data["collectionOptions"] as NonNullable<
          Host["collectionOptions"]
        >;
        return answer(host);
      }) as typeof ModelAPI.updateById);

    const card: HTMLElement = await drawCard();
    expect(card).toHaveTextContent("Left out of the last collection:");
    expect(card).toHaveTextContent(SERVICES);
    expect(card).toHaveTextContent(COUNTERS);

    const services: HTMLElement = screen.getByRole("switch", {
      name: SERVICES_SWITCH,
    });
    expect(services).toHaveAttribute("aria-checked", "true");
    fireEvent.click(services);

    await waitFor(() => {
      expect(screen.getByText("Saved")).toBeInTheDocument();
    });
    expect(saved).toHaveBeenCalledWith(
      expect.objectContaining({
        id: HOST_ID,
        data: {
          collectionOptions: { collectProcesses: true, collectServices: false },
        },
      }),
    );
    expect(services).toHaveAttribute("aria-checked", "false");
    expect(card).not.toHaveTextContent(SERVICES);
    expect(card).toHaveTextContent(COUNTERS);
  });

  test("a switch the server refuses goes back, and the card says why", async () => {
    signInAsOwner();
    jest.spyOn(ModelAPI, "getItem").mockResolvedValue(windowsHost());
    jest
      .spyOn(ModelAPI, "updateById")
      .mockRejectedValue(new Error("The host is locked."));

    const card: HTMLElement = await drawCard();
    const services: HTMLElement = screen.getByRole("switch", {
      name: SERVICES_SWITCH,
    });
    fireEvent.click(services);

    await waitFor(() => {
      expect(card).toHaveTextContent("The host is locked.");
      expect(services).toHaveAttribute("aria-checked", "true");
    });
    expect(screen.queryByText("Saved")).not.toBeInTheDocument();
  });

  test("is not said of a collection that failed, whose summary is an older one's", async () => {
    signInAsOwner();
    const host: Host = windowsHost();
    host.collectionStatus = HostCollectionStatus.Failed;
    host.collectionErrorMessage = "Connection timed out.";
    jest.spyOn(ModelAPI, "getItem").mockResolvedValue(host);

    const card: HTMLElement = await drawCard();
    expect(card).toHaveTextContent("Connection timed out.");
    expect(
      screen.queryByTestId("host-collection-warnings"),
    ).not.toBeInTheDocument();
  });

  test("is in the connection test's result, without the services nobody wants", async () => {
    signInAsOwner();
    const probe: Probe = new Probe();
    probe._id = PROBE_ID;
    probe.name = "US East Probe";
    const profile: HostCredentialProfile = new HostCredentialProfile();
    profile._id = PROFILE_ID;
    profile.name = "Prod Windows WinRM";
    profile.protocol = HostCollectionProtocol.WinRM;
    profile.authMethod = HostCredentialAuthMethod.WinRmNtlm;
    jest.spyOn(ModelAPI, "getList").mockImplementation((async (
      args: Parameters<typeof ModelAPI.getList>[0],
    ): Promise<unknown> => {
      const data: Array<BaseModel> =
        args.modelType === Probe && !args.requestOptions?.overrideRequestUrl
          ? [probe]
          : args.modelType === HostCredentialProfile
            ? [profile]
            : [];
      return { data, count: data.length, skip: 0, limit: 100 };
    }) as typeof ModelAPI.getList);

    const test: HostConnectionTest = new HostConnectionTest();
    test.id = TEST_ID;
    test.status = HostConnectionTestStatus.Succeeded;
    test.summary = { hostname: "win-prod-01", warnings: [SERVICES, COUNTERS] };
    const created: jest.SpiedFunction<typeof ModelAPI.create> = jest
      .spyOn(ModelAPI, "create")
      .mockResolvedValue(answer(test));
    jest.spyOn(ModelAPI, "getItem").mockResolvedValue(test);

    render(
      <MemoryRouter>
        <AddAgentlessHostForm />
      </MemoryRouter>,
    );
    fireEvent.click(
      await screen.findByRole("button", { name: /Windows \(WinRM \/ WMI\)/i }),
    );
    await waitFor(() => {
      expect(screen.getByText("Prod Windows WinRM")).toBeInTheDocument();
    });
    fireEvent.change(
      screen.getByPlaceholderText(/10\.0\.1\.25 or web-01\.internal/i),
      { target: { value: "10.0.2.20" } },
    );

    jest.useFakeTimers();
    fireEvent.click(screen.getByRole("button", { name: /Test Connection/i }));
    await act(async () => {
      await jest.advanceTimersByTimeAsync(1600);
    });

    const missing: HTMLElement = screen.getByTestId("host-collection-warnings");
    expect(missing).toHaveTextContent("Not everything could be read:");
    expect(missing).toHaveTextContent(SERVICES);
    expect(missing).toHaveTextContent(COUNTERS);

    fireEvent.click(screen.getByRole("button", { name: /More fields/i }));
    fireEvent.click(screen.getByRole("switch", { name: SERVICES_SWITCH }));
    expect(missing).not.toHaveTextContent(SERVICES);
    expect(missing).toHaveTextContent(COUNTERS);

    // And the host is added without them.
    fireEvent.click(
      screen.getByRole("button", { name: /Save & Start Monitoring/i }),
    );
    await act(async () => {
      await jest.runAllTimersAsync();
    });
    expect(created).toHaveBeenLastCalledWith(
      expect.objectContaining({
        modelType: Host,
        model: expect.objectContaining({
          collectionOptions: {
            collectProcesses: false,
            collectServices: false,
          },
        }),
      }),
    );
  });

  test("is in the reader's language, with the words of the host as they are", () => {
    const german: Record<string, string> = JSON.parse(
      fs.readFileSync(
        path.resolve(
          __dirname,
          "../../../../App/FeatureSet/Dashboard/src/Locales/de.json",
        ),
        "utf8",
      ),
    ) as Record<string, string>;
    const translator: Translator = createTranslator(
      (text: string): string | undefined => {
        return german[text];
      },
      "de",
    );

    expect(
      getHostCollectionWarnings({
        summary: {
          warnings: [
            SERVICES,
            "Disks: Invalid class",
            "Services: Invalid class",
            "Memory: this host gave no answer that the probe can read.",
            "Most of this host could not be read: it runs NetBSD, and the probe knows Linux, FreeBSD and OpenBSD only.",
            "Something a newer probe says.",
          ],
        },
        options: undefined,
        translator,
      }),
    ).toEqual([
      german[SERVICES],
      "Datenträger: Invalid class",
      "Dienste: Invalid class",
      "Arbeitsspeicher: Dieser Host hat keine Antwort gegeben, die die Sonde lesen kann.",
      "Das meiste von diesem Host konnte nicht gelesen werden: Auf ihm läuft NetBSD, und die Sonde kennt nur Linux, FreeBSD und OpenBSD.",
      "Something a newer probe says.",
    ]);
  });
});
