// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";

import ProbeUploadBody, {
  PROBE_UPLOAD_GZIP_MIN_BYTES,
  PROBE_UPLOAD_GZIP_REFUSED_FOR_MS,
  ProbeUpload,
  ProbeUploadCompression,
} from "../../Utils/ProbeUploadBody";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import ProbeKeyHeaders from "Common/Types/Probe/ProbeKeyHeaders";
import API from "Common/Utils/API";
import logger from "Common/Server/Utils/Logger";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { createHash } from "crypto";
import type { SpyInstance } from "jest-mock";
import { monitorEventLoopDelay, IntervalHistogram } from "perf_hooks";
import zlib from "zlib";

/*
 * WHAT A PROBE UPLOADS, GZIP-COMPRESSED WITHOUT HOLDING UP ITS CHECKS
 * (#12303, #12304).
 *
 *   - A batch of check results, device polls, syslog or flows is sent
 *     gzip-compressed once its JSON reaches 8 KB, with the probe's id and
 *     key in its headers; a smaller one goes as it always went.
 *   - A collection is always compressed, as it always was.
 *   - A OneUptime older than the probe answers a compressed batch 400: the
 *     batch is sent again uncompressed at once - nothing lost - and so is
 *     every batch for the next five minutes.
 *   - Compressing a 40 MB collection keeps the probe's event loop free (its
 *     delay's 99th percentile under 50 ms) and holds no more than 1.5 times
 *     the JSON in memory: the text is never held whole.
 */

const URL_OF_BATCHES: URL = URL.fromString(
  "https://oneuptime.example.com/probe-ingest/probe/response/ingest-batch",
);

function hexOf(seed: string, length: number): string {
  let hex: string = "";

  for (let round: number = 0; hex.length < length; round++) {
    hex += createHash("sha256").update(`${seed}:${round}`).digest("hex");
  }

  return hex.slice(0, length);
}

const WORDS: Array<string> = (
  "status service latency region request response monitor checkout payment " +
  "account search catalog product order cart invoice shipping customer " +
  "support release deploy version build cluster node queue worker cache " +
  "database replica primary health ready alive degraded operational incident " +
  "maintenance window schedule subscriber notification webhook integration " +
  "dashboard metrics traces logs alert policy escalation team member owner"
).split(" ");

function sentence(seed: number, length: number): string {
  const words: Array<string> = [];

  for (let index: number = 0; index < length; index++) {
    words.push(WORDS[(seed * 31 + index * 17 + index * index) % WORDS.length]!);
  }

  return `${words.join(" ")}.`;
}

// A website's page, as a Website check reads it: assets named by their hashes, nonces, copy.
function pageOf(site: number): string {
  const assets: Array<string> = [];

  for (let index: number = 0; index < 8; index++) {
    assets.push(
      `<link rel="stylesheet" href="/assets/${WORDS[index]}.${hexOf(`css${site}.${index}`, 20)}.css">`,
      `<script defer src="/assets/${WORDS[index + 8]}.${hexOf(`js${site}.${index}`, 20)}.js"></script>`,
    );
  }

  const paragraphs: Array<string> = [];

  for (let index: number = 0; index < 12; index++) {
    paragraphs.push(
      `<p class="copy">${sentence(site * 100 + index, 40)} ${sentence(site * 7 + index, 25)}</p>`,
    );
  }

  return [
    "<!DOCTYPE html>",
    `<html lang="en"><head><meta charset="utf-8"><title>${sentence(site, 6)}</title>`,
    `<meta name="csrf-token" content="${hexOf(`csrf${site}`, 64)}">`,
    `<meta name="description" content="${sentence(site + 1, 20)}">`,
    ...assets,
    `<script nonce="${hexOf(`nonce${site}`, 32)}">window.__CONFIG__=${JSON.stringify(
      {
        release: hexOf(`release${site}`, 40),
        region: WORDS[site % WORDS.length],
        features: WORDS.slice(site % 10, (site % 10) + 12),
      },
    )}</script>`,
    "</head><body>",
    `<nav>${WORDS.slice(0, 14)
      .map((word: string): string => {
        return `<a href="/${word}">${word}</a>`;
      })
      .join("")}</nav>`,
    `<main>${paragraphs.join("\n")}</main>`,
    `<footer>${sentence(site + 2, 30)}</footer></body></html>`,
  ].join("\n");
}

function headersOf(site: number): Record<string, string> {
  return {
    date: new Date(
      Date.UTC(2026, 11, 3, 14, site % 60, site % 60),
    ).toUTCString(),
    "content-type": "text/html; charset=utf-8",
    "cache-control": "private, max-age=0, must-revalidate",
    etag: `W/"${hexOf(`etag${site}`, 40)}"`,
    "x-request-id": hexOf(`request${site}`, 32),
    "set-cookie": `session=${hexOf(`cookie${site}`, 64)}; Path=/; HttpOnly; Secure; SameSite=Lax`,
    "strict-transport-security": "max-age=63072000; includeSubDomains; preload",
    "content-security-policy":
      "default-src 'self'; script-src 'self' 'nonce-abc' https://cdn.example.com; img-src 'self' data: https:; style-src 'self' 'unsafe-inline'",
    server: "nginx",
    vary: "Accept-Encoding",
  };
}

// An API's health answer, as an API check reads it.
function healthOf(site: number): JSONObject {
  return {
    status: "ok",
    version: `3.${site % 20}.${site % 7}`,
    commit: hexOf(`commit${site}`, 40),
    uptimeSeconds: 86_400 + site * 37,
    checks: WORDS.slice(20, 30).map(
      (name: string, index: number): JSONObject => {
        return {
          name,
          status: (site + index) % 9 === 0 ? "degraded" : "ok",
          latencyMs: ((site * 13 + index * 7) % 250) + 1,
          detail: sentence(site + index, 8),
        };
      },
    ),
  };
}

// A batch of check results from API and Website monitors, as a probe posts it.
function checkResultsBatch(results: number): JSONObject {
  const probeMonitorResponses: Array<JSONObject> = [];

  for (let site: number = 0; site < results; site++) {
    const isWebsite: boolean = site % 2 === 0;

    probeMonitorResponses.push({
      projectId: { _type: "ObjectID", value: hexOf(`project${site % 3}`, 32) },
      monitorId: { _type: "ObjectID", value: hexOf(`monitor${site}`, 32) },
      probeId: { _type: "ObjectID", value: hexOf("probe", 32) },
      monitorStepId: { _type: "ObjectID", value: hexOf(`step${site}`, 32) },
      isOnline: true,
      responseTimeInMs: 80 + ((site * 37) % 900),
      responseCode: 200,
      responseHeaders: headersOf(site),
      responseBody: isWebsite ? pageOf(site) : healthOf(site),
      failureCause: "",
      requestReceivedAt: {
        _type: "DateTime",
        value: new Date(Date.UTC(2026, 11, 3, 14, 0, site)).toISOString(),
      },
    });
  }

  return {
    probeKey: "test-probe-key",
    probeId: "11111111-2222-3333-4444-555555555555",
    probeMonitorResponses,
  };
}

function jsonOf(upload: ProbeUpload): string {
  expect(upload.isGzip).toBe(true);
  expect(Buffer.isBuffer(upload.data)).toBe(true);

  return zlib.gunzipSync(upload.data as Buffer).toString("utf8");
}

describe("ProbeUploadBody.encode", () => {
  beforeEach(() => {
    ProbeUploadBody.resetForTests();
  });

  test("a batch smaller than 8 KB goes as it always went: the body itself, no headers of its own", async () => {
    const body: JSONObject = {
      probeKey: "test-probe-key",
      probeId: "11111111-2222-3333-4444-555555555555",
      syslogMessages: [{ message: "link up" }],
    };

    expect(await ProbeUploadBody.encode(body)).toEqual({
      data: body,
      headers: {},
      isGzip: false,
    });
  });

  test("a batch of 8 KB and more goes gzip-compressed, its JSON to the byte, with the probe's id and key in its headers", async () => {
    const body: JSONObject = checkResultsBatch(4);

    expect(Buffer.byteLength(JSON.stringify(body))).toBeGreaterThanOrEqual(
      PROBE_UPLOAD_GZIP_MIN_BYTES,
    );

    const upload: ProbeUpload = await ProbeUploadBody.encode(body);

    expect(jsonOf(upload)).toBe(JSON.stringify(body));
    expect(upload.headers).toEqual({
      "Content-Type": "application/json",
      "Content-Encoding": "gzip",
      ...ProbeKeyHeaders.build({
        probeId: "11111111-2222-3333-4444-555555555555",
        probeKey: "test-probe-key",
      }),
    });
  });

  test("the line is the JSON's size in bytes: just under it goes as it is, at it is compressed", async () => {
    const padded: (bytes: number) => JSONObject = (
      bytes: number,
    ): JSONObject => {
      const body: JSONObject = { probeKey: "k", probeId: "i", pad: "" };
      const overhead: number = Buffer.byteLength(JSON.stringify(body));

      body["pad"] = "x".repeat(bytes - overhead);

      expect(Buffer.byteLength(JSON.stringify(body))).toBe(bytes);

      return body;
    };

    expect(
      (await ProbeUploadBody.encode(padded(PROBE_UPLOAD_GZIP_MIN_BYTES - 1)))
        .isGzip,
    ).toBe(false);
    expect(
      (await ProbeUploadBody.encode(padded(PROBE_UPLOAD_GZIP_MIN_BYTES)))
        .isGzip,
    ).toBe(true);
  });

  test("a collection is always compressed, however small; a body asked uncompressed never is", async () => {
    const small: JSONObject = { probeKey: "k", probeId: "i", status: "ok" };

    expect(
      jsonOf(
        await ProbeUploadBody.encode(small, ProbeUploadCompression.Always),
      ),
    ).toBe(JSON.stringify(small));

    const large: JSONObject = checkResultsBatch(10);

    expect(
      await ProbeUploadBody.encode(large, ProbeUploadCompression.Never),
    ).toEqual({ data: large, headers: {}, isGzip: false });
  });

  test("a body JSON has no text for (a circular one) is refused, as JSON.stringify refuses it, small or large", async () => {
    const small: Record<string, unknown> = { probeKey: "k", probeId: "i" };
    small["self"] = small;

    // Large enough that its first pieces are compressed before the circle is found.
    const large: Record<string, unknown> = {
      probeKey: "k",
      probeId: "i",
      entries: Array.from(
        { length: 20_000 },
        (_unused: unknown, index: number) => {
          return `entry ${index}`;
        },
      ),
    };
    large["self"] = large;

    for (const body of [small, large]) {
      await expect(
        ProbeUploadBody.encode(
          body as JSONObject,
          ProbeUploadCompression.Always,
        ),
      ).rejects.toThrow(TypeError);
    }
  });

  test("on an API and Website fixture, a check result costs at least 4 times fewer bytes on the wire", async () => {
    const body: JSONObject = checkResultsBatch(100);
    const jsonBytes: number = Buffer.byteLength(JSON.stringify(body));
    const upload: ProbeUpload = await ProbeUploadBody.encode(body);
    const wireBytes: number = (upload.data as Buffer).length;

    expect(jsonOf(upload)).toBe(JSON.stringify(body));
    expect(jsonBytes / 100).toBeGreaterThan(4 * 1024);
    expect(jsonBytes / wireBytes).toBeGreaterThanOrEqual(4);
  });
});

describe("ProbeUploadBody.post, to a OneUptime older than the probe", () => {
  // eslint-disable-next-line @typescript-eslint/typedef
  let fetch = jest.spyOn(API, "fetch");
  let warn: SpyInstance<typeof logger.warn>;
  let now: number;

  beforeEach(() => {
    now = 1_800_000_000_000;
    ProbeUploadBody.resetForTests(() => {
      return now;
    });
    fetch = jest.spyOn(API, "fetch");
    warn = jest.spyOn(logger, "warn").mockImplementation((() => {
      return undefined;
    }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
    ProbeUploadBody.resetForTests();
  });

  function answer(
    statusCode: number,
  ): HTTPResponse<JSONObject> | HTTPErrorResponse {
    if (statusCode < 400) {
      return new HTTPResponse<JSONObject>(statusCode, { result: "ok" }, {});
    }

    return new HTTPErrorResponse(
      statusCode,
      { message: "Probe ID or Probe Key is missing" },
      {},
    );
  }

  function sentAsGzip(call: number): boolean {
    return fetch.mock.calls[call]![0].headers?.["Content-Encoding"] === "gzip";
  }

  async function post(body: JSONObject): Promise<number> {
    const result: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await ProbeUploadBody.post({
        url: URL_OF_BATCHES,
        body,
        options: {},
        holds: "check results",
      });

    return result.statusCode;
  }

  test.each([400, 415])(
    "a compressed batch answered %i is sent again uncompressed at once, and its answer is the batch's",
    async (refusal: number) => {
      const body: JSONObject = checkResultsBatch(10);

      fetch
        .mockResolvedValueOnce(answer(refusal) as never)
        .mockResolvedValueOnce(answer(200) as never);

      expect(await post(body)).toBe(200);
      expect(fetch).toHaveBeenCalledTimes(2);
      expect(sentAsGzip(0)).toBe(true);
      // The same batch, nothing lost: as every batch went before.
      expect(fetch.mock.calls[1]![0].data).toBe(body);
      expect(fetch.mock.calls[1]![0].headers).toEqual({});
      expect(String(warn.mock.calls[0]![0])).toContain("older than this probe");
    },
  );

  test("then every batch goes uncompressed for five minutes, and compressed again after", async () => {
    fetch
      .mockResolvedValueOnce(answer(400) as never)
      .mockResolvedValue(answer(200) as never);

    await post(checkResultsBatch(10));
    expect(fetch).toHaveBeenCalledTimes(2);

    now += PROBE_UPLOAD_GZIP_REFUSED_FOR_MS - 1;
    await post(checkResultsBatch(10));
    expect(fetch).toHaveBeenCalledTimes(3);
    expect(sentAsGzip(2)).toBe(false);

    now += 1;
    await post(checkResultsBatch(10));
    expect(fetch).toHaveBeenCalledTimes(4);
    expect(sentAsGzip(3)).toBe(true);
  });

  test("any other answer is the caller's, as it was: a 413, a 503, or a 400 to a batch that was not compressed", async () => {
    for (const statusCode of [413, 503, 500]) {
      fetch.mockResolvedValueOnce(answer(statusCode) as never);
      expect(await post(checkResultsBatch(10))).toBe(statusCode);
    }

    fetch.mockResolvedValueOnce(answer(400) as never);
    expect(await post({ probeKey: "k", probeId: "i", tiny: true })).toBe(400);

    expect(fetch).toHaveBeenCalledTimes(4);
    expect(ProbeUploadBody.isGzipRefused()).toBe(false);
  });

  test("an uncompressed batch answered 400 too is not sent a third time", async () => {
    fetch.mockResolvedValue(answer(400) as never);

    expect(await post(checkResultsBatch(10))).toBe(400);
    expect(fetch).toHaveBeenCalledTimes(2);
  });

  /*
   * Every batch carries the probe's key (KeyCarryingRequestsGuard): a
   * redirect must not hand it to another server, compressed or sent again
   * uncompressed, whatever options the caller passed - and the caller's
   * other options still go with it.
   */
  test("every batch, and the one sent again uncompressed, keeps its redirects on OneUptime's server, whatever options it was handed", async () => {
    fetch
      .mockResolvedValueOnce(answer(400) as never)
      .mockResolvedValueOnce(answer(200) as never);

    await ProbeUploadBody.post({
      url: URL_OF_BATCHES,
      body: checkResultsBatch(10),
      options: { timeout: 1234, sameServerRedirectsOnly: false },
      holds: "check results",
    });

    expect(fetch).toHaveBeenCalledTimes(2);

    for (const call of fetch.mock.calls) {
      expect(call[0].options).toEqual({
        timeout: 1234,
        sameServerRedirectsOnly: true,
      });
    }
  });
});

/*
 * A 40 MB collection: a large vCenter's metrics, OTLP-shaped. Compressing
 * it used to hold the event loop for the whole of a zlib.gzipSync, about a
 * second, and the report three times over in memory (the text, a Buffer of
 * it, the compressed bytes).
 */
describe("compressing a 40 MB collection", () => {
  // One VM's metrics: 20 of them, of 30 points each.
  function resourceOf(vm: number): JSONObject {
    const metrics: Array<JSONObject> = [];

    for (let metric: number = 0; metric < 20; metric++) {
      const dataPoints: Array<JSONObject> = [];

      for (let point: number = 0; point < 30; point++) {
        dataPoints.push({
          timeUnixNano: String(1_800_000_000_000_000_000 + point * 20e9),
          asDouble:
            ((vm * 7919 + metric * 104729 + point * 1299709) % 100000) / 7,
          attributes: [
            {
              key: "instance",
              value: { stringValue: `${metric}:${point % 4}` },
            },
          ],
        });
      }

      metrics.push({
        name: `vsphere.vm.${WORDS[metric]}.${WORDS[metric + 20]}`,
        unit: metric % 2 === 0 ? "By" : "%",
        gauge: { dataPoints },
      });
    }

    return {
      resource: {
        attributes: [
          {
            key: "vcenter.vm.name",
            value: { stringValue: `vm-${vm}-${hexOf(`vm${vm}`, 12)}` },
          },
          {
            key: "vcenter.host.name",
            value: { stringValue: `esx-${vm % 40}` },
          },
        ],
      },
      scopeMetrics: [{ scope: { name: "oneuptime.vmware" }, metrics }],
    };
  }

  /*
   * A collection of about `targetBytes` of JSON and more. Sized from its
   * first VM, so that building it writes no text to be collected later,
   * which would let the encode's own memory hide in the heap's free room.
   */
  function collectionOf(targetBytes: number): JSONObject {
    const vms: number = Math.ceil(
      (targetBytes * 1.05) / JSON.stringify(resourceOf(0)).length,
    );
    const resourceMetrics: Array<JSONObject> = [];

    for (let vm: number = 0; vm < vms; vm++) {
      resourceMetrics.push(resourceOf(vm));
    }

    return {
      probeKey: "test-probe-key",
      probeId: "11111111-2222-3333-4444-555555555555",
      vmwareVCenterId: "22222222-3333-4444-8555-666666666666",
      status: "Succeeded",
      metrics: { resourceMetrics },
    };
  }

  test("keeps the event loop's delay under 50 ms at its 99th percentile, holds no more than 1.5 times the JSON, and sends the JSON to the byte", async () => {
    const report: JSONObject = collectionOf(40 * 1024 * 1024);
    const delay: IntervalHistogram = monitorEventLoopDelay({ resolution: 10 });
    const rssBefore: number = process.memoryUsage().rss;
    let rssPeak: number = rssBefore;
    const sampler: NodeJS.Timeout = setInterval(() => {
      rssPeak = Math.max(rssPeak, process.memoryUsage().rss);
    }, 5);

    delay.enable();
    let upload: ProbeUpload;

    try {
      upload = await ProbeUploadBody.encode(
        report,
        ProbeUploadCompression.Always,
      );
    } finally {
      delay.disable();
      clearInterval(sampler);
    }

    rssPeak = Math.max(rssPeak, process.memoryUsage().rss);

    const text: string = JSON.stringify(report);
    const jsonBytes: number = Buffer.byteLength(text);

    expect(jsonBytes).toBeGreaterThanOrEqual(40 * 1024 * 1024);
    expect(delay.percentile(99) / 1e6).toBeLessThan(50);
    expect(rssPeak - rssBefore).toBeLessThanOrEqual(1.5 * jsonBytes);
    expect(jsonOf(upload)).toBe(text);
  }, 120_000);
});
