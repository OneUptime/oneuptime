import SafeWebhookRequest, {
  WEBHOOK_MAX_RESPONSE_BYTES,
  WebhookTarget,
} from "../SafeWebhookRequest";
import { isNeverReached } from "../Notification/NeverReachedRequest";
import {
  getWebhookRetryBackoffMs,
  isRetryableWebhookStatusCode,
  WEBHOOK_MAX_RETRIES,
  WEBHOOK_MAX_RETRY_AFTER_MS,
  WEBHOOK_REQUEST_TIMEOUT_MS,
} from "../Notification/WebhookRetryPolicy";
import logger, { EXTERNAL_FAULT } from "../Logger";
import Headers from "../../../Types/API/Headers";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPMethod from "../../../Types/API/HTTPMethod";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import RetryAfter from "../../../Utils/RetryAfter";
import WebhookAddressMask from "../../../Utils/WebhookAddressMask";
import crypto from "crypto";

/*
 * ONE REQUEST TO AN ALERT DESTINATION, SENT AGAIN AS A WEBHOOK IS (#12789).
 *
 * A webhook, PagerDuty's and Opsgenie's APIs, and another OneUptime's: the
 * address is checked as a project's webhook's is and only the address
 * approved is dialled (SafeWebhookRequest) - a master admin added it, so a
 * private address is let through where the server's webhook settings
 * allow it - and the request is sent again by the webhooks' rules
 * (WebhookRetryPolicy, #12031). A webhook's body is signed with its shared
 * secret: X-OneUptime-Signature is "sha256=" and the HMAC-SHA256 of the
 * body, in hex, as a project's webhooks are signed.
 *
 * Answers whether the receiver took it - a 2xx - and, when it did not, what
 * it said, never more of the address than a log keeps: a Slack or Teams
 * webhook's address is its credential. Nothing is thrown.
 */

export interface ServerAlertDestinationPostResult {
  took: boolean;
  statusCode: number;
  // Why it was not taken; null when it was.
  said: string | null;
  // The receiver's answer, when it took it.
  data: JSONObject | JSONArray | null;
}

// The most of a receiver's own words a refusal quotes.
const SAID_MAX_LENGTH: number = 300;

export default class ServerAlertDestinationPost {
  // Waits between attempts. A method of its own, so a test need not wait.
  public static sleep(ms: number): Promise<void> {
    return new Promise<void>((resolve: () => void): void => {
      setTimeout(resolve, ms);
    });
  }

  public static async send(data: {
    url: string;
    body: JSONObject;
    method?: HTTPMethod | undefined;
    headers?: Headers | undefined;
    // Signs the body, as a webhook's events are.
    secret?: string | undefined;
    // X-OneUptime-Event, for a webhook.
    eventType?: string | undefined;
  }): Promise<ServerAlertDestinationPostResult> {
    const notTaken: (
      said: string,
      statusCode?: number,
    ) => ServerAlertDestinationPostResult = (
      said: string,
      statusCode?: number,
    ): ServerAlertDestinationPostResult => {
      return {
        took: false,
        statusCode: statusCode || 0,
        said: WebhookAddressMask.maskIn(said, data.url).slice(
          0,
          SAID_MAX_LENGTH,
        ),
        data: null,
      };
    };

    let target: WebhookTarget;

    try {
      target = await SafeWebhookRequest.resolveTarget(data.url, {
        allowPrivateNetworkTargets: true,
        targetLabel: "Alert destination URL",
      });
    } catch (error) {
      return notTaken(ServerAlertDestinationPost.getMessage(error));
    }

    const headers: Headers = {
      "Content-Type": "application/json",
      "User-Agent": "OneUptime-Webhook/1.0",
      ...(data.headers || {}),
    };

    if (data.eventType) {
      headers["X-OneUptime-Event"] = data.eventType;
    }

    if (data.secret) {
      headers["X-OneUptime-Signature"] = `sha256=${crypto
        .createHmac("sha256", data.secret)
        .update(JSON.stringify(data.body))
        .digest("hex")}`;
    }

    for (let attempt: number = 0; attempt <= WEBHOOK_MAX_RETRIES; attempt++) {
      let response: HTTPResponse<JSONObject> | HTTPErrorResponse;

      try {
        response = await SafeWebhookRequest.send<JSONObject>(target, {
          method: data.method || HTTPMethod.POST,
          data: data.body,
          headers: headers,
          timeout: WEBHOOK_REQUEST_TIMEOUT_MS,
          maxContentLength: WEBHOOK_MAX_RESPONSE_BYTES,
        });
      } catch (error) {
        // It never reached the receiver: nothing was sent, so it is sent again.
        if (attempt < WEBHOOK_MAX_RETRIES && isNeverReached(error)) {
          await ServerAlertDestinationPost.sleep(
            getWebhookRetryBackoffMs(attempt),
          );
          continue;
        }

        logger.warn(
          `An alert destination at ${WebhookAddressMask.mask(data.url)} could not be reached.`,
          EXTERNAL_FAULT,
        );

        return notTaken(ServerAlertDestinationPost.getMessage(error));
      }

      const statusCode: number =
        response instanceof HTTPErrorResponse
          ? response.statusCode || 0
          : response.statusCode;

      if (
        !(response instanceof HTTPErrorResponse) &&
        statusCode >= 200 &&
        statusCode < 300
      ) {
        return {
          took: true,
          statusCode: statusCode,
          said: null,
          data: (response.jsonData as JSONObject | JSONArray) || null,
        };
      }

      if (
        isRetryableWebhookStatusCode(statusCode) &&
        attempt < WEBHOOK_MAX_RETRIES
      ) {
        const retryAfterMs: number | undefined = RetryAfter.msFromHeaders(
          response.headers,
          { minMs: 0, maxMs: WEBHOOK_MAX_RETRY_AFTER_MS },
        );

        await ServerAlertDestinationPost.sleep(
          retryAfterMs !== undefined
            ? retryAfterMs
            : getWebhookRetryBackoffMs(attempt),
        );
        continue;
      }

      logger.warn(
        `An alert destination at ${WebhookAddressMask.mask(data.url)} answered ${statusCode}.`,
        EXTERNAL_FAULT,
      );

      const message: string =
        response instanceof HTTPErrorResponse ? response.message : "";

      return notTaken(
        message
          ? `The receiver answered ${statusCode}: ${message}`
          : `The receiver answered ${statusCode}.`,
        statusCode,
      );
    }

    return notTaken("The receiver did not take it.");
  }

  private static getMessage(error: unknown): string {
    return error instanceof Error && error.message
      ? error.message
      : String(error);
  }
}
