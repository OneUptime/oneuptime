// Set required env vars before importing anything that pulls Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.com";
process.env["PROBE_KEY"] = "test-probe-key";

import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      error: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
    },
  };
});

import { SpyInstance } from "jest-mock";
import CertificateRevocationChecker, {
  CertificateRevocationCheckResult,
  MAX_ANSWER_CACHE_TIME_IN_MS,
} from "../../../../Utils/Monitors/CertificateRevocation/CertificateRevocationChecker";
import RevocationHttpClient, {
  RevocationDownload,
  RevocationFetchError,
  RevocationFetchOptions,
  RevocationValidators,
} from "../../../../Utils/Monitors/CertificateRevocation/RevocationHttpClient";
import {
  CRL_URL,
  OCSP_URL,
  RevocationTestPki,
  cleanupRevocationTestPki,
  generateRevocationTestPki,
} from "./RevocationTestPki";
import CertificateRevocationCheckMethod from "Common/Types/Monitor/SSLMonitor/CertificateRevocationCheckMethod";
import CertificateRevocationStatus from "Common/Types/Monitor/SSLMonitor/CertificateRevocationStatus";

/*
 * The order the probe asks in - stapled OCSP, the OCSP responder, the CRL -
 * what it does when a source has no answer, and what it caches. The network
 * is replaced at RevocationHttpClient.fetch (OCSP) and .download (CRLs);
 * the answers behind it come from a real CA database, so the OCSP requests
 * the probe builds are answered by OpenSSL's own responder.
 */

type Handler = (options: RevocationFetchOptions) => Promise<Buffer>;

let pki: RevocationTestPki;
let fetchSpy: SpyInstance<typeof RevocationHttpClient.fetch>;
let downloadSpy: SpyInstance<typeof RevocationHttpClient.download>;

const unreachable: Handler = async (): Promise<Buffer> => {
  throw new RevocationFetchError("could not be reached (Cannot Find Host.)");
};

const ocspFromCa: Handler = async (
  options: RevocationFetchOptions,
): Promise<Buffer> => {
  return pki.answerOcspRequest(options.body as Buffer);
};

const crlFromCa: Handler = async (): Promise<Buffer> => {
  return pki.crlDer;
};

// The CRL's server: it names each copy it sends by this ETag.
const CRL_ETAG: string = '"int-crl-1"';

function serve(handlers: { ocsp?: Handler; crl?: Handler }): void {
  fetchSpy.mockImplementation(
    async (options: RevocationFetchOptions): Promise<Buffer> => {
      if (options.url === OCSP_URL) {
        return await (handlers.ocsp || unreachable)(options);
      }

      throw new Error(`Unexpected URL ${options.url}`);
    },
  );
  downloadSpy.mockImplementation(
    async (options: RevocationFetchOptions): Promise<RevocationDownload> => {
      if (options.url === CRL_URL) {
        return {
          isUnchanged: false,
          body: await (handlers.crl || unreachable)(options),
          validators: { etag: CRL_ETAG },
        };
      }

      throw new Error(`Unexpected URL ${options.url}`);
    },
  );
}

// Requests to a URL: OCSP requests and CRL downloads.
function fetchesOf(url: string): number {
  return [...fetchSpy.mock.calls, ...downloadSpy.mock.calls].filter(
    (call: [RevocationFetchOptions, (RevocationValidators | undefined)?]) => {
      return call[0].url === url;
    },
  ).length;
}

// Every request, to anyone.
function requests(): number {
  return fetchSpy.mock.calls.length + downloadSpy.mock.calls.length;
}

async function check(
  certificate: Buffer,
  extra: { stapled?: Buffer; issuer?: Buffer; timeoutInMs?: number } = {},
): Promise<CertificateRevocationCheckResult> {
  return await CertificateRevocationChecker.check({
    certificate: certificate,
    issuer: extra.issuer || pki.intermediateDer,
    stapledOcspResponse: extra.stapled,
    timeoutInMs: extra.timeoutInMs,
  });
}

beforeAll(() => {
  pki = generateRevocationTestPki();
}, 60000);

afterAll(() => {
  cleanupRevocationTestPki(pki);
});

beforeEach(() => {
  CertificateRevocationChecker.clearCache();
  fetchSpy = jest.spyOn(RevocationHttpClient, "fetch");
  downloadSpy = jest.spyOn(RevocationHttpClient, "download");
  serve({});
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("stapled OCSP responses", () => {
  test("a stapled 'good' answer is used without asking anyone", async () => {
    const result: CertificateRevocationCheckResult = await check(
      pki.goodLeafDer,
      { stapled: pki.ocspResponse("good", "responder") },
    );

    expect(result).toEqual({
      status: CertificateRevocationStatus.NotRevoked,
      method: CertificateRevocationCheckMethod.StapledOcsp,
    });
    expect(requests()).toBe(0);
  });

  test("a stapled 'revoked' answer is a revocation, with its date and reason", async () => {
    const result: CertificateRevocationCheckResult = await check(
      pki.revokedLeafDer,
      { stapled: pki.ocspResponse("revoked", "issuer") },
    );

    expect(result.status).toBe(CertificateRevocationStatus.Revoked);
    expect(result.method).toBe(CertificateRevocationCheckMethod.StapledOcsp);
    expect(result.reason).toBe("Key Compromise");
    expect(result.revokedAt).toBeInstanceOf(Date);
    expect(requests()).toBe(0);
  });

  test("a forged staple is ignored and the issuer's responder is asked instead", async () => {
    serve({ ocsp: ocspFromCa });

    const result: CertificateRevocationCheckResult = await check(
      pki.revokedLeafDer,
      // A server cannot vouch for itself with a response it signed.
      { stapled: pki.ocspResponse("good", "stranger") },
    );

    expect(result.status).toBe(CertificateRevocationStatus.Revoked);
    expect(result.method).toBe(CertificateRevocationCheckMethod.Ocsp);
  });
});

describe("the issuer's OCSP responder", () => {
  test("answers the request the probe builds", async () => {
    serve({ ocsp: ocspFromCa });

    const revoked: CertificateRevocationCheckResult = await check(
      pki.revokedLeafDer,
    );
    const good: CertificateRevocationCheckResult = await check(pki.goodLeafDer);

    expect(revoked.status).toBe(CertificateRevocationStatus.Revoked);
    expect(revoked.method).toBe(CertificateRevocationCheckMethod.Ocsp);
    expect(good.status).toBe(CertificateRevocationStatus.NotRevoked);
    expect(good.method).toBe(CertificateRevocationCheckMethod.Ocsp);
    expect(fetchesOf(CRL_URL)).toBe(0);
  });

  test("POSTs an OCSP request with the right content type and limits", async () => {
    serve({ ocsp: ocspFromCa });

    await check(pki.goodLeafDer);

    const options: RevocationFetchOptions = fetchSpy.mock.calls[0]![0];
    expect(options.method).toBe("POST");
    expect(options.headers["Content-Type"]).toBe("application/ocsp-request");
    expect(options.maxRedirects).toBe(0);
    expect(options.maxResponseBytes).toBeLessThanOrEqual(64 * 1024);
  });

  test("an answer is cached: the next check of the same certificate asks no one", async () => {
    serve({ ocsp: ocspFromCa });

    await check(pki.revokedLeafDer);
    const second: CertificateRevocationCheckResult = await check(
      pki.revokedLeafDer,
    );

    expect(second.status).toBe(CertificateRevocationStatus.Revoked);
    expect(fetchesOf(OCSP_URL)).toBe(1);
  });

  test("checks running at once share one request", async () => {
    serve({ ocsp: ocspFromCa });

    const results: Array<CertificateRevocationCheckResult> = await Promise.all(
      [1, 2, 3, 4, 5].map(() => {
        return check(pki.goodLeafDer);
      }),
    );

    for (const result of results) {
      expect(result.status).toBe(CertificateRevocationStatus.NotRevoked);
    }
    expect(fetchesOf(OCSP_URL)).toBe(1);
  });

  test("'unknown' from the responder falls back to the CRL", async () => {
    serve({ ocsp: ocspFromCa, crl: crlFromCa });

    const result: CertificateRevocationCheckResult = await check(
      pki.unrecordedLeafDer,
    );

    expect(result.status).toBe(CertificateRevocationStatus.NotRevoked);
    expect(result.method).toBe(CertificateRevocationCheckMethod.Crl);
  });
});

describe("the issuer's CRL", () => {
  test("is asked when the OCSP responder cannot be reached", async () => {
    serve({ crl: crlFromCa });

    const revoked: CertificateRevocationCheckResult = await check(
      pki.revokedLeafDer,
    );
    const good: CertificateRevocationCheckResult = await check(pki.goodLeafDer);

    expect(revoked.status).toBe(CertificateRevocationStatus.Revoked);
    expect(revoked.method).toBe(CertificateRevocationCheckMethod.Crl);
    expect(revoked.reason).toBe("Key Compromise");
    expect(good.status).toBe(CertificateRevocationStatus.NotRevoked);
    expect(good.method).toBe(CertificateRevocationCheckMethod.Crl);
  });

  test("is downloaded once and shared by every certificate of the issuer", async () => {
    serve({ crl: crlFromCa });

    await check(pki.revokedLeafDer);
    await check(pki.goodLeafDer);
    await check(pki.unrecordedLeafDer);

    expect(fetchesOf(CRL_URL)).toBe(1);
  });

  test("a forged CRL is no answer", async () => {
    serve({
      crl: async (): Promise<Buffer> => {
        return pki.forgedCrlDer;
      },
    });

    const result: CertificateRevocationCheckResult = await check(
      pki.revokedLeafDer,
    );

    expect(result.status).toBe(CertificateRevocationStatus.Unknown);
    expect(result.error).toContain("not signed by the certificate's issuer");
  });
});

/*
 * A CRL is kept until its issuer's next update, an hour at most, and then
 * asked for again only if it has changed, by the ETag and Last-Modified its
 * server sent (#12306): Let's Encrypt's answers 304 Not Modified, with no
 * body, for a list of up to 300 KB.
 */
describe("a CRL past its time", () => {
  // What the CRL's server was asked with, download by download.
  function validatorsAsked(): Array<RevocationValidators | undefined> {
    return downloadSpy.mock.calls.map(
      (
        call: [RevocationFetchOptions, (RevocationValidators | undefined)?],
      ): RevocationValidators | undefined => {
        return call[1];
      },
    );
  }

  // Publishes the next list given to serveCrlWithEtag.
  let publishNextCrl: () => void = (): void => {};

  // A server that answers 304 to the ETag of the list it publishes now.
  function serveCrlWithEtag(crls: Array<{ der: Buffer; etag: string }>): void {
    let current: number = 0;

    downloadSpy.mockImplementation(
      async (
        _options: RevocationFetchOptions,
        validators?: RevocationValidators,
      ): Promise<RevocationDownload> => {
        const published: { der: Buffer; etag: string } = crls[
          Math.min(current, crls.length - 1)
        ] as { der: Buffer; etag: string };

        if (validators?.etag === published.etag) {
          return { isUnchanged: true };
        }

        return {
          isUnchanged: false,
          body: published.der,
          validators: { etag: published.etag },
        };
      },
    );

    publishNextCrl = (): void => {
      current++;
    };
  }

  function at(time: number): void {
    jest.spyOn(Date, "now").mockReturnValue(time);
  }

  test("is asked about by its ETag, and kept another while when unchanged", async () => {
    const startedAt: number = Date.now();

    serveCrlWithEtag([{ der: pki.crlDer, etag: CRL_ETAG }]);

    at(startedAt);
    expect((await check(pki.revokedLeafDer)).status).toBe(
      CertificateRevocationStatus.Revoked,
    );

    // Current for the hour: no one is asked.
    at(startedAt + MAX_ANSWER_CACHE_TIME_IN_MS - 1);
    expect((await check(pki.goodLeafDer)).status).toBe(
      CertificateRevocationStatus.NotRevoked,
    );
    expect(validatorsAsked()).toEqual([undefined]);

    // Past its time: asked whether it changed, it has not; read as before.
    at(startedAt + MAX_ANSWER_CACHE_TIME_IN_MS);
    const revoked: CertificateRevocationCheckResult = await check(
      pki.revokedLeafDer,
    );

    expect(revoked.status).toBe(CertificateRevocationStatus.Revoked);
    expect(revoked.method).toBe(CertificateRevocationCheckMethod.Crl);
    expect(revoked.reason).toBe("Key Compromise");
    expect(validatorsAsked()).toEqual([undefined, { etag: CRL_ETAG }]);

    // Kept another hour from then.
    at(startedAt + 2 * MAX_ANSWER_CACHE_TIME_IN_MS - 1);
    expect((await check(pki.goodLeafDer)).status).toBe(
      CertificateRevocationStatus.NotRevoked,
    );
    expect(downloadSpy).toHaveBeenCalledTimes(2);
  });

  test("a list that changed is downloaded and read again, and asked about by its new ETag", async () => {
    const startedAt: number = Date.now();
    const longerList: Buffer = pki.crlListing(3);

    serveCrlWithEtag([
      { der: pki.crlDer, etag: CRL_ETAG },
      { der: longerList, etag: '"int-crl-2"' },
    ]);

    at(startedAt);
    await check(pki.revokedLeafDer);

    publishNextCrl();
    at(startedAt + MAX_ANSWER_CACHE_TIME_IN_MS);
    expect((await check(pki.revokedLeafDer)).status).toBe(
      CertificateRevocationStatus.Revoked,
    );

    at(startedAt + 2 * MAX_ANSWER_CACHE_TIME_IN_MS);
    expect((await check(pki.goodLeafDer)).status).toBe(
      CertificateRevocationStatus.NotRevoked,
    );

    expect(validatorsAsked()).toEqual([
      undefined,
      { etag: CRL_ETAG },
      { etag: '"int-crl-2"' },
    ]);
  });

  test("checks at once share the one question", async () => {
    const startedAt: number = Date.now();

    serveCrlWithEtag([{ der: pki.crlDer, etag: CRL_ETAG }]);

    at(startedAt);
    await check(pki.revokedLeafDer);

    at(startedAt + MAX_ANSWER_CACHE_TIME_IN_MS);
    const results: Array<CertificateRevocationCheckResult> = await Promise.all(
      [1, 2, 3, 4, 5].map(() => {
        return check(pki.revokedLeafDer);
      }),
    );

    for (const result of results) {
      expect(result.status).toBe(CertificateRevocationStatus.Revoked);
    }
    expect(validatorsAsked()).toEqual([undefined, { etag: CRL_ETAG }]);
  });

  test("a server that names its copies by nothing sends the whole list again, as before", async () => {
    const startedAt: number = Date.now();

    downloadSpy.mockImplementation(async (): Promise<RevocationDownload> => {
      return { isUnchanged: false, body: pki.crlDer, validators: {} };
    });

    at(startedAt);
    await check(pki.revokedLeafDer);
    at(startedAt + MAX_ANSWER_CACHE_TIME_IN_MS);
    await check(pki.revokedLeafDer);

    expect(validatorsAsked()).toEqual([undefined, undefined]);
  });

  test("a list that could not be used is downloaded whole the next time", async () => {
    const startedAt: number = Date.now();

    serveCrlWithEtag([{ der: pki.forgedCrlDer, etag: CRL_ETAG }]);

    at(startedAt);
    expect((await check(pki.revokedLeafDer)).error).toContain(
      "not signed by the certificate's issuer",
    );

    // Tried again after five minutes, in full: its ETag names a list refused.
    at(startedAt + 5 * 60 * 1000);
    await check(pki.revokedLeafDer);

    expect(validatorsAsked()).toEqual([undefined, undefined]);
  });

  test("a question that fails is no answer for five minutes, as a failed download was", async () => {
    const startedAt: number = Date.now();

    serveCrlWithEtag([{ der: pki.crlDer, etag: CRL_ETAG }]);

    at(startedAt);
    await check(pki.revokedLeafDer);

    downloadSpy.mockRejectedValueOnce(
      new RevocationFetchError("could not be reached (Cannot Find Host.)"),
    );
    at(startedAt + MAX_ANSWER_CACHE_TIME_IN_MS);
    const failed: CertificateRevocationCheckResult = await check(
      pki.revokedLeafDer,
    );

    expect(failed.status).toBe(CertificateRevocationStatus.Unknown);
    expect(failed.error).toContain(
      `The CRL at ${CRL_URL} could not be reached`,
    );

    // Remembered for five minutes, then the whole list is downloaded again.
    at(startedAt + MAX_ANSWER_CACHE_TIME_IN_MS + 5 * 60 * 1000 - 1);
    await check(pki.revokedLeafDer);
    at(startedAt + MAX_ANSWER_CACHE_TIME_IN_MS + 5 * 60 * 1000);
    expect((await check(pki.revokedLeafDer)).status).toBe(
      CertificateRevocationStatus.Revoked,
    );

    expect(validatorsAsked()).toEqual([
      undefined,
      { etag: CRL_ETAG },
      undefined,
    ]);
  });
});

describe("no answer is not a revocation", () => {
  test("every source unreachable: Unknown, naming each source and why", async () => {
    const result: CertificateRevocationCheckResult = await check(
      pki.revokedLeafDer,
    );

    expect(result.status).toBe(CertificateRevocationStatus.Unknown);
    expect(result.error).toContain(`The OCSP responder at ${OCSP_URL}`);
    expect(result.error).toContain(`The CRL at ${CRL_URL}`);
    expect(result.error).toContain("could not be reached");
  });

  test("a failed lookup is remembered, so the next check does not wait for it again", async () => {
    await check(pki.goodLeafDer);
    await check(pki.goodLeafDer);

    expect(fetchesOf(OCSP_URL)).toBe(1);
    expect(fetchesOf(CRL_URL)).toBe(1);
  });

  test("a certificate that names no responder and no CRL", async () => {
    const result: CertificateRevocationCheckResult = await check(
      pki.bareLeafDer,
    );

    expect(result.status).toBe(CertificateRevocationStatus.Unknown);
    expect(result.error).toContain("names no OCSP responder");
    expect(requests()).toBe(0);
  });

  test("an issuer that did not sign the certificate", async () => {
    const result: CertificateRevocationCheckResult = await check(
      pki.goodLeafDer,
      { issuer: pki.strangerDer },
    );

    expect(result.status).toBe(CertificateRevocationStatus.Unknown);
    expect(result.error).toContain("did not sign it");
    expect(requests()).toBe(0);
  });

  test("bytes that are not a certificate", async () => {
    const result: CertificateRevocationCheckResult = await check(
      Buffer.from("garbage"),
    );

    expect(result.status).toBe(CertificateRevocationStatus.Unknown);
    expect(result.error).toContain("could not be read");
  });

  test("a slow responder: the check stops waiting, and the late answer is kept for the next check", async () => {
    let finishLookup: () => void = (): void => {};
    const responderAnswered: Promise<void> = new Promise<void>(
      (resolve: () => void) => {
        finishLookup = resolve;
      },
    );

    serve({
      ocsp: async (options: RevocationFetchOptions): Promise<Buffer> => {
        await responderAnswered;
        return pki.answerOcspRequest(options.body as Buffer);
      },
      crl: async (): Promise<Buffer> => {
        await responderAnswered;
        return pki.crlDer;
      },
    });

    const startedAt: number = Date.now();
    const first: CertificateRevocationCheckResult = await check(
      pki.revokedLeafDer,
      { timeoutInMs: 200 },
    );

    expect(Date.now() - startedAt).toBeLessThan(2000);
    expect(first.status).toBe(CertificateRevocationStatus.Unknown);
    expect(first.error).toContain("did not answer within");

    finishLookup();
    // Let the lookup that was left running settle and fill the cache.
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 200);
    });

    const second: CertificateRevocationCheckResult = await check(
      pki.revokedLeafDer,
      { timeoutInMs: 200 },
    );

    expect(second.status).toBe(CertificateRevocationStatus.Revoked);
    expect(fetchesOf(OCSP_URL)).toBe(1);
  });
});

describe("CertificateRevocationChecker.describeRevocation", () => {
  test("says when, why and how it was found, the way TLS errors read", () => {
    expect(
      CertificateRevocationChecker.describeRevocation({
        status: CertificateRevocationStatus.Revoked,
        method: CertificateRevocationCheckMethod.StapledOcsp,
        revokedAt: new Date("2026-11-03T13:03:13.000Z"),
        reason: "Superseded",
      }),
    ).toBe(
      "certificate has been revoked by its issuer on 2026-11-03 13:03:13 UTC (reason: Superseded), according to the OCSP response the server sent. Browsers refuse a revoked certificate.",
    );

    expect(
      CertificateRevocationChecker.describeRevocation({
        status: CertificateRevocationStatus.Revoked,
        method: CertificateRevocationCheckMethod.Crl,
      }),
    ).toBe(
      "certificate has been revoked by its issuer, according to the issuer's certificate revocation list. Browsers refuse a revoked certificate.",
    );
  });

  test("never contains words that would make a check read as a timeout", () => {
    const text: string = CertificateRevocationChecker.describeRevocation({
      status: CertificateRevocationStatus.Revoked,
      method: CertificateRevocationCheckMethod.Ocsp,
      revokedAt: new Date(),
      reason: "Key Compromise",
    }).toLowerCase();

    expect(text).not.toContain("timeout");
    expect(text).not.toContain("exceeded");
  });
});
