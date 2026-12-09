import crypto from "crypto";

/*
 * PURE-NODE RFC 2617 / RFC 7616 SIP DIGEST AUTHENTICATION (MD5 & SHA-256).
 */

export interface SipDigestChallenge {
  realm: string;
  nonce: string;
  qop?: string | undefined;
  opaque?: string | undefined;
  algorithm: "MD5" | "SHA-256";
}

const CHALLENGE_PARAM_PATTERN: RegExp =
  /([a-zA-Z0-9_-]+)\s*=\s*(?:"([^"]*)"|([^,\s]*))/g;

export function parseSipDigestChallenge(
  headerValue: string,
): SipDigestChallenge {
  const trimmed: string = (headerValue || "").trim();
  const stripped: string = trimmed.toLowerCase().startsWith("digest ")
    ? trimmed.slice(7)
    : trimmed;

  const params: Record<string, string> = {};
  let match: RegExpExecArray | null = CHALLENGE_PARAM_PATTERN.exec(stripped);

  while (match !== null) {
    const key: string = match[1]!.toLowerCase();
    const val: string = match[2] !== undefined ? match[2] : match[3] || "";
    params[key] = val;
    match = CHALLENGE_PARAM_PATTERN.exec(stripped);
  }
  CHALLENGE_PARAM_PATTERN.lastIndex = 0;

  if (!params["realm"] || !params["nonce"]) {
    throw new Error("SIP Digest challenge missing realm or nonce.");
  }

  const rawAlg: string = (params["algorithm"] || "MD5").toUpperCase();
  const algorithm: "MD5" | "SHA-256" =
    rawAlg === "SHA-256" || rawAlg === "SHA256" ? "SHA-256" : "MD5";

  return {
    realm: params["realm"],
    nonce: params["nonce"],
    qop: params["qop"],
    opaque: params["opaque"],
    algorithm,
  };
}

function digestHash(algorithm: "MD5" | "SHA-256", input: string): string {
  const nodeAlg: string = algorithm === "SHA-256" ? "sha256" : "md5";
  return crypto.createHash(nodeAlg).update(input, "utf8").digest("hex");
}

export function buildSipDigestAuthorization(data: {
  challenge: SipDigestChallenge;
  username: string;
  password: string;
  method: string;
  uri: string;
  nc?: string | undefined;
  cnonce?: string | undefined;
}): string {
  const alg: "MD5" | "SHA-256" = data.challenge.algorithm;
  const ha1: string = digestHash(
    alg,
    `${data.username}:${data.challenge.realm}:${data.password}`,
  );
  const ha2: string = digestHash(
    alg,
    `${data.method.toUpperCase()}:${data.uri}`,
  );

  const qopOptions: Array<string> = (data.challenge.qop || "")
    .split(",")
    .map((s: string): string => {
      return s.trim().toLowerCase();
    })
    .filter(Boolean);
  const useAuthQop: boolean = qopOptions.includes("auth");

  const nc: string = data.nc || "00000001";
  const cnonce: string = data.cnonce || crypto.randomBytes(8).toString("hex");

  const responseHash: string = useAuthQop
    ? digestHash(
        alg,
        `${ha1}:${data.challenge.nonce}:${nc}:${cnonce}:auth:${ha2}`,
      )
    : digestHash(alg, `${ha1}:${data.challenge.nonce}:${ha2}`);

  const fields: Array<string> = [
    `username="${data.username}"`,
    `realm="${data.challenge.realm}"`,
    `nonce="${data.challenge.nonce}"`,
    `uri="${data.uri}"`,
    `response="${responseHash}"`,
    `algorithm=${alg}`,
  ];

  if (useAuthQop) {
    fields.push(`qop=auth`, `nc=${nc}`, `cnonce="${cnonce}"`);
  }

  if (data.challenge.opaque) {
    fields.push(`opaque="${data.challenge.opaque}"`);
  }

  return `Digest ${fields.join(", ")}`;
}
