import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { cleanup, render, screen, within } from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import {
  NetworkTopologyEdge,
  NetworkTopologyNode,
} from "../../../Types/Monitor/SnmpMonitor/NetworkTopology";
import NetworkDeviceDetailPanel from "../../../../App/FeatureSet/Dashboard/src/Components/Topology/NetworkDeviceDetailPanel";
import NetworkLinkDetailPanel from "../../../../App/FeatureSet/Dashboard/src/Components/Topology/NetworkLinkDetailPanel";

/*
 * THE SPEED EACH END OF A LINK NEGOTIATED, IN THE MAP'S DRAWERS (#13659).
 *
 * A port that came up at 100 Mbps where 1 Gbps was expected is the classic
 * cabling or auto-negotiation fault, and the interface row has always known
 * it. These assert what a network engineer reads:
 *
 *   - the link drawer gives each end a Speed row, after its status and
 *     before the utilization that is a share of it, with no row at all for
 *     an end whose port reports none - and never the far end's speed in its
 *     place, since the drawer shows both ends side by side;
 *   - each line of the device drawer's Links list names the port and then
 *     its speed, and, for an end that reports none (a phone nothing polls,
 *     a device a switch learned), the speed of the port at the other end of
 *     the cable.
 */

const CORE_NODE: NetworkTopologyNode = {
  id: "core-1",
  name: "core-sw-01",
  isManaged: true,
  kind: "device",
  role: "switch",
  status: "up",
};

const ACCESS_NODE: NetworkTopologyNode = {
  id: "access-1",
  name: "access-sw-01",
  isManaged: true,
  kind: "device",
  role: "switch",
  status: "up",
};

const PHONE_NODE: NetworkTopologyNode = {
  id: "unmanaged:lobby-phone",
  name: "lobby-phone",
  isManaged: false,
  kind: "unmanaged",
  role: "phone",
  status: "unknown",
};

const REGISTER_NODE: NetworkTopologyNode = {
  id: "pos-1",
  name: "pos-register-01",
  isManaged: true,
  kind: "device",
  role: "host",
  status: "up",
};

// An uplink: 1 Gbps at the core, and every other fact the drawer shows.
const UPLINK: NetworkTopologyEdge = {
  fromNodeId: CORE_NODE.id,
  toNodeId: ACCESS_NODE.id,
  fromPort: "Gi1/0/1",
  toPort: "Gi0/48",
  protocols: ["lldp"],
  fromInterface: {
    interfaceIndex: 1,
    interfaceName: "Gi1/0/1",
    isOperationallyUp: true,
    isAdministrativelyUp: true,
    speedInMbps: 1000,
    utilizationPercent: 4,
    inRateMbps: 1.2,
    outRateMbps: 0.3,
    errorsPerSecond: 0,
  },
  toInterface: {
    interfaceIndex: 48,
    interfaceName: "Gi0/48",
    isOperationallyUp: true,
    speedInMbps: 1000,
  },
};

// The switch end came up at 100 Mbps; the phone reports nothing.
const PHONE_LINK: NetworkTopologyEdge = {
  fromNodeId: ACCESS_NODE.id,
  toNodeId: PHONE_NODE.id,
  fromPort: "Gi0/4",
  toPort: "SW PORT",
  protocols: ["lldp"],
  fromInterface: {
    interfaceIndex: 4,
    interfaceName: "Gi0/4",
    isOperationallyUp: true,
    speedInMbps: 100,
  },
};

// A register a forwarding table placed, on a port that came up at 100 Mbps.
const LEARNED_LINK: NetworkTopologyEdge = {
  fromNodeId: ACCESS_NODE.id,
  toNodeId: REGISTER_NODE.id,
  fromPort: "Gi0/12",
  protocols: ["fdb"],
  learnedByNodeId: ACCESS_NODE.id,
  parentNodeId: ACCESS_NODE.id,
  fromInterface: {
    interfaceIndex: 12,
    isOperationallyUp: true,
    speedInMbps: 100,
  },
};

const NODE_BY_ID: Map<string, NetworkTopologyNode> = new Map<
  string,
  NetworkTopologyNode
>(
  [CORE_NODE, ACCESS_NODE, PHONE_NODE, REGISTER_NODE].map(
    (node: NetworkTopologyNode): [string, NetworkTopologyNode] => {
      return [node.id, node];
    },
  ),
);

function renderLinkPanel(edge: NetworkTopologyEdge): void {
  render(
    <MemoryRouter>
      <NetworkLinkDetailPanel
        edge={edge}
        fromNode={NODE_BY_ID.get(edge.fromNodeId)}
        toNode={NODE_BY_ID.get(edge.toNodeId)}
        onClose={() => {}}
      />
    </MemoryRouter>,
  );
}

function renderDevicePanel(
  node: NetworkTopologyNode,
  edges: Array<NetworkTopologyEdge>,
): void {
  render(
    <MemoryRouter>
      <NetworkDeviceDetailPanel
        node={node}
        edges={edges}
        nodeById={NODE_BY_ID}
        onClose={() => {}}
        onSelectEdge={() => {}}
      />
    </MemoryRouter>,
  );
}

// The link drawer's section for each end, from end first.
function linkEnds(): Array<HTMLElement> {
  const ends: Array<HTMLElement> = screen.getAllByTestId(
    "network-topology-link-end",
  );
  expect(ends).toHaveLength(2);
  return ends;
}

// The labels of an end's rows, in the order the drawer draws them.
function rowLabels(end: HTMLElement): Array<string> {
  return Array.from(end.querySelectorAll("dt")).map(
    (label: Element): string => {
      return label.textContent || "";
    },
  );
}

// The value drawn beside `label` in an end's section.
function valueOf(end: HTMLElement, label: string): string {
  const row: HTMLElement = within(end).getByText(label, { selector: "dt" })
    .parentElement as HTMLElement;
  return row.querySelector("dd")?.textContent || "";
}

afterEach(() => {
  cleanup();
});

describe("the link drawer gives each end the speed its port negotiated", () => {
  test("after the status rows and before the utilization that is a share of it", () => {
    renderLinkPanel(UPLINK);

    const [core, access] = linkEnds() as [HTMLElement, HTMLElement];
    expect(within(core).getByText("core-sw-01")).toBeInTheDocument();
    expect(rowLabels(core)).toEqual([
      "Operational status",
      "Admin status",
      "Speed",
      "Utilization",
      "In rate",
      "Out rate",
      "Errors",
    ]);
    // The no-break space keeps "1 Gbps" on one line.
    expect(valueOf(core, "Speed")).toBe("1\u00A0Gbps");
    expect(rowLabels(access)).toEqual(["Operational status", "Speed"]);
    expect(valueOf(access, "Speed")).toBe("1\u00A0Gbps");
  });

  test("a port that came up at 100 Mbps reads 100 Mbps", () => {
    renderLinkPanel(PHONE_LINK);

    const [access] = linkEnds() as [HTMLElement, HTMLElement];
    expect(valueOf(access, "Speed")).toBe("100\u00A0Mbps");
  });

  test("an end that reports no speed has no Speed row, and never the far end's", () => {
    renderLinkPanel(PHONE_LINK);

    const [access, phone] = linkEnds() as [HTMLElement, HTMLElement];
    expect(rowLabels(access)).toContain("Speed");
    // The phone's end: no interface row at all, so nothing but its port.
    expect(within(phone).getByText("SW PORT")).toBeInTheDocument();
    expect(within(phone).queryByText("Speed")).not.toBeInTheDocument();
    expect(within(phone).queryByText("100 Mbps")).not.toBeInTheDocument();
    expect(
      within(phone).getByText("No interface metrics for this end."),
    ).toBeInTheDocument();
  });

  test.each([
    ["0 (what an agent reports for a port that negotiated nothing)", 0],
    ["negative", -1],
    ["not a number", NaN],
  ])(
    "an end whose speed is %s has no Speed row, and keeps its other rows",
    (_what: string, speed: number) => {
      renderLinkPanel({
        ...UPLINK,
        toInterface: {
          interfaceIndex: 48,
          interfaceName: "Gi0/48",
          isOperationallyUp: false,
          speedInMbps: speed,
        },
      });

      const [, access] = linkEnds() as [HTMLElement, HTMLElement];
      expect(rowLabels(access)).toEqual(["Operational status"]);
      expect(valueOf(access, "Operational status")).toBe("Down");
    },
  );

  test("the speed is set apart as the rates are, so it keeps its order on a right-to-left page", () => {
    renderLinkPanel(UPLINK);

    const [core] = linkEnds() as [HTMLElement, HTMLElement];
    const row: HTMLElement = within(core).getByText("Speed", {
      selector: "dt",
    }).parentElement as HTMLElement;
    expect(within(row).getByText("1 Gbps").tagName).toBe("BDI");
  });
});

describe("the device drawer's links name each port's speed after the port", () => {
  test("a port's own speed, between its name and its traffic", () => {
    renderDevicePanel(CORE_NODE, [UPLINK]);

    expect(
      screen.getByText("Gi1/0/1 · 1 Gbps · 4% · ↓1.2 Mbps ↑0.3 Mbps").tagName,
    ).toBe("BDI");
  });

  test("an end that reports none shows the speed of the switch port at the cable's other end", () => {
    renderDevicePanel(PHONE_NODE, [PHONE_LINK]);

    expect(screen.getByText("Links (1)")).toBeInTheDocument();
    expect(screen.getByText("SW PORT · 100 Mbps")).toBeInTheDocument();
  });

  test("the switch's own drawer shows the same speed for its port", () => {
    renderDevicePanel(ACCESS_NODE, [UPLINK, PHONE_LINK, LEARNED_LINK]);

    expect(screen.getByText("Links (3)")).toBeInTheDocument();
    expect(screen.getByText("Gi0/48 · 1 Gbps")).toBeInTheDocument();
    expect(screen.getByText("Gi0/4 · 100 Mbps")).toBeInTheDocument();
    expect(screen.getByText("Gi0/12 · 100 Mbps")).toBeInTheDocument();
  });

  test("a device a switch learned shows the speed of the port it was learned on", () => {
    renderDevicePanel(REGISTER_NODE, [LEARNED_LINK]);

    expect(screen.getByText("Gi0/12 · 100 Mbps")).toBeInTheDocument();
  });

  test("a link neither end knows the speed of reads as it did before", () => {
    renderDevicePanel(CORE_NODE, [
      {
        ...UPLINK,
        fromInterface: { interfaceIndex: 1, interfaceName: "Gi1/0/1" },
        toInterface: { interfaceIndex: 48, speedInMbps: 0 },
      },
    ]);

    expect(screen.getByText("Gi1/0/1")).toBeInTheDocument();
    expect(screen.queryByText(/bps/)).not.toBeInTheDocument();
  });
});
