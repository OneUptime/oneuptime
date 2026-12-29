import { describe, expect, test } from "@jest/globals";
import {
  MAX_FLOW_SOURCE_NODES,
  OTHER_FLOW_SOURCE_NAME,
  SECURITY_EVENTS_FLOW_LABEL_GAP_IN_PX,
  SECURITY_EVENTS_FLOW_LAYER_COUNT,
  SECURITY_EVENTS_FLOW_MARGIN_IN_PX,
  SECURITY_EVENTS_FLOW_NODE_WIDTH_IN_PX,
  SecurityEventFlowRecord,
  SecurityEventsFlowData,
  SecurityEventsFlowLabelRoom,
  SecurityEventsFlowLink,
  SecurityEventsFlowNode,
  UNKNOWN_FLOW_NAME,
  buildSecurityEventsFlow,
  getFlowSourceName,
  getSecurityEventSeverityColor,
  getSecurityEventsFlowLabelRoom,
  resolveSecurityEventsFlowMaxEvents,
  resolveSecurityEventsListLimit,
} from "../../FeatureSet/Dashboard/src/Components/Dashboard/Components/SecurityEventsWidgetData";

function makeRecord(
  overrides: Partial<SecurityEventFlowRecord> = {},
): SecurityEventFlowRecord {
  return {
    vendorName: "Google SecOps",
    className: "Authentication",
    severityName: "High",
    principalHost: "host-1",
    targetHost: "host-2",
    ...overrides,
  };
}

function nodeNames(flow: SecurityEventsFlowData): Array<string> {
  return flow.nodes.map((node: SecurityEventsFlowNode): string => {
    return node.name;
  });
}

function findLink(
  flow: SecurityEventsFlowData,
  sourceName: string,
  targetName: string,
): SecurityEventsFlowLink | undefined {
  const names: Array<string> = nodeNames(flow);
  return flow.links.find((link: SecurityEventsFlowLink): boolean => {
    return (
      names[link.source] === sourceName && names[link.target] === targetName
    );
  });
}

describe("SecurityEventsWidgetData.buildSecurityEventsFlow", () => {
  test("returns empty flow for empty input", () => {
    const flow: SecurityEventsFlowData = buildSecurityEventsFlow([]);

    expect(flow).toEqual({ nodes: [], links: [] });
  });

  test("aggregates identical events into single links with counts", () => {
    const flow: SecurityEventsFlowData = buildSecurityEventsFlow([
      makeRecord(),
      makeRecord(),
      makeRecord({ severityName: "Critical" }),
    ]);

    // One source, one class, two severities.
    expect(nodeNames(flow)).toEqual([
      "Google SecOps",
      "Authentication",
      "High",
      "Critical",
    ]);

    // source -> class carries all three events.
    expect(findLink(flow, "Google SecOps", "Authentication")?.value).toBe(3);

    // class -> severity splits by severity.
    expect(findLink(flow, "Authentication", "High")?.value).toBe(2);
    expect(findLink(flow, "Authentication", "Critical")?.value).toBe(1);

    expect(flow.links).toHaveLength(3);
  });

  test("links reference nodes by index into the flat node array", () => {
    const flow: SecurityEventsFlowData = buildSecurityEventsFlow([
      makeRecord({ vendorName: "Vendor A" }),
      makeRecord({ vendorName: "Vendor B", className: "DNS Activity" }),
    ]);

    for (const link of flow.links) {
      expect(link.source).toBeGreaterThanOrEqual(0);
      expect(link.source).toBeLessThan(flow.nodes.length);
      expect(link.target).toBeGreaterThanOrEqual(0);
      expect(link.target).toBeLessThan(flow.nodes.length);
      // Sankey layers only flow forward.
      expect(link.source).toBeLessThan(link.target);
    }

    expect(findLink(flow, "Vendor A", "Authentication")?.value).toBe(1);
    expect(findLink(flow, "Vendor B", "DNS Activity")?.value).toBe(1);
    expect(findLink(flow, "Authentication", "High")?.value).toBe(1);
    expect(findLink(flow, "DNS Activity", "High")?.value).toBe(1);
  });

  test("source falls back from vendorName to principalHost to unknown", () => {
    expect(getFlowSourceName(makeRecord())).toBe("Google SecOps");
    expect(getFlowSourceName(makeRecord({ vendorName: "" }))).toBe("host-1");
    expect(
      getFlowSourceName(makeRecord({ vendorName: "  ", principalHost: "" })),
    ).toBe(UNKNOWN_FLOW_NAME);
  });

  test("missing class and severity names are normalized to unknown", () => {
    const flow: SecurityEventsFlowData = buildSecurityEventsFlow([
      makeRecord({ className: "", severityName: undefined }),
    ]);

    expect(nodeNames(flow)).toEqual([
      "Google SecOps",
      UNKNOWN_FLOW_NAME,
      UNKNOWN_FLOW_NAME,
    ]);
    expect(flow.links).toHaveLength(2);
  });

  test("buckets sources beyond the 10 most frequent into other", () => {
    const records: Array<SecurityEventFlowRecord> = [];

    // 12 distinct sources: source-1 appears 13 times, source-2 12 times, ...
    for (let sourceIndex: number = 1; sourceIndex <= 12; sourceIndex++) {
      const occurrences: number = 14 - sourceIndex;
      for (let occurrence: number = 0; occurrence < occurrences; occurrence++) {
        records.push(makeRecord({ vendorName: `source-${sourceIndex}` }));
      }
    }

    const flow: SecurityEventsFlowData = buildSecurityEventsFlow(records);
    const names: Array<string> = nodeNames(flow);

    // 10 kept sources + "other" + 1 class + 1 severity.
    expect(flow.nodes).toHaveLength(MAX_FLOW_SOURCE_NODES + 1 + 1 + 1);

    for (let sourceIndex: number = 1; sourceIndex <= 10; sourceIndex++) {
      expect(names).toContain(`source-${sourceIndex}`);
    }
    expect(names).not.toContain("source-11");
    expect(names).not.toContain("source-12");
    expect(names).toContain(OTHER_FLOW_SOURCE_NAME);

    // "other" aggregates the two dropped sources (3 + 2 events).
    expect(
      findLink(flow, OTHER_FLOW_SOURCE_NAME, "Authentication")?.value,
    ).toBe(5);

    // Kept sources keep their own counts.
    expect(findLink(flow, "source-1", "Authentication")?.value).toBe(13);
  });

  test("keeps exactly 10 sources without an other bucket when 10 exist", () => {
    const records: Array<SecurityEventFlowRecord> = [];

    for (let sourceIndex: number = 1; sourceIndex <= 10; sourceIndex++) {
      records.push(makeRecord({ vendorName: `source-${sourceIndex}` }));
    }

    const flow: SecurityEventsFlowData = buildSecurityEventsFlow(records);

    expect(nodeNames(flow)).not.toContain(OTHER_FLOW_SOURCE_NAME);
    // 10 sources + 1 class + 1 severity.
    expect(flow.nodes).toHaveLength(12);
  });
});

describe("SecurityEventsWidgetData.resolveSecurityEventsListLimit", () => {
  test("defaults to 10 and caps at 50", () => {
    expect(resolveSecurityEventsListLimit(undefined)).toBe(10);
    expect(resolveSecurityEventsListLimit(0)).toBe(10);
    expect(resolveSecurityEventsListLimit(25)).toBe(25);
    expect(resolveSecurityEventsListLimit(500)).toBe(50);
    expect(resolveSecurityEventsListLimit(-5)).toBe(1);
  });
});

describe("SecurityEventsWidgetData.resolveSecurityEventsFlowMaxEvents", () => {
  test("defaults to 500 and caps at 1000", () => {
    expect(resolveSecurityEventsFlowMaxEvents(undefined)).toBe(500);
    expect(resolveSecurityEventsFlowMaxEvents(0)).toBe(500);
    expect(resolveSecurityEventsFlowMaxEvents(750)).toBe(750);
    expect(resolveSecurityEventsFlowMaxEvents(5000)).toBe(1000);
    expect(resolveSecurityEventsFlowMaxEvents(-1)).toBe(1);
  });
});

describe("SecurityEventsWidgetData.getSecurityEventSeverityColor", () => {
  test("maps severities to their colors, defaulting to gray", () => {
    expect(getSecurityEventSeverityColor("Critical")).toBe("#dc2626");
    expect(getSecurityEventSeverityColor("Fatal")).toBe("#dc2626");
    expect(getSecurityEventSeverityColor("High")).toBe("#ea580c");
    expect(getSecurityEventSeverityColor("Medium")).toBe("#d97706");
    expect(getSecurityEventSeverityColor("Low")).toBe("#2563eb");
    expect(getSecurityEventSeverityColor("Informational")).toBe("#64748b");
    expect(getSecurityEventSeverityColor("Unknown")).toBe("#64748b");
    expect(getSecurityEventSeverityColor("")).toBe("#64748b");
  });
});

/*
 * The flow's labels were cut to the same 90 pixels at every width (issue
 * #22008): in a widget four columns wide they ran over the next layer's
 * nodes, and in a wide one they were cut with room to spare.
 */
describe("SecurityEventsWidgetData.getSecurityEventsFlowLabelRoom", () => {
  // The room the three layers, their labels and the margins take together.
  function widthTaken(room: SecurityEventsFlowLabelRoom): number {
    return (
      SECURITY_EVENTS_FLOW_MARGIN_IN_PX +
      SECURITY_EVENTS_FLOW_LAYER_COUNT * SECURITY_EVENTS_FLOW_NODE_WIDTH_IN_PX +
      (SECURITY_EVENTS_FLOW_LAYER_COUNT - 1) *
        (room.betweenLayersInPx + 2 * SECURITY_EVENTS_FLOW_LABEL_GAP_IN_PX) +
      SECURITY_EVENTS_FLOW_LABEL_GAP_IN_PX +
      room.pastSeveritiesInPx
    );
  }

  test("every label keeps clear of the next layer, and all of them fit the widget, at every width", () => {
    // Four columns of a laptop's board beside the side menu, up to a wall's.
    for (let width: number = 270; width <= 2500; width += 10) {
      const room: SecurityEventsFlowLabelRoom =
        getSecurityEventsFlowLabelRoom(width);

      expect([width, widthTaken(room) <= width]).toEqual([width, true]);
      // A word of a class: "Authen…" at the least.
      expect([width, room.betweenLayersInPx >= 45]).toEqual([width, true]);
    }
  });

  test("a wider widget has longer labels, and a severity no more than the longest one needs", () => {
    const narrow: SecurityEventsFlowLabelRoom =
      getSecurityEventsFlowLabelRoom(280);
    const wide: SecurityEventsFlowLabelRoom =
      getSecurityEventsFlowLabelRoom(900);
    const wall: SecurityEventsFlowLabelRoom =
      getSecurityEventsFlowLabelRoom(2000);

    expect(wide.betweenLayersInPx).toBeGreaterThan(narrow.betweenLayersInPx);
    expect(wall.betweenLayersInPx).toBeGreaterThan(wide.betweenLayersInPx);
    expect(narrow.pastSeveritiesInPx).toBeLessThan(wide.pastSeveritiesInPx);
    expect(wall.pastSeveritiesInPx).toBe(wide.pastSeveritiesInPx);
  });

  test("a widget not measured yet has no room, and no room below nothing", () => {
    expect(getSecurityEventsFlowLabelRoom(0)).toEqual({
      betweenLayersInPx: 0,
      pastSeveritiesInPx: 0,
    });
  });
});
