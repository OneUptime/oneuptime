import CloudResourceService from "../../../../Server/Services/CloudResourceService";
import ProjectService from "../../../../Server/Services/ProjectService";
import logger from "../../../../Server/Utils/Logger";
import DnsResolutionCache from "../../../../Server/Utils/Monitor/DnsResolutionCache";
import SecurityEdgeRanges from "../../../../Server/Utils/SecurityBlocklist/SecurityEdgeRanges";
import SecurityOwnLoadBalancers from "../../../../Server/Utils/SecurityEvent/SecurityOwnLoadBalancers";
import SecurityTrustedProxies from "../../../../Server/Utils/SecurityEvent/SecurityTrustedProxies";
import CloudResource from "../../../../Models/DatabaseModels/CloudResource";
import Project from "../../../../Models/DatabaseModels/Project";
import ObjectID from "../../../../Types/ObjectID";
import NormalizedSecurityEvent from "../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import { TrustedProxies } from "../../../../Utils/SecurityEvent/ClientAddressTrust";
import {
  TraceScanSpan,
  buildTraceSecurityEvents,
} from "../../../../Utils/SecurityEvent/TelemetryScan/TraceSignals";
import { getJestSpyOn } from "../../../Spy";
import { answerCloudResourceQuery } from "./StoredCloudInventory";
import { expect, jest } from "@jest/globals";

/*
 * A REQUEST READ THROUGH A PROJECT'S PROXIES, AS A SCAN READS IT, for the
 * tests that hold Security Events' trust of a cloud's load balancers to
 * that cloud's recorded answers.
 *
 * The project's inventory is the rows a test stores (StoredCloudInventory),
 * answered to the reader's own queries; its settings are the columns a
 * test gives; it connected no edge, and its load balancers' names resolve
 * to nothing. Everything after that is real: the trusted proxies the scans
 * read (SecurityTrustedProxies), and the trace scan's own reading of a
 * span with an attack in it.
 */

export const SCANNED_PROJECT_ID: ObjectID = new ObjectID(
  "11492000-0000-4000-8000-000000000001",
);

// Whose address a client writes into X-Forwarded-For, and the client's own.
export const VICTIM: string = "198.51.100.7";
export const CLIENT: string = "203.0.113.7";

export function useStoredInventory(rows: ReadonlyArray<CloudResource>): void {
  getJestSpyOn(CloudResourceService, "findBy").mockImplementation(
    (async (args: { query: Record<string, unknown>; limit?: unknown }) => {
      return answerCloudResourceQuery(rows, args);
    }) as never,
  );
}

export function useScannedProject(columns: Partial<Project>): void {
  const project: Project = new Project();
  Object.assign(project, columns);

  getJestSpyOn(ProjectService, "findOneById").mockResolvedValue(
    project as never,
  );
}

// A request with an attack in it, through a connection from `peer`, carrying `forwardedFor`.
export function attackSpan(peer: string, forwardedFor: string): TraceScanSpan {
  return {
    traceId: "4bf92f3577b34da6a3ce929d0e0e4736",
    spanId: "00f067aa0ba902b7",
    parentSpanId: "",
    sessionId: "",
    name: "GET /download",
    kind: "SPAN_KIND_SERVER",
    durationMs: 12,
    startTime: new Date("2026-11-29T10:00:00.000Z"),
    serviceId: "0192f1a0-0000-7000-8000-00000000c001",
    serviceType: "OpenTelemetry",
    isLlmSpan: false,
    llmUserMessagePreview: "",
    llmUserId: "",
    llmSystem: "",
    llmRequestModel: "",
    llmOperation: "",
    attributes: {
      "http.request.method": "GET",
      "url.path": "/download",
      "url.query": "file=../../../../etc/passwd",
      "http.response.status_code": "404",
      "network.peer.address": peer,
      ...(forwardedFor
        ? { "http.request.header.x-forwarded-for": forwardedFor }
        : {}),
    },
  };
}

// The one event a scan reads from the span, with the proxies it read it with.
export async function scanThroughProxies(
  peer: string,
  forwardedFor: string,
): Promise<{ event: NormalizedSecurityEvent; proxies: TrustedProxies }> {
  const proxies: TrustedProxies =
    await SecurityTrustedProxies.getForProject(SCANNED_PROJECT_ID);
  const events: Array<NormalizedSecurityEvent> = buildTraceSecurityEvents(
    attackSpan(peer, forwardedFor),
    { trustedProxies: proxies },
  );

  expect(events).toHaveLength(1);

  return { event: events[0]!, proxies };
}

// Before each test: quiet logs, no edge, names that resolve to nothing, nothing kept.
export function setUpScan(): void {
  for (const silenced of ["debug", "info", "warn", "error"]) {
    getJestSpyOn(logger, silenced).mockImplementation((): void => {
      return undefined;
    });
  }

  SecurityOwnLoadBalancers.setDnsCacheForTests(
    new DnsResolutionCache({
      resolver: async (): Promise<Array<string>> => {
        return [];
      },
    }),
  );
  getJestSpyOn(SecurityEdgeRanges, "findConnectedEdges").mockResolvedValue(
    [] as never,
  );
  useScannedProject({ securityTrustPrivateAddresses: false });
  SecurityTrustedProxies.clearCache();
}

export function tearDownScan(): void {
  SecurityTrustedProxies.clearCache();
  SecurityOwnLoadBalancers.setDnsCacheForTests(new DnsResolutionCache());
  jest.restoreAllMocks();
}
