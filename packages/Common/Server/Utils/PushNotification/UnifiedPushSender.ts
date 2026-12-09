import HTTPMethod from "../../../Types/API/HTTPMethod";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import SafeWebhookRequest, { WebhookTarget } from "../SafeWebhookRequest";
import UnifiedPushCrypto, {
  UnifiedPushSubscription,
} from "./UnifiedPushCrypto";

export interface UnifiedPushSendResult {
  statusCode: number;
}

export class UnifiedPushHttpError extends Error {
  public readonly statusCode: number;

  public constructor(statusCode: number, message: string) {
    super(message);
    this.name = "UnifiedPushHttpError";
    this.statusCode = statusCode;
  }
}

const UNIFIED_PUSH_TIMEOUT_MS: number = 15 * 1000;
const UNIFIED_PUSH_TTL_SECONDS: string = String(24 * 60 * 60);

/**
 * Sends RFC 8291 (`aes128gcm`) encrypted push payloads to a self-hosted or
 * public UnifiedPush distributor endpoint (such as ntfy, NextPush, or an
 * internal MQTT-to-UnifiedPush bridge) through OneUptime's DNS-pinned
 * `SafeWebhookRequest` egress guard.
 */
export default class UnifiedPushSender {
  public static scrubEndpoint(message: string, endpoint: string): string {
    if (!endpoint) {
      return message;
    }

    return message.split(endpoint).join("[unifiedpush endpoint]");
  }

  public static async send(data: {
    subscription: UnifiedPushSubscription;
    payload: JSONObject;
    isCriticalAlert?: boolean | undefined;
    ttlSeconds?: number | undefined;
  }): Promise<UnifiedPushSendResult> {
    const target: WebhookTarget = await SafeWebhookRequest.resolveTarget(
      data.subscription.endpoint,
      {
        allowPrivateNetworkTargets: true,
        targetLabel: "UnifiedPush endpoint URL",
      },
    );

    const plaintext: Buffer = Buffer.from(JSON.stringify(data.payload), "utf8");
    const encryptedBody: Buffer = UnifiedPushCrypto.encryptAes128Gcm({
      plaintext: plaintext,
      p256dh: data.subscription.keys.p256dh,
      auth: data.subscription.keys.auth,
    });

    const ttl: string =
      data.ttlSeconds !== undefined
        ? String(Math.max(0, Math.floor(data.ttlSeconds)))
        : UNIFIED_PUSH_TTL_SECONDS;

    const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
      await SafeWebhookRequest.send<JSONObject>(target, {
        method: HTTPMethod.POST,
        data: encryptedBody,
        headers: {
          "Content-Type": "application/octet-stream",
          "Content-Encoding": "aes128gcm",
          TTL: ttl,
          Urgency: data.isCriticalAlert ? "high" : "normal",
        },
        timeout: UNIFIED_PUSH_TIMEOUT_MS,
      });

    if (response instanceof HTTPErrorResponse) {
      throw new UnifiedPushHttpError(
        response.statusCode,
        `UnifiedPush distributor returned HTTP ${response.statusCode}.`,
      );
    }

    return {
      statusCode: response.statusCode,
    };
  }
}
