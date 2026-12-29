import { Translator } from "Common/Types/Translator";

/*
 * Pure data helpers behind the security-event dashboard widgets. No React,
 * no fetches — everything here is a function over plain data so the unit
 * tests in App/Tests/Dashboard/SecurityEventsWidgetData.test.ts can hold the
 * aggregation logic (Sankey flow building, limit clamping, severity colors)
 * without rendering anything.
 */

export interface SecurityEventFlowRecord {
  className?: string | undefined;
  severityName?: string | undefined;
  principalHost?: string | undefined;
  targetHost?: string | undefined;
  vendorName?: string | undefined;
}

export interface SecurityEventsFlowNode {
  name: string;
  /*
   * The severity layer's nodes only: OCSF's word for the severity, as the
   * event stores it ("High"). It picks the node's colour, and the widget
   * draws it in the reader's language (getSecurityEventsFlowInLanguage),
   * as the Security Events page's severity pill does (#8295). A source's
   * and a class's node has none: a source is a vendor or a host, and a
   * class is drawn as the Security Events page draws it, as stored.
   */
  severityName?: string | undefined;
}

export interface SecurityEventsFlowLink {
  source: number;
  target: number;
  value: number;
}

export interface SecurityEventsFlowData {
  nodes: Array<SecurityEventsFlowNode>;
  links: Array<SecurityEventsFlowLink>;
}

export const UNKNOWN_FLOW_NAME: string = "unknown";
export const OTHER_FLOW_SOURCE_NAME: string = "other";

// The Sankey caps its source layer at the N most frequent sources.
export const MAX_FLOW_SOURCE_NODES: number = 10;

export const DEFAULT_SECURITY_EVENTS_LIST_LIMIT: number = 10;
export const MAX_SECURITY_EVENTS_LIST_LIMIT: number = 50;

export const DEFAULT_SECURITY_EVENTS_FLOW_MAX_EVENTS: number = 500;
export const MAX_SECURITY_EVENTS_FLOW_MAX_EVENTS: number = 1000;

// Map keys join two node names; NUL cannot appear in event field values.
const KEY_SEPARATOR: string = "\u0000";

function normalizeName(value: string | undefined): string {
  const trimmed: string = (value || "").trim();
  return trimmed || UNKNOWN_FLOW_NAME;
}

/**
 * The source (layer 1) node an event flows out of: the vendor that produced
 * it, falling back to the acting host, falling back to "unknown".
 */
export function getFlowSourceName(record: SecurityEventFlowRecord): string {
  const vendorName: string = (record.vendorName || "").trim();
  if (vendorName) {
    return vendorName;
  }

  const principalHost: string = (record.principalHost || "").trim();
  if (principalHost) {
    return principalHost;
  }

  return UNKNOWN_FLOW_NAME;
}

/**
 * Number of rows the list widget shows: the configured limit, defaulting to
 * 10 and clamped to 1..50.
 */
export function resolveSecurityEventsListLimit(
  limit: number | undefined,
): number {
  const requested: number = Math.floor(
    limit || DEFAULT_SECURITY_EVENTS_LIST_LIMIT,
  );

  return Math.min(Math.max(requested, 1), MAX_SECURITY_EVENTS_LIST_LIMIT);
}

/**
 * Number of events the flow widget fetches: the configured maximum,
 * defaulting to 500 and clamped to 1..1000.
 */
export function resolveSecurityEventsFlowMaxEvents(
  maxEvents: number | undefined,
): number {
  const requested: number = Math.floor(
    maxEvents || DEFAULT_SECURITY_EVENTS_FLOW_MAX_EVENTS,
  );

  return Math.min(Math.max(requested, 1), MAX_SECURITY_EVENTS_FLOW_MAX_EVENTS);
}

/**
 * Color for an OCSF severity name. Critical and Fatal are red, High orange,
 * Medium amber, Low blue; everything else (Informational, Unknown, Other,
 * unrecognized) is neutral gray.
 */
export function getSecurityEventSeverityColor(severityName: string): string {
  const normalized: string = (severityName || "").trim().toLowerCase();

  if (normalized === "critical" || normalized === "fatal") {
    return "#dc2626";
  }

  if (normalized === "high") {
    return "#ea580c";
  }

  if (normalized === "medium") {
    return "#d97706";
  }

  if (normalized === "low") {
    return "#2563eb";
  }

  return "#64748b";
}

/*
 * A security event's severity as the widgets draw it: OCSF's word in the
 * reader's language ("Hoch", "Alta"), as the Security Events page's
 * severity pill draws it (SecurityEventSeverityPill). Every OCSF severity
 * is a product word, never a record of a project's list, so it is looked
 * up; a word OCSF does not have reads as stored (#8295).
 */
export function getSecurityEventSeverityText(
  severityName: string,
  translator: Translator,
): string {
  return translator.translateText(severityName) || severityName;
}

/*
 * The flow with its severity layer in the reader's language: each severity
 * node's name (what its label and the chart's tooltip draw) is the word
 * the Security Events page uses, and its stored English stays on
 * severityName for its colour. The other layers are left as they are.
 */
export function getSecurityEventsFlowInLanguage(
  flow: SecurityEventsFlowData,
  translator: Translator,
): SecurityEventsFlowData {
  return {
    nodes: flow.nodes.map(
      (node: SecurityEventsFlowNode): SecurityEventsFlowNode => {
        if (!node.severityName) {
          return node;
        }

        return {
          ...node,
          name: getSecurityEventSeverityText(node.severityName, translator),
        };
      },
    ),
    links: flow.links,
  };
}

/**
 * Builds the 3-layer Sankey flow the SecurityEventsFlow widget renders:
 *
 *   layer 1: source (vendorName || principalHost || "unknown")
 *   layer 2: OCSF event class name
 *   layer 3: OCSF severity name
 *
 * Links aggregate event counts (source → class, class → severity). Layer 1
 * keeps only the 10 most frequent sources; the rest are bucketed into a
 * single "other" node so a noisy estate cannot explode the diagram.
 *
 * Nodes are returned layer by layer and links reference them by index —
 * exactly the { nodes: [{name}], links: [{source, target, value}] } shape
 * recharts' Sankey wants.
 */
export function buildSecurityEventsFlow(
  records: Array<SecurityEventFlowRecord>,
): SecurityEventsFlowData {
  if (records.length === 0) {
    return { nodes: [], links: [] };
  }

  // Pass 1: how often does each source appear, to pick the kept set.
  const sourceCounts: Map<string, number> = new Map();

  for (const record of records) {
    const sourceName: string = getFlowSourceName(record);
    sourceCounts.set(sourceName, (sourceCounts.get(sourceName) || 0) + 1);
  }

  const rankedSources: Array<string> = Array.from(sourceCounts.entries())
    .sort((a: [string, number], b: [string, number]): number => {
      if (b[1] !== a[1]) {
        return b[1] - a[1];
      }
      // Deterministic order for equal counts.
      return a[0].localeCompare(b[0]);
    })
    .map((entry: [string, number]): string => {
      return entry[0];
    });

  const keptSources: Set<string> = new Set(
    rankedSources.slice(0, MAX_FLOW_SOURCE_NODES),
  );
  const hasOtherBucket: boolean = rankedSources.length > keptSources.size;

  // Pass 2: aggregate link counts between adjacent layers.
  const sourceToClassCounts: Map<string, number> = new Map();
  const classToSeverityCounts: Map<string, number> = new Map();
  const classNames: Array<string> = [];
  const severityNames: Array<string> = [];

  for (const record of records) {
    const rawSourceName: string = getFlowSourceName(record);
    const sourceName: string = keptSources.has(rawSourceName)
      ? rawSourceName
      : OTHER_FLOW_SOURCE_NAME;
    const className: string = normalizeName(record.className);
    const severityName: string = normalizeName(record.severityName);

    if (!classNames.includes(className)) {
      classNames.push(className);
    }

    if (!severityNames.includes(severityName)) {
      severityNames.push(severityName);
    }

    const sourceToClassKey: string = `${sourceName}${KEY_SEPARATOR}${className}`;
    sourceToClassCounts.set(
      sourceToClassKey,
      (sourceToClassCounts.get(sourceToClassKey) || 0) + 1,
    );

    const classToSeverityKey: string = `${className}${KEY_SEPARATOR}${severityName}`;
    classToSeverityCounts.set(
      classToSeverityKey,
      (classToSeverityCounts.get(classToSeverityKey) || 0) + 1,
    );
  }

  /*
   * Node order: kept sources by frequency (with "other" last in the layer),
   * then classes and severities in first-seen order. Indices are per the
   * flat node array, which is what the links reference.
   */
  const sourceLayer: Array<string> = rankedSources.slice(
    0,
    MAX_FLOW_SOURCE_NODES,
  );
  if (hasOtherBucket) {
    sourceLayer.push(OTHER_FLOW_SOURCE_NAME);
  }

  const nodes: Array<SecurityEventsFlowNode> = [];
  const sourceIndexByName: Map<string, number> = new Map();
  const classIndexByName: Map<string, number> = new Map();
  const severityIndexByName: Map<string, number> = new Map();

  for (const sourceName of sourceLayer) {
    sourceIndexByName.set(sourceName, nodes.length);
    nodes.push({ name: sourceName });
  }

  for (const className of classNames) {
    classIndexByName.set(className, nodes.length);
    nodes.push({ name: className });
  }

  for (const severityName of severityNames) {
    severityIndexByName.set(severityName, nodes.length);
    nodes.push({ name: severityName, severityName: severityName });
  }

  const links: Array<SecurityEventsFlowLink> = [];

  for (const [key, value] of sourceToClassCounts.entries()) {
    const [sourceName, className] = key.split(KEY_SEPARATOR) as [
      string,
      string,
    ];
    links.push({
      source: sourceIndexByName.get(sourceName)!,
      target: classIndexByName.get(className)!,
      value: value,
    });
  }

  for (const [key, value] of classToSeverityCounts.entries()) {
    const [className, severityName] = key.split(KEY_SEPARATOR) as [
      string,
      string,
    ];
    links.push({
      source: classIndexByName.get(className)!,
      target: severityIndexByName.get(severityName)!,
      value: value,
    });
  }

  return { nodes, links };
}

/*
 * THE ROOM THE FLOW'S LABELS HAVE (issue #22008).
 *
 * Its three layers - sources, classes, severities - are spread over the
 * widget's width, each node's label right of it: in the room before the next
 * layer, or, for a severity, in a margin past it. That margin is what the
 * longest severity needs, and in a narrow widget a share of the width, so
 * the classes keep a word of theirs.
 */
export const SECURITY_EVENTS_FLOW_LAYER_COUNT: number = 3;
export const SECURITY_EVENTS_FLOW_MARGIN_IN_PX: number = 8;
export const SECURITY_EVENTS_FLOW_NODE_WIDTH_IN_PX: number = 8;
export const SECURITY_EVENTS_FLOW_LABEL_GAP_IN_PX: number = 4;

const WIDEST_SEVERITY_LABEL_IN_PX: number = 92;
const SEVERITY_LABEL_SHARE_OF_WIDTH: number = 0.3;

// What a widget's card takes of its width: its border and its padding.
const WIDGET_CARD_CHROME_WIDTH_IN_PX: number = 26;

export interface SecurityEventsFlowLabelRoom {
  betweenLayersInPx: number;
  pastSeveritiesInPx: number;
}

export function getSecurityEventsFlowLabelRoom(
  widgetWidthInPx: number,
): SecurityEventsFlowLabelRoom {
  const flowWidth: number = Math.max(
    widgetWidthInPx - WIDGET_CARD_CHROME_WIDTH_IN_PX,
    0,
  );
  const pastSeveritiesInPx: number = Math.min(
    WIDEST_SEVERITY_LABEL_IN_PX,
    Math.round(flowWidth * SEVERITY_LABEL_SHARE_OF_WIDTH),
  );
  const betweenLayers: number =
    (flowWidth -
      SECURITY_EVENTS_FLOW_MARGIN_IN_PX -
      SECURITY_EVENTS_FLOW_LAYER_COUNT * SECURITY_EVENTS_FLOW_NODE_WIDTH_IN_PX -
      SECURITY_EVENTS_FLOW_LABEL_GAP_IN_PX -
      pastSeveritiesInPx) /
    (SECURITY_EVENTS_FLOW_LAYER_COUNT - 1);

  return {
    // Clear of the next layer's node by as much as of its own.
    betweenLayersInPx: Math.max(
      betweenLayers - 2 * SECURITY_EVENTS_FLOW_LABEL_GAP_IN_PX,
      0,
    ),
    pastSeveritiesInPx,
  };
}
