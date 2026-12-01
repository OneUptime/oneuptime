/*
 * End-to-end tests for the OIDC login path (OIDCUtil).
 *
 * These run against a real OpenID Provider served on a loopback socket
 * (./OidcTestIdp.ts) rather than a stubbed openid-client. That
 * distinction matters: almost everything protecting an OIDC login happens
 * inside the library and the network exchange — the ID token signature is
 * verified against the JWKS the discovery document advertises, `aud` is matched
 * to the client, `exp` is enforced, the nonce is compared with the one the
 * authorization request carried, and the PKCE `code_verifier` is presented at
 * the token endpoint. Stubbing the client would assert the stub instead.
 *
 * The claim sets under "real provider payloads" are transcribed from ID tokens
 * those providers actually issue, with tenant ids, subject ids and names
 * replaced. They are the reason this file exists: `email` and `name` differ
 * enough between vendors — Entra ID puts the address in `preferred_username`
 * and may send no `email` at all, Google sends `email_verified` as a string,
 * Auth0 sets `name` to the address when there is no profile — that a single
 * generic happy path proves very little about whether a given customer can sign
 * in.
 */
import OIDCUtil, {
  ALLOWED_ASYMMETRIC_ID_TOKEN_ALGORITHMS,
  OidcCallbackResult,
} from "../../../FeatureSet/Identity/Utils/OIDC";
import { ProviderEmailVerification } from "../../../FeatureSet/Identity/Utils/OidcEmailVerification";
import {
  IdpEdDsaCurve,
  IdpKeyPair,
  IdpOptions,
  IdpSigningAlgorithm,
  TEST_ACCESS_TOKEN,
  TestIdp,
  TokenRequest,
  base64Url,
  computeAtHash,
  generateIdpKeyPair,
  signIdToken,
  signSymmetricIdToken,
  startTestIdp,
} from "./OidcTestIdp";
import URL from "Common/Types/API/URL";
import BadRequestException from "Common/Types/Exception/BadRequestException";
import { JSONObject } from "Common/Types/JSON";
import { afterEach, describe, expect, test } from "@jest/globals";
import { Client, Issuer, custom } from "openid-client";
import dns from "dns";

/*
 * Importing OIDCUtil installs an SSRF egress guard on every openid-client
 * request: a DNS lookup that refuses loopback, and a per-request hook that
 * refuses loopback IP literals. This suite's entire design is a real provider
 * on a 127.0.0.1 socket, so it opts out of both — the guard has its own
 * coverage in OidcEgressGuard.test.ts. Later defaults win, so this has to run
 * after the import above.
 */
custom.setHttpOptionsDefaults({ lookup: dns.lookup });

function removeEgressGuardHook(target: unknown): void {
  delete (target as Record<symbol, unknown>)[custom.http_options];
}

// Discovery reads the hook off the Issuer class.
removeEgressGuardHook(Issuer);

const CLIENT_ID: string = "0oa1b2c3d4E5F6G7h8i9";
const CLIENT_SECRET: string = "sUpErSeCrEtClientValue-0123456789";
const REDIRECT_URI: string =
  "https://oneuptime.example.com/identity/oidc-callback/6570b1d3e2f4a5c6d7e8f901/6570b1d3e2f4a5c6d7e8f902";
const DEFAULT_SCOPES: string = "openid email profile";

// The nonce the provider echoes into the ID token on the happy path.
const NONCE: string = "n-0S6_WzA2Mj-nonce-value";

let runningIdps: Array<TestIdp> = [];

afterEach(async () => {
  const idps: Array<TestIdp> = runningIdps;
  runningIdps = [];

  for (const idp of idps) {
    await idp.close();
  }
});

type StartIdpOptions = Omit<IdpOptions, "clientId"> & {
  clientId?: string | undefined;
};

async function startIdp(options: StartIdpOptions = {}): Promise<TestIdp> {
  const idp: TestIdp = await startTestIdp({
    ...options,
    clientId: options.clientId ?? CLIENT_ID,
  });

  runningIdps.push(idp);

  return idp;
}

async function createClientFor(idp: TestIdp): Promise<Client> {
  const client: Client = await OIDCUtil.createClient({
    discoveryURL: URL.fromString(idp.issuerUrl),
    clientId: CLIENT_ID,
    clientSecret: CLIENT_SECRET,
    redirectUri: URL.fromString(REDIRECT_URI),
    scopes: DEFAULT_SCOPES,
  });

  /*
   * createClient re-installs the hook on the client (token, userinfo) and on
   * the issuer instance (JWKS); this suite's provider is on loopback.
   */
  removeEgressGuardHook(client);
  removeEgressGuardHook(client.issuer);

  return client;
}

interface CallbackOverrides {
  expectedIssuer?: string | undefined;
  expectedNonce?: string | undefined;
  expectedState?: string | undefined;
  codeVerifier?: string | undefined;
  callbackParams?: Record<string, string> | undefined;
  emailClaimName?: string | undefined;
  nameClaimName?: string | undefined;
}

/*
 * Drive the callback exactly as the /oidc-callback route does: the state,
 * nonce and code verifier stand in for the ones the authorization request
 * stashed in the signed state cookie.
 */
async function runCallback(
  idp: TestIdp,
  overrides: CallbackOverrides = {},
): Promise<OidcCallbackResult> {
  const client: Client = await createClientFor(idp);
  const state: string = overrides.expectedState ?? OIDCUtil.generateState();

  return OIDCUtil.exchangeCodeAndValidate({
    client,
    redirectUri: URL.fromString(REDIRECT_URI),
    expectedIssuer: overrides.expectedIssuer ?? idp.issuerUrl,
    expectedNonce: overrides.expectedNonce ?? NONCE,
    expectedState: state,
    codeVerifier: overrides.codeVerifier ?? OIDCUtil.generateCodeVerifier(),
    callbackParams: overrides.callbackParams ?? {
      code: "authorization-code-from-idp",
      state,
    },
    emailClaimName: overrides.emailClaimName ?? "email",
    nameClaimName: overrides.nameClaimName ?? "name",
  });
}

describe("OIDCUtil - PKCE and random value generation", () => {
  /*
   * RFC 7636 Appendix B. Pinned to the spec's own vector rather than to our
   * output: if this stops being base64url(SHA256(verifier)) every provider
   * rejects the token request, and a self-referential test would not notice.
   */
  test("code challenge matches the RFC 7636 Appendix B test vector", () => {
    expect(
      OIDCUtil.generateCodeChallenge(
        "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
      ),
    ).toBe("E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
  });

  test("code challenge is unpadded base64url", () => {
    const challenge: string = OIDCUtil.generateCodeChallenge(
      OIDCUtil.generateCodeVerifier(),
    );

    expect(challenge).toMatch(/^[A-Za-z0-9_-]+$/);
    expect(challenge).not.toContain("=");
  });

  test("code verifier satisfies the RFC 7636 length and alphabet rules", () => {
    const verifier: string = OIDCUtil.generateCodeVerifier();

    expect(verifier.length).toBeGreaterThanOrEqual(43);
    expect(verifier.length).toBeLessThanOrEqual(128);
    expect(verifier).toMatch(/^[A-Za-z0-9\-._~]+$/);
  });

  test("state, nonce and verifier are unpredictable across calls", () => {
    const states: Set<string> = new Set<string>();
    const nonces: Set<string> = new Set<string>();
    const verifiers: Set<string> = new Set<string>();

    for (let i: number = 0; i < 50; i++) {
      states.add(OIDCUtil.generateState());
      nonces.add(OIDCUtil.generateNonce());
      verifiers.add(OIDCUtil.generateCodeVerifier());
    }

    expect(states.size).toBe(50);
    expect(nonces.size).toBe(50);
    expect(verifiers.size).toBe(50);
  });

  test("state and nonce carry enough entropy to be replay guards", () => {
    expect(OIDCUtil.generateState().length).toBeGreaterThanOrEqual(32);
    expect(OIDCUtil.generateNonce().length).toBeGreaterThanOrEqual(32);
  });
});

describe("OIDCUtil - discovery and the authorization request", () => {
  test("discovers a provider and builds a client against its endpoints", async () => {
    const idp: TestIdp = await startIdp({});
    const client: Client = await createClientFor(idp);

    expect(client.issuer.metadata["issuer"]).toBe(idp.issuerUrl);
    expect(client.issuer.metadata["authorization_endpoint"]).toBe(
      `${idp.issuerUrl}/authorize`,
    );
    expect(client.issuer.metadata["token_endpoint"]).toBe(
      `${idp.issuerUrl}/token`,
    );
    expect(client.issuer.metadata["jwks_uri"]).toBe(`${idp.issuerUrl}/jwks`);
  });

  test("the authorization URL carries every parameter the flow depends on", async () => {
    const idp: TestIdp = await startIdp({});
    const client: Client = await createClientFor(idp);

    const verifier: string = OIDCUtil.generateCodeVerifier();
    const challenge: string = OIDCUtil.generateCodeChallenge(verifier);

    const authorizationUrl: URL = OIDCUtil.generateAuthorizationUrl({
      client,
      scopes: DEFAULT_SCOPES,
      state: "state-abc",
      nonce: "nonce-xyz",
      codeChallenge: challenge,
    });

    const params: URLSearchParams = new URLSearchParams(
      authorizationUrl.toString().split("?")[1] || "",
    );

    expect(authorizationUrl.toString()).toContain(`${idp.issuerUrl}/authorize`);
    expect(params.get("client_id")).toBe(CLIENT_ID);
    expect(params.get("response_type")).toBe("code");
    expect(params.get("redirect_uri")).toBe(REDIRECT_URI);
    expect(params.get("scope")).toBe(DEFAULT_SCOPES);
    expect(params.get("state")).toBe("state-abc");
    expect(params.get("nonce")).toBe("nonce-xyz");
    expect(params.get("code_challenge")).toBe(challenge);
    expect(params.get("code_challenge_method")).toBe("S256");
  });

  /*
   * The client secret is a credential; it belongs in the back-channel token
   * request, never in a URL the browser (and its history, and any referrer)
   * gets to see.
   */
  test("the authorization URL never carries the client secret", async () => {
    const idp: TestIdp = await startIdp({});
    const client: Client = await createClientFor(idp);

    const authorizationUrl: URL = OIDCUtil.generateAuthorizationUrl({
      client,
      scopes: DEFAULT_SCOPES,
      state: "state-abc",
      nonce: "nonce-xyz",
      codeChallenge: OIDCUtil.generateCodeChallenge(
        OIDCUtil.generateCodeVerifier(),
      ),
    });

    expect(authorizationUrl.toString()).not.toContain(CLIENT_SECRET);
  });

  test("requested scopes are passed through verbatim", async () => {
    const idp: TestIdp = await startIdp({});
    const client: Client = await createClientFor(idp);

    const authorizationUrl: URL = OIDCUtil.generateAuthorizationUrl({
      client,
      scopes: "openid email profile groups offline_access",
      state: "s",
      nonce: "n",
      codeChallenge: "c",
    });

    const params: URLSearchParams = new URLSearchParams(
      authorizationUrl.toString().split("?")[1] || "",
    );

    expect(params.get("scope")).toBe(
      "openid email profile groups offline_access",
    );
  });
});

/*
 * What a sign-out at the provider needs (#9535): the ID token the provider
 * issued, as it came - the logout request's id_token_hint - and where the
 * provider ends its sessions, from the discovery document the client was
 * made from.
 */
describe("OIDCUtil - what a sign-out at the provider needs", () => {
  test("the exchange hands back the ID token the provider issued, as it came", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: { nonce: NONCE, email: "alice@example.com" },
    });

    const result: OidcCallbackResult = await runCallback(idp);

    expect(result.idToken).toMatch(/^[\w-]+\.[\w-]+\.[\w-]+$/);

    const payload: JSONObject = JSON.parse(
      Buffer.from(result.idToken!.split(".")[1]!, "base64url").toString("utf8"),
    ) as JSONObject;

    expect(payload["nonce"]).toBe(NONCE);
    expect(payload["aud"]).toBe(CLIENT_ID);
  });

  test("reads the end_session_endpoint the provider's discovery names", async () => {
    const idp: TestIdp = await startIdp({ advertiseEndSessionEndpoint: true });

    expect(OIDCUtil.getEndSessionEndpoint(await createClientFor(idp))).toBe(
      `${idp.issuerUrl}/logout`,
    );
  });

  // Google's discovery names none.
  test("is null for a provider whose discovery names none", async () => {
    const idp: TestIdp = await startIdp();

    expect(
      OIDCUtil.getEndSessionEndpoint(await createClientFor(idp)),
    ).toBeNull();
  });
});

describe("OIDCUtil - the token exchange", () => {
  test("exchanges the code for tokens and returns the identity", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: {
        nonce: NONCE,
        email: "alice@example.com",
        email_verified: true,
        name: "Alice Anderson",
      },
    });

    const result: OidcCallbackResult = await runCallback(idp);

    expect(result.email.toString()).toBe("alice@example.com");
    expect(result.name?.toString()).toBe("Alice Anderson");
    expect(result.issuer).toBe(idp.issuerUrl);
    expect(result.rawClaims["sub"]).toBe("00u1a2b3c4D5E6F7g8h9");
  });

  /*
   * PKCE is worthless if the verifier never reaches the token endpoint — an
   * intercepted code would be redeemable by anyone. Assert the wire, not the
   * intent.
   */
  test("sends the PKCE code verifier and the authorization code grant", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: { nonce: NONCE, email: "alice@example.com" },
    });

    const verifier: string = OIDCUtil.generateCodeVerifier();

    await runCallback(idp, {
      codeVerifier: verifier,
      callbackParams: { code: "code-xyz", state: "state-1" },
      expectedState: "state-1",
    });

    expect(idp.tokenRequests).toHaveLength(1);

    const tokenRequest: TokenRequest = idp.tokenRequests[0]!;

    expect(tokenRequest.grantType).toBe("authorization_code");
    expect(tokenRequest.code).toBe("code-xyz");
    expect(tokenRequest.codeVerifier).toBe(verifier);
    expect(tokenRequest.redirectUri).toBe(REDIRECT_URI);
  });

  test("authenticates to the token endpoint rather than sending the secret in the clear query", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: { nonce: NONCE, email: "alice@example.com" },
    });

    await runCallback(idp);

    const tokenRequest: TokenRequest = idp.tokenRequests[0]!;

    /*
     * openid-client defaults to client_secret_basic, so the credential rides
     * in the Authorization header. Either that or a form-encoded secret is
     * acceptable; what matters is that the provider is given proof of client
     * identity at all.
     */
    const authenticated: boolean =
      Boolean(tokenRequest.authorizationHeader) ||
      tokenRequest.clientSecretSent;

    expect(authenticated).toBe(true);
  });

  test("surfaces an OAuth error returned by the token endpoint", async () => {
    const idp: TestIdp = await startIdp({
      tokenError: {
        error: "invalid_grant",
        description: "The authorization code is invalid or has expired",
      },
    });

    await expect(runCallback(idp)).rejects.toThrow();
  });
});

describe("OIDCUtil - real provider payloads", () => {
  /*
   * Each case advertises the vendor's real issuer string in both the discovery
   * document and the ID token, so the issuer comparison runs against the value
   * a customer would actually paste into the OIDC config — while everything is
   * still served from the loopback provider.
   */
  interface ProviderCase {
    vendor: string;
    issuer: string;
    claims: JSONObject;
    emailClaimName?: string | undefined;
    nameClaimName?: string | undefined;
    expectedEmail: string;
    expectedName: string | null;
    /*
     * What the provider says of the address (GHSA-8gwc-w386-fh6w): the
     * callbacks that find an account by it refuse one it has not verified.
     */
    expectedEmailVerification: ProviderEmailVerification;
  }

  const providers: Array<ProviderCase> = [
    {
      vendor: "Okta (custom authorization server)",
      issuer: "https://dev-12345678.okta.com/oauth2/default",
      claims: {
        nonce: NONCE,
        ver: 1,
        jti: "ID.4eKxdU4XKUZmTQKuLnDrHPn1Zc8dpQ0nYfKmDrPqRsE",
        amr: ["pwd"],
        idp: "00o8fou7sRaGGwdn4696",
        auth_time: 1735689600,
        at_hash: computeAtHash(),
        preferred_username: "isaac.brock@example.com",
        email: "isaac.brock@example.com",
        email_verified: true,
        name: "Isaac Brock",
      },
      expectedEmail: "isaac.brock@example.com",
      expectedName: "Isaac Brock",
      expectedEmailVerification: ProviderEmailVerification.Verified,
    },
    {
      vendor: "Microsoft Entra ID (v2.0)",
      issuer:
        "https://login.microsoftonline.com/9188040d-6c67-4c5b-b112-36a304b66dad/v2.0",
      claims: {
        nonce: NONCE,
        nbf: 1735689600,
        oid: "00000000-0000-0000-66f3-3332eca7ea81",
        preferred_username: "abe.lincoln@contoso.onmicrosoft.com",
        rh: "0.ARoAv4j5cvGGr0GRqy180BHbR",
        tid: "9188040d-6c67-4c5b-b112-36a304b66dad",
        uti: "fqiBqXLPj0eQa82S-IYFAA",
        ver: "2.0",
        name: "Abe Lincoln",
        email: "abe.lincoln@contoso.com",
      },
      expectedEmail: "abe.lincoln@contoso.com",
      expectedName: "Abe Lincoln",
      // Entra ID sends no email_verified: it leaves an unverified address out instead.
      expectedEmailVerification: ProviderEmailVerification.NotStated,
    },
    {
      /*
       * Entra ID omits `email` unless the optional claim is configured; the
       * address then only exists as `preferred_username`. This is the single
       * most common reason an Entra OIDC config "does not work", and the
       * emailClaimName setting is what fixes it.
       */
      vendor: "Microsoft Entra ID (no email claim configured)",
      issuer:
        "https://login.microsoftonline.com/9188040d-6c67-4c5b-b112-36a304b66dad/v2.0",
      claims: {
        nonce: NONCE,
        oid: "00000000-0000-0000-66f3-3332eca7ea81",
        preferred_username: "abe.lincoln@contoso.onmicrosoft.com",
        tid: "9188040d-6c67-4c5b-b112-36a304b66dad",
        ver: "2.0",
        name: "Abe Lincoln",
      },
      emailClaimName: "preferred_username",
      expectedEmail: "abe.lincoln@contoso.onmicrosoft.com",
      expectedName: "Abe Lincoln",
      expectedEmailVerification: ProviderEmailVerification.NotStated,
    },
    {
      /*
       * Google sends email_verified as the STRING "true" on some flows. It is
       * carried through into rawClaims untouched; nothing may coerce it.
       */
      vendor: "Google Workspace",
      issuer: "https://accounts.google.com",
      claims: {
        nonce: NONCE,
        // Google's azp is the client that requested the token — us.
        azp: CLIENT_ID,
        at_hash: computeAtHash(),
        hd: "example.com",
        email: "jane.smith@example.com",
        email_verified: "true",
        name: "Jane Smith",
        picture: "https://lh3.googleusercontent.com/a/default-user",
        given_name: "Jane",
        family_name: "Smith",
        locale: "en",
      },
      expectedEmail: "jane.smith@example.com",
      expectedName: "Jane Smith",
      expectedEmailVerification: ProviderEmailVerification.Verified,
    },
    {
      vendor: "Auth0",
      issuer: "https://oneuptime.us.auth0.com/",
      claims: {
        nonce: NONCE,
        nickname: "jane",
        name: "Jane Smith",
        picture: "https://s.gravatar.com/avatar/placeholder.png",
        updated_at: "2026-01-01T00:00:00.000Z",
        email: "jane@example.com",
        email_verified: false,
        sid: "s7Uo0Y1MFQ7iCLPqhDXwXpFPvKNPqjLh",
      },
      expectedEmail: "jane@example.com",
      expectedName: "Jane Smith",
      // A database user who has not clicked Auth0's verification link yet.
      expectedEmailVerification: ProviderEmailVerification.Unverified,
    },
    {
      vendor: "Keycloak",
      issuer: "https://keycloak.example.com/realms/oneuptime",
      claims: {
        nonce: NONCE,
        typ: "ID",
        azp: CLIENT_ID,
        auth_time: 1735689600,
        session_state: "b1f0a1a4-3f2b-4f0e-9c1a-2b3c4d5e6f70",
        acr: "1",
        sid: "b1f0a1a4-3f2b-4f0e-9c1a-2b3c4d5e6f70",
        email_verified: true,
        name: "John Doe",
        preferred_username: "jdoe",
        given_name: "John",
        family_name: "Doe",
        email: "jdoe@example.com",
      },
      expectedEmail: "jdoe@example.com",
      expectedName: "John Doe",
      expectedEmailVerification: ProviderEmailVerification.Verified,
    },
    {
      /*
       * ADFS 2016+ as an OIDC provider: the address arrives as `upn` and there
       * is no `name` claim at all, so the display name must come back null
       * rather than throwing.
       */
      vendor: "ADFS (upn, no name claim)",
      issuer: "https://adfs.example.com/adfs",
      claims: {
        nonce: NONCE,
        upn: "sam.carter@example.com",
        unique_name: "EXAMPLE\\sam.carter",
        auth_time: 1735689600,
        apptype: "Confidential",
        authmethod:
          "urn:oasis:names:tc:SAML:2.0:ac:classes:PasswordProtectedTransport",
      },
      emailClaimName: "upn",
      expectedEmail: "sam.carter@example.com",
      expectedName: null,
      expectedEmailVerification: ProviderEmailVerification.NotStated,
    },
  ];

  test.each(providers)(
    "reads the identity in a $vendor ID token",
    async (providerCase: ProviderCase) => {
      const idp: TestIdp = await startIdp({
        issuerOverride: providerCase.issuer,
        idTokenClaims: providerCase.claims,
        // Nothing to fall back to: the claims above are the whole identity.
        omitUserInfoEndpoint: true,
      });

      const result: OidcCallbackResult = await runCallback(idp, {
        expectedIssuer: providerCase.issuer,
        emailClaimName: providerCase.emailClaimName ?? "email",
        nameClaimName: providerCase.nameClaimName ?? "name",
      });

      expect(result.email.toString()).toBe(providerCase.expectedEmail);
      expect(result.issuer).toBe(providerCase.issuer);
      expect(result.emailVerification).toBe(
        providerCase.expectedEmailVerification,
      );

      if (providerCase.expectedName === null) {
        expect(result.name).toBeNull();
      } else {
        expect(result.name?.toString()).toBe(providerCase.expectedName);
      }
    },
  );

  test("carries the provider's full claim set through to rawClaims", async () => {
    const idp: TestIdp = await startIdp({
      issuerOverride: "https://accounts.google.com",
      idTokenClaims: {
        nonce: NONCE,
        email: "jane.smith@example.com",
        email_verified: "true",
        hd: "example.com",
        name: "Jane Smith",
        given_name: "Jane",
        family_name: "Smith",
      },
      omitUserInfoEndpoint: true,
    });

    const result: OidcCallbackResult = await runCallback(idp, {
      expectedIssuer: "https://accounts.google.com",
    });

    // Untouched, including Google's string-valued email_verified.
    expect(result.rawClaims["email_verified"]).toBe("true");
    expect(result.rawClaims["hd"]).toBe("example.com");
    expect(result.rawClaims["given_name"]).toBe("Jane");
    expect(result.rawClaims["family_name"]).toBe("Smith");
  });
});

/*
 * What the provider says of the address it sent (email_verified, OpenID
 * Connect Core 5.1), read by the exchange from the claims the address came
 * from (GHSA-8gwc-w386-fh6w). The callbacks that find an account by the
 * address refuse one the provider has not verified
 * (Utils/OidcEmailVerification, OidcUnverifiedEmailSignIn.test.ts).
 */
describe("OIDCUtil - what the provider says of the address", () => {
  test.each([
    ["true", ProviderEmailVerification.Verified, true],
    ['"true"', ProviderEmailVerification.Verified, "true"],
    ["false", ProviderEmailVerification.Unverified, false],
    ['"false"', ProviderEmailVerification.Unverified, "false"],
    ['"yes"', ProviderEmailVerification.Unreadable, "yes"],
    ["left out", ProviderEmailVerification.NotStated, undefined],
  ] as Array<[string, ProviderEmailVerification, unknown]>)(
    "an ID token with email_verified %s reads as %s",
    async (
      _label: string,
      expected: ProviderEmailVerification,
      emailVerified: unknown,
    ) => {
      const idp: TestIdp = await startIdp({
        idTokenClaims: {
          nonce: NONCE,
          email: "alice@example.com",
          name: "Alice Anderson",
          email_verified: emailVerified as never,
        },
        omitUserInfoEndpoint: true,
      });

      const result: OidcCallbackResult = await runCallback(idp);

      expect(result.emailVerification).toBe(expected);
    },
  );

  /*
   * An address from userinfo is judged by what userinfo says of it, not by
   * an ID token that did not carry the address.
   */
  test("an address from userinfo is read with userinfo's email_verified", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: {
        nonce: NONCE,
        name: "Alice Anderson",
        email_verified: true,
      },
      userInfo: {
        sub: "00u1a2b3c4D5E6F7g8h9",
        email: "alice@example.com",
        email_verified: false,
      },
    });

    const result: OidcCallbackResult = await runCallback(idp);

    expect(result.email.toString()).toBe("alice@example.com");
    expect(result.emailVerification).toBe(ProviderEmailVerification.Unverified);
  });

  test("an address from userinfo that says nothing of it reads as not stated", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: { nonce: NONCE, name: "Alice Anderson" },
      userInfo: {
        sub: "00u1a2b3c4D5E6F7g8h9",
        email: "alice@example.com",
      },
    });

    const result: OidcCallbackResult = await runCallback(idp);

    expect(result.emailVerification).toBe(ProviderEmailVerification.NotStated);
  });

  /*
   * An address from the ID token keeps the ID token's word, even when
   * userinfo, asked only for the name, says otherwise.
   */
  test("an address from the ID token is read with the ID token's email_verified", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: {
        nonce: NONCE,
        email: "alice@example.com",
        email_verified: false,
      },
      userInfo: {
        sub: "00u1a2b3c4D5E6F7g8h9",
        name: "Alice From Userinfo",
        email: "alice@example.com",
        email_verified: true,
      },
    });

    const result: OidcCallbackResult = await runCallback(idp);

    expect(result.name?.toString()).toBe("Alice From Userinfo");
    expect(result.emailVerification).toBe(ProviderEmailVerification.Unverified);
  });

  // email_verified speaks of `email`: an address from another claim says nothing.
  test.each(["upn", "preferred_username"])(
    "an address from %s reads as not stated, whatever email_verified says",
    async (emailClaimName: string) => {
      const idp: TestIdp = await startIdp({
        idTokenClaims: {
          nonce: NONCE,
          [emailClaimName]: "sam.carter@example.com",
          email: "someone.else@example.com",
          email_verified: false,
          name: "Sam Carter",
        },
        omitUserInfoEndpoint: true,
      });

      const result: OidcCallbackResult = await runCallback(idp, {
        emailClaimName,
      });

      expect(result.email.toString()).toBe("sam.carter@example.com");
      expect(result.emailVerification).toBe(
        ProviderEmailVerification.NotStated,
      );
    },
  );

  // The claim set itself is handed on untouched.
  test("leaves email_verified in rawClaims as the provider sent it", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: {
        nonce: NONCE,
        email: "alice@example.com",
        email_verified: "false",
      },
      omitUserInfoEndpoint: true,
    });

    const result: OidcCallbackResult = await runCallback(idp);

    expect(result.rawClaims["email_verified"]).toBe("false");
  });
});

describe("OIDCUtil - token validation rejects forged and mismatched tokens", () => {
  test("rejects an ID token whose issuer is not the configured one", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: { nonce: NONCE, email: "alice@example.com" },
    });

    /*
     * openid-client is satisfied — the token's `iss` matches what discovery
     * advertised. The mismatch is against the issuer the OIDC config pins,
     * which is the check OIDCUtil adds on top.
     */
    await expect(
      runCallback(idp, { expectedIssuer: "https://attacker.example.com" }),
    ).rejects.toThrow("OIDC issuer mismatch");
  });

  test("rejects an ID token signed by a key the JWKS does not publish", async () => {
    const attackerKey: IdpKeyPair = generateIdpKeyPair("test-signing-key-1");

    const idp: TestIdp = await startIdp({
      signingKeyOverride: attackerKey,
      idTokenClaims: { nonce: NONCE, email: "attacker@example.com" },
    });

    await expect(runCallback(idp)).rejects.toThrow();
  });

  test("rejects an expired ID token", async () => {
    const nowSeconds: number = Math.floor(Date.now() / 1000);

    const idp: TestIdp = await startIdp({
      idTokenClaims: {
        nonce: NONCE,
        email: "alice@example.com",
        iat: nowSeconds - 7200,
        exp: nowSeconds - 3600,
      },
    });

    await expect(runCallback(idp)).rejects.toThrow();
  });

  test("rejects an ID token minted for a different client", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: {
        nonce: NONCE,
        email: "alice@example.com",
        aud: "some-other-client-id",
      },
    });

    await expect(runCallback(idp)).rejects.toThrow();
  });

  /*
   * The nonce binds the ID token to this browser's authorization request.
   * Without the check, a token captured from another session could be replayed
   * into this one.
   */
  test("rejects an ID token carrying a different nonce", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: {
        nonce: "nonce-from-a-different-session",
        email: "a@b.com",
      },
    });

    await expect(runCallback(idp)).rejects.toThrow();
  });

  test("rejects an ID token with no nonce when one was requested", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: { nonce: undefined, email: "alice@example.com" },
    });

    await expect(runCallback(idp)).rejects.toThrow();
  });

  /*
   * The state returned by the provider must be the state we sent, or the
   * callback is someone else's login being replayed into this session (CSRF).
   */
  test("rejects a callback whose state is not the one that was issued", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: { nonce: NONCE, email: "alice@example.com" },
    });

    await expect(
      runCallback(idp, {
        expectedState: "the-state-we-issued",
        callbackParams: {
          code: "code-1",
          state: "a-state-we-never-issued",
        },
      }),
    ).rejects.toThrow();
  });

  test("rejects a structurally invalid ID token", async () => {
    const idp: TestIdp = await startIdp({
      rawIdToken: "not.a.jwt",
    });

    await expect(runCallback(idp)).rejects.toThrow();
  });

  /*
   * alg=none is the oldest JWT attack there is: strip the signature and claim
   * the token needs none.
   */
  test("rejects an unsigned (alg=none) ID token", async () => {
    const header: string = Buffer.from(
      JSON.stringify({ alg: "none", typ: "JWT" }),
    )
      .toString("base64")
      .replace(/\+/g, "-")
      .replace(/\//g, "_")
      .replace(/[=]+$/, "");

    const nowSeconds: number = Math.floor(Date.now() / 1000);
    const idpPlaceholder: TestIdp = await startIdp({});

    const payload: string = Buffer.from(
      JSON.stringify({
        iss: idpPlaceholder.issuerUrl,
        sub: "attacker",
        aud: CLIENT_ID,
        exp: nowSeconds + 3600,
        iat: nowSeconds,
        nonce: NONCE,
        email: "attacker@example.com",
      }),
    )
      .toString("base64")
      .replace(/\+/g, "-")
      .replace(/\//g, "_")
      .replace(/[=]+$/, "");

    await idpPlaceholder.close();
    runningIdps = runningIdps.filter((i: TestIdp) => {
      return i !== idpPlaceholder;
    });

    const idp: TestIdp = await startIdp({
      rawIdToken: `${header}.${payload}.`,
    });

    await expect(runCallback(idp)).rejects.toThrow();
  });
});

describe("OIDCUtil - claim extraction", () => {
  test("fails with a message naming the claim when email is absent", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: { nonce: NONCE, name: "No Email" },
      omitUserInfoEndpoint: true,
    });

    await expect(runCallback(idp)).rejects.toThrow(
      "OIDC response did not include a usable 'email' claim",
    );
  });

  test("names the configured claim, not 'email', when a custom one is set", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: { nonce: NONCE, name: "No Upn" },
      omitUserInfoEndpoint: true,
    });

    await expect(runCallback(idp, { emailClaimName: "upn" })).rejects.toThrow(
      "OIDC response did not include a usable 'upn' claim",
    );
  });

  /*
   * A non-string email must be refused rather than stringified — `new
   * Email(["a@b.com"])` would otherwise produce something that is not an
   * address but still gets looked up and, on miss, created as a user.
   */
  test.each([
    ["an array", ["alice@example.com"]],
    ["a number", 12345],
    ["an object", { address: "alice@example.com" }],
    ["a boolean", true],
  ] as Array<[string, unknown]>)(
    "refuses an email claim that is %s",
    async (_label: string, value: unknown) => {
      const idp: TestIdp = await startIdp({
        idTokenClaims: { nonce: NONCE, email: value as never },
        omitUserInfoEndpoint: true,
      });

      await expect(runCallback(idp)).rejects.toThrow(
        "did not include a usable 'email' claim",
      );
    },
  );

  test("returns a null name when the name claim is absent", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: { nonce: NONCE, email: "alice@example.com" },
      omitUserInfoEndpoint: true,
    });

    const result: OidcCallbackResult = await runCallback(idp);

    expect(result.email.toString()).toBe("alice@example.com");
    expect(result.name).toBeNull();
  });

  test("returns a null name when the name claim is not a string", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: {
        nonce: NONCE,
        email: "alice@example.com",
        name: { given: "Alice" } as never,
      },
      omitUserInfoEndpoint: true,
    });

    const result: OidcCallbackResult = await runCallback(idp);

    expect(result.name).toBeNull();
  });

  test("reads the identity from custom claim names", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: {
        nonce: NONCE,
        upn: "sam.carter@example.com",
        display_name: "Sam Carter",
      },
      omitUserInfoEndpoint: true,
    });

    const result: OidcCallbackResult = await runCallback(idp, {
      emailClaimName: "upn",
      nameClaimName: "display_name",
    });

    expect(result.email.toString()).toBe("sam.carter@example.com");
    expect(result.name?.toString()).toBe("Sam Carter");
  });
});

describe("OIDCUtil - userinfo fallback", () => {
  test.each([false, true])(
    "does not echo an invalid email into errors (userinfo: %s)",
    async (useUserInfo: boolean) => {
      const invalidEmail: string = "personal-invalid-email-sentinel";
      const idp: TestIdp = await startIdp({
        idTokenClaims: {
          nonce: NONCE,
          name: "Alice Anderson",
          ...(useUserInfo ? {} : { email: invalidEmail }),
        },
        userInfo: {
          sub: "00u1a2b3c4D5E6F7g8h9",
          email: invalidEmail,
        },
      });

      await expect(runCallback(idp)).rejects.toMatchObject({
        message: "OIDC response did not include a valid email address",
      });
    },
  );

  test("falls back to userinfo when the ID token carries no email", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: { nonce: NONCE, name: "Alice Anderson" },
      userInfo: {
        sub: "00u1a2b3c4D5E6F7g8h9",
        email: "alice@example.com",
        email_verified: true,
      },
    });

    const result: OidcCallbackResult = await runCallback(idp);

    expect(result.email.toString()).toBe("alice@example.com");
    expect(result.name?.toString()).toBe("Alice Anderson");
  });

  test("falls back to userinfo for the name alone", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: { nonce: NONCE, email: "alice@example.com" },
      userInfo: { sub: "00u1a2b3c4D5E6F7g8h9", name: "Alice From Userinfo" },
    });

    const result: OidcCallbackResult = await runCallback(idp);

    expect(result.email.toString()).toBe("alice@example.com");
    expect(result.name?.toString()).toBe("Alice From Userinfo");
  });

  test("takes both email and name from userinfo when the ID token has neither", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: { nonce: NONCE },
      userInfo: {
        sub: "00u1a2b3c4D5E6F7g8h9",
        email: "bob@example.com",
        name: "Bob Brown",
      },
    });

    const result: OidcCallbackResult = await runCallback(idp);

    expect(result.email.toString()).toBe("bob@example.com");
    expect(result.name?.toString()).toBe("Bob Brown");
  });

  /*
   * A provider that 500s on /userinfo must not break a login whose ID token
   * already carried the identity — the fallback is an enrichment, not a
   * dependency.
   */
  test("a failing userinfo endpoint is not fatal when the ID token has the email", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: { nonce: NONCE, email: "alice@example.com" },
      failUserInfo: true,
    });

    const result: OidcCallbackResult = await runCallback(idp);

    expect(result.email.toString()).toBe("alice@example.com");
    expect(result.name).toBeNull();
  });

  test("a failing userinfo endpoint IS fatal when the email is only there", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: { nonce: NONCE },
      failUserInfo: true,
    });

    await expect(runCallback(idp)).rejects.toThrow(
      "did not include a usable 'email' claim",
    );
  });

  test("the ID token wins when it and userinfo disagree", async () => {
    const idp: TestIdp = await startIdp({
      idTokenClaims: {
        nonce: NONCE,
        email: "from-id-token@example.com",
        name: "From ID Token",
      },
      userInfo: {
        sub: "00u1a2b3c4D5E6F7g8h9",
        email: "from-userinfo@example.com",
        name: "From Userinfo",
      },
    });

    const result: OidcCallbackResult = await runCallback(idp);

    expect(result.email.toString()).toBe("from-id-token@example.com");
    expect(result.name?.toString()).toBe("From ID Token");
  });
});

describe("OIDCUtil - ID token signing algorithm resolution", () => {
  function issuerWithAlgs(advertised: unknown): Issuer {
    const metadata: Record<string, unknown> = {
      issuer: "https://idp.example.com",
    };

    if (advertised !== undefined) {
      metadata["id_token_signing_alg_values_supported"] = advertised;
    }

    return new Issuer(
      metadata as unknown as ConstructorParameters<typeof Issuer>[0],
    );
  }

  test("defaults to RS256 when discovery omits id_token_signing_alg_values_supported", () => {
    expect(
      OIDCUtil.resolveAllowedIdTokenSigningAlgorithms(
        issuerWithAlgs(undefined),
      ),
    ).toEqual(["RS256"]);

    expect(
      OIDCUtil.resolveAllowedIdTokenSigningAlgorithms(issuerWithAlgs(null)),
    ).toEqual(["RS256"]);
  });

  test("preserves every supported asymmetric algorithm advertised by discovery in order", () => {
    expect(
      OIDCUtil.resolveAllowedIdTokenSigningAlgorithms(
        issuerWithAlgs([...ALLOWED_ASYMMETRIC_ID_TOKEN_ALGORITHMS]),
      ),
    ).toEqual([...ALLOWED_ASYMMETRIC_ID_TOKEN_ALGORITHMS]);
  });

  test("strips symmetric HMAC algorithms, none, unknown entries, non-strings and duplicates", () => {
    expect(
      OIDCUtil.resolveAllowedIdTokenSigningAlgorithms(
        issuerWithAlgs([
          "none",
          "HS256",
          "ES384",
          "HS384",
          "RS256",
          "HS512",
          "ES384",
          "UNKNOWN_ALG",
          123,
          null,
          "EdDSA",
        ]),
      ),
    ).toEqual(["ES384", "RS256", "EdDSA"]);
  });

  test.each([
    ["empty array", []],
    ["only none", ["none"]],
    ["only symmetric HS*", ["HS256", "HS384", "HS512"]],
    ["only unknown algorithms", ["FOO256"]],
    ["non-array string", "ES384"],
    ["non-array number", 256],
  ])(
    "returns an empty list when discovery advertises no supported asymmetric algorithm (%s)",
    (_label: string, advertised: unknown) => {
      expect(
        OIDCUtil.resolveAllowedIdTokenSigningAlgorithms(
          issuerWithAlgs(advertised),
        ),
      ).toEqual([]);
    },
  );
});

describe("OIDCUtil - non-RS256 and multi-algorithm ID token signing", () => {
  /*
   * Regression test for #11869: Logto defaults to ES384 and advertises
   * `id_token_signing_alg_values_supported: ["ES384"]`. Before this fix,
   * openid-client v5 defaulted `id_token_signed_response_alg` to RS256 and
   * rejected Logto's valid ES384 ID token with:
   *   RPError: unexpected JWT alg received, expected RS256, got: ES384
   */
  test("authenticates against Logto signing ID tokens with ES384", async () => {
    const idp: TestIdp = await startIdp({
      signingAlgorithm: "ES384",
      supportedIdTokenSigningAlgorithms: ["ES384"],
      tokenEndpointAuthMethodsSupported: [
        "client_secret_basic",
        "client_secret_jwt",
        "client_secret_post",
        "private_key_jwt",
        "none",
      ],
      idTokenClaims: {
        nonce: NONCE,
        sub: "9x8y7z6w5v4u",
        name: "Simon O.",
        email: "simon@example.com",
        email_verified: true,
        at_hash: computeAtHash(TEST_ACCESS_TOKEN, "ES384"),
      },
      omitUserInfoEndpoint: true,
    });

    const client: Client = await createClientFor(idp);
    expect(client.metadata.id_token_signed_response_alg).toBe("ES384");

    const state: string = OIDCUtil.generateState();
    const result: OidcCallbackResult = await OIDCUtil.exchangeCodeAndValidate({
      client,
      redirectUri: URL.fromString(REDIRECT_URI),
      expectedIssuer: idp.issuerUrl,
      expectedNonce: NONCE,
      expectedState: state,
      codeVerifier: OIDCUtil.generateCodeVerifier(),
      callbackParams: { code: "logto-auth-code", state },
      emailClaimName: "email",
      nameClaimName: "name",
    });

    expect(result.email.toString()).toBe("simon@example.com");
    expect(result.name?.toString()).toBe("Simon O.");
    expect(result.emailVerification).toBe(ProviderEmailVerification.Verified);
    expect(result.idToken).toBeTruthy();
  });

  test("completes a full authorization-code + PKCE round-trip against an ES384 (Logto) provider", async () => {
    const idp: TestIdp = await startIdp({
      signingAlgorithm: "ES384",
      supportedIdTokenSigningAlgorithms: ["ES384"],
      registeredRedirectUris: [REDIRECT_URI],
      clientSecret: CLIENT_SECRET,
      idTokenClaims: {
        email: "simon@example.com",
        email_verified: true,
        name: "Simon O.",
        at_hash: computeAtHash(TEST_ACCESS_TOKEN, "ES384"),
      },
      omitUserInfoEndpoint: true,
    });

    const client: Client = await createClientFor(idp);
    const state: string = OIDCUtil.generateState();
    const nonce: string = OIDCUtil.generateNonce();
    const codeVerifier: string = OIDCUtil.generateCodeVerifier();
    const codeChallenge: string = OIDCUtil.generateCodeChallenge(codeVerifier);

    const authUrl: URL = OIDCUtil.generateAuthorizationUrl({
      client,
      scopes: DEFAULT_SCOPES,
      state,
      nonce,
      codeChallenge,
    });

    // Follow /authorize on the live test IdP without auto-following the callback redirect.
    const authResponse: Response = await fetch(authUrl.toString(), {
      redirect: "manual",
    });
    expect(authResponse.status).toBe(302);

    const callbackLocation: string = authResponse.headers.get("location") || "";
    const callbackUrl: globalThis.URL = new globalThis.URL(callbackLocation);
    const code: string = callbackUrl.searchParams.get("code") || "";
    const returnedState: string = callbackUrl.searchParams.get("state") || "";
    expect(code).toBeTruthy();
    expect(returnedState).toBe(state);

    const result: OidcCallbackResult = await OIDCUtil.exchangeCodeAndValidate({
      client,
      redirectUri: URL.fromString(REDIRECT_URI),
      expectedIssuer: idp.issuerUrl,
      expectedNonce: nonce,
      expectedState: state,
      codeVerifier,
      callbackParams: { code, state: returnedState },
      emailClaimName: "email",
      nameClaimName: "name",
    });

    expect(result.email.toString()).toBe("simon@example.com");
    expect(result.name?.toString()).toBe("Simon O.");
    expect(result.emailVerification).toBe(ProviderEmailVerification.Verified);
  });

  test.each<[string, IdpSigningAlgorithm, IdpEdDsaCurve | undefined]>([
    ["RS256", "RS256", undefined],
    ["RS384", "RS384", undefined],
    ["RS512", "RS512", undefined],
    ["PS256", "PS256", undefined],
    ["PS384", "PS384", undefined],
    ["PS512", "PS512", undefined],
    ["ES256 (P-256)", "ES256", undefined],
    ["ES384 (P-384)", "ES384", undefined],
    ["ES512 (P-521)", "ES512", undefined],
    ["EdDSA (Ed25519)", "EdDSA", "Ed25519"],
    ["EdDSA (Ed448)", "EdDSA", "Ed448"],
  ])(
    "validates a genuine ID token and at_hash signed with %s",
    async (
      _label: string,
      algorithm: IdpSigningAlgorithm,
      curve: IdpEdDsaCurve | undefined,
    ) => {
      const idp: TestIdp = await startIdp({
        signingAlgorithm: algorithm,
        edDsaCurve: curve,
        supportedIdTokenSigningAlgorithms: [algorithm],
        idTokenClaims: {
          nonce: NONCE,
          email: "alice@example.com",
          name: "Alice Example",
          at_hash: computeAtHash(TEST_ACCESS_TOKEN, algorithm, curve),
        },
        omitUserInfoEndpoint: true,
      });

      const client: Client = await createClientFor(idp);
      expect(client.metadata.id_token_signed_response_alg).toBe(algorithm);

      const state: string = OIDCUtil.generateState();
      const result: OidcCallbackResult = await OIDCUtil.exchangeCodeAndValidate(
        {
          client,
          redirectUri: URL.fromString(REDIRECT_URI),
          expectedIssuer: idp.issuerUrl,
          expectedNonce: NONCE,
          expectedState: state,
          codeVerifier: OIDCUtil.generateCodeVerifier(),
          callbackParams: { code: `code-${algorithm}`, state },
          emailClaimName: "email",
          nameClaimName: "name",
        },
      );

      expect(result.email.toString()).toBe("alice@example.com");
      expect(result.name?.toString()).toBe("Alice Example");
    },
  );

  /*
   * Keycloak advertises every signing algorithm its crypto engine supports —
   * RS256 and HS* included — even when a realm or client signs ID tokens with
   * ES384, ES256, PS256 or EdDSA. A client that naively pinned RS256 whenever
   * RS256 appeared in discovery would still fail here.
   */
  const KEYCLOAK_DISCOVERY_ALGS: Array<string> = [
    "PS384",
    "RS384",
    "EdDSA",
    "ES384",
    "HS256",
    "HS512",
    "ES256",
    "RS256",
    "HS384",
    "ES512",
    "PS256",
    "PS512",
    "RS512",
  ];

  const keycloakTestAlgorithms: Array<IdpSigningAlgorithm> = [
    "RS256",
    "ES384",
    "ES256",
    "PS256",
    "EdDSA",
  ];

  test.each(keycloakTestAlgorithms)(
    "accepts %s from a multi-algorithm Keycloak discovery document that also lists RS256 and HS*",
    async (algorithm: IdpSigningAlgorithm) => {
      const idp: TestIdp = await startIdp({
        signingAlgorithm: algorithm,
        supportedIdTokenSigningAlgorithms: KEYCLOAK_DISCOVERY_ALGS,
        idTokenClaims: {
          nonce: NONCE,
          email: "carol@example.com",
          name: "Carol Keycloak",
          at_hash: computeAtHash(TEST_ACCESS_TOKEN, algorithm),
        },
        omitUserInfoEndpoint: true,
      });

      const client: Client = await createClientFor(idp);
      // Preserves RS256 as the primary default when RS256 is supported.
      expect(client.metadata.id_token_signed_response_alg).toBe("RS256");

      const state: string = OIDCUtil.generateState();
      const result: OidcCallbackResult = await OIDCUtil.exchangeCodeAndValidate(
        {
          client,
          redirectUri: URL.fromString(REDIRECT_URI),
          expectedIssuer: idp.issuerUrl,
          expectedNonce: NONCE,
          expectedState: state,
          codeVerifier: OIDCUtil.generateCodeVerifier(),
          callbackParams: { code: `keycloak-${algorithm}`, state },
          emailClaimName: "email",
          nameClaimName: "name",
        },
      );

      expect(result.email.toString()).toBe("carol@example.com");
      expect(result.name?.toString()).toBe("Carol Keycloak");
    },
  );

  /*
   * During key rotation from RS256 to ES384, a provider publishes both keys in
   * JWKS and advertises both algorithms. The same client verifies tokens signed
   * under either key without reconfiguring OneUptime.
   */
  test("verifies both RS256 and ES384 tokens seamlessly during algorithm rotation", async () => {
    const rsaKey: IdpKeyPair = generateIdpKeyPair("rotation-rsa", "RS256");
    const ecKey: IdpKeyPair = generateIdpKeyPair("rotation-ec", "ES384");
    let useEcKey: boolean = false;

    const idp: TestIdp = await startIdp({
      signingAlgorithm: "RS256",
      additionalJwksKeys: [rsaKey, ecKey],
      supportedIdTokenSigningAlgorithms: ["RS256", "ES384"],
      idTokenClaims: {
        nonce: NONCE,
        email: "dave@example.com",
        name: "Dave Rotation",
      },
      buildRawIdToken: (claims: JSONObject): string => {
        const key: IdpKeyPair = useEcKey ? ecKey : rsaKey;
        return signIdToken({
          claims: {
            ...claims,
            at_hash: computeAtHash(TEST_ACCESS_TOKEN, key.algorithm),
          },
          key,
          algorithm: key.algorithm,
        });
      },
      omitUserInfoEndpoint: true,
    });

    const client: Client = await createClientFor(idp);

    // First callback signed with RS256.
    const state1: string = OIDCUtil.generateState();
    const rsaResult: OidcCallbackResult =
      await OIDCUtil.exchangeCodeAndValidate({
        client,
        redirectUri: URL.fromString(REDIRECT_URI),
        expectedIssuer: idp.issuerUrl,
        expectedNonce: NONCE,
        expectedState: state1,
        codeVerifier: OIDCUtil.generateCodeVerifier(),
        callbackParams: { code: "code-1", state: state1 },
        emailClaimName: "email",
        nameClaimName: "name",
      });
    expect(rsaResult.email.toString()).toBe("dave@example.com");

    // Second callback on the same client signed with ES384.
    useEcKey = true;
    const state2: string = OIDCUtil.generateState();
    const ecResult: OidcCallbackResult = await OIDCUtil.exchangeCodeAndValidate(
      {
        client,
        redirectUri: URL.fromString(REDIRECT_URI),
        expectedIssuer: idp.issuerUrl,
        expectedNonce: NONCE,
        expectedState: state2,
        codeVerifier: OIDCUtil.generateCodeVerifier(),
        callbackParams: { code: "code-2", state: state2 },
        emailClaimName: "email",
        nameClaimName: "name",
      },
    );
    expect(ecResult.email.toString()).toBe("dave@example.com");
  });

  const omitAlgTestAlgorithms: Array<IdpSigningAlgorithm> = [
    "ES384",
    "ES256",
    "PS256",
  ];

  test.each(omitAlgTestAlgorithms)(
    "validates %s tokens when JWKS omits the optional alg field on keys",
    async (algorithm: IdpSigningAlgorithm) => {
      const idp: TestIdp = await startIdp({
        signingAlgorithm: algorithm,
        supportedIdTokenSigningAlgorithms: [algorithm],
        omitJwkAlg: true,
        idTokenClaims: {
          nonce: NONCE,
          email: "erin@example.com",
          name: "Erin NoAlg",
        },
        omitUserInfoEndpoint: true,
      });

      const result: OidcCallbackResult = await runCallback(idp);
      expect(result.email.toString()).toBe("erin@example.com");
    },
  );

  test("defaults to RS256 when discovery omits id_token_signing_alg_values_supported", async () => {
    const idp: TestIdp = await startIdp({
      signingAlgorithm: "RS256",
      supportedIdTokenSigningAlgorithms: null,
      idTokenClaims: {
        nonce: NONCE,
        email: "frank@example.com",
        name: "Frank Default",
      },
      omitUserInfoEndpoint: true,
    });

    const client: Client = await createClientFor(idp);
    expect(client.metadata.id_token_signed_response_alg).toBe("RS256");

    const state: string = OIDCUtil.generateState();
    const result: OidcCallbackResult = await OIDCUtil.exchangeCodeAndValidate({
      client,
      redirectUri: URL.fromString(REDIRECT_URI),
      expectedIssuer: idp.issuerUrl,
      expectedNonce: NONCE,
      expectedState: state,
      codeVerifier: OIDCUtil.generateCodeVerifier(),
      callbackParams: { code: "code-default", state },
      emailClaimName: "email",
      nameClaimName: "name",
    });

    expect(result.email.toString()).toBe("frank@example.com");
  });

  test("strips HS256 (Auth0 shape) and none (Authelia shape) and still validates RS256", async () => {
    for (const advertised of [
      ["HS256", "RS256"],
      ["RS256", "none"],
    ]) {
      const idp: TestIdp = await startIdp({
        signingAlgorithm: "RS256",
        supportedIdTokenSigningAlgorithms: advertised,
        idTokenClaims: {
          nonce: NONCE,
          email: "grace@example.com",
          name: "Grace Clean",
        },
        omitUserInfoEndpoint: true,
      });

      const result: OidcCallbackResult = await runCallback(idp);
      expect(result.email.toString()).toBe("grace@example.com");
    }
  });
});

describe("OIDCUtil - ID token signing algorithm security enforcement", () => {
  test.each([
    ["only none", ["none"]],
    ["only HS256", ["HS256"]],
    ["only symmetric HS*", ["HS256", "HS384", "HS512"]],
    ["empty array", []],
    ["only unknown algorithms", ["CUSTOM256"]],
    ["non-array string", "ES384"],
  ])(
    "createClient refuses a provider advertising %s",
    async (_label: string, advertised: unknown) => {
      const idp: TestIdp = await startIdp({
        supportedIdTokenSigningAlgorithms: advertised,
      });

      await expect(createClientFor(idp)).rejects.toThrow(BadRequestException);
      await expect(createClientFor(idp)).rejects.toThrow(
        "does not advertise any supported asymmetric ID token signing algorithm",
      );
    },
  );

  test.each<["HS256" | "HS384" | "HS512", Array<string>]>([
    ["HS256", ["HS256", "RS256"]],
    ["HS256", ["RS256", "ES384", "HS256", "HS384", "HS512"]],
    ["HS384", ["RS256", "ES384", "HS256", "HS384", "HS512"]],
    ["HS512", ["RS256", "ES384", "HS256", "HS384", "HS512"]],
  ])(
    "rejects a %s token even when signed with the real client_secret and advertised in discovery (%j)",
    async (hmacAlg: "HS256" | "HS384" | "HS512", advertised: Array<string>) => {
      const idp: TestIdp = await startIdp({
        supportedIdTokenSigningAlgorithms: advertised,
        idTokenClaims: {
          nonce: NONCE,
          email: "attacker@example.com",
        },
        buildRawIdToken: (claims: JSONObject): string => {
          return signSymmetricIdToken({
            claims,
            secret: CLIENT_SECRET,
            algorithm: hmacAlg,
          });
        },
      });

      await expect(runCallback(idp)).rejects.toThrow(
        /unexpected JWT alg received/,
      );
    },
  );

  test.each<[Array<string>]>([
    [["RS256", "none"]],
    [["RS256", "ES384", "none"]],
  ])(
    "rejects an unsigned (alg=none) ID token even when discovery lists none (%j)",
    async (advertised: Array<string>) => {
      const idp: TestIdp = await startIdp({
        supportedIdTokenSigningAlgorithms: advertised,
        idTokenClaims: {
          nonce: NONCE,
          email: "attacker@example.com",
        },
        buildRawIdToken: (claims: JSONObject): string => {
          const header: string = base64Url(
            JSON.stringify({ alg: "none", typ: "JWT" }),
          );
          const payload: string = base64Url(JSON.stringify(claims));
          return `${header}.${payload}.`;
        },
      });

      await expect(runCallback(idp)).rejects.toThrow(
        /unexpected JWT alg received/,
      );
    },
  );

  test("rejects an RS256 token when discovery advertises only ES384 even if an RSA key is in JWKS", async () => {
    const rsaKey: IdpKeyPair = generateIdpKeyPair("unadvertised-rsa", "RS256");

    const idp: TestIdp = await startIdp({
      signingAlgorithm: "ES384",
      additionalJwksKeys: [rsaKey],
      signingKeyOverride: rsaKey,
      supportedIdTokenSigningAlgorithms: ["ES384"],
      idTokenClaims: {
        nonce: NONCE,
        email: "alice@example.com",
      },
    });

    await expect(runCallback(idp)).rejects.toThrow(
      /unexpected JWT alg received, expected ES384, got: RS256/,
    );
  });

  test("rejects an unadvertised ES384 token on a multi-algorithm client advertising only RS256 and ES256", async () => {
    const ec384Key: IdpKeyPair = generateIdpKeyPair(
      "unadvertised-es384",
      "ES384",
    );

    const idp: TestIdp = await startIdp({
      signingAlgorithm: "RS256",
      additionalJwksKeys: [ec384Key],
      signingKeyOverride: ec384Key,
      supportedIdTokenSigningAlgorithms: ["RS256", "ES256"],
      idTokenClaims: {
        nonce: NONCE,
        email: "alice@example.com",
      },
    });

    await expect(runCallback(idp)).rejects.toThrow(
      /unexpected JWT alg received, expected RS256, got: ES384/,
    );
  });

  test("rejects a forged ES384 token signed by a key absent from JWKS on both single-alg and multi-alg providers", async () => {
    const attackerEcKey: IdpKeyPair = generateIdpKeyPair(
      "test-signing-key-es384",
      "ES384",
    );

    for (const advertised of [["ES384"], ["RS256", "ES384"]]) {
      const idp: TestIdp = await startIdp({
        signingAlgorithm: "ES384",
        signingKeyOverride: attackerEcKey,
        supportedIdTokenSigningAlgorithms: advertised,
        idTokenClaims: {
          nonce: NONCE,
          email: "attacker@example.com",
        },
      });

      await expect(runCallback(idp)).rejects.toThrow();
    }
  });

  test("enforces expiration and respects clock_tolerance overrides on multi-algorithm non-default tokens", async () => {
    const nowSeconds: number = Math.floor(Date.now() / 1000);

    // 5 seconds past exp: accepted under default 60s tolerance, rejected when tolerance is 0.
    const idp: TestIdp = await startIdp({
      signingAlgorithm: "ES384",
      supportedIdTokenSigningAlgorithms: ["RS256", "ES384"],
      idTokenClaims: {
        nonce: NONCE,
        email: "alice@example.com",
        iat: nowSeconds - 300,
        exp: nowSeconds - 5,
      },
      omitUserInfoEndpoint: true,
    });

    const defaultResult: OidcCallbackResult = await runCallback(idp);
    expect(defaultResult.email.toString()).toBe("alice@example.com");

    const strictClient: Client = await createClientFor(idp);
    strictClient[custom.clock_tolerance] = 0;
    const state: string = OIDCUtil.generateState();

    await expect(
      OIDCUtil.exchangeCodeAndValidate({
        client: strictClient,
        redirectUri: URL.fromString(REDIRECT_URI),
        expectedIssuer: idp.issuerUrl,
        expectedNonce: NONCE,
        expectedState: state,
        codeVerifier: OIDCUtil.generateCodeVerifier(),
        callbackParams: { code: "code-strict-exp", state },
        emailClaimName: "email",
        nameClaimName: "name",
      }),
    ).rejects.toThrow(/JWT expired/);
  });

  test("enforces nonce, audience, at_hash and JWT structure on multi-algorithm non-default tokens", async () => {
    // Wrong nonce
    const wrongNonceIdp: TestIdp = await startIdp({
      signingAlgorithm: "ES384",
      supportedIdTokenSigningAlgorithms: ["RS256", "ES384"],
      idTokenClaims: {
        nonce: "wrong-nonce",
        email: "alice@example.com",
      },
    });
    await expect(runCallback(wrongNonceIdp)).rejects.toThrow(/nonce mismatch/);

    // Wrong audience
    const wrongAudIdp: TestIdp = await startIdp({
      signingAlgorithm: "ES384",
      supportedIdTokenSigningAlgorithms: ["RS256", "ES384"],
      idTokenClaims: {
        nonce: NONCE,
        aud: "other-client",
        email: "alice@example.com",
      },
    });
    await expect(runCallback(wrongAudIdp)).rejects.toThrow(/aud mismatch/);

    // Wrong at_hash (SHA-256 hash instead of SHA-384 for ES384)
    const wrongAtHashIdp: TestIdp = await startIdp({
      signingAlgorithm: "ES384",
      supportedIdTokenSigningAlgorithms: ["RS256", "ES384"],
      idTokenClaims: {
        nonce: NONCE,
        email: "alice@example.com",
        at_hash: computeAtHash(TEST_ACCESS_TOKEN, "RS256"),
      },
    });
    await expect(runCallback(wrongAtHashIdp)).rejects.toThrow(
      /at_hash mismatch/,
    );

    // Malformed JWT on multi-algorithm client
    const malformedIdp: TestIdp = await startIdp({
      supportedIdTokenSigningAlgorithms: ["RS256", "ES384"],
      rawIdToken: "not.a.jwt",
    });
    await expect(runCallback(malformedIdp)).rejects.toThrow();
  });

  test("keeps the SSRF egress guard active on JWKS fetches during multi-algorithm verification", async () => {
    const idp: TestIdp = await startIdp({
      signingAlgorithm: "ES384",
      supportedIdTokenSigningAlgorithms: ["RS256", "ES384"],
      idTokenClaims: {
        nonce: NONCE,
        email: "alice@example.com",
      },
    });

    const client: Client = await OIDCUtil.createClient({
      discoveryURL: URL.fromString(idp.issuerUrl),
      clientId: CLIENT_ID,
      clientSecret: CLIENT_SECRET,
      redirectUri: URL.fromString(REDIRECT_URI),
      scopes: DEFAULT_SCOPES,
    });

    /*
     * Remove the guard only on `client` so /token succeeds on 127.0.0.1, while
     * leaving the guard intact on `client.issuer` where JWKS fetches go.
     * The multi-alg verifier must share `client.issuer` and still refuse
     * fetching JWKS from 127.0.0.1.
     */
    removeEgressGuardHook(client);

    const state: string = OIDCUtil.generateState();

    await expect(
      OIDCUtil.exchangeCodeAndValidate({
        client,
        redirectUri: URL.fromString(REDIRECT_URI),
        expectedIssuer: idp.issuerUrl,
        expectedNonce: NONCE,
        expectedState: state,
        codeVerifier: OIDCUtil.generateCodeVerifier(),
        callbackParams: { code: "code-egress", state },
        emailClaimName: "email",
        nameClaimName: "name",
      }),
    ).rejects.toThrow(/127\.0\.0\.1|loopback|not allowed/);
  });
});
