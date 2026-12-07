import crypto from "crypto";

/*
 * PURE-NODE PLIVO V3 WEBHOOK SIGNATURE VERIFIER (HMAC-SHA256).
 *
 * Per Plivo's V3 signature specification:
 *   1. Parse URL into origin + pathname (baseUrl) and query parameters.
 *   2. For GET:  sort query params (key=value joined with '&'), append to baseUrl.
 *      For POST: sort query params (if any), then append '.' + sorted POST params
 *                (each key + value concatenated directly, no separator).
 *   3. Append '.' + nonce (X-Plivo-Signature-V3-Nonce).
 *   4. Compute Base64(HMAC-SHA256(authToken, canonicalString)).
 *   5. Compare against each comma-separated signature in X-Plivo-Signature-V3
 *      using crypto.timingSafeEqual.
 */

function serializeSortedQuery(params: Array<[string, string]>): string {
  return [...params]
    .sort((a: [string, string], b: [string, string]): number => {
      if (a[0] === b[0]) {
        return a[1] < b[1] ? -1 : a[1] > b[1] ? 1 : 0;
      }
      return a[0] < b[0] ? -1 : 1;
    })
    .map((pair: [string, string]): string => {
      return `${pair[0]}=${pair[1]}`;
    })
    .join("&");
}

function serializeSortedPostParams(
  params: Record<string, unknown> | undefined,
): string {
  if (!params) {
    return "";
  }

  return Object.keys(params)
    .sort()
    .map((key: string): string => {
      const val: unknown = params[key];
      if (val === undefined || val === null) {
        return `${key}`;
      }
      if (Array.isArray(val)) {
        return [...val]
          .map((item: unknown): string => {
            return `${key}${String(item)}`;
          })
          .sort()
          .join("");
      }
      return `${key}${String(val)}`;
    })
    .join("");
}

export function computePlivoV3Signature(data: {
  method: "GET" | "POST";
  url: string;
  nonce: string;
  authToken: string;
  params?: Record<string, unknown> | undefined;
}): string {
  const parsed: globalThis.URL = new globalThis.URL(data.url);
  const queryEntries: Array<[string, string]> = [];
  parsed.searchParams.forEach((value: string, key: string) => {
    queryEntries.push([key, value]);
  });

  let canonical: string = `${parsed.origin}${parsed.pathname}`;
  const sortedQuery: string = serializeSortedQuery(queryEntries);

  if (sortedQuery) {
    canonical = `${canonical}?${sortedQuery}`;
  }

  if (data.method === "POST") {
    const postPart: string = serializeSortedPostParams(data.params);

    if (postPart) {
      canonical = `${canonical}.${postPart}`;
    }
  }

  const stringToSign: string = `${canonical}.${data.nonce}`;
  return crypto
    .createHmac("sha256", data.authToken)
    .update(stringToSign, "utf8")
    .digest("base64");
}

export function verifyPlivoV3Signature(data: {
  method: "GET" | "POST";
  url: string;
  nonce: string | undefined;
  signatureHeader: string | undefined;
  authToken: string;
  params?: Record<string, unknown> | undefined;
}): boolean {
  const nonce: string = (data.nonce || "").trim();
  const sigHeader: string = (data.signatureHeader || "").trim();
  const token: string = (data.authToken || "").trim();

  if (!nonce || !sigHeader || !token) {
    return false;
  }

  let expected: string;

  try {
    expected = computePlivoV3Signature({
      method: data.method,
      url: data.url,
      nonce,
      authToken: token,
      params: data.params,
    });
  } catch {
    return false;
  }

  const expectedBuf: Buffer = Buffer.from(expected, "utf8");
  const candidates: Array<string> = sigHeader
    .split(",")
    .map((s: string): string => {
      return s.trim();
    })
    .filter(Boolean);

  for (const candidate of candidates) {
    const candBuf: Buffer = Buffer.from(candidate, "utf8");

    if (
      candBuf.length === expectedBuf.length &&
      crypto.timingSafeEqual(candBuf, expectedBuf)
    ) {
      return true;
    }
  }

  return false;
}
