import "@testing-library/jest-dom";
import { afterEach, beforeAll, describe, expect, test } from "@jest/globals";
import { cleanup, render, screen, within } from "@testing-library/react";
import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import fs from "fs";
import path from "path";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import NetworkTopology, {
  NetworkTopologyEdge,
  NetworkTopologyNode,
} from "../../../Types/Monitor/SnmpMonitor/NetworkTopology";
import { NetworkDeviceRoleIcon } from "../../../Types/NetworkDevice/NetworkDeviceRoleIcon";
import NetworkDeviceGraph from "../../../../App/FeatureSet/Dashboard/src/Components/Topology/NetworkDeviceGraph";
import NetworkDeviceDetailPanel from "../../../../App/FeatureSet/Dashboard/src/Components/Topology/NetworkDeviceDetailPanel";
import {
  RoleIconImage,
  RoleNameWithIcon,
  RoleNodePreview,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkDevice/RoleIcon";
import { ENDPOINT_NODE_ICON_COLOR } from "../../../../App/FeatureSet/Dashboard/src/Components/Topology/NetworkTopologyMeta";

/*
 * A DEVICE ROLE'S ICON WHERE A DEVICE IS SHOWN (#12555), RENDERED.
 *
 * The network map draws a role's icon inside the node's shape - once per
 * icon in the page's defs, used by every node of the role - in place of the
 * interface counts, which are still in the tooltip and the drawer. The
 * legend draws each role's shape with its icon. The drawer, the device list
 * and the device pages name the role beside its icon, so the picture on the
 * map is the one the reader meets everywhere else.
 */

const LOCALES_DIR: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Locales",
);

function readLocale(locale: string): Record<string, string> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Record<string, string>;
}

beforeAll(async () => {
  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: { en: { translation: readLocale("en") } },
    interpolation: { escapeValue: false },
  });
});

afterEach(() => {
  cleanup();
});

function device(
  id: string,
  extra?: Partial<NetworkTopologyNode>,
): NetworkTopologyNode {
  return {
    id: id,
    name: id,
    isManaged: true,
    kind: "device",
    status: "up",
    ...extra,
  };
}

const KIOSK_ROLE: Partial<NetworkTopologyNode> = {
  role: "host",
  roleKey: "kiosk",
  roleLabel: "Kiosk",
  roleShape: "rounded-square",
  roleIcon: "kiosk",
};

const NODES: Array<NetworkTopologyNode> = [
  device("kiosk-1", { ...KIOSK_ROLE, interfacesUp: 1, interfacesDown: 0 }),
  device("kiosk-2", { ...KIOSK_ROLE, status: "down" }),
  device("router-1", { role: "router", roleIcon: "router" }),
  device("switch-1", { role: "switch", interfacesUp: 24, interfacesDown: 1 }),
  {
    id: "printer-ep",
    name: "printer-ep",
    isManaged: false,
    kind: "endpoint",
    status: "unknown",
    roleIcon: "printer",
  },
];

const EDGES: Array<NetworkTopologyEdge> = [
  { fromNodeId: "router-1", toNodeId: "switch-1", protocols: ["lldp"] },
  { fromNodeId: "switch-1", toNodeId: "kiosk-1", protocols: ["lldp"] },
  { fromNodeId: "switch-1", toNodeId: "kiosk-2", protocols: ["lldp"] },
  { fromNodeId: "switch-1", toNodeId: "printer-ep", protocols: ["fdb"] },
];

function renderMap(nodes: Array<NetworkTopologyNode> = NODES): void {
  render(
    <NetworkDeviceGraph
      topology={{ nodes: nodes, edges: EDGES } as unknown as NetworkTopology}
    />,
  );
}

function nodeGroup(id: string): HTMLElement {
  return screen.getByTestId(`network-topology-node-${id}`);
}

function iconUseOf(id: string): Element | null {
  return nodeGroup(id).querySelector("use[data-topology-node-icon]");
}

describe("the network map draws a role's icon inside its node", () => {
  test("a node whose role has an icon uses it; one whose role has none does not", () => {
    renderMap();

    expect(iconUseOf("kiosk-1")).toHaveAttribute(
      "data-topology-node-icon",
      "kiosk",
    );
    expect(iconUseOf("router-1")).toHaveAttribute(
      "data-topology-node-icon",
      "router",
    );
    expect(iconUseOf("switch-1")).toBeNull();
  });

  test("each icon in use is drawn once, as a symbol in the page's defs, and every node of it uses that one", () => {
    renderMap();

    const symbols: Array<Element> = Array.from(
      document.querySelectorAll("defs symbol"),
    ).filter((symbol: Element): boolean => {
      return symbol.id.includes("role-icon");
    });
    const drawn: Array<string> = symbols
      .map((symbol: Element): string => {
        return symbol.id.slice(symbol.id.lastIndexOf("-icon-") + 6);
      })
      .sort();
    expect(symbols).toHaveLength(3);

    for (const id of ["kiosk-1", "kiosk-2", "router-1", "printer-ep"]) {
      const href: string | null = iconUseOf(id)!.getAttribute("href");
      expect(href).toMatch(/^#/);
      const symbol: HTMLElement | null = document.getElementById(
        href!.slice(1),
      );
      expect(symbol).not.toBeNull();
      expect(symbol!.tagName.toLowerCase()).toBe("symbol");
      expect(symbol).toHaveAttribute("viewBox", "0 0 24 24");
      expect(symbol!.closest("defs")).not.toBeNull();
    }
    expect(iconUseOf("kiosk-1")!.getAttribute("href")).toBe(
      iconUseOf("kiosk-2")!.getAttribute("href"),
    );
    // The ids end in the icon key; the three in use, and no other.
    expect(
      drawn.every((suffix: string): boolean => {
        return ["kiosk", "printer", "router"].some((icon: string) => {
          return suffix.endsWith(icon);
        });
      }),
    ).toBe(true);
  });

  test("a map with no icons draws no symbols", () => {
    renderMap([
      device("switch-1", { role: "switch" }),
      device("router-1", { role: "router" }),
    ]);

    expect(
      document.querySelectorAll("use[data-topology-node-icon]"),
    ).toHaveLength(0);
    expect(
      Array.from(document.querySelectorAll("defs symbol")).filter(
        (symbol: Element): boolean => {
          return symbol.id.includes("role-icon");
        },
      ),
    ).toHaveLength(0);
  });

  test("white on a device's status fill, dark on an endpoint's violet", () => {
    renderMap();

    expect(iconUseOf("kiosk-1")).toHaveAttribute("color", "#ffffff");
    expect(iconUseOf("kiosk-2")).toHaveAttribute("color", "#ffffff");
    expect(iconUseOf("printer-ep")).toHaveAttribute(
      "color",
      ENDPOINT_NODE_ICON_COLOR,
    );
  });

  test("the icon is drawn in a square centred on the node, and takes no pointer", () => {
    renderMap();

    const use: Element = iconUseOf("kiosk-1")!;
    const width: number = Number(use.getAttribute("width"));
    expect(width).toBeGreaterThan(0);
    expect(Number(use.getAttribute("height"))).toBe(width);
    expect(use).toHaveAttribute("pointer-events", "none");
  });

  test("the icon takes the place of the interface counts; a node without one keeps them", () => {
    renderMap();

    expect(within(nodeGroup("switch-1")).getByText("24/1")).toBeInTheDocument();
    expect(within(nodeGroup("kiosk-1")).queryByText("1/0")).toBeNull();
  });

  test("the counts are still in the node's tooltip", () => {
    renderMap();

    const title: Element | null = nodeGroup("kiosk-1").querySelector("title");
    expect(title).not.toBeNull();
    expect(title!.textContent || "").toContain("kiosk-1");
    expect(title!.textContent || "").toContain("1 up / 0 down");
  });

  // Several maps on one dashboard: one map's symbols are not another's.
  test("two maps on one page draw from symbols of their own", () => {
    render(
      <>
        <NetworkDeviceGraph
          topology={
            { nodes: NODES, edges: EDGES } as unknown as NetworkTopology
          }
        />
        <NetworkDeviceGraph
          topology={
            { nodes: NODES, edges: EDGES } as unknown as NetworkTopology
          }
        />
      </>,
    );

    const ids: Array<string> = Array.from(
      document.querySelectorAll("defs symbol"),
    )
      .map((symbol: Element): string => {
        return symbol.id;
      })
      .filter((id: string): boolean => {
        return id.includes("role-icon");
      });
    expect(ids).toHaveLength(6);
    expect(new Set(ids).size).toBe(6);
  });
});

describe("the map's key draws each role's shape with its icon", () => {
  function legendItem(text: string): HTMLElement {
    const legend: HTMLElement = screen.getByTestId("network-topology-legend");
    const item: HTMLElement | undefined = within(legend)
      .getAllByRole("listitem")
      .find((candidate: HTMLElement): boolean => {
        return (candidate.textContent || "").includes(text);
      });
    expect(item).toBeDefined();
    return item!;
  }

  test("the kiosk role: its rounded square with the kiosk in it", () => {
    renderMap();

    const swatch: HTMLElement = legendItem("Kiosk");
    expect(
      swatch.querySelector('[data-role-node-shape="rounded-square"]'),
    ).not.toBeNull();
    expect(swatch.querySelector('[data-role-icon="kiosk"]')).not.toBeNull();
  });

  test("the switch role, which has no icon here, its shape alone", () => {
    renderMap();

    const swatch: HTMLElement = legendItem("Switch");
    expect(swatch.querySelector("[data-role-icon]")).toBeNull();
    expect(swatch.querySelector("svg")).not.toBeNull();
  });

  test("a swatch is a picture of the words beside it, hidden from a screen reader", () => {
    renderMap();

    expect(legendItem("Kiosk").querySelector("svg")).toHaveAttribute(
      "aria-hidden",
      "true",
    );
  });
});

describe("the drawer names the role beside its icon", () => {
  function panel(node: NetworkTopologyNode): React.ReactElement {
    return (
      <MemoryRouter>
        <NetworkDeviceDetailPanel
          node={node}
          edges={[]}
          nodeById={new Map<string, NetworkTopologyNode>([[node.id, node]])}
          onClose={() => {}}
          onSelectEdge={() => {}}
          onHideNode={() => {}}
        />
      </MemoryRouter>
    );
  }

  test("a device whose role has an icon: the icon, then the role's name", () => {
    render(panel(device("kiosk-1", { ...KIOSK_ROLE, name: "Lobby kiosk" })));

    const icon: Element | null = document.querySelector(
      'svg[data-role-icon="kiosk"]',
    );
    expect(icon).not.toBeNull();
    expect(icon).toHaveAttribute("aria-hidden", "true");
    expect(icon!.parentElement!.textContent).toContain("Kiosk");
  });

  test("a device whose role has none: the name alone", () => {
    render(panel(device("switch-1", { role: "switch", name: "Core switch" })));

    expect(document.querySelector("svg[data-role-icon]")).toBeNull();
  });
});

describe("RoleNameWithIcon: the role in a list or on a device page", () => {
  test("the icon, hidden from a screen reader, then the name", () => {
    render(<RoleNameWithIcon name="Kiosk" icon="kiosk" />);

    const name: HTMLElement = screen.getByText("Kiosk");
    const icon: Element | null = document.querySelector(
      'svg[data-role-icon="kiosk"]',
    );
    expect(icon).not.toBeNull();
    expect(icon).toHaveAttribute("aria-hidden", "true");
    expect(
      icon!.compareDocumentPosition(name) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  test.each([
    ["no icon", undefined],
    ["an empty one", ""],
    ["one the map cannot draw", "hologram"],
  ])("with %s, the name alone", (_case: string, icon: string | undefined) => {
    render(<RoleNameWithIcon name="Edge Box" icon={icon} />);

    expect(screen.getByText("Edge Box")).toBeInTheDocument();
    expect(document.querySelector("svg")).toBeNull();
  });

  test("the icon in readable grey, the name in the text colour", () => {
    render(<RoleNameWithIcon name="Kiosk" icon="kiosk" />);

    const icon: Element = document.querySelector("svg[data-role-icon]")!;
    expect(icon.getAttribute("class") || "").toContain("text-gray-500");
  });
});

describe("RoleIconImage and RoleNodePreview", () => {
  test("RoleIconImage draws the icon on the 24 grid at the size asked", () => {
    render(
      <RoleIconImage icon={"camera" as NetworkDeviceRoleIcon} size={20} />,
    );

    const svg: Element = document.querySelector("svg")!;
    expect(svg).toHaveAttribute("viewBox", "0 0 24 24");
    expect(svg).toHaveAttribute("width", "20");
    expect(svg).toHaveAttribute("height", "20");
    expect(svg).toHaveAttribute("data-role-icon", "camera");
    expect(svg.querySelector("path")).not.toBeNull();
  });

  test("RoleNodePreview with a name is one picture with that name", () => {
    render(
      <RoleNodePreview
        shape="rounded-square"
        icon="kiosk"
        size={28}
        label="Rounded square, Kiosk"
      />,
    );

    expect(
      screen.getByRole("img", { name: "Rounded square, Kiosk" }),
    ).toBeInTheDocument();
  });

  test("RoleNodePreview without a name is decoration, hidden from a screen reader", () => {
    render(<RoleNodePreview shape="circle" icon={undefined} size={28} />);

    const svg: Element = document.querySelector("svg")!;
    expect(svg).toHaveAttribute("aria-hidden", "true");
    expect(screen.queryByRole("img")).toBeNull();
    expect(svg.querySelector("[data-role-icon]")).toBeNull();
  });
});
