import URL from "Common/Types/API/URL";
import Email from "Common/Types/Email";
import Name from "Common/Types/Name";
import BadRequestException from "Common/Types/Exception/BadRequestException";
import { JSONObject } from "Common/Types/JSON";
import { Issuer, Client, custom, generators, TokenSet } from "openid-client";
import DataSourceEgressGuard, {
  AddressVerdict,
  EgressLookupFunction,
  GuardedNodeHttpAgents,
} from "Common/Server/Utils/DataSource/EgressGuard";
import BadDataException from "Common/Types/Exception/BadDataException";
import net, { LookupFunction } from "net";
import OidcEmailVerification, {
  EMAIL_VERIFIED_CLAIM,
  ProviderEmailVerification,
} from "./OidcEmailVerification";

const OIDC_EGRESS_LABEL: string = "OIDC provider";

/*
 * Google's issuer, and what Sign In Again asks it for: when the person
 * signed in (generateAuthorizationUrl), as Continue with Google does
 * (Common/Server/Utils/GoogleSignIn/GoogleSignInClient).
 */
const GOOGLE_ISSUER_HOSTNAME: string = "accounts.google.com";

const GOOGLE_AUTH_TIME_CLAIMS_REQUEST: string = JSON.stringify({
  id_token: { auth_time: { essential: true } },
});

/*
 * The Microsoft identity platform's hosts (Microsoft Entra ID), in every
 * cloud it runs in: the global service, Microsoft Entra ID for US
 * Government and Microsoft Entra China operated by 21Vianet ("Microsoft
 * Entra authentication & national clouds",
 * learn.microsoft.com/entra/identity-platform/authentication-national-cloud),
 * each with the aliases Microsoft's own instance discovery document names
 * for it (discovery/instance, api-version 1.1, on the global host), and
 * the issuers their v1.0 discovery documents name: sts.windows.net,
 * globally and for US Government, and sts.chinacloudapi.cn for 21Vianet.
 * Azure Germany's host is still listed there, though that cloud closed in
 * 2021. Sign In Again sends none of them max_age (generateAuthorizationUrl,
 * #10529).
 */
export const MICROSOFT_IDENTITY_PLATFORM_HOSTNAMES: ReadonlyArray<string> = [
  "login.microsoftonline.com",
  "login.windows.net",
  "login.microsoft.com",
  "sts.windows.net",
  "login.microsoftonline.us",
  "login.usgovcloudapi.net",
  "login-us.microsoftonline.com",
  "login.partner.microsoftonline.cn",
  "login.chinacloudapi.cn",
  "sts.chinacloudapi.cn",
  "login.microsoftonline.de",
];

/*
 * How far the provider's clock and this server's may disagree when an ID
 * token's exp and nbf are checked: a minute, either way. openid-client
 * allows no second unless told (its clock_tolerance), so an ID token
 * that expired a moment before the callback read it - one the provider
 * cut short, or a provider clock a second behind - failed the whole
 * sign-in. A minute is what Sign in with Microsoft's and Google's verifier
 * allows (Common/Server/Utils/Marketplace/RemoteJwtVerifier), and what
 * Sign In Again allows the provider's clock
 * (SIGN_IN_AGAIN_CLOCK_SKEW_IN_SECONDS); OpenID Connect Core 3.1.3.7
 * leaves "some small leeway to account for clock skew". The token comes
 * straight from the provider's token endpoint, for a code this sign-in
 * just got, and its nonce is still checked (#10529).
 */
export const ID_TOKEN_CLOCK_TOLERANCE_IN_SECONDS: number = 60;

/*
 * Standard asymmetric JWS algorithms (RFC 7518 and RFC 8037) that an OpenID
 * Provider may sign ID tokens with against keys published at its jwks_uri.
 *
 * Symmetric algorithms (HS256/HS384/HS512) and unsigned tokens ("none") are
 * intentionally excluded:
 *  - "none" disables signature verification altogether;
 *  - HS* verifies with the shared client_secret instead of the provider's
 *    JWKS, which would let a holder of the client secret forge ID tokens
 *    even when the provider signs asymmetrically (e.g., Auth0 and Keycloak
 *    list HS256 alongside RS256 in discovery metadata).
 */
export const ALLOWED_ASYMMETRIC_ID_TOKEN_ALGORITHMS: ReadonlyArray<string> = [
  "RS256",
  "RS384",
  "RS512",
  "PS256",
  "PS384",
  "PS512",
  "ES256",
  "ES384",
  "ES512",
  "EdDSA",
];

const ALLOWED_ASYMMETRIC_ID_TOKEN_ALGORITHM_SET: ReadonlySet<string> = new Set(
  ALLOWED_ASYMMETRIC_ID_TOKEN_ALGORITHMS,
);

const DEFAULT_ID_TOKEN_SIGNING_ALGORITHM: string = "RS256";

type ValidateIdTokenFn = (
  tokenSet: TokenSet | string,
  nonce?: string,
  returnedBy?: string,
  maxAge?: number,
  state?: string,
) => Promise<TokenSet>;

/*
 * Put the egress guard on every socket openid-client opens.
 *
 * Validating discoveryURL on its own would be theatre: Issuer.discover fetches
 * a document from that URL and then adopts the authorization_endpoint,
 * token_endpoint, userinfo_endpoint and jwks_uri IT declares. Those are the
 * URLs that carry the client secret and the access token, and they are chosen
 * by the fetched document — that is, by whoever controls the tenant-writable
 * discovery URL. A guard has to sit where the connection is made, not where
 * the first URL is configured.
 *
 * It takes two hooks, because they cover different hosts:
 *
 *  - `lookup` is where a HOSTNAME is resolved. setHttpOptionsDefaults is
 *    process-wide and openid-client passes lookup straight to https.request,
 *    so every discovery, token, userinfo and JWKS request resolves through the
 *    guard and then connects to the address that was actually checked, with no
 *    rebind window in between.
 *
 *  - a literal IP never reaches `lookup` at all — Node skips resolution when
 *    the host is already an address — so "http://169.254.169.254/..." would
 *    sail straight past a lookup-only guard. custom.http_options runs per
 *    request with the parsed URL in hand, which is where those are caught.
 *
 * The same hook hands each request the agent it goes out on
 * (createGuardedAgentsForNodeHttp), so discovery, token, userinfo and JWKS
 * requests go through the outbound proxy the environment names
 * (HTTPS_PROXY, HTTP_PROXY, ALL_PROXY, apart from NO_PROXY's hosts), as
 * every axios request of the server does: Node's own client, which
 * openid-client sends with, reads none of them (#8932). Through a proxy,
 * the host is checked before the proxy is asked for it; without one, the
 * agent's lookup is the guarded one below.
 *
 * Private ranges stay reachable on self-hosted installs, where the identity
 * provider is often on the same private network; loopback, link-local and the
 * rest are refused everywhere.
 */
const egressGuardedLookup: EgressLookupFunction =
  DataSourceEgressGuard.createGuardedLookup({
    targetLabel: OIDC_EGRESS_LABEL,
  });

custom.setHttpOptionsDefaults({
  lookup: egressGuardedLookup as unknown as LookupFunction,
});

const oidcAgents: GuardedNodeHttpAgents =
  DataSourceEgressGuard.createGuardedAgentsForNodeHttp({
    targetLabel: OIDC_EGRESS_LABEL,
  });

type HttpOptionsHook = (
  url: globalThis.URL,
  options: Record<string, unknown>,
) => Record<string, unknown>;

const guardLiteralHost: HttpOptionsHook = (
  url: globalThis.URL,
  options: Record<string, unknown>,
): Record<string, unknown> => {
  const host: string = url.hostname.replace(/^\[|\]$/g, "");

  // A name is checked, with DNS, when the agent opens its socket.
  if (net.isIP(host) !== 0) {
    const verdict: AddressVerdict = DataSourceEgressGuard.checkAddress(host);

    if (verdict.blocked) {
      throw new BadDataException(
        `${OIDC_EGRESS_LABEL} host ${host} is not allowed: ${verdict.reason}.`,
      );
    }
  }

  return { ...options, agent: oidcAgents.agentFor(url) };
};

/*
 * The hook is read off whichever object made the request, so it has to be
 * installed on each: the Issuer class for discovery, the issuer instance for
 * JWKS, and the client for the token and userinfo calls.
 */
(Issuer as unknown as Record<symbol, HttpOptionsHook>)[custom.http_options] =
  guardLiteralHost;

export interface OidcClientConfig {
  discoveryURL: URL;
  clientId: string;
  clientSecret: string;
  redirectUri: URL;
  scopes: string;
}

export interface OidcCallbackResult {
  email: Email;
  /*
   * What the provider says of the address (email_verified), from the claims
   * the address came from: a sign-in that finds or makes an account by it
   * refuses one the provider has not verified (./OidcEmailVerification).
   */
  emailVerification: ProviderEmailVerification;
  name: Name | null;
  issuer: string;
  rawClaims: JSONObject;
  /*
   * The ID token the provider issued, as it came: the id_token_hint of a
   * sign-out at the provider (Types/SSO/IdentityProviderSignOut), kept only
   * when the provider asks for that. Null when the provider sent none.
   */
  idToken: string | null;
}

export default class OIDCUtil {
  /*
   * Which ID token signing algorithms this client accepts from `issuer`: the
   * intersection of the provider's advertised
   * `id_token_signing_alg_values_supported` and our asymmetric allowlist.
   *
   * When discovery omits `id_token_signing_alg_values_supported`, OpenID
   * Connect Core 1.0 defaults to RS256. When discovery DOES publish the list,
   * only asymmetric algorithms in that list are accepted — if none survive
   * filtering (for example, a provider advertising only "none" or "HS256"),
   * this returns an empty list so `createClient` refuses the provider instead
   * of falling back.
   */
  public static resolveAllowedIdTokenSigningAlgorithms(
    issuer: Issuer,
  ): Array<string> {
    const advertised: unknown =
      issuer.metadata?.["id_token_signing_alg_values_supported"];

    if (advertised === undefined || advertised === null) {
      return [DEFAULT_ID_TOKEN_SIGNING_ALGORITHM];
    }

    if (!Array.isArray(advertised)) {
      return [];
    }

    const allowed: Array<string> = [];
    const seen: Set<string> = new Set<string>();

    for (const entry of advertised) {
      if (
        typeof entry === "string" &&
        ALLOWED_ASYMMETRIC_ID_TOKEN_ALGORITHM_SET.has(entry) &&
        !seen.has(entry)
      ) {
        seen.add(entry);
        allowed.push(entry);
      }
    }

    return allowed;
  }

  /*
   * Reads the unverified `alg` field from a compact JWS header solely to pick
   * which already-allowed asymmetric algorithm to pass to openid-client's full
   * JWT and JWKS signature verification. Any malformed token or non-allowed
   * algorithm falls through to openid-client's default check and is rejected.
   */
  private static readJwtHeaderAlg(rawToken: unknown): string | null {
    if (typeof rawToken !== "string" || !rawToken) {
      return null;
    }

    const parts: Array<string> = rawToken.split(".");
    if (parts.length !== 3 || !parts[0]) {
      return null;
    }

    try {
      const headerJson: string = Buffer.from(parts[0], "base64url").toString(
        "utf8",
      );
      const header: unknown = JSON.parse(headerJson);

      if (
        header !== null &&
        typeof header === "object" &&
        !Array.isArray(header) &&
        Object.prototype.hasOwnProperty.call(header, "alg")
      ) {
        const alg: unknown = (header as Record<string, unknown>)["alg"];
        if (typeof alg === "string" && alg.length > 0) {
          return alg;
        }
      }
    } catch {
      return null;
    }

    return null;
  }

  /*
   * openid-client v5 compares a single client-level
   * `id_token_signed_response_alg` against `header.alg`. Many providers
   * (Keycloak, Authentik, Authelia, or any provider mid-rotation between RSA
   * and EC keys) advertise several asymmetric algorithms including RS256 while
   * signing a client's ID tokens with ES256, ES384, PS256 or EdDSA.
   *
   * When discovery advertises more than one allowed asymmetric algorithm,
   * delegate validation for any other algorithm in that intersection to a
   * verifier client on the same issuer (inheriting its JWKS cache, egress
   * guard, AAD issuer validation and clock tolerance) so every signature and
   * claim check still runs inside openid-client itself.
   */
  private static enableMultiAlgorithmIdTokenValidation(
    client: Client,
    allowedAlgorithms: ReadonlyArray<string>,
  ): void {
    const allowedSet: ReadonlySet<string> = new Set<string>(allowedAlgorithms);
    const clientWithValidate: { validateIdToken: ValidateIdTokenFn } =
      client as unknown as { validateIdToken: ValidateIdTokenFn };
    const baseValidateIdToken: ValidateIdTokenFn =
      clientWithValidate.validateIdToken.bind(client);

    clientWithValidate.validateIdToken = async (
      tokenSet: TokenSet | string,
      nonce?: string,
      returnedBy?: string,
      maxAge?: number,
      state?: string,
    ): Promise<TokenSet> => {
      const rawIdToken: unknown =
        typeof tokenSet === "string" ? tokenSet : tokenSet?.id_token;
      const tokenAlg: string | null = OIDCUtil.readJwtHeaderAlg(rawIdToken);

      if (
        tokenAlg &&
        tokenAlg !== client.metadata.id_token_signed_response_alg &&
        allowedSet.has(tokenAlg)
      ) {
        const verifierClient: Client = new client.issuer.Client({
          ...client.metadata,
          id_token_signed_response_alg: tokenAlg,
        });

        verifierClient[custom.clock_tolerance] = client[custom.clock_tolerance];

        const clientHttpOptions: HttpOptionsHook | undefined = (
          client as unknown as Record<symbol, HttpOptionsHook | undefined>
        )[custom.http_options];

        if (clientHttpOptions) {
          (verifierClient as unknown as Record<symbol, HttpOptionsHook>)[
            custom.http_options
          ] = clientHttpOptions;
        }

        return await (
          verifierClient as unknown as { validateIdToken: ValidateIdTokenFn }
        ).validateIdToken(tokenSet, nonce, returnedBy, maxAge, state);
      }

      return await baseValidateIdToken(
        tokenSet,
        nonce,
        returnedBy,
        maxAge,
        state,
      );
    };
  }

  public static async createClient(config: OidcClientConfig): Promise<Client> {
    const issuer: Issuer = await Issuer.discover(
      config.discoveryURL.toString(),
    );

    // JWKS fetches go through the issuer instance, not the class.
    (issuer as unknown as Record<symbol, HttpOptionsHook>)[
      custom.http_options
    ] = guardLiteralHost;

    const allowedIdTokenAlgorithms: Array<string> =
      OIDCUtil.resolveAllowedIdTokenSigningAlgorithms(issuer);

    if (allowedIdTokenAlgorithms.length === 0) {
      throw new BadRequestException(
        "OIDC provider does not advertise any supported asymmetric ID token signing algorithm.",
      );
    }

    const defaultIdTokenAlgorithm: string = allowedIdTokenAlgorithms.includes(
      DEFAULT_ID_TOKEN_SIGNING_ALGORITHM,
    )
      ? DEFAULT_ID_TOKEN_SIGNING_ALGORITHM
      : allowedIdTokenAlgorithms[0]!;

    const client: Client = new issuer.Client({
      client_id: config.clientId,
      client_secret: config.clientSecret,
      redirect_uris: [config.redirectUri.toString()],
      response_types: ["code"],
      id_token_signed_response_alg: defaultIdTokenAlgorithm,
    });

    /*
     * Token and userinfo go through the client — and their URLs came out of
     * the discovery document, so this is the hook that matters most.
     */
    (client as unknown as Record<symbol, HttpOptionsHook>)[
      custom.http_options
    ] = guardLiteralHost;

    client[custom.clock_tolerance] = ID_TOKEN_CLOCK_TOLERANCE_IN_SECONDS;

    if (allowedIdTokenAlgorithms.length > 1) {
      OIDCUtil.enableMultiAlgorithmIdTokenValidation(
        client,
        allowedIdTokenAlgorithms,
      );
    }

    return client;
  }

  /*
   * Where a sign-in sends the browser. Sign In Again (#10217) asks the
   * provider to authenticate the person again: prompt=login, and max_age=0,
   * which also makes the ID token say when they authenticated (auth_time,
   * OpenID Connect Core 3.1.2.1) - OneUptime checks that time itself
   * (Utils/SignInAgain), so a provider that ignores both proves nothing.
   *
   * Google (Google Workspace as a provider, #10332) takes neither: its
   * prompt is none, consent or select_account, and it documents no
   * max_age. It sends auth_time only when the request asks for it with the
   * claims parameter and the OAuth client has Session age claims on
   * (developers.google.com/identity/openid-connect/openid-connect), so
   * without asking, its Sign In Again could never confirm anyone. Asked of
   * Google alone (isGoogleIssuer): the parameter is optional in OpenID
   * Connect, and another provider might refuse it.
   *
   * Microsoft Entra ID (a project's or the server's provider, #10529) is
   * sent prompt=login alone (isMicrosoftEntraId). Microsoft documents
   * prompt=login ("forces the user to enter their credentials on that
   * request", learn.microsoft.com/entra/identity-platform/v2-protocols-oidc)
   * and documents no max_age. Two reports on Microsoft Q&A
   * (learn.microsoft.com/answers/questions/1377508) describe an ID token
   * that had already expired when it arrived - iat and nbf five minutes
   * back, exp three seconds after auth_time, received a second after exp -
   * and found max_age=0 had caused it: leaving it out gave the usual 60 to
   * 90 minutes. OneUptime holds auth_time to the request itself, so
   * max_age adds nothing there; Entra ID lists auth_time among the optional
   * claims an app registration adds (optional-claims-reference), which is
   * what the docs tell administrators to do. Fixed from Microsoft's docs
   * and those reports, not checked against a live tenant.
   */
  public static generateAuthorizationUrl(data: {
    client: Client;
    scopes: string;
    state: string;
    nonce: string;
    codeChallenge: string;
    isSignInAgain?: boolean | undefined;
  }): URL {
    const url: string = data.client.authorizationUrl({
      scope: data.scopes,
      state: data.state,
      nonce: data.nonce,
      code_challenge: data.codeChallenge,
      code_challenge_method: "S256",
      ...(data.isSignInAgain ? { prompt: "login" } : {}),
      ...(data.isSignInAgain && !OIDCUtil.isMicrosoftEntraId(data.client)
        ? { max_age: 0 }
        : {}),
      ...(data.isSignInAgain && OIDCUtil.isGoogleIssuer(data.client)
        ? { claims: GOOGLE_AUTH_TIME_CLAIMS_REQUEST }
        : {}),
    });

    return URL.fromString(url);
  }

  // Whether the provider is Google: its issuer, https://accounts.google.com.
  public static isGoogleIssuer(client: Client): boolean {
    return (
      OIDCUtil.hostnameOf(client.issuer?.metadata?.issuer) ===
      GOOGLE_ISSUER_HOSTNAME
    );
  }

  /*
   * Whether the provider is Microsoft Entra ID, in any of its clouds: its
   * issuer, or the authorization endpoint Sign In Again sends the person
   * to, is on a Microsoft identity platform host. Both are read, as a
   * v1.0 discovery document names the issuer sts.windows.net, or
   * sts.chinacloudapi.cn in 21Vianet's cloud, beside an authorization
   * endpoint on its cloud's sign-in host.
   */
  public static isMicrosoftEntraId(client: Client): boolean {
    return [
      client.issuer?.metadata?.issuer,
      client.issuer?.metadata?.authorization_endpoint,
    ].some((address: unknown): boolean => {
      const hostname: string | null = OIDCUtil.hostnameOf(address);

      return (
        hostname !== null &&
        MICROSOFT_IDENTITY_PLATFORM_HOSTNAMES.includes(hostname)
      );
    });
  }

  /*
   * The host an issuer or an endpoint names, in lower case, or null when
   * it names none. An issuer written without its scheme is read as https.
   */
  private static hostnameOf(address: unknown): string | null {
    if (typeof address !== "string" || !address) {
      return null;
    }

    try {
      return (
        new globalThis.URL(
          address.includes("://") ? address : `https://${address}`,
        ).hostname.toLowerCase() || null
      );
    } catch {
      return null;
    }
  }

  public static generateState(): string {
    return generators.state();
  }

  public static generateNonce(): string {
    return generators.nonce();
  }

  public static generateCodeVerifier(): string {
    return generators.codeVerifier();
  }

  public static generateCodeChallenge(codeVerifier: string): string {
    return generators.codeChallenge(codeVerifier);
  }

  public static async exchangeCodeAndValidate(data: {
    client: Client;
    redirectUri: URL;
    expectedIssuer: string;
    expectedNonce: string;
    expectedState: string;
    codeVerifier: string;
    callbackParams: Record<string, string>;
    emailClaimName: string;
    nameClaimName: string;
  }): Promise<OidcCallbackResult> {
    const tokenSet: TokenSet = await data.client.callback(
      data.redirectUri.toString(),
      data.callbackParams,
      {
        state: data.expectedState,
        nonce: data.expectedNonce,
        code_verifier: data.codeVerifier,
      },
    );

    const claims: JSONObject = tokenSet.claims() as JSONObject;

    if (claims["iss"] !== data.expectedIssuer?.toString()) {
      throw new BadRequestException(
        `OIDC issuer mismatch. Expected ${data.expectedIssuer?.toString()} but got ${claims["iss"]}`,
      );
    }

    let emailValue: unknown = claims[data.emailClaimName];
    let nameValue: unknown = claims[data.nameClaimName];
    /*
     * Whether the provider verified the address, from where the address
     * came: the ID token, or userinfo below.
     */
    let emailVerifiedValue: unknown = claims[EMAIL_VERIFIED_CLAIM];

    // If email/name not in ID token claims, fall back to userinfo endpoint.
    if (!emailValue || !nameValue) {
      try {
        /*
         * Pass the TokenSet, not the bare access_token string. openid-client
         * only applies the token_type and the DPoP/at_hash checks tied to the
         * issued token when it is handed the whole set; with a raw string it
         * falls back to a plain Bearer request.
         */
        const userInfo: JSONObject = (await data.client.userinfo(
          tokenSet,
        )) as unknown as JSONObject;

        if (!emailValue) {
          emailValue = userInfo[data.emailClaimName];
          emailVerifiedValue = userInfo[EMAIL_VERIFIED_CLAIM];
        }

        if (!nameValue) {
          nameValue = userInfo[data.nameClaimName];
        }
      } catch {
        // userinfo failure is non-fatal if claims already present in ID token
      }
    }

    if (!emailValue || typeof emailValue !== "string") {
      throw new BadRequestException(
        `OIDC response did not include a usable '${data.emailClaimName}' claim`,
      );
    }

    /*
     * The Email constructor includes invalid values in its error message,
     * which callers log. Keep provider-supplied personal data out of errors.
     */
    if (!Email.isValid(emailValue)) {
      throw new BadRequestException(
        "OIDC response did not include a valid email address",
      );
    }

    const email: Email = new Email(emailValue);

    let name: Name | null = null;
    if (nameValue && typeof nameValue === "string") {
      name = new Name(nameValue);
    }

    return {
      email,
      emailVerification: OidcEmailVerification.read({
        emailClaimName: data.emailClaimName,
        emailVerified: emailVerifiedValue,
      }),
      name,
      issuer: claims["iss"] as string,
      rawClaims: claims,
      idToken:
        typeof tokenSet.id_token === "string" && tokenSet.id_token
          ? tokenSet.id_token
          : null,
    };
  }

  /*
   * Where the provider ends its sessions (OpenID Connect RP-Initiated
   * Logout 1.0): the end_session_endpoint of the discovery document the
   * client was made from, or null when it names none - Google's does not.
   */
  public static getEndSessionEndpoint(client: Client): string | null {
    const endSessionEndpoint: unknown =
      client.issuer?.metadata?.["end_session_endpoint"];

    return typeof endSessionEndpoint === "string" && endSessionEndpoint
      ? endSessionEndpoint
      : null;
  }
}
