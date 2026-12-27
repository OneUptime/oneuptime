import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  LINK_SATURATION_THRESHOLD_PERCENT,
  linkStateForEdge,
} from "../../FeatureSet/Dashboard/src/Components/Topology/NetworkTopologyMeta";
import {
  RankableInterface,
  rankInterfacesForAttention,
} from "../../FeatureSet/Dashboard/src/Components/NetworkDevice/InterfaceAttentionUtil";
import { NetworkTopologyEdge } from "Common/Types/Monitor/SnmpMonitor/NetworkTopology";

/*
 * THE LINES A WALK ALWAYS WRITES AN INTERFACE'S READINGS ACROSS ARE THE
 * LINES THE DASHBOARD DRAWS.
 *
 * A device walk writes an interface's stored readings (in / out rate,
 * utilization, errors per second) only when they move noticeably, and at
 * least every fifteen minutes (rust/crates/ou-monitor/src/network_device_ports.rs).
 * A small move is not written - unless it crosses a line a reader draws,
 * which is always written:
 *
 *   - utilization reaching or leaving 80%: the map draws the link
 *     saturated (LINK_SATURATION_THRESHOLD_PERCENT), and the device's
 *     interface preview highlights the row;
 *   - errors starting or stopping: the preview ranks an erroring port above
 *     a busy one (InterfaceAttentionUtil).
 *
 * If one of those lines moved without the other, the map could show a link
 * as healthy for fifteen minutes after it saturated. These tests fail
 * first.
 */

const DASHBOARD: string = path.resolve(
  __dirname,
  "../../FeatureSet/Dashboard/src",
);

const RUST_PORTS_SOURCE: string = fs.readFileSync(
  path.resolve(
    __dirname,
    "../../../../rust/crates/ou-monitor/src/network_device_ports.rs",
  ),
  "utf8",
);

const SATURATED_MATCH: RegExpMatchArray | null = RUST_PORTS_SOURCE.match(
  /const SATURATED_FROM_PERCENT: f64 = (\d+(?:\.\d+)?);/,
);

const INTERFACE_SATURATION_THRESHOLD_PERCENT: number = Number(
  SATURATED_MATCH?.[1],
);

function edgeAt(utilizationPercent: number): NetworkTopologyEdge {
  return {
    id: "core-1:access-1",
    fromNodeId: "core-1",
    toNodeId: "access-1",
    protocols: ["lldp"],
    fromInterface: {
      interfaceIndex: 1,
      isOperationallyUp: true,
      utilizationPercent,
    },
  } as unknown as NetworkTopologyEdge;
}

describe("the readings a walk always writes", () => {
  test("the map saturates a link where the write rule draws its line", () => {
    expect(INTERFACE_SATURATION_THRESHOLD_PERCENT).toBe(
      LINK_SATURATION_THRESHOLD_PERCENT,
    );
  });

  test("the map's link changes across the saturation threshold and stays unchanged below it", () => {
    expect(linkStateForEdge(edgeAt(79.9))).toBe("healthy");
    expect(linkStateForEdge(edgeAt(80))).toBe("saturated");
    expect(linkStateForEdge(edgeAt(40))).toBe(linkStateForEdge(edgeAt(42)));
  });

  test("the interface preview highlights a port at the same line", () => {
    const preview: string = fs.readFileSync(
      path.join(
        DASHBOARD,
        "Components/NetworkDevice/DeviceInterfacesPreview.tsx",
      ),
      "utf8",
    );

    expect(preview).toContain(
      `(row.utilizationPercent || 0) >= ${INTERFACE_SATURATION_THRESHOLD_PERCENT}`,
    );
  });

  test("errors move a port ahead of a busy one in the preview's order", () => {
    const busy: RankableInterface = {
      interfaceIndex: 1,
      isOperationallyUp: true,
      isAdministrativelyUp: true,
      utilizationPercent: 95,
      errorsPerSecond: 0,
    };
    const withErrors: RankableInterface = {
      interfaceIndex: 2,
      isOperationallyUp: true,
      isAdministrativelyUp: true,
      utilizationPercent: 1,
      errorsPerSecond: 0.01,
    };

    expect(rankInterfacesForAttention([busy, withErrors], 2)).toEqual([
      withErrors,
      busy,
    ]);
  });
});
