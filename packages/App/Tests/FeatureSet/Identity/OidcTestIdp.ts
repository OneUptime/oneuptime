/*
 * A real OpenID Provider, in process, for the OIDC tests.
 *
 * The alternative — stubbing openid-client — would test the mock rather than
 * the flow. Everything that actually protects an OIDC login lives in the
 * library and the network exchange: the ID token signature is checked against
 * the JWKS the discovery document points at, `aud` is matched to the client,
 * `exp` is enforced, the nonce is compared to the one the authorization
 * request carried, and the PKCE `code_verifier` is sent to the token endpoint.
 * Serving genuine documents over a loopback socket exercises all of it.
 *
 * Every response body here is the real shape a provider returns; the
 * per-vendor claim sets in OIDC.test.ts are transcribed from real ID tokens
 * (with identifiers replaced).
 */
import crypto from "crypto";
import http, { IncomingMessage, Server, ServerResponse } from "http";
import { AddressInfo } from "net";
import { JSONObject } from "Common/Types/JSON";

export type IdpSigningAlgorithm =
  | "RS256"
  | "RS384"
  | "RS512"
  | "PS256"
  | "PS384"
  | "PS512"
  | "ES256"
  | "ES384"
  | "ES512"
  | "EdDSA";

export type IdpEdDsaCurve = "Ed25519" | "Ed448";

export interface IdpKeyPair {
  privateKey: string;
  publicKey: string;
  kid: string;
  algorithm: IdpSigningAlgorithm;
  curve?: IdpEdDsaCurve | undefined;
}

export function generateIdpKeyPair(
  kid: string,
  algorithm: IdpSigningAlgorithm = "RS256",
  curve?: IdpEdDsaCurve | undefined,
): IdpKeyPair {
  if (algorithm === "ES256" || algorithm === "ES384" || algorithm === "ES512") {
    const namedCurve: string =
      algorithm === "ES256"
        ? "prime256v1"
        : algorithm === "ES384"
          ? "secp384r1"
          : "secp521r1";
    const { privateKey, publicKey } = crypto.generateKeyPairSync("ec", {
      namedCurve,
      publicKeyEncoding: { type: "spki", format: "pem" },
      privateKeyEncoding: { type: "pkcs8", format: "pem" },
    });

    return { privateKey, publicKey, kid, algorithm };
  }

  if (algorithm === "EdDSA") {
    const edCurve: IdpEdDsaCurve = curve ?? "Ed25519";
    const { privateKey, publicKey } =
      edCurve === "Ed448"
        ? crypto.generateKeyPairSync("ed448", {
            publicKeyEncoding: { type: "spki", format: "pem" },
            privateKeyEncoding: { type: "pkcs8", format: "pem" },
          })
        : crypto.generateKeyPairSync("ed25519", {
            publicKeyEncoding: { type: "spki", format: "pem" },
            privateKeyEncoding: { type: "pkcs8", format: "pem" },
          });

    return { privateKey, publicKey, kid, algorithm, curve: edCurve };
  }

  const { privateKey, publicKey } = crypto.generateKeyPairSync("rsa", {
    modulusLength: 2048,
    publicKeyEncoding: { type: "spki", format: "pem" },
    privateKeyEncoding: { type: "pkcs8", format: "pem" },
  });

  return { privateKey, publicKey, kid, algorithm };
}

/*
 * JWKS keys are cached per (algorithm, curve) and generated once. Every test
 * starts its own provider, and a 2048-bit RSA keygen per start would dominate
 * the suite's runtime for no benefit — the tests that need a *different* key
 * (a token signed by something the JWKS does not publish) pass their own in
 * via signingKeyOverride.
 */
const sharedJwksKeys: Map<string, IdpKeyPair> = new Map<string, IdpKeyPair>();

function getSharedJwksKey(
  algorithm: IdpSigningAlgorithm = "RS256",
  curve?: IdpEdDsaCurve | undefined,
): IdpKeyPair {
  const cacheKey: string = curve ? `${algorithm}:${curve}` : algorithm;
  let existing: IdpKeyPair | undefined = sharedJwksKeys.get(cacheKey);

  if (!existing) {
    const kid: string =
      algorithm === "RS256"
        ? "test-signing-key-1"
        : `test-signing-key-${cacheKey.toLowerCase()}`;
    existing = generateIdpKeyPair(kid, algorithm, curve);
    sharedJwksKeys.set(cacheKey, existing);
  }

  return existing;
}

export function base64Url(input: Buffer | string): string {
  return Buffer.from(input)
    .toString("base64")
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/[=]+$/, "");
}

/*
 * Sign a JWT the way a provider does. `key` is separate from the JWKS the
 * server publishes on purpose: signing with a key the JWKS does not carry is
 * how the "forged token" cases are built.
 */
export function signIdToken(data: {
  claims: JSONObject;
  key: IdpKeyPair;
  algorithm?: string | undefined;
}): string {
  const algorithm: string = data.algorithm ?? data.key.algorithm ?? "RS256";
  const header: JSONObject = {
    alg: algorithm,
    typ: "JWT",
    kid: data.key.kid,
  };

  const signingInput: string = `${base64Url(JSON.stringify(header))}.${base64Url(
    JSON.stringify(data.claims),
  )}`;

  let signature: Buffer;

  switch (algorithm) {
    case "RS256":
      signature = crypto.sign(
        "RSA-SHA256",
        Buffer.from(signingInput),
        data.key.privateKey,
      );
      break;
    case "RS384":
      signature = crypto.sign(
        "RSA-SHA384",
        Buffer.from(signingInput),
        data.key.privateKey,
      );
      break;
    case "RS512":
      signature = crypto.sign(
        "RSA-SHA512",
        Buffer.from(signingInput),
        data.key.privateKey,
      );
      break;
    case "PS256":
    case "PS384":
    case "PS512": {
      const digest: string =
        algorithm === "PS256"
          ? "sha256"
          : algorithm === "PS384"
            ? "sha384"
            : "sha512";
      signature = crypto.sign(digest, Buffer.from(signingInput), {
        key: data.key.privateKey,
        padding: crypto.constants.RSA_PKCS1_PSS_PADDING,
        saltLength: crypto.constants.RSA_PSS_SALTLEN_DIGEST,
      });
      break;
    }
    case "ES256":
    case "ES384":
    case "ES512": {
      const digest: string =
        algorithm === "ES256"
          ? "sha256"
          : algorithm === "ES384"
            ? "sha384"
            : "sha512";
      signature = crypto.sign(digest, Buffer.from(signingInput), {
        key: data.key.privateKey,
        dsaEncoding: "ieee-p1363",
      });
      break;
    }
    case "EdDSA":
      signature = crypto.sign(
        null,
        Buffer.from(signingInput),
        data.key.privateKey,
      );
      break;
    default:
      signature = crypto.sign(
        "RSA-SHA256",
        Buffer.from(signingInput),
        data.key.privateKey,
      );
      break;
  }

  return `${signingInput}.${base64Url(signature)}`;
}

/*
 * Sign a JWT with a symmetric HMAC secret (HS256/HS384/HS512), used by
 * negative security tests to prove OIDCUtil never accepts symmetric ID tokens
 * even when signed with the real client_secret.
 */
export function signSymmetricIdToken(data: {
  claims: JSONObject;
  secret: string;
  algorithm: "HS256" | "HS384" | "HS512";
}): string {
  const header: JSONObject = {
    alg: data.algorithm,
    typ: "JWT",
  };
  const signingInput: string = `${base64Url(JSON.stringify(header))}.${base64Url(
    JSON.stringify(data.claims),
  )}`;
  const hashAlg: string =
    data.algorithm === "HS256"
      ? "sha256"
      : data.algorithm === "HS384"
        ? "sha384"
        : "sha512";
  const signature: Buffer = crypto
    .createHmac(hashAlg, data.secret)
    .update(signingInput)
    .digest();

  return `${signingInput}.${base64Url(signature)}`;
}

// The access token every token response returns.
export const TEST_ACCESS_TOKEN: string = "test-access-token";

/*
 * The `at_hash` binding an ID token to its access token: base64url of the
 * left-most half of the hash corresponding to the ID token's signing algorithm
 * (OIDC Core 3.1.3.6). Providers that send at_hash have it validated by
 * openid-client, so a fixture carrying a placeholder would be rejected for
 * the wrong reason.
 */
export function computeAtHash(
  accessToken: string = TEST_ACCESS_TOKEN,
  algorithm: string = "RS256",
  curve?: IdpEdDsaCurve | undefined,
): string {
  let digest: Buffer;

  if (algorithm === "RS384" || algorithm === "PS384" || algorithm === "ES384") {
    digest = crypto.createHash("sha384").update(accessToken).digest();
  } else if (
    algorithm === "RS512" ||
    algorithm === "PS512" ||
    algorithm === "ES512" ||
    (algorithm === "EdDSA" && (curve ?? "Ed25519") === "Ed25519")
  ) {
    digest = crypto.createHash("sha512").update(accessToken).digest();
  } else if (algorithm === "EdDSA" && curve === "Ed448") {
    digest = crypto
      .createHash("shake256", { outputLength: 114 })
      .update(accessToken)
      .digest();
  } else {
    digest = crypto.createHash("sha256").update(accessToken).digest();
  }

  return base64Url(digest.subarray(0, digest.length / 2));
}

export function publicKeyToJwk(
  key: IdpKeyPair,
  options?: { omitAlg?: boolean | undefined },
): JSONObject {
  const jwk: JSONObject = crypto
    .createPublicKey(key.publicKey)
    .export({ format: "jwk" }) as unknown as JSONObject;

  const result: JSONObject = {
    ...jwk,
    kid: key.kid,
    use: "sig",
  };

  if (!options?.omitAlg) {
    result["alg"] = key.algorithm;
  }

  return result;
}

export interface TokenRequest {
  grantType: string | undefined;
  code: string | undefined;
  redirectUri: string | undefined;
  codeVerifier: string | undefined;
  clientId: string | undefined;
  clientSecretSent: boolean;
  authorizationHeader: string | undefined;
  rawBody: string;
}

export interface IdpOptions {
  clientId: string;
  // Overrides the `issuer` advertised by discovery (default: the live origin).
  issuerOverride?: string | undefined;
  // Asymmetric algorithm for the ID token & default JWKS key (default: "RS256").
  signingAlgorithm?: IdpSigningAlgorithm | undefined;
  // EdDSA curve when signingAlgorithm is "EdDSA" (default: "Ed25519").
  edDsaCurve?: IdpEdDsaCurve | undefined;
  // Signing key for the ID token (default: the key the JWKS publishes).
  signingKeyOverride?: IdpKeyPair | undefined;
  // Additional public keys published in /jwks alongside the primary signing key.
  additionalJwksKeys?: Array<IdpKeyPair> | undefined;
  // Omit the optional `alg` property on JWKs published by /jwks.
  omitJwkAlg?: boolean | undefined;
  /*
   * Discovery `id_token_signing_alg_values_supported`:
   *  - undefined -> `[signingAlgorithm ?? "RS256"]`
   *  - null      -> omit the field from discovery altogether
   *  - value     -> send verbatim (arrays, empty arrays, or malformed values)
   */
  supportedIdTokenSigningAlgorithms?: unknown;
  // Optional overrides for `token_endpoint_auth_methods_supported`.
  tokenEndpointAuthMethodsSupported?: Array<string> | undefined;
  // Merged over the default ID token claims; an explicit undefined drops one.
  idTokenClaims?: JSONObject | undefined;
  // Replaces the ID token entirely (for structurally broken tokens).
  rawIdToken?: string | undefined;
  // Builds a custom raw ID token with access to the live claims (e.g. live iss).
  buildRawIdToken?: ((claims: JSONObject) => string) | undefined;
  userInfo?: JSONObject | undefined;
  // 500 from /userinfo, to prove the fallback is non-fatal.
  failUserInfo?: boolean | undefined;
  // Leave userinfo_endpoint out of discovery.
  omitUserInfoEndpoint?: boolean | undefined;
  // Advertise an end_session_endpoint (RP-initiated logout) in discovery.
  advertiseEndSessionEndpoint?: boolean | undefined;
  // Return an OAuth error from the token endpoint instead of tokens.
  tokenError?: { error: string; description: string } | undefined;
  /*
   * The redirect URIs registered for the client. With them the provider
   * serves its authorization endpoint as a real one does (OpenID Connect
   * Core 3.1.2): /authorize checks the client and the redirect URI,
   * keeps the request's nonce and PKCE challenge under a one-time code,
   * and sends the browser back to the redirect URI with the code and the
   * request's state. /token then takes only a code it issued, once, from
   * the same client - its secret checked - and redirect URI, with the
   * verifier that answers the challenge (RFC 7636), and writes the
   * request's nonce into the ID token. Without them /authorize is not
   * served and /token answers any code, as the suites that build the
   * callback's request themselves expect.
   */
  registeredRedirectUris?: Array<string> | undefined;
  // The client secret /token checks, with registeredRedirectUris.
  clientSecret?: string | undefined;
}

// What /authorize was asked, as the provider kept it.
export interface AuthorizationRequest {
  clientId: string | undefined;
  redirectUri: string | undefined;
  responseType: string | undefined;
  scope: string | undefined;
  state: string | undefined;
  nonce: string | undefined;
  codeChallenge: string | undefined;
  codeChallengeMethod: string | undefined;
  prompt: string | undefined;
}

export interface TestIdp {
  issuerUrl: string;
  jwksKey: IdpKeyPair;
  tokenRequests: Array<TokenRequest>;
  authorizationRequests: Array<AuthorizationRequest>;
  close: () => Promise<void>;
}

// A code /authorize issued, and the request it answers.
interface IssuedCode {
  request: AuthorizationRequest;
  isRedeemed: boolean;
}

// The S256 challenge a PKCE verifier answers (RFC 7636 4.6).
export function pkceChallengeOf(verifier: string): string {
  return base64Url(crypto.createHash("sha256").update(verifier).digest());
}

// The client id and secret a token request authenticated with.
function readClientAuthentication(
  req: IncomingMessage,
  params: URLSearchParams,
): { clientId: string | undefined; clientSecret: string | undefined } {
  const header: string | undefined = req.headers["authorization"];

  if (header && header.toLowerCase().startsWith("basic ")) {
    const decoded: string = Buffer.from(
      header.slice("basic ".length),
      "base64",
    ).toString();
    const separator: number = decoded.indexOf(":");

    return {
      clientId: decodeURIComponent(decoded.slice(0, separator)),
      clientSecret: decodeURIComponent(decoded.slice(separator + 1)),
    };
  }

  return {
    clientId: params.get("client_id") ?? undefined,
    clientSecret: params.get("client_secret") ?? undefined,
  };
}

const DEFAULT_SUBJECT: string = "00u1a2b3c4D5E6F7g8h9";

/*
 * Start the provider. The caller must await close() — the App suite runs with
 * --detectOpenHandles and a leaked listener fails the run.
 */
export async function startTestIdp(options: IdpOptions): Promise<TestIdp> {
  const signingAlgorithm: IdpSigningAlgorithm =
    options.signingAlgorithm ?? "RS256";
  const jwksKey: IdpKeyPair = getSharedJwksKey(
    signingAlgorithm,
    options.edDsaCurve,
  );
  const publishedKeys: Array<IdpKeyPair> = [
    jwksKey,
    ...(options.additionalJwksKeys ?? []),
  ];
  const tokenRequests: Array<TokenRequest> = [];
  const authorizationRequests: Array<AuthorizationRequest> = [];
  const issuedCodes: Map<string, IssuedCode> = new Map<string, IssuedCode>();
  const isAuthorizationServed: boolean = Boolean(
    options.registeredRedirectUris,
  );

  let issuerUrl: string = "";

  const sendJson: (
    res: ServerResponse,
    status: number,
    body: JSONObject,
  ) => void = (res: ServerResponse, status: number, body: JSONObject): void => {
    const payload: string = JSON.stringify(body);
    res.writeHead(status, {
      "content-type": "application/json",
      "content-length": Buffer.byteLength(payload).toString(),
    });
    res.end(payload);
  };

  const readBody: (req: IncomingMessage) => Promise<string> = (
    req: IncomingMessage,
  ): Promise<string> => {
    return new Promise<string>((resolve: (body: string) => void) => {
      let body: string = "";
      req.on("data", (chunk: Buffer) => {
        body += chunk.toString();
      });
      req.on("end", () => {
        resolve(body);
      });
    });
  };

  const buildIdToken: (authorization?: AuthorizationRequest) => string = (
    authorization?: AuthorizationRequest,
  ): string => {
    if (options.rawIdToken !== undefined) {
      return options.rawIdToken;
    }

    const nowSeconds: number = Math.floor(Date.now() / 1000);

    const claims: JSONObject = {
      iss: options.issuerOverride ?? issuerUrl,
      sub: DEFAULT_SUBJECT,
      aud: options.clientId,
      exp: nowSeconds + 3600,
      iat: nowSeconds,
      ...(options.idTokenClaims ?? {}),
      // The nonce of the authorization request the code answers.
      ...(authorization?.nonce ? { nonce: authorization.nonce } : {}),
    };

    /*
     * An explicit `undefined` in idTokenClaims means "omit this claim" — the
     * point of the missing-email and missing-name cases. JSON.stringify would
     * drop it anyway, but deleting keeps `claims` honest for any caller that
     * inspects it.
     */
    for (const key of Object.keys(claims)) {
      if (claims[key] === undefined) {
        delete claims[key];
      }
    }

    if (options.buildRawIdToken) {
      return options.buildRawIdToken(claims);
    }

    const activeKey: IdpKeyPair = options.signingKeyOverride ?? jwksKey;

    return signIdToken({
      claims,
      key: activeKey,
      algorithm: activeKey.algorithm,
    });
  };

  const server: Server = http.createServer(
    (req: IncomingMessage, res: ServerResponse): void => {
      const pathname: string = (req.url || "").split("?")[0] || "";

      if (pathname === "/.well-known/openid-configuration") {
        const discovery: JSONObject = {
          issuer: options.issuerOverride ?? issuerUrl,
          authorization_endpoint: `${issuerUrl}/authorize`,
          token_endpoint: `${issuerUrl}/token`,
          jwks_uri: `${issuerUrl}/jwks`,
          response_types_supported: ["code", "id_token", "code id_token"],
          subject_types_supported: ["public"],
          scopes_supported: ["openid", "email", "profile"],
          claims_supported: [
            "sub",
            "iss",
            "aud",
            "exp",
            "iat",
            "email",
            "name",
          ],
          token_endpoint_auth_methods_supported:
            options.tokenEndpointAuthMethodsSupported ?? [
              "client_secret_basic",
              "client_secret_post",
            ],
          code_challenge_methods_supported: ["S256"],
          grant_types_supported: ["authorization_code", "refresh_token"],
        };

        if (options.supportedIdTokenSigningAlgorithms === undefined) {
          discovery["id_token_signing_alg_values_supported"] = [
            signingAlgorithm,
          ];
        } else if (options.supportedIdTokenSigningAlgorithms !== null) {
          discovery["id_token_signing_alg_values_supported"] =
            options.supportedIdTokenSigningAlgorithms as JSONObject["x"];
        }

        if (!options.omitUserInfoEndpoint) {
          discovery["userinfo_endpoint"] = `${issuerUrl}/userinfo`;
        }

        if (options.advertiseEndSessionEndpoint) {
          discovery["end_session_endpoint"] = `${issuerUrl}/logout`;
        }

        return sendJson(res, 200, discovery);
      }

      if (pathname === "/jwks") {
        return sendJson(res, 200, {
          keys: publishedKeys.map((key: IdpKeyPair): JSONObject => {
            return publicKeyToJwk(key, { omitAlg: options.omitJwkAlg });
          }),
        });
      }

      if (pathname === "/authorize" && isAuthorizationServed) {
        const query: URLSearchParams = new URLSearchParams(
          (req.url || "").split("?")[1] || "",
        );

        const request: AuthorizationRequest = {
          clientId: query.get("client_id") ?? undefined,
          redirectUri: query.get("redirect_uri") ?? undefined,
          responseType: query.get("response_type") ?? undefined,
          scope: query.get("scope") ?? undefined,
          state: query.get("state") ?? undefined,
          nonce: query.get("nonce") ?? undefined,
          codeChallenge: query.get("code_challenge") ?? undefined,
          codeChallengeMethod: query.get("code_challenge_method") ?? undefined,
          prompt: query.get("prompt") ?? undefined,
        };

        authorizationRequests.push(request);

        /*
         * An unknown client or an unregistered redirect URI is answered
         * here, never sent on: the browser could be sent anywhere.
         */
        if (
          request.clientId !== options.clientId ||
          !request.redirectUri ||
          !(options.registeredRedirectUris || []).includes(request.redirectUri)
        ) {
          return sendJson(res, 400, {
            error: "invalid_request",
            error_description: "Unknown client or redirect URI.",
          });
        }

        const back: globalThis.URL = new globalThis.URL(request.redirectUri);

        if (
          request.responseType !== "code" ||
          !(request.scope || "").split(" ").includes("openid") ||
          !request.codeChallenge ||
          request.codeChallengeMethod !== "S256"
        ) {
          back.searchParams.set("error", "invalid_request");
          back.searchParams.set(
            "error_description",
            "A code request needs the openid scope and an S256 PKCE challenge.",
          );
        } else {
          const code: string = base64Url(crypto.randomBytes(24));
          issuedCodes.set(code, { request: request, isRedeemed: false });
          back.searchParams.set("code", code);
        }

        if (request.state) {
          back.searchParams.set("state", request.state);
        }

        res.writeHead(302, { location: back.toString() });
        res.end();
        return;
      }

      if (pathname === "/token") {
        readBody(req)
          .then((rawBody: string) => {
            const params: URLSearchParams = new URLSearchParams(rawBody);

            tokenRequests.push({
              grantType: params.get("grant_type") ?? undefined,
              code: params.get("code") ?? undefined,
              redirectUri: params.get("redirect_uri") ?? undefined,
              codeVerifier: params.get("code_verifier") ?? undefined,
              clientId: params.get("client_id") ?? undefined,
              clientSecretSent: params.has("client_secret"),
              authorizationHeader: req.headers["authorization"],
              rawBody,
            });

            if (options.tokenError) {
              return sendJson(res, 400, {
                error: options.tokenError.error,
                error_description: options.tokenError.description,
              });
            }

            let authorization: AuthorizationRequest | undefined = undefined;

            if (isAuthorizationServed) {
              const issued: IssuedCode | undefined = issuedCodes.get(
                params.get("code") || "",
              );
              const client: {
                clientId: string | undefined;
                clientSecret: string | undefined;
              } = readClientAuthentication(req, params);
              const verifier: string = params.get("code_verifier") || "";

              if (
                params.get("grant_type") !== "authorization_code" ||
                !issued ||
                issued.isRedeemed ||
                client.clientId !== options.clientId ||
                (options.clientSecret !== undefined &&
                  client.clientSecret !== options.clientSecret) ||
                params.get("redirect_uri") !== issued.request.redirectUri ||
                !verifier ||
                pkceChallengeOf(verifier) !== issued.request.codeChallenge
              ) {
                return sendJson(res, 400, {
                  error: "invalid_grant",
                  error_description:
                    "The code, the client, the redirect URI or the verifier is not the one this code was issued for.",
                });
              }

              // A code is good once (RFC 6749 4.1.2).
              issued.isRedeemed = true;
              authorization = issued.request;
            }

            return sendJson(res, 200, {
              access_token: TEST_ACCESS_TOKEN,
              token_type: "Bearer",
              expires_in: 3600,
              scope: "openid email profile",
              id_token: buildIdToken(authorization),
            });
          })
          .catch(() => {
            return sendJson(res, 500, { error: "server_error" });
          });
        return;
      }

      if (pathname === "/userinfo") {
        if (options.failUserInfo) {
          return sendJson(res, 500, { error: "server_error" });
        }

        return sendJson(res, 200, options.userInfo ?? { sub: DEFAULT_SUBJECT });
      }

      res.writeHead(404);
      res.end();
    },
  );

  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", resolve);
  });

  const address: AddressInfo = server.address() as AddressInfo;
  issuerUrl = `http://127.0.0.1:${address.port}`;

  return {
    issuerUrl,
    jwksKey,
    tokenRequests,
    authorizationRequests,
    close: (): Promise<void> => {
      return new Promise<void>((resolve: () => void) => {
        server.closeAllConnections();
        server.close(() => {
          resolve();
        });
      });
    },
  };
}
