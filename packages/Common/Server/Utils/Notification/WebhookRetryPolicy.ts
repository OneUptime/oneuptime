/*
 * HOW A WEBHOOK IS SENT AGAIN (#12031, #12947).
 *
 * Each attempt waits up to 10 seconds for the receiver. An event the
 * receiver never got - its connection refused while it restarts - and a
 * 429 or a 5xx are sent again, at most twice, after 1 second and then 2,
 * or after the receiver's Retry-After when it says one, never longer than
 * 5 seconds. A timeout, a reset or a hang-up may come after the receiver
 * took the event, and is never sent again.
 *
 * The project's webhooks are sent by it (Notification's WebhookService),
 * and so are OneUptime's own alerts to an alert destination (#12789,
 * ServerAlertDestinationPost).
 */

export const WEBHOOK_REQUEST_TIMEOUT_MS: number = 10_000;
export const WEBHOOK_MAX_RETRIES: number = 2;
export const WEBHOOK_RETRY_BASE_DELAY_MS: number = 1_000;
export const WEBHOOK_MAX_RETRY_AFTER_MS: number = 5_000;

export function isRetryableWebhookStatusCode(statusCode: number): boolean {
  return statusCode === 429 || (statusCode >= 500 && statusCode <= 599);
}

// How long to wait before the attempt after `attempt` (0 for the first).
export function getWebhookRetryBackoffMs(attempt: number): number {
  return Math.min(
    WEBHOOK_MAX_RETRY_AFTER_MS,
    WEBHOOK_RETRY_BASE_DELAY_MS * Math.pow(2, attempt),
  );
}
