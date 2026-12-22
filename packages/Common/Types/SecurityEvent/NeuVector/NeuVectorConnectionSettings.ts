/*
 * THE KEYS OF A NEUVECTOR CONNECTION'S OWN SETTINGS (#11811): what the
 * catalog asks, the connector reads and the Dashboard draws, under one
 * name each.
 *
 * A NeuVector connection receives security events and CVE scan reports
 * pushed through NeuVector's JSON webhook (alertsArePushed), so all
 * controller API settings are optional and only needed when quarantining
 * containers through NeuVector's REST API.
 */

export const NEUVECTOR_CONTROLLER_URL_KEY: string = "controllerUrl";
export const NEUVECTOR_API_KEY_KEY: string = "apiKey";
export const NEUVECTOR_USERNAME_KEY: string = "username";
export const NEUVECTOR_PASSWORD_KEY: string = "password";
export const NEUVECTOR_CA_CERTIFICATE_KEY: string = "caCertificate";

/*
 * Attribute stamped by NeuVectorNormalizer on events tied to a specific
 * container or Kubernetes pod workload (e.g. "payments/checkout-7f9b8c"),
 * read by SecurityConnectionCases to attach the Container entity and group
 * container runtime alerts cleanly.
 */
export const NEUVECTOR_WORKLOAD_ENTITY_ATTRIBUTE: string =
  "neuvector.workload.entity";

/*
 * Attribute carrying the NeuVector event kind (threat, incident, violation,
 * vulnerability-report, compliance, admission-control, exposure-report,
 * containment, event) so PushedConnectionAlerts can tell runtime detections
 * apart from informational lifecycle events (such as Container.Quarantined).
 */
export const NEUVECTOR_EVENT_KIND_ATTRIBUTE: string = "neuvector.event_kind";

/*
 * Whether a NeuVector connection has controller API credentials configured
 * for container quarantine and connection testing.
 */
export function hasNeuVectorControllerConfig(
  config: Record<string, unknown> | null | undefined,
): boolean {
  const url: unknown = config?.[NEUVECTOR_CONTROLLER_URL_KEY];

  return typeof url === "string" && url.trim().length > 0;
}
