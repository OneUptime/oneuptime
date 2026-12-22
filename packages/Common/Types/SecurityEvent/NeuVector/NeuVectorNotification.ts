import SecurityEventFormat from "../SecurityEventFormat";
import { getPushedConnectionAddress } from "../Connectors/PushedConnectionAddress";

/*
 * HOW NEUVECTOR SENDS ITS SECURITY EVENTS AND CVE REPORTS TO ONEUPTIME (#11811).
 *
 * NeuVector's controller sends webhooks configured under Settings ->
 * Configuration -> Webhooks (Type: JSON) whenever a Response Rule matches
 * (Policy -> Response Rules). NeuVector's webhook sender (controller/common/
 * output.go, v5.7.0) does not support custom HTTP headers: it authenticates
 * with HTTP Basic Auth (Username + Password) and expects HTTP 200 OK.
 *
 * OneUptime accepts HTTP Basic Auth on /security-events/v1/ingest using any
 * non-empty username ("oneuptime") and the project's server telemetry
 * ingestion key as the password, so the secret never appears in the webhook
 * URL.
 */

// Recommended webhook name in NeuVector Settings -> Configuration -> Webhooks.
export const NEUVECTOR_WEBHOOK_NAME: string = "oneuptime";

// Webhook payload format NeuVector must use so OneUptime parses every field.
export const NEUVECTOR_WEBHOOK_TYPE: string = "JSON";

// HTTP Basic Auth username paired with the ingestion key as password.
export const NEUVECTOR_WEBHOOK_BASIC_AUTH_USERNAME: string = "oneuptime";

// The webhook URL for one NeuVector connection (contains no secret).
export function getNeuVectorAlertsAddress(data: {
  ingestUrl: string;
  connectionId: string;
}): string {
  return getPushedConnectionAddress({
    ingestUrl: data.ingestUrl,
    connectionId: data.connectionId,
    format: SecurityEventFormat.NeuVector,
  });
}
