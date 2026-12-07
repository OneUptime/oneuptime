import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import ProviderHttpClient, {
  ProviderHttpError,
  ProviderHttpResponse,
} from "../../FeatureSet/Notification/Utils/ProviderHttpClient";
import OutboundFetch, {
  OutboundProxyRefusal,
} from "Common/Server/Utils/OutboundFetch";
import SafeWebhookRequest, {
  WebhookTarget,
} from "Common/Server/Utils/SafeWebhookRequest";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";

describe("ProviderHttpClient", () => {
  let fetchSpy: jest.SpyInstance;
  let resolveTargetSpy: jest.SpyInstance;
  let safeSendSpy: jest.SpyInstance;

  beforeEach(() => {
    fetchSpy = jest.spyOn(OutboundFetch, "fetch");
    resolveTargetSpy = jest.spyOn(SafeWebhookRequest, "resolveTarget");
    safeSendSpy = jest.spyOn(SafeWebhookRequest, "send");
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("mode=public sends through OutboundFetch.fetch and returns normalized status, headers, and body", async () => {
    const mockHeaders: globalThis.Headers = new globalThis.Headers({
      "Content-Type": "application/json",
      "X-Request-Id": "req-123",
    });

    fetchSpy.mockResolvedValue({
      status: 201,
      headers: mockHeaders,
      text: async (): Promise<string> => {
        return '{"id":"msg-1"}';
      },
    } as unknown as globalThis.Response);

    const response: ProviderHttpResponse = await ProviderHttpClient.request({
      providerName: "Telnyx",
      mode: "public",
      url: "https://api.telnyx.com/v2/messages",
      method: "POST",
      headers: {
        Authorization: "Bearer super-secret-key",
        "Content-Type": "application/json",
      },
      body: '{"text":"hello"}',
      maxAttempts: 1,
    });

    expect(response.status).toBe(201);
    expect(response.headers["x-request-id"]).toBe("req-123");
    expect(response.bodyText).toBe('{"id":"msg-1"}');
    expect(response.attempts).toBe(1);
    expect(fetchSpy).toHaveBeenCalledTimes(1);
    expect(resolveTargetSpy).not.toHaveBeenCalled();
  });

  test("mode=private resolves target with allowPrivateNetworkTargets=true and sends via SafeWebhookRequest.send with Buffer body and custom CA", async () => {
    const target: WebhookTarget = {
      url: new globalThis.URL("https://192.168.1.50/api/v2/messages/sms"),
      addresses: [{ address: "192.168.1.50", family: 4 }],
    } as unknown as WebhookTarget;

    resolveTargetSpy.mockResolvedValue(target);
    safeSendSpy.mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        { id: "eagle-42" },
        { "X-Device": "SMSEagle" },
      ),
    );

    const response: ProviderHttpResponse = await ProviderHttpClient.request({
      providerName: "HTTP Template",
      mode: "private",
      url: "https://192.168.1.50/api/v2/messages/sms",
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "access-token": "eagle-token-xyz",
      },
      body: '{"to":["+15551234567"],"text":"Alert"}',
      tls: {
        ca: "-----BEGIN CERTIFICATE-----\nTEST\n-----END CERTIFICATE-----",
        rejectUnauthorized: true,
      },
      maxAttempts: 1,
    });

    expect(resolveTargetSpy).toHaveBeenCalledWith(
      "https://192.168.1.50/api/v2/messages/sms",
      { allowPrivateNetworkTargets: true },
    );
    expect(safeSendSpy).toHaveBeenCalledTimes(1);
    const sendArgs: Array<unknown> = safeSendSpy.mock.calls[0]!;
    expect(sendArgs[0]).toBe(target);
    const sendOptions: Record<string, unknown> = sendArgs[1] as Record<
      string,
      unknown
    >;
    expect(sendOptions["method"]).toBe(HTTPMethod.POST);
    expect(Buffer.isBuffer(sendOptions["data"])).toBe(true);
    expect((sendOptions["data"] as Buffer).toString("utf8")).toBe(
      '{"to":["+15551234567"],"text":"Alert"}',
    );
    expect(sendOptions["tls"]).toEqual({
      ca: "-----BEGIN CERTIFICATE-----\nTEST\n-----END CERTIFICATE-----",
      rejectUnauthorized: true,
    });
    expect(response.status).toBe(200);
    expect(response.headers["x-device"]).toBe("SMSEagle");
    expect(response.bodyText).toBe('{"id":"eagle-42"}');
    expect(fetchSpy).not.toHaveBeenCalled();
  });

  test("retries transient 503 responses and succeeds on subsequent attempt", async () => {
    fetchSpy
      .mockResolvedValueOnce({
        status: 503,
        headers: new globalThis.Headers({ "Retry-After": "0" }),
        text: async (): Promise<string> => {
          return "Service Unavailable";
        },
      } as unknown as globalThis.Response)
      .mockResolvedValueOnce({
        status: 200,
        headers: new globalThis.Headers({}),
        text: async (): Promise<string> => {
          return '{"ok":true}';
        },
      } as unknown as globalThis.Response);

    const response: ProviderHttpResponse = await ProviderHttpClient.request({
      providerName: "Plivo",
      mode: "public",
      url: "https://api.plivo.com/v1/Account/MA123/Message/",
      method: "POST",
      maxAttempts: 3,
    });

    expect(response.status).toBe(200);
    expect(response.attempts).toBe(2);
    expect(fetchSpy).toHaveBeenCalledTimes(2);
  });

  test("does not retry non-retryable 401 responses", async () => {
    fetchSpy.mockResolvedValue({
      status: 401,
      headers: new globalThis.Headers({}),
      text: async (): Promise<string> => {
        return "Unauthorized";
      },
    } as unknown as globalThis.Response);

    const response: ProviderHttpResponse = await ProviderHttpClient.request({
      providerName: "Vonage",
      mode: "public",
      url: "https://rest.nexmo.com/sms/json",
      method: "POST",
      maxAttempts: 3,
    });

    expect(response.status).toBe(401);
    expect(response.attempts).toBe(1);
    expect(fetchSpy).toHaveBeenCalledTimes(1);
  });

  test("scrubs secrets from error messages and preserves ProviderHttpError type", async () => {
    const secret: string = "sk_live_very_secret_token_998877";
    fetchSpy.mockRejectedValue(
      new Error(
        `Connection failed with header Authorization: Bearer ${secret}`,
      ),
    );

    let thrown: unknown = null;

    try {
      await ProviderHttpClient.request({
        providerName: "Sinch",
        mode: "public",
        url: "https://us.sms.api.sinch.com/xms/v1/plan/batches",
        method: "POST",
        maxAttempts: 1,
        secretsToScrub: ProviderHttpClient.collectSecrets({
          apiToken: secret,
          nested: { other: "another-secret-value" },
        }),
      });
    } catch (err: unknown) {
      thrown = err;
    }

    expect(thrown).toBeInstanceOf(ProviderHttpError);
    expect((thrown as Error).message).not.toContain(secret);
    expect((thrown as Error).message).toContain("[redacted]");
  });

  test("wraps OutboundProxyRefusal without leaking secrets", async () => {
    const secret: string = "sms-voice.us-east-1.amazonaws.com";
    fetchSpy.mockRejectedValue(
      new OutboundProxyRefusal({
        destination: `${secret}:443`,
        statusCode: 407,
      }),
    );

    let thrown: unknown = null;

    try {
      await ProviderHttpClient.request({
        providerName: "AWS",
        mode: "public",
        url: "https://sms-voice.us-east-1.amazonaws.com/",
        method: "POST",
        maxAttempts: 1,
        secretsToScrub: [secret],
      });
    } catch (err: unknown) {
      thrown = err;
    }

    expect(thrown).toBeInstanceOf(ProviderHttpError);
    expect((thrown as ProviderHttpError).statusCode).toBe(407);
    expect((thrown as ProviderHttpError).isRetryable).toBe(false);
    expect((thrown as Error).message).not.toContain(secret);
    expect((thrown as Error).message).toContain("[redacted]");
  });

  test("withSlot enforces strict concurrency cap per slotKey", async () => {
    let active: number = 0;
    let peakActive: number = 0;
    const slotKey: string = ProviderHttpClient.buildSlotKey(
      "SMSEagle",
      "192.168.1.50",
    );

    const runTask: (id: number) => Promise<number> = async (
      id: number,
    ): Promise<number> => {
      return await ProviderHttpClient.withSlot(
        slotKey,
        async (): Promise<number> => {
          active++;
          peakActive = Math.max(peakActive, active);
          await new Promise<void>((resolve: () => void) => {
            setTimeout(resolve, 20);
          });
          active--;
          return id;
        },
        2,
      );
    };

    const results: Array<number> = await Promise.all([
      runTask(1),
      runTask(2),
      runTask(3),
      runTask(4),
      runTask(5),
    ]);

    expect(results).toEqual([1, 2, 3, 4, 5]);
    expect(peakActive).toBe(2);
    expect(active).toBe(0);
  });

  test("mode=private unwraps plain-text HTTPResponse bodies instead of double-wrapping in JSON", async () => {
    const target: WebhookTarget = {
      url: new globalThis.URL("http://192.168.1.1/cgi-bin/sms_send"),
      addresses: [{ address: "192.168.1.1", family: 4 }],
    } as unknown as WebhookTarget;

    resolveTargetSpy.mockResolvedValue(target);
    safeSendSpy.mockResolvedValue(
      new HTTPResponse<JSONObject>(200, "OK: queued" as unknown as JSONObject, {
        "Content-Type": "text/plain",
      }),
    );

    const response: ProviderHttpResponse = await ProviderHttpClient.request({
      providerName: "Teltonika",
      mode: "private",
      url: "http://192.168.1.1/cgi-bin/sms_send",
      method: "GET",
      maxAttempts: 1,
    });

    expect(response.status).toBe(200);
    expect(response.bodyText).toBe("OK: queued");
  });

  test("scrub truncates very long bodies and collapses whitespace", () => {
    const longText: string = `  secret-token-1234   ${"x".repeat(700)}  `;
    const scrubbed: string = ProviderHttpClient.scrub(longText, [
      "secret-token-1234",
    ]);

    expect(scrubbed).not.toContain("secret-token-1234");
    expect(scrubbed.startsWith("[redacted] ")).toBe(true);
    expect(scrubbed.endsWith("...")).toBe(true);
    expect(scrubbed.length).toBeLessThanOrEqual(503);
  });
});
