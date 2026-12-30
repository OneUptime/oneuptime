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
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import AddAgentlessHostForm from "../../../../App/FeatureSet/Dashboard/src/Components/HostCollector/AddAgentlessHostForm";
import BulkAddAgentlessHostsForm from "../../../../App/FeatureSet/Dashboard/src/Components/HostCollector/BulkAddAgentlessHostsForm";
import HostProbeCollectionCard from "../../../../App/FeatureSet/Dashboard/src/Components/HostCollector/HostProbeCollectionCard";
import Host from "../../../Models/DatabaseModels/Host";
import Probe from "../../../Models/DatabaseModels/Probe";
import HostCollectionMethod from "../../../Types/HostCollection/HostCollectionMethod";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";

/*
 * The probes the three forms of a host without an agent offer: adding one
 * host, adding many, and switching a host its collector reports. They are the
 * ones the server takes: the project's own and, on a self-hosted OneUptime,
 * the instance's, named as the vCenter form names them. On OneUptime Cloud
 * the instance's probes are shared by every project and get no credentials.
 */

let isBillingEnabledForTest: boolean = false;

jest.mock("../../../UI/Config", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;
  const mocked: Record<string, unknown> = { ...actual };

  Object.defineProperty(mocked, "BILLING_ENABLED", {
    get: (): boolean => {
      return isBillingEnabledForTest;
    },
  });

  return mocked;
});

const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const HOST_ID: ObjectID = new ObjectID("40000000-0000-4000-8000-000000000001");
const OWN_PROBE: string = "Berlin Office";
const INSTANCE_PROBE: string = "Probe-1";
const INSTANCE_PROBE_OPTION: string = "Probe-1 (this instance's probe)";
const NO_PROBE_YET: string =
  "There is no probe to pick yet. Add a custom probe in your hosts' network first.";

interface HostForm {
  name: string;
  draw: () => Promise<void>;
}

const FORMS: Array<HostForm> = [
  {
    name: "adding one host",
    draw: async (): Promise<void> => {
      render(
        <MemoryRouter>
          <AddAgentlessHostForm />
        </MemoryRouter>,
      );
    },
  },
  {
    name: "adding many hosts",
    draw: async (): Promise<void> => {
      render(
        <MemoryRouter>
          <BulkAddAgentlessHostsForm />
        </MemoryRouter>,
      );
    },
  },
  {
    name: "switching a host to a probe",
    draw: async (): Promise<void> => {
      const host: Host = new Host();
      host._id = HOST_ID.toString();
      host.hostIdentifier = "app-01.internal";
      host.collectionMethod = HostCollectionMethod.Collector;
      jest.spyOn(ModelAPI, "getItem").mockResolvedValue(host);

      render(
        <MemoryRouter>
          <HostProbeCollectionCard hostId={HOST_ID} />
        </MemoryRouter>,
      );
      fireEvent.click(
        await screen.findByRole("button", {
          name: /Switch to Agentless \(Probe\) Monitoring/i,
        }),
      );
    },
  },
];

function makeProbe(id: string, name: string): Probe {
  const probe: Probe = new Probe();
  probe._id = id;
  probe.name = name;
  return probe;
}

// The two lists of the server: the project's probes and the instance's.
function theServerHas(data: { own: Array<string>; instance: Array<string> }): {
  add: (name: string) => void;
} {
  const own: Array<string> = [...data.own];

  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
  jest.spyOn(ModelAPI, "getList").mockImplementation((async (
    args: Parameters<typeof ModelAPI.getList>[0],
  ): Promise<unknown> => {
    const isInstanceList: boolean = Boolean(
      args.requestOptions?.overrideRequestUrl
        ?.toString()
        .endsWith("/probe/global-probes"),
    );
    const names: Array<string> =
      args.modelType !== Probe ? [] : isInstanceList ? data.instance : own;

    return {
      data: names.map((name: string, index: number): Probe => {
        return makeProbe(
          `${isInstanceList ? 3 : 2}0000000-0000-4000-8000-00000000000${index}`,
          name,
        );
      }),
      count: names.length,
      skip: 0,
      limit: 100,
    };
  }) as typeof ModelAPI.getList);

  return {
    add: (name: string): void => {
      own.push(name);
    },
  };
}

// What the menu of the form's probes offers.
async function offeredProbes(): Promise<Array<string>> {
  const picker: HTMLElement = await screen.findByLabelText("Probe");
  await waitFor(() => {
    expect(picker).toBeEnabled();
  });
  await act(async () => {
    fireEvent.focus(picker);
    fireEvent.keyDown(picker, { key: "ArrowDown", code: "ArrowDown" });
  });

  return within(await screen.findByRole("listbox"))
    .queryAllByRole("option")
    .map((option: HTMLElement): string => {
      return option.textContent || "";
    });
}

describe.each(FORMS)("The probes to pick from, $name", (form: HostForm) => {
  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    isBillingEnabledForTest = false;
  });

  test("on a self-hosted OneUptime are the project's and the instance's", async () => {
    theServerHas({ own: [OWN_PROBE], instance: [INSTANCE_PROBE] });
    await form.draw();

    expect(await offeredProbes()).toEqual([OWN_PROBE, INSTANCE_PROBE_OPTION]);
  });

  test("on a self-hosted OneUptime without a probe of the project start on the instance's", async () => {
    theServerHas({ own: [], instance: [INSTANCE_PROBE] });
    await form.draw();

    expect(await screen.findByText(INSTANCE_PROBE_OPTION)).toBeInTheDocument();
    expect(screen.queryByText(NO_PROBE_YET)).not.toBeInTheDocument();
  });

  test("on OneUptime Cloud are the project's own", async () => {
    isBillingEnabledForTest = true;
    theServerHas({ own: [OWN_PROBE], instance: [INSTANCE_PROBE] });
    await form.draw();

    expect(await offeredProbes()).toEqual([OWN_PROBE]);
  });

  test("without one that may collect, say to add a custom probe, and have it once it is there", async () => {
    isBillingEnabledForTest = true;
    const server: { add: (name: string) => void } = theServerHas({
      own: [],
      instance: [INSTANCE_PROBE],
    });
    await form.draw();

    expect(await screen.findByText(NO_PROBE_YET)).toBeInTheDocument();
    expect(screen.getByText("No probes found")).toBeInTheDocument();
    const link: HTMLElement = screen.getByRole("link", { name: "Add a probe" });
    expect(link).toHaveAttribute("target", "_blank");

    server.add(OWN_PROBE);
    await act(async () => {
      window.dispatchEvent(new Event("focus"));
    });

    expect(await screen.findByText(OWN_PROBE)).toBeInTheDocument();
    expect(screen.queryByText(NO_PROBE_YET)).not.toBeInTheDocument();
  });
});
