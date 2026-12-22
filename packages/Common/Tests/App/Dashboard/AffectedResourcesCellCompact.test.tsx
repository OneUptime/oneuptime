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
import React, { ReactElement, ReactNode } from "react";

/*
 * AffectedResourcesCell compact single-line rendering and precedence:
 *
 *   - Concrete affected resources (hosts, network devices, clusters, cloud
 *     resources, databases, services, SLOs) precede monitors, matching
 *     AffectedResourceNames and CONFIGURATION_ITEM_PRECEDENCE.
 *   - Every row renders strictly one primary resource on a single line; any
 *     additional resources sit behind a quiet "+N" badge that opens an
 *     interactive popover labeling each resource's type (so identically named
 *     entities such as a Host and a Cloud Resource never read as duplicates).
 *   - An active Affected Resources filter promotes a matching resource into
 *     the primary visible slot (preferredResourceKeys).
 *   - Large resource lists cap rendered popover nodes at 25 with a remaining
 *     count footer so hover/click stays instant.
 */

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, opts?: { defaultValue?: string }): string => {
          return opts?.defaultValue ?? key;
        },
      };
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AppLink/AppLink",
  () => {
    return {
      __esModule: true,
      default: (props: {
        to?: { toString: () => string };
        children: ReactNode;
        className?: string;
      }): ReactElement => {
        return React.createElement(
          "a",
          { href: props.to?.toString(), className: props.className },
          props.children,
        );
      },
    };
  },
);

import AffectedResourcesCell, {
  AFFECTED_RESOURCES_MORE_TEST_ID,
  AFFECTED_RESOURCES_POPOVER_ITEM_TEST_ID,
  AFFECTED_RESOURCES_POPOVER_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AffectedResources/AffectedResourcesCell";
import CloudResource from "../../../Models/DatabaseModels/CloudResource";
import Host from "../../../Models/DatabaseModels/Host";
import KubernetesCluster from "../../../Models/DatabaseModels/KubernetesCluster";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import Service from "../../../Models/DatabaseModels/Service";
import Color from "../../../Types/Color";
import { TableCellContext } from "../../../UI/Components/Table/TableCellContext";
import { PROJECT_ID, goTo } from "./SideMenuHarness";

function makeHost(id: string, name: string): Host {
  const host: Host = new Host();
  host._id = id;
  host.name = name;
  return host;
}

function makeCloudResource(id: string, name: string): CloudResource {
  const cloudResource: CloudResource = new CloudResource();
  cloudResource._id = id;
  cloudResource.name = name;
  return cloudResource;
}

function makeCluster(id: string, name: string): KubernetesCluster {
  const cluster: KubernetesCluster = new KubernetesCluster();
  cluster._id = id;
  cluster.name = name;
  return cluster;
}

function makeMonitor(id: string, name: string): Monitor {
  const monitor: Monitor = new Monitor();
  monitor._id = id;
  monitor.name = name;
  return monitor;
}

function makeService(id: string, name: string): Service {
  const service: Service = new Service();
  service._id = id;
  service.name = name;
  service.serviceColor = new Color("#6366f1");
  return service;
}

beforeEach(() => {
  goTo(`/dashboard/${PROJECT_ID}/alerts`);
});

afterEach(() => {
  cleanup();
});

describe("AffectedResourcesCell compact single-line rendering", () => {
  test("a single resource renders alone with no +N badge", () => {
    render(
      <AffectedResourcesCell
        kubernetesClusters={[
          makeCluster("0193c0de-0001-4aaa-8bbb-000000000001", "STG IMS AKS"),
        ]}
      />,
    );

    expect(screen.getAllByRole("link")).toHaveLength(1);
    expect(screen.getByRole("link")).toHaveTextContent("STG IMS AKS");
    expect(screen.queryByTestId(AFFECTED_RESOURCES_MORE_TEST_ID)).toBeNull();
  });

  test("concrete resources precede monitors, with monitors labeled inside the +N popover", async () => {
    render(
      <AffectedResourcesCell
        monitors={[
          makeMonitor(
            "0193c0de-0001-4aaa-8bbb-000000000002",
            "STG IMS AKS - Warning Events",
          ),
        ]}
        kubernetesClusters={[
          makeCluster("0193c0de-0001-4aaa-8bbb-000000000001", "STG IMS AKS"),
        ]}
      />,
    );

    expect(screen.getAllByRole("link")).toHaveLength(1);
    expect(screen.getByRole("link")).toHaveTextContent("STG IMS AKS");

    const moreButton: HTMLElement = screen.getByRole("button", {
      name: "1 more resource",
    });
    expect(moreButton).toHaveTextContent("+1");

    fireEvent.click(moreButton);

    const popover: HTMLElement = await screen.findByTestId(
      AFFECTED_RESOURCES_POPOVER_TEST_ID,
    );
    expect(
      within(popover).getByText("STG IMS AKS - Warning Events"),
    ).toBeInTheDocument();
    expect(within(popover).getByText("Monitor")).toBeInTheDocument();
  });

  test("identically named resources of different types are disambiguated by type label in the popover", async () => {
    render(
      <AffectedResourcesCell
        hosts={[makeHost("0193c0de-0001-4aaa-8bbb-000000000010", "wb-pr-vm01")]}
        cloudResources={[
          makeCloudResource(
            "0193c0de-0001-4aaa-8bbb-000000000011",
            "wb-pr-vm01",
          ),
        ]}
      />,
    );

    expect(screen.getAllByRole("link")).toHaveLength(1);
    expect(screen.getByRole("link")).toHaveTextContent("wb-pr-vm01");

    fireEvent.click(screen.getByTestId(AFFECTED_RESOURCES_MORE_TEST_ID));

    const popover: HTMLElement = await screen.findByTestId(
      AFFECTED_RESOURCES_POPOVER_TEST_ID,
    );
    expect(within(popover).getByText("wb-pr-vm01")).toBeInTheDocument();
    expect(within(popover).getByText("Cloud Resource")).toBeInTheDocument();
  });

  test("preferredResourceKeys promotes a filter-matched resource into the primary slot", async () => {
    const hostId: string = "0193c0de-0001-4aaa-8bbb-000000000020";
    const serviceId: string = "0193c0de-0001-4aaa-8bbb-000000000021";

    render(
      <AffectedResourcesCell
        hosts={[makeHost(hostId, "web-prod-01")]}
        services={[makeService(serviceId, "billing-api")]}
        preferredResourceKeys={[`service:${serviceId}`]}
      />,
    );

    expect(screen.getAllByRole("link")).toHaveLength(1);
    expect(screen.getByRole("link")).toHaveTextContent("billing-api");

    fireEvent.click(screen.getByTestId(AFFECTED_RESOURCES_MORE_TEST_ID));

    const popover: HTMLElement = await screen.findByTestId(
      AFFECTED_RESOURCES_POPOVER_TEST_ID,
    );
    expect(within(popover).getByText("web-prod-01")).toBeInTheDocument();
    expect(within(popover).getByText("Host")).toBeInTheDocument();
  });

  test("caps popover rows at 25 and reports remaining resources in a footer note", async () => {
    const hosts: Array<Host> = Array.from(
      { length: 30 },
      (_: unknown, index: number): Host => {
        return makeHost(
          `0193c0de-0001-4aaa-8bbb-${String(index + 1).padStart(12, "0")}`,
          `host-${index + 1}`,
        );
      },
    );

    render(<AffectedResourcesCell hosts={hosts} />);

    expect(screen.getByRole("link")).toHaveTextContent("host-1");

    const moreButton: HTMLElement = screen.getByRole("button", {
      name: "29 more resources",
    });
    expect(moreButton).toHaveTextContent("+29");

    fireEvent.click(moreButton);

    const popover: HTMLElement = await screen.findByTestId(
      AFFECTED_RESOURCES_POPOVER_TEST_ID,
    );
    expect(
      within(popover).getAllByTestId(AFFECTED_RESOURCES_POPOVER_ITEM_TEST_ID),
    ).toHaveLength(25);
    expect(within(popover).getByText("4 more resources")).toBeInTheDocument();
  });

  test("renders a quiet dash inside a table cell when nothing is attached", () => {
    render(
      <TableCellContext.Provider value={true}>
        <AffectedResourcesCell />
      </TableCellContext.Provider>,
    );

    expect(screen.queryByRole("link")).toBeNull();
    expect(screen.getByText("No resources.")).toBeInTheDocument();
  });
});
