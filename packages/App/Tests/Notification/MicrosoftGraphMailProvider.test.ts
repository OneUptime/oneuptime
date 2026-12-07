import { describe, expect, test, beforeEach, afterEach } from "@jest/globals";
import URL from "Common/Types/API/URL";
import Email from "Common/Types/Email";
import EmailMessage from "Common/Types/Email/EmailMessage";
import EmailServer from "Common/Types/Email/EmailServer";
import MailTransportType from "Common/Types/Email/MailTransportType";
import OAuthProviderType from "Common/Types/Email/OAuthProviderType";
import SMTPAuthenticationType from "Common/Types/Email/SMTPAuthenticationType";
import MicrosoftGraphMailProvider, {
  GraphSendException,
} from "../../FeatureSet/Notification/Services/MailProviders/MicrosoftGraphMailProvider";
import SMTPOAuthService from "../../FeatureSet/Notification/Services/SMTPOAuthService";
import { EmailInlineImage } from "Common/Server/Utils/Mail/EmailInlineImages";

/*
 * These tests exercise the throttling defenses added to the Graph transport:
 *   - the per-mailbox concurrency gate (keeps us under Graph's
 *     MailboxConcurrency limit, the root cause of the 429 we hit in prod), and
 *   - the Retry-After-aware retry loop (only retries transient failures, and
 *     waits exactly as long as Graph asks).
 *
 * The Graph HTTP call is faked via a stubbed global.fetch, and the OAuth token
 * fetch is stubbed so no real network/Redis is touched.
 */

/*
 * Captured before any test spies on the global, so helpers can schedule real
 * (near-instant) timers regardless of what a test does to setTimeout.
 */
const realSetTimeout: typeof setTimeout = global.setTimeout;

/*
 * MicrosoftGraphMailProvider.MAX_RETRIES — the total number of attempts made
 * before a retryable failure is surfaced. Mirrored here so the assertions read
 * meaningfully; kept in sync with the source constant.
 */
const MAX_RETRIES: number = 4;

// MicrosoftGraphMailProvider.MAX_CONCURRENT_PER_MAILBOX.
const MAX_CONCURRENT_PER_MAILBOX: number = 3;

type FakeResponseOptions = {
  retryAfter?: string | undefined;
  body?: string | undefined;
};

/**
 * Build a minimal object shaped like the parts of `Response` the provider
 * reads: status, a case-insensitive headers.get(), and text().
 */
function makeResponse(
  status: number,
  options?: FakeResponseOptions | undefined,
): Response {
  const headers: Map<string, string> = new Map<string, string>();
  if (options?.retryAfter !== undefined) {
    headers.set("retry-after", options.retryAfter);
  }

  return {
    status,
    headers: {
      get: (name: string): string | null => {
        return headers.get(name.toLowerCase()) ?? null;
      },
    },
    text: (): Promise<string> => {
      return Promise.resolve(options?.body ?? "");
    },
  } as unknown as Response;
}

function makeEmailServer(
  fromEmail: string = "sender@contoso.com",
): EmailServer {
  return {
    transportType: MailTransportType.MicrosoftGraph,
    username: fromEmail,
    password: undefined,
    fromEmail: new Email(fromEmail),
    fromName: "OneUptime Alerts",
    authType: SMTPAuthenticationType.OAuth,
    clientId: "client-id",
    clientSecret: "client-secret",
    tokenUrl: URL.fromString(
      "https://login.microsoftonline.com/tenant/oauth2/v2.0/token",
    ),
    scope: "https://graph.microsoft.com/.default",
    oauthProviderType: OAuthProviderType.ClientCredentials,
  };
}

function makeMail(toEmail: string = "recipient@example.com"): EmailMessage {
  return {
    toEmail: new Email(toEmail),
    subject: "Incident: API is down",
    body: "<p>Your monitor is down.</p>",
    vars: {},
  };
}

/**
 * Replace setTimeout with a version that fires (almost) immediately but records
 * the delay each caller *asked* for. Lets us assert the Retry-After value drove
 * the backoff without waiting real seconds. Returns the recorded delays.
 */
function installInstantTimersRecordingDelays(): number[] {
  const requestedDelays: number[] = [];
  jest.spyOn(global, "setTimeout").mockImplementation(((
    callback: (...args: Array<unknown>) => void,
    ms?: number,
  ) => {
    requestedDelays.push(ms ?? 0);
    return realSetTimeout(callback, 0);
  }) as unknown as typeof setTimeout);
  return requestedDelays;
}

describe("MicrosoftGraphMailProvider", () => {
  let fetchMock: jest.Mock;
  const originalFetch: typeof fetch = global.fetch;

  beforeEach(() => {
    jest
      .spyOn(SMTPOAuthService, "getAccessToken")
      .mockResolvedValue("fake-access-token");

    fetchMock = jest.fn();
    global.fetch = fetchMock as unknown as typeof fetch;
  });

  afterEach(() => {
    jest.restoreAllMocks();
    global.fetch = originalFetch;
  });

  test("sends via Graph and resolves on HTTP 202", async () => {
    fetchMock.mockResolvedValue(makeResponse(202));

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    await provider.send(makeMail("recipient@example.com"), makeEmailServer());

    expect(fetchMock).toHaveBeenCalledTimes(1);

    const [calledUrl, init] = fetchMock.mock.calls[0] as [string, RequestInit];

    // Posts to the sender mailbox's sendMail endpoint with the bearer token.
    expect(calledUrl).toContain("/users/sender%40contoso.com/sendMail");
    expect(init.method).toBe("POST");
    expect((init.headers as Record<string, string>)["Authorization"]).toBe(
      "Bearer fake-access-token",
    );

    const payload: {
      message: { subject: string; toRecipients: Array<unknown> };
    } = JSON.parse(init.body as string);
    expect(payload.message.subject).toBe("Incident: API is down");
    expect(payload.message.toRecipients).toHaveLength(1);
  });

  test("does NOT retry non-retryable errors (403 Forbidden)", async () => {
    fetchMock.mockResolvedValue(
      makeResponse(403, {
        body: JSON.stringify({
          error: {
            code: "ErrorAccessDenied",
            message: "Access is denied.",
          },
        }),
      }),
    );

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    await expect(provider.send(makeMail(), makeEmailServer())).rejects.toThrow(
      /403|Forbidden/,
    );

    /*
     * A permission error will fail identically on every retry — so exactly one
     * attempt should be made.
     */
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  test("surfaces an actionable message that includes Graph's detail", async () => {
    fetchMock.mockResolvedValue(
      makeResponse(403, {
        body: JSON.stringify({
          error: { code: "ErrorAccessDenied", message: "Access is denied." },
        }),
      }),
    );

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    await expect(provider.send(makeMail(), makeEmailServer())).rejects.toThrow(
      /Mail\.Send/,
    );
  });

  test("retries a 429 and succeeds when a later attempt returns 202", async () => {
    const requestedDelays: number[] = installInstantTimersRecordingDelays();

    fetchMock
      .mockResolvedValueOnce(makeResponse(429, { retryAfter: "0" }))
      .mockResolvedValueOnce(makeResponse(202));

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    await provider.send(makeMail(), makeEmailServer());

    expect(fetchMock).toHaveBeenCalledTimes(2);
    // "0" waits a second, never a retry at once (issue #8928).
    expect(requestedDelays).toContain(1000);
    expect(requestedDelays).not.toContain(0);
  });

  test("retries a transient 5xx and succeeds", async () => {
    installInstantTimersRecordingDelays();

    fetchMock
      .mockResolvedValueOnce(makeResponse(503, { retryAfter: "0" }))
      .mockResolvedValueOnce(makeResponse(202));

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    await provider.send(makeMail(), makeEmailServer());

    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  test("gives up after MAX_RETRIES on a persistent 429", async () => {
    installInstantTimersRecordingDelays();
    fetchMock.mockResolvedValue(makeResponse(429, { retryAfter: "0" }));

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    await expect(provider.send(makeMail(), makeEmailServer())).rejects.toThrow(
      /rate-limited|429/,
    );

    expect(fetchMock).toHaveBeenCalledTimes(MAX_RETRIES);
  });

  test("honors Graph's Retry-After header for the backoff delay", async () => {
    /*
     * 7 seconds is deliberately outside any value the default exponential
     * backoff can produce (attempt backoffs land in 1-2s / 2-3s / 4-5s),
     * so seeing a 7000ms scheduled delay proves the header drove the wait.
     */
    const requestedDelays: number[] = installInstantTimersRecordingDelays();

    fetchMock
      .mockResolvedValueOnce(makeResponse(429, { retryAfter: "7" }))
      .mockResolvedValueOnce(makeResponse(202));

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    await provider.send(makeMail(), makeEmailServer());

    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(requestedDelays).toContain(7000);
  });

  test("retries network errors (transient) and can recover", async () => {
    installInstantTimersRecordingDelays();

    fetchMock
      .mockRejectedValueOnce(new Error("socket hang up"))
      .mockResolvedValueOnce(makeResponse(202));

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    await provider.send(makeMail(), makeEmailServer());

    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  test("retries request timeouts (AbortError) and can recover", async () => {
    installInstantTimersRecordingDelays();

    const abortError: Error = new Error("The operation was aborted");
    abortError.name = "AbortError";

    fetchMock
      .mockRejectedValueOnce(abortError)
      .mockResolvedValueOnce(makeResponse(202));

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    await provider.send(makeMail(), makeEmailServer());

    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  test("caps concurrent sendMail requests per mailbox", async () => {
    let inFlight: number = 0;
    let maxInFlight: number = 0;

    fetchMock.mockImplementation(async () => {
      inFlight++;
      maxInFlight = Math.max(maxInFlight, inFlight);
      // Hold the request open briefly so callers actually overlap.
      await new Promise<void>((resolve: () => void) => {
        realSetTimeout(resolve, 15);
      });
      inFlight--;
      return makeResponse(202);
    });

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();
    const server: EmailServer = makeEmailServer("blast@contoso.com");

    // Fire many sends through the SAME mailbox at once.
    const sends: Array<Promise<string | null>> = Array.from(
      { length: 6 },
      () => {
        return provider.send(makeMail(), server);
      },
    );

    await Promise.all(sends);

    // All six eventually go out...
    expect(fetchMock).toHaveBeenCalledTimes(6);
    // ...but never more than the per-mailbox cap are in flight simultaneously.
    expect(maxInFlight).toBe(MAX_CONCURRENT_PER_MAILBOX);
  });

  test("requires OAuth credentials", async () => {
    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    const server: EmailServer = makeEmailServer();
    server.clientId = undefined;

    await expect(provider.send(makeMail(), server)).rejects.toThrow(
      /OAuth credentials/,
    );

    // Should fail before any network call.
    expect(fetchMock).not.toHaveBeenCalled();
  });

  test("honors Retry-After on every retryable attempt, not just the first", async () => {
    const requestedDelays: number[] = installInstantTimersRecordingDelays();

    fetchMock
      .mockResolvedValueOnce(makeResponse(429, { retryAfter: "2" }))
      .mockResolvedValueOnce(makeResponse(429, { retryAfter: "2" }))
      .mockResolvedValueOnce(makeResponse(202));

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    await provider.send(makeMail(), makeEmailServer());

    expect(fetchMock).toHaveBeenCalledTimes(3);
    // Both retries waited the header's 2000ms — proves it's honored per-attempt.
    expect(
      requestedDelays.filter((delay: number) => {
        return delay === 2000;
      }),
    ).toHaveLength(2);
  });

  test("caps the honored Retry-After at MAX_RETRY_WAIT_MS (60s)", async () => {
    const requestedDelays: number[] = installInstantTimersRecordingDelays();

    fetchMock
      .mockResolvedValueOnce(makeResponse(429, { retryAfter: "120" }))
      .mockResolvedValueOnce(makeResponse(202));

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    await provider.send(makeMail(), makeEmailServer());

    expect(fetchMock).toHaveBeenCalledTimes(2);
    // 120s asked, but the backoff is clamped to the 60s cap.
    expect(requestedDelays).toContain(60000);
  });

  test("honors an HTTP-date Retry-After, waiting until then (issue #8928)", async () => {
    const requestedDelays: number[] = installInstantTimersRecordingDelays();
    /*
     * Nine seconds ahead, to the second the date can name: the wait is
     * rounded up to whole seconds, so it is exactly 9000ms. The clock stands
     * still on a whole second for that. A date names whole seconds only, so
     * had the clock passed into the next second between writing the header
     * and the provider reading it, under 8 seconds would be left, and a wait
     * of 8000ms would be the right one.
     */
    const now: number = Math.floor(Date.now() / 1000) * 1000;
    jest.spyOn(Date, "now").mockReturnValue(now);
    const retryAt: string = new Date(now + 9000).toUTCString();

    fetchMock
      .mockResolvedValueOnce(makeResponse(429, { retryAfter: retryAt }))
      .mockResolvedValueOnce(makeResponse(202));

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    await provider.send(makeMail(), makeEmailServer());

    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(requestedDelays).toContain(9000);
  });

  /*
   * Issue #8928: Number() read "  " as 0 - a retry at once - and "1.5" as a
   * second and a half. RFC 9110 allows digits only, or a date, so these fall
   * back to the attempt-1 exponential backoff (1000-2000ms).
   */
  test.each([["1.5"], ["-5"], ["5 seconds"], ["0x10"], ["  "]])(
    "falls back to exponential backoff for a Retry-After of %j",
    async (retryAfter: string) => {
      const requestedDelays: number[] = installInstantTimersRecordingDelays();

      fetchMock
        .mockResolvedValueOnce(makeResponse(429, { retryAfter: retryAfter }))
        .mockResolvedValueOnce(makeResponse(202));

      const provider: MicrosoftGraphMailProvider =
        new MicrosoftGraphMailProvider();

      await provider.send(makeMail(), makeEmailServer());

      expect(fetchMock).toHaveBeenCalledTimes(2);
      expect(
        requestedDelays.some((delay: number) => {
          return delay >= 1000 && delay < 2000;
        }),
      ).toBe(true);
      expect(requestedDelays).not.toContain(0);
      expect(requestedDelays).not.toContain(1500);
    },
  );

  test('falls back to exponential backoff for a non-finite Retry-After ("Infinity")', async () => {
    const requestedDelays: number[] = installInstantTimersRecordingDelays();

    fetchMock
      .mockResolvedValueOnce(makeResponse(429, { retryAfter: "Infinity" }))
      .mockResolvedValueOnce(makeResponse(202));

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    await provider.send(makeMail(), makeEmailServer());

    expect(fetchMock).toHaveBeenCalledTimes(2);
    /*
     * "Infinity" parses to a non-finite number and must be rejected, using
     * exponential backoff (1000-2000ms) rather than being clamped to the 60s cap.
     */
    expect(requestedDelays).not.toContain(60000);
    expect(
      requestedDelays.some((delay: number) => {
        return delay >= 1000 && delay < 2000;
      }),
    ).toBe(true);
  });

  test("retries a transient 408 Request Timeout and recovers", async () => {
    installInstantTimersRecordingDelays();

    fetchMock
      .mockResolvedValueOnce(makeResponse(408, { retryAfter: "0" }))
      .mockResolvedValueOnce(makeResponse(202));

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    await provider.send(makeMail(), makeEmailServer());

    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  test("does NOT retry a 401 and surfaces token/tenant guidance", async () => {
    fetchMock.mockResolvedValue(
      makeResponse(401, {
        body: JSON.stringify({
          error: { code: "InvalidAuthenticationToken", message: "bad token" },
        }),
      }),
    );

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    await expect(provider.send(makeMail(), makeEmailServer())).rejects.toThrow(
      /401|Tenant ID/,
    );

    // Auth failure is non-retryable — exactly one attempt.
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  test("does NOT retry a 404 and points at the sender mailbox", async () => {
    fetchMock.mockResolvedValue(
      makeResponse(404, {
        body: JSON.stringify({
          error: { code: "ErrorInvalidUser", message: "not found" },
        }),
      }),
    );

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    await expect(provider.send(makeMail(), makeEmailServer())).rejects.toThrow(
      /licensed Exchange Online mailbox/,
    );

    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  test("exhausts retries on a persistent 5xx and surfaces the HTTP status", async () => {
    installInstantTimersRecordingDelays();
    fetchMock.mockResolvedValue(makeResponse(503, { retryAfter: "0" }));

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    await expect(provider.send(makeMail(), makeEmailServer())).rejects.toThrow(
      /HTTP 503/,
    );

    expect(fetchMock).toHaveBeenCalledTimes(MAX_RETRIES);
  });

  test("gates are independent per mailbox", async () => {
    let inFlight: number = 0;
    let maxInFlight: number = 0;

    fetchMock.mockImplementation(async () => {
      inFlight++;
      maxInFlight = Math.max(maxInFlight, inFlight);
      await new Promise<void>((resolve: () => void) => {
        realSetTimeout(resolve, 15);
      });
      inFlight--;
      return makeResponse(202);
    });

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();
    const serverA: EmailServer = makeEmailServer("a@contoso.com");
    const serverB: EmailServer = makeEmailServer("b@contoso.com");

    // 3 through each of two distinct mailboxes — neither gate blocks the other.
    const sends: Array<Promise<string | null>> = [
      ...Array.from({ length: 3 }, () => {
        return provider.send(makeMail(), serverA);
      }),
      ...Array.from({ length: 3 }, () => {
        return provider.send(makeMail(), serverB);
      }),
    ];

    await Promise.all(sends);

    expect(fetchMock).toHaveBeenCalledTimes(6);
    // All 6 overlap (2 mailboxes × cap of 3) — a single global counter would cap at 3.
    expect(maxInFlight).toBe(2 * MAX_CONCURRENT_PER_MAILBOX);
  });

  test("releases the mailbox slot when the OAuth token fetch fails", async () => {
    const tokenError: Error = new Error("token fetch failed");
    // beforeEach already replaced getAccessToken with a jest mock resolving a token.
    const tokenMock: jest.Mock =
      SMTPOAuthService.getAccessToken as unknown as jest.Mock;

    /*
     * Fail the token fetch MAX_CONCURRENT_PER_MAILBOX times in a row. If the
     * concurrency slot leaked on failure, the counter would reach the cap and the
     * final send would block forever (test timeout). It succeeding proves every
     * failed send released its slot via the finally block.
     */
    for (let i: number = 0; i < MAX_CONCURRENT_PER_MAILBOX; i++) {
      tokenMock.mockRejectedValueOnce(tokenError);
    }
    fetchMock.mockResolvedValue(makeResponse(202));

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();
    const server: EmailServer = makeEmailServer("leaky@contoso.com");

    for (let i: number = 0; i < MAX_CONCURRENT_PER_MAILBOX; i++) {
      await expect(provider.send(makeMail(), server)).rejects.toThrow(
        /token fetch failed/,
      );
    }

    // Token failed before any HTTP call was made.
    expect(fetchMock).not.toHaveBeenCalled();

    // Slots were released, so this send acquires immediately and succeeds.
    await provider.send(makeMail(), server);
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  test("bounds total time to the caller-supplied timeout", async () => {
    /*
     * With a 0ms deadline, the retry loop must give up immediately rather than
     * grinding through MAX_RETRIES on a persistent throttle. Uses instant timers
     * so a bug (ignoring the deadline) would still finish, but with the wrong
     * fetch count — the assertion, not wall-clock, catches the regression.
     */
    installInstantTimersRecordingDelays();
    fetchMock.mockResolvedValue(makeResponse(429, { retryAfter: "0" }));

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    await expect(
      provider.send(makeMail(), makeEmailServer(), { timeoutMs: 0 }),
    ).rejects.toThrow();

    // Deadline already passed → no retries beyond the first attempt.
    expect(fetchMock.mock.calls.length).toBeLessThan(MAX_RETRIES);
  });

  /*
   * A screenshot in an incident description is sent as an inline attachment
   * the HTML points at by Content-ID (see EmailInlineImages), as it is over
   * SMTP and SendGrid.
   */
  test("attaches inline images with their Content-IDs", async () => {
    fetchMock.mockResolvedValue(makeResponse(202));

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();
    const mail: EmailMessage = {
      ...makeMail(),
      body: '<p>Timeout</p><img src="cid:0f8e6f5c-1d1b-4a5e-9c4f-3b2a1c0d9e8f@oneuptime" alt="">',
    };

    await provider.send(mail, makeEmailServer(), {
      inlineImages: [
        {
          contentId: "0f8e6f5c-1d1b-4a5e-9c4f-3b2a1c0d9e8f@oneuptime",
          fileName: "image-1.png",
          mimeType: "image/png",
          base64:
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
          byteLength: 70,
        },
      ],
    });

    const [, init] = fetchMock.mock.calls[0] as [string, RequestInit];
    const payload: {
      message: {
        body: { contentType: string; content: string };
        attachments?: Array<Record<string, unknown>>;
      };
    } = JSON.parse(init.body as string);

    expect(payload.message.body).toEqual({
      contentType: "HTML",
      content: mail.body,
    });
    expect(payload.message.attachments).toEqual([
      {
        "@odata.type": "#microsoft.graph.fileAttachment",
        name: "image-1.png",
        contentType: "image/png",
        contentBytes:
          "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
        contentId: "0f8e6f5c-1d1b-4a5e-9c4f-3b2a1c0d9e8f@oneuptime",
        isInline: true,
      },
    ]);
  });

  test("sends no attachments when there are no inline images", async () => {
    fetchMock.mockResolvedValue(makeResponse(202));

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    await provider.send(makeMail(), makeEmailServer(), { inlineImages: [] });
    await provider.send(makeMail(), makeEmailServer());

    for (const call of fetchMock.mock.calls) {
      const payload: { message: Record<string, unknown> } = JSON.parse(
        (call as [string, RequestInit])[1].body as string,
      );

      expect(Object.keys(payload.message)).not.toContain("attachments");
    }
  });

  test("sends the inline images again on every retry", async () => {
    installInstantTimersRecordingDelays();
    fetchMock
      .mockResolvedValueOnce(makeResponse(503))
      .mockResolvedValueOnce(makeResponse(202));

    const provider: MicrosoftGraphMailProvider =
      new MicrosoftGraphMailProvider();

    await provider.send(makeMail(), makeEmailServer(), {
      inlineImages: [
        {
          contentId: "a@oneuptime",
          fileName: "image-1.gif",
          mimeType: "image/gif",
          base64: "R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7",
          byteLength: 42,
        },
      ],
    });

    expect(fetchMock).toHaveBeenCalledTimes(2);

    for (const call of fetchMock.mock.calls) {
      const payload: {
        message: { attachments: Array<{ contentId: string }> };
      } = JSON.parse((call as [string, RequestInit])[1].body as string);

      expect(payload.message.attachments).toHaveLength(1);
      expect(payload.message.attachments[0]!.contentId).toBe("a@oneuptime");
    }
  });

  /*
   * Whether Graph refused the email for its inline images
   * (InlineImageRefusal): MailService then sends it once more without them.
   * Never retried here with them - the same request would be refused again.
   */
  describe("a refusal of the inline images", () => {
    const LOGO_IMAGE: EmailInlineImage = {
      contentId: "logo@oneuptime",
      fileName: "oneuptime-logo.png",
      mimeType: "image/png",
      base64:
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
      byteLength: 70,
    };

    const ATTACHMENT_REFUSAL: string = JSON.stringify({
      error: {
        code: "RequestBodyRead",
        message:
          "The property 'contentId' does not exist on type 'microsoft.graph.attachment'.",
      },
    });

    async function thrownBySend(
      inlineImages: Array<EmailInlineImage>,
    ): Promise<GraphSendException> {
      const provider: MicrosoftGraphMailProvider =
        new MicrosoftGraphMailProvider();
      let thrown: unknown = undefined;

      try {
        await provider.send(makeMail(), makeEmailServer(), {
          inlineImages: inlineImages,
        });
      } catch (error) {
        thrown = error;
      }

      expect(thrown).toBeInstanceOf(GraphSendException);

      return thrown as GraphSendException;
    }

    test("a 400 naming an attachment, of an email with inline images: flagged, and sent once", async () => {
      fetchMock.mockResolvedValue(
        makeResponse(400, { body: ATTACHMENT_REFUSAL }),
      );

      const thrown: GraphSendException = await thrownBySend([LOGO_IMAGE]);

      expect(thrown.refusedInlineImages).toBe(true);
      expect(thrown.isRetryable).toBe(false);
      expect(thrown.message).toBe(
        "Microsoft Graph sendMail failed with HTTP 400. RequestBodyRead The property 'contentId' does not exist on type 'microsoft.graph.attachment'.",
      );
      expect(fetchMock).toHaveBeenCalledTimes(1);
    });

    test("the same answer to an email with no inline images is not about them", async () => {
      fetchMock.mockResolvedValue(
        makeResponse(400, { body: ATTACHMENT_REFUSAL }),
      );

      expect((await thrownBySend([])).refusedInlineImages).toBe(false);
    });

    test("413, too large with them: flagged", async () => {
      fetchMock.mockResolvedValue(
        makeResponse(413, {
          body: JSON.stringify({
            error: { code: "RequestEntityTooLarge", message: "Too large." },
          }),
        }),
      );

      const thrown: GraphSendException = await thrownBySend([LOGO_IMAGE]);

      expect(thrown.refusedInlineImages).toBe(true);
      expect(fetchMock).toHaveBeenCalledTimes(1);
    });

    test("a 403 is about the app's permission, not the images", async () => {
      fetchMock.mockResolvedValue(
        makeResponse(403, {
          body: JSON.stringify({
            error: {
              code: "ErrorAccessDenied",
              message: "Access is denied.",
            },
          }),
        }),
      );

      expect((await thrownBySend([LOGO_IMAGE])).refusedInlineImages).toBe(
        false,
      );
    });

    test("throttling, retried until Graph is given up on, is not about them", async () => {
      installInstantTimersRecordingDelays();
      fetchMock.mockResolvedValue(makeResponse(429, { retryAfter: "0" }));

      const thrown: GraphSendException = await thrownBySend([LOGO_IMAGE]);

      expect(thrown.refusedInlineImages).toBe(false);
      expect(fetchMock).toHaveBeenCalledTimes(MAX_RETRIES);
    });
  });
});
