import URL from "../../Types/API/URL";
import BadDataException from "../../Types/Exception/BadDataException";
import DataSourceEgressGuard from "./DataSource/EgressGuard";
import logger from "./Logger";
import PrivateNetworkWebhookConfig from "./PrivateNetworkWebhookConfig";
import dns from "dns";
import net from "net";

/*
 * Guards outbound HTTP(S) requests whose target is (fully or partly)
 * attacker-controlled — status page subscriber webhooks, project webhook
 * notifications, etc. — against Server-Side Request Forgery. It rejects URLs
 * that point at loopback, RFC-1918 private ranges, link-local (including the
 * 169.254.169.254 cloud metadata endpoint), CGNAT, and IPv6 loopback /
 * link-local / unique-local addresses, resolving DNS hostnames first so a
 * public-looking name that maps to an internal address is still blocked.
 *
 * This is a best-effort, TOCTOU-susceptible check: a hostname can resolve to a
 * different address between validation and the actual request (DNS rebinding).
 * Callers should therefore ALSO disable redirect-following on the request so a
 * validated public host cannot 3xx-redirect the server to an internal target.
 *
 * Blocked targets fall into two tiers, because a self-hosted install has a
 * legitimate reason to reach one of them and none at all to reach the other:
 *
 *   FORBIDDEN — loopback, unspecified, link-local (the 169.254.169.254 cloud
 *     metadata endpoint lives here), cloud-platform control endpoints,
 *     IPv4-translation infrastructure, multicast, reserved, broadcast, and
 *     the hostnames that name them. Refused in every deployment. The only way
 *     past is an exact entry in the instance's
 *     PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.
 *
 *   PRIVATE — RFC-1918, CGNAT, IPv6 unique-local and site-local. Refused by
 *     default, which is the only correct answer for multi-tenant SaaS, but a
 *     self-hosted operator can permit it with ALLOW_PRIVATE_NETWORK_WEBHOOKS
 *     (see PrivateNetworkWebhookConfig).
 *
 * The same guard runs on the sandboxed axios bridge (VMRunner), which is
 * shared with the Probe's custom code monitor. That caller reads its policy
 * from the PROBE's environment, not the API server's, and overrides
 * `targetLabel` and `privateNetworkHint` so its refusals name the right noun
 * and the right machine.
 *
 * The tier only widens for callers that pass
 * `allowPrivateNetworkTargets: true`, which means "this URL was authored by an
 * authenticated member of a project". Sinks whose target can be chosen by an
 * unauthenticated visitor — the webhook of a subscriber that signed up on a
 * status page — pass nothing and get the strict policy, so the exception can
 * never be reached from outside the tenant however the instance is
 * configured. A subscriber the team added is the project's own URL and opts
 * in (StatusPageSubscriberWebhookUtil).
 */

export enum WebhookAddressTier {
  Public = "Public",
  Private = "Private",
  Forbidden = "Forbidden",
}

export interface WebhookTargetValidationOptions {
  /*
   * A statement about the CALLER, not a permission: "this URL was written by
   * an authenticated member of a project, not by a passing visitor". It is
   * therefore a constant at each call site, never derived from request data.
   *
   * On its own it grants nothing — the instance configuration decides what, if
   * anything, it unlocks (PrivateNetworkWebhookConfig), and an instance that
   * configured neither knob is unaffected by it entirely. Its job is to keep
   * the exception out of reach of the one sink whose target an unauthenticated
   * visitor chooses.
   *
   * Absent means strict, so a new call site that says nothing is safe by
   * default.
   */
  allowPrivateNetworkTargets?: boolean | undefined;

  /*
   * A trusted caller's already-resolved private-network policy. The Probe
   * cannot read the API server's webhook environment, so its custom-code
   * bridge supplies the probe-local policy through this option instead.
   *
   * This value is deliberately powerless without
   * `allowPrivateNetworkTargets: true`: the former says the deployment allows
   * private egress, while the latter says this particular sink is eligible to
   * use that exception. When supplied, true or false, this policy is
   * authoritative and webhook configuration is not consulted. Only an absent
   * value retains the legacy webhook policy.
   */
  privateNetworkAccessIsAllowed?: boolean | undefined;

  /*
   * What to call the thing in error messages. Defaults to "Webhook URL",
   * which is what most callers guard — but the same guard also sits on the
   * sandboxed axios bridge, and telling the author of a monitor that their
   * "webhook" was refused is simply wrong.
   */
  targetLabel?: string | undefined;

  /*
   * The sentence appended to a PRIVATE-tier refusal saying how to permit it.
   * It has to be per-caller: the setting that would allow a workflow webhook
   * lives on the API server, and the setting that would allow a probe's
   * monitor lives on the probe — usually a different machine, often owned by
   * a different person. Naming the wrong one is how an operator ends up
   * filing the bug this feature came from.
   *
   * Absent, the refusal names the API server's webhook settings only where
   * they decide the answer: for a caller that passes
   * `allowPrivateNetworkTargets: true` and no `privateNetworkAccessIsAllowed`.
   * Any other caller is not widened by those settings, so naming them would
   * send an operator to change something that changes nothing (issue
   * #6589) - its refusal ends at "is not allowed." unless it says more here.
   */
  privateNetworkHint?: string | undefined;

  /*
   * Whether a refusal decided by DNS may say what DNS answered. "could not be
   * resolved via DNS" next to "resolves to a private network address" tells
   * whoever typed the URL which internal names exist, so without detail every
   * such refusal is the one sentence "<label> could not be reached." and the
   * precise cause goes to the debug log. Refusals of an IP literal or a
   * well-known local name keep their detail: they only restate the URL.
   *
   * Undefined ⇒ DataSourceEgressGuard.shouldIncludeResolutionDetail(), the
   * same default the egress guard uses: detail on a self-hosted install, none
   * on SaaS or wherever the operator forced SaaS policy. A shared probe passes
   * false whatever its deployment.
   */
  includeResolutionDetailInError?: boolean | undefined;

  /*
   * Allowed URL schemes (lowercase, without trailing colon). Absent defaults
   * to HTTP webhooks (`["http", "https"]`). Callers guarding non-HTTP targets
   * such as MQTT custom notification channels (`["mqtt", "mqtts", "ws", "wss"]`)
   * pass their own allowlist here so the same private-network policy,
   * allowlist, and DNS address pinning apply uniformly.
   */
  allowedProtocols?: ReadonlyArray<string> | undefined;
}

export interface ValidatedWebhookTargetAddress {
  address: string;
  family: number;
}

export interface ValidatedWebhookTarget {
  /* Canonical WHATWG URL — the same interpretation Axios dispatches. */
  url: globalThis.URL;
  /* Exact results from the policy-validation lookup, for socket pinning. */
  addresses: Array<ValidatedWebhookTargetAddress>;
}

const DEFAULT_TARGET_LABEL: string = "Webhook URL";
const UNSAFE_TCP_HOST_PATTERN: RegExp = /[\s/?#@\\]/;

/*
 * Named only for a caller the webhook settings can widen (see
 * `privateNetworkHint`).
 */
export const WEBHOOK_PRIVATE_NETWORK_HINT: string =
  " Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.";

export default class SSRFProtection {
  /*
   * Returns the bare, lowercased host of a URL — no port, no brackets — or an
   * empty string if it cannot be parsed. Host-pinning allowlists (Slack, Teams)
   * must compare against THIS, never against the whole URL string: a substring
   * check on the full URL is satisfied by an attacker-controlled path or query
   * (`http://169.254.169.254/?x=office.com`) and pins nothing.
   */
  public static getBareHostname(rawUrl: string | URL): string {
    /*
     * WHATWG, not URL.fromString. OneUptime's parser takes everything before
     * the first "/" as the authority and never terminates at "?" or "#", so it
     * reads "https://169.254.169.254#.office.com" as the host
     * "169.254.169.254#.office.com" - which ends with ".office.com" and
     * satisfied the allowlist, while axios re-parsed the same string per WHATWG
     * and dialled 169.254.169.254. A pin is only worth anything if it parses
     * the host the same way the HTTP client will.
     */
    let parsed: globalThis.URL;
    try {
      parsed = new globalThis.URL(rawUrl.toString());
    } catch {
      return "";
    }

    return SSRFProtection.extractHost(parsed.hostname.toLowerCase());
  }

  /*
   * True when the URL's host is exactly one of `allowedDomains` or a subdomain
   * of one, and the scheme is https. Suffix matching is anchored on a leading
   * dot so `office.com.attacker.tld` and `evil-office.com` are both rejected.
   */
  public static isUrlOnAllowedDomain(
    rawUrl: string | URL,
    allowedDomains: Array<string>,
  ): boolean {
    let parsed: globalThis.URL;
    try {
      parsed = new globalThis.URL(rawUrl.toString());
    } catch {
      return false;
    }

    // Scheme and host must come from the SAME parser, or they can disagree.
    if (parsed.protocol.toLowerCase() !== "https:") {
      return false;
    }

    const hostname: string = SSRFProtection.getBareHostname(rawUrl);

    if (!hostname) {
      return false;
    }

    return allowedDomains.some((domain: string) => {
      const allowed: string = domain.toLowerCase();
      return hostname === allowed || hostname.endsWith(`.${allowed}`);
    });
  }

  public static formatTcpTargetUrl(host: string, port: number): string {
    const trimmedHost: string = (host || "").trim();

    if (!trimmedHost || UNSAFE_TCP_HOST_PATTERN.test(trimmedHost)) {
      throw new BadDataException("Server host is not valid.");
    }

    if (!Number.isInteger(port) || port < 1 || port > 65535) {
      throw new BadDataException(
        "Server port must be an integer between 1 and 65535.",
      );
    }

    const unwrapped: string = trimmedHost.replace(/^\[|\]$/g, "");
    const formattedHost: string = unwrapped.includes(":")
      ? `[${unwrapped}]`
      : unwrapped;

    return `tcp://${formattedHost}:${port}`;
  }

  public static async validateWebhookTargetIsSafe(
    rawUrl: string | URL,
    options?: WebhookTargetValidationOptions,
  ): Promise<void> {
    await SSRFProtection.validateWebhookTarget(rawUrl, options, false);
  }

  /*
   * Validate and return the exact addresses approved by that same DNS pass.
   * A caller must pin these into its socket lookup; resolving the hostname a
   * second time after validation reopens the DNS-rebinding window.
   */
  public static async validateAndResolveWebhookTarget(
    rawUrl: string | URL,
    options?: WebhookTargetValidationOptions,
  ): Promise<ValidatedWebhookTarget> {
    const result: ValidatedWebhookTarget | null =
      await SSRFProtection.validateWebhookTarget(rawUrl, options, true);

    if (!result) {
      throw new BadDataException("Request URL could not be resolved safely.");
    }

    return result;
  }

  private static async validateWebhookTarget(
    rawUrl: string | URL,
    options: WebhookTargetValidationOptions | undefined,
    returnValidatedTarget: boolean,
  ): Promise<ValidatedWebhookTarget | null> {
    const label: string = options?.targetLabel || DEFAULT_TARGET_LABEL;
    const includeResolutionDetail: boolean =
      DataSourceEgressGuard.shouldIncludeResolutionDetail(
        options?.includeResolutionDetailInError,
      );

    const allowedProtocols: ReadonlyArray<string> =
      options?.allowedProtocols && options.allowedProtocols.length > 0
        ? options.allowedProtocols.map((protocol: string): string => {
            return protocol.toLowerCase().replace(/:$/, "");
          })
        : ["http", "https"];
    const usesCustomProtocols: boolean = Boolean(
      options?.allowedProtocols && options.allowedProtocols.length > 0,
    );
    const protocolsLabel: string =
      allowedProtocols.length === 2
        ? `${allowedProtocols[0]} or ${allowedProtocols[1]}`
        : allowedProtocols.length > 2
          ? `${allowedProtocols.slice(0, -1).join(", ")}, or ${allowedProtocols[allowedProtocols.length - 1]}`
          : allowedProtocols[0] || "http";

    const rawText: string = rawUrl.toString().trim();

    /*
     * URL.fromString only knows http/https/ws/wss/mongodb/mailto/tel/sms and
     * silently DEFAULTS anything else to https - "file:///etc/passwd" comes
     * back as host "file", not as a file: URL - so the protocol check below
     * never sees the scheme the caller actually wrote. Read it off the raw
     * string first.
     *
     * The ":" must be followed by "/" or this would treat the host in a
     * scheme-less "example.com:8080/hook" as a scheme and reject it.
     */
    const schemeMatch: RegExpMatchArray | null = rawText.match(
      /^([a-z][a-z0-9+.-]*):\//i,
    );

    if (
      schemeMatch &&
      schemeMatch[1] &&
      !allowedProtocols.includes(schemeMatch[1].toLowerCase())
    ) {
      throw new BadDataException(
        `${label} must use ${protocolsLabel} protocol.`,
      );
    }

    let hostname: string;
    let whatwgHostname: string;
    let canonicalUrl: globalThis.URL | null = null;

    if (usesCustomProtocols) {
      const explicitSchemeMatch: RegExpMatchArray | null = rawText.match(
        /^([a-z][a-z0-9+.-]*):\/\//i,
      );

      if (
        !explicitSchemeMatch ||
        !explicitSchemeMatch[1] ||
        !allowedProtocols.includes(explicitSchemeMatch[1].toLowerCase())
      ) {
        throw new BadDataException(
          `${label} must use ${protocolsLabel} protocol.`,
        );
      }

      let whatwgParsed: globalThis.URL;
      try {
        whatwgParsed = new globalThis.URL(rawText);
      } catch {
        throw new BadDataException(
          `${label} is not a valid URL. Use the full address, such as https://example.com.`,
        );
      }

      const parsedScheme: string = whatwgParsed.protocol
        .toLowerCase()
        .replace(/:$/, "");

      if (!allowedProtocols.includes(parsedScheme)) {
        throw new BadDataException(
          `${label} must use ${protocolsLabel} protocol.`,
        );
      }

      hostname = SSRFProtection.extractHost(
        whatwgParsed.hostname.toLowerCase(),
      );

      if (!hostname) {
        throw new BadDataException(`${label} must include a host.`);
      }

      whatwgHostname = hostname;
      canonicalUrl = whatwgParsed;
    } else {
      let parsed: URL;
      try {
        parsed = URL.fromString(rawUrl.toString());
      } catch {
        throw new BadDataException(
          `${label} is not a valid URL. Use the full address, such as https://example.com.`,
        );
      }

      const protocolValue: string = parsed.protocol.toString().toLowerCase();
      if (protocolValue !== "http://" && protocolValue !== "https://") {
        throw new BadDataException(`${label} must use http or https protocol.`);
      }

      const rawHost: string = parsed.hostname.hostname.toLowerCase();

      if (!rawHost) {
        throw new BadDataException(`${label} must include a host.`);
      }

      /*
       * OneUptime's URL parser hands back the whole authority — userinfo, host
       * and port glued together ("user:pw@169.254.169.254:80"). Reduce it to the
       * bare host before the checks below: a literal-with-port otherwise slips
       * past the IPv4 blocklist and, because it contains a ":", is mistaken for
       * an IP literal and skips DNS resolution entirely, and userinfo otherwise
       * gets to nominate the host outright.
       */
      hostname = SSRFProtection.extractHost(rawHost);

      if (!hostname) {
        throw new BadDataException(`${label} must include a host.`);
      }

      /*
       * Check the host BOTH parsers see, not just ours.
       *
       * A guard is only worth something if it reasons about the host the HTTP
       * client will actually dial, and OneUptime's parser and WHATWG do not
       * always agree on which substring that is — userinfo was one such
       * disagreement, and treating it as the only one would be optimistic. So
       * whenever the two answers differ, both are held to the blocklist and a
       * verdict of "internal" from either one is enough to refuse. A legitimate
       * public URL parses to a public host under both, and pays only a string
       * comparison for the privilege.
       */
      whatwgHostname = SSRFProtection.getBareHostname(rawUrl);

      if (returnValidatedTarget) {
        try {
          canonicalUrl = new globalThis.URL(rawUrl.toString());
        } catch {
          throw new BadDataException(
            `${label} is not a valid URL. Use the full address, such as https://example.com.`,
          );
        }
      }
    }

    const hostnames: Array<string> =
      whatwgHostname && whatwgHostname !== hostname
        ? [hostname, whatwgHostname]
        : [hostname];

    /*
     * The caller's declaration only ever reaches the instance configuration
     * through here. With it false — the default, and every sink whose URL an
     * unauthenticated visitor can choose — `isPrivateTierAllowed` and every
     * allowlist lookup below are false too, and the policy is bit-for-bit what
     * it was before the exception existed.
     */
    const isOptedIn: boolean = options?.allowPrivateNetworkTargets === true;
    const shouldUseWebhookPolicy: boolean =
      options?.privateNetworkAccessIsAllowed === undefined;
    const isPrivateTierAllowed: boolean =
      isOptedIn &&
      (shouldUseWebhookPolicy
        ? PrivateNetworkWebhookConfig.isPrivateNetworkAllowed()
        : options?.privateNetworkAccessIsAllowed === true);

    /*
     * The webhook settings are named only where they would change this
     * answer. A strict caller - a status page sign-up's webhook, a Runbook's
     * JavaScript sandbox - says what applies to it, or nothing.
     */
    const privateNetworkHint: string =
      options?.privateNetworkHint ??
      (isOptedIn && shouldUseWebhookPolicy ? WEBHOOK_PRIVATE_NETWORK_HINT : "");

    /*
     * A host the operator named outright needs no further inspection — not the
     * tier check, and not DNS. That is the whole point of naming
     * "mattermost.internal": it resolves into a range the blocklist refuses,
     * and the operator has said to trust it anyway.
     */
    const isHostAllowlisted: (host: string) => boolean = (
      host: string,
    ): boolean => {
      if (!isOptedIn || !shouldUseWebhookPolicy) {
        return false;
      }

      return SSRFProtection.isIpLiteral(host)
        ? PrivateNetworkWebhookConfig.isAddressAllowed(host)
        : PrivateNetworkWebhookConfig.isHostnameAllowed(host);
    };

    for (const host of hostnames) {
      if (isHostAllowlisted(host)) {
        continue;
      }

      const tier: WebhookAddressTier =
        SSRFProtection.classifyHostnameLiteral(host);

      if (tier === WebhookAddressTier.Forbidden) {
        throw new BadDataException(
          `${label} points to a private, loopback, or link-local address and is not allowed.`,
        );
      }

      if (tier === WebhookAddressTier.Private && !isPrivateTierAllowed) {
        throw new BadDataException(
          `${label} points to a private network address and is not allowed.${privateNetworkHint}`,
        );
      }
    }

    const resolvedAddressesByHostname: Map<
      string,
      Array<ValidatedWebhookTargetAddress>
    > = new Map<string, Array<ValidatedWebhookTargetAddress>>();

    for (const host of hostnames) {
      const isConnectionHostname: boolean =
        returnValidatedTarget && host === whatwgHostname;

      if (
        SSRFProtection.isIpLiteral(host) ||
        (isHostAllowlisted(host) && !isConnectionHostname)
      ) {
        continue;
      }

      let resolved: Array<{ address: string; family: number }> = [];
      try {
        resolved = await dns.promises.lookup(host, { all: true });
      } catch (error) {
        throw SSRFProtection.refuseResolvedHost({
          label: label,
          includeDetail: includeResolutionDetail,
          detailedMessage: `${label} hostname could not be resolved via DNS.`,
          cause: `${host} could not be resolved - ${
            error instanceof Error ? error.message : String(error)
          }`,
        });
      }

      if (resolved.length === 0 && isConnectionHostname) {
        throw SSRFProtection.refuseResolvedHost({
          label: label,
          includeDetail: includeResolutionDetail,
          detailedMessage: `${label} hostname could not be resolved via DNS.`,
          cause: `${host} resolved to no addresses`,
        });
      }

      const normalizedAddresses: Array<ValidatedWebhookTargetAddress> =
        resolved.map(
          (entry: {
            address: string;
            family: number;
          }): ValidatedWebhookTargetAddress => {
            const address: string = entry.address.toLowerCase();
            return {
              address: address,
              family: entry.family || net.isIP(address),
            };
          },
        );

      resolvedAddressesByHostname.set(host, normalizedAddresses);

      if (isHostAllowlisted(host)) {
        continue;
      }

      for (const entry of normalizedAddresses) {
        const address: string = entry.address;

        if (
          isOptedIn &&
          shouldUseWebhookPolicy &&
          PrivateNetworkWebhookConfig.isAddressAllowed(address)
        ) {
          continue;
        }

        const tier: WebhookAddressTier =
          SSRFProtection.classifyHostnameLiteral(address);

        if (tier === WebhookAddressTier.Forbidden) {
          throw SSRFProtection.refuseResolvedHost({
            label: label,
            includeDetail: includeResolutionDetail,
            detailedMessage: `${label} resolves to a private, loopback, or link-local address and is not allowed.`,
            cause: `${host} resolved to ${address}, which is forbidden`,
          });
        }

        if (tier === WebhookAddressTier.Private && !isPrivateTierAllowed) {
          throw SSRFProtection.refuseResolvedHost({
            label: label,
            includeDetail: includeResolutionDetail,
            detailedMessage: `${label} resolves to a private network address and is not allowed.${privateNetworkHint}`,
            cause: `${host} resolved to ${address}, a private network address`,
          });
        }
      }

      /*
       * A single-label hostname (no dots, e.g. `oneuptime-nginx` or `redis`)
       * cannot exist on the public internet; it only ever resolves via
       * /etc/hosts or an internal search domain (such as Kubernetes
       * `default.svc.cluster.local`). Treat it as Private even when a cluster
       * assigns non-RFC1918 service IPs so it stays refused unless the
       * operator opted into private targets or allowlisted the name.
       */
      const normalizedResolvedHost: string = host.replace(/\.+$/, "");
      if (!normalizedResolvedHost.includes(".") && !isPrivateTierAllowed) {
        throw SSRFProtection.refuseResolvedHost({
          label: label,
          includeDetail: includeResolutionDetail,
          detailedMessage: `${label} resolves to a private network address and is not allowed.${privateNetworkHint}`,
          cause: `${host} is a single-label internal hostname`,
        });
      }
    }

    if (!returnValidatedTarget) {
      return null;
    }

    if (!canonicalUrl || !whatwgHostname) {
      throw new BadDataException(
        `${label} is not a valid URL. Use the full address, such as https://example.com.`,
      );
    }

    if (SSRFProtection.isIpLiteral(whatwgHostname)) {
      const address: string = SSRFProtection.stripZoneId(whatwgHostname);
      return {
        url: canonicalUrl,
        addresses: [{ address: address, family: net.isIP(address) }],
      };
    }

    const addresses: Array<ValidatedWebhookTargetAddress> | undefined =
      resolvedAddressesByHostname.get(whatwgHostname);

    if (!addresses || addresses.length === 0) {
      throw SSRFProtection.refuseResolvedHost({
        label: label,
        includeDetail: includeResolutionDetail,
        detailedMessage: `${label} hostname could not be resolved via DNS.`,
        cause: `${whatwgHostname} resolved to no addresses`,
      });
    }

    return { url: canonicalUrl, addresses: addresses };
  }

  /*
   * The refusal for a hostname whose DNS answer decided the outcome. Without
   * detail, a name that does not exist and a name that resolves somewhere
   * internal produce the same sentence — that sameness is the whole point, so
   * nothing about the cause may reach the message — and the operator learns
   * the difference from the debug log instead.
   */
  private static refuseResolvedHost(data: {
    label: string;
    includeDetail: boolean;
    detailedMessage: string;
    cause: string;
  }): BadDataException {
    if (data.includeDetail) {
      return new BadDataException(data.detailedMessage);
    }

    logger.debug(`SSRFProtection: ${data.cause}.`);

    return new BadDataException(`${data.label} could not be reached.`);
  }

  /*
   * Everything up to and including the LAST "@" is userinfo, never the host.
   *
   * This matters because OneUptime's Hostname deliberately KEEPS userinfo in
   * the string it stores, and a "host:port" split over that string reads the
   * USERNAME as the host: "example.com:pass@169.254.169.254" holds exactly one
   * colon, so splitting on it answers "example.com" — which resolves publicly
   * and sails through the blocklist — while every RFC 3986 client (axios, and
   * WHATWG before it) dials 169.254.169.254.
   *
   * The LAST "@" is the delimiter, which is how WHATWG resolves an authority
   * carrying more than one and therefore where the HTTP client will split it.
   * Hostname's own validation happens to reject a second "@" before this runs,
   * so the choice only shows up on hosts reaching us by another route — but
   * splitting on the first "@" would be a bypass the day that changes.
   */
  private static stripUserInfo(authority: string): string {
    const atIndex: number = authority.lastIndexOf("@");
    return atIndex === -1 ? authority : authority.substring(atIndex + 1);
  }

  /*
   * Extracts the bare host (IPv4, IPv6, or hostname) from a
   * "[userinfo@]host[:port]" string, handling bracketed IPv6 (`[::1]`,
   * `[::1]:8080`) and unbracketed IPv6 literals (which contain multiple colons
   * and carry no port).
   */
  private static extractHost(hostWithPort: string): string {
    const host: string = SSRFProtection.stripUserInfo(hostWithPort.trim());

    if (host.startsWith("[")) {
      const closingBracketIndex: number = host.indexOf("]");
      if (closingBracketIndex !== -1) {
        return host.slice(1, closingBracketIndex);
      }
      return host.replace(/^\[|\]$/g, "");
    }

    const colonCount: number = (host.match(/:/g) || []).length;

    if (colonCount > 1) {
      // Unbracketed IPv6 literal — colons are part of the address, not a port.
      return host;
    }

    if (colonCount === 1) {
      // host:port — keep only the host part.
      return host.split(":")[0] || "";
    }

    return host;
  }

  /*
   * An IP literal needs no DNS lookup - but "looks like it has a colon" is not
   * the same question, and getting it wrong is a bypass in both directions.
   * net.isIP is the authority: it rejects "2852039166" and "0177.0.0.1"
   * (which then go to DNS, where getaddrinfo decodes them and the resolved
   * address gets checked) and accepts every real IPv6 spelling.
   */
  private static isIpLiteral(hostname: string): boolean {
    return net.isIP(SSRFProtection.stripZoneId(hostname)) !== 0;
  }

  private static stripZoneId(address: string): string {
    const zoneIndex: number = address.indexOf("%");
    return zoneIndex === -1 ? address : address.substring(0, zoneIndex);
  }

  /*
   * Expands an IPv6 address into its eight 16-bit groups, folding an embedded
   * IPv4 tail ("::ffff:127.0.0.1") into two hex groups on the way, so that
   * every spelling of one address produces one canonical answer. Returns null
   * if the address is not parseable as IPv6.
   *
   * This exists because the checks below CANNOT be string prefix matches:
   * "::1", "0:0:0:0:0:0:0:1" and "0000:...:0001" are the same host, and
   * "::ffff:169.254.169.254" is the cloud metadata endpoint wearing a hat.
   */
  private static expandIpv6(address: string): Array<number> | null {
    let ip: string = SSRFProtection.stripZoneId(address.toLowerCase());

    if (net.isIPv6(ip) === false) {
      return null;
    }

    // Fold a dotted-quad tail into the two hex groups it stands for.
    const lastColonIndex: number = ip.lastIndexOf(":");
    const tail: string = ip.substring(lastColonIndex + 1);
    if (tail.includes(".")) {
      if (net.isIPv4(tail) === false) {
        return null;
      }
      const octets: Array<number> = tail.split(".").map((part: string) => {
        return parseInt(part, 10);
      });
      const high: string = (
        ((octets[0] as number) << 8) |
        (octets[1] as number)
      ).toString(16);
      const low: string = (
        ((octets[2] as number) << 8) |
        (octets[3] as number)
      ).toString(16);
      ip = `${ip.substring(0, lastColonIndex)}:${high}:${low}`;
    }

    const halves: Array<string> = ip.split("::");
    if (halves.length > 2) {
      return null;
    }

    const head: Array<string> =
      halves[0] === undefined || halves[0] === "" ? [] : halves[0].split(":");
    const rear: Array<string> =
      halves.length === 2 && halves[1] !== undefined && halves[1] !== ""
        ? halves[1].split(":")
        : [];

    let groups: Array<string>;
    if (halves.length === 2) {
      const zeroFill: number = 8 - head.length - rear.length;
      if (zeroFill < 0) {
        return null;
      }
      groups = [...head, ...new Array(zeroFill).fill("0"), ...rear];
    } else {
      groups = head;
    }

    if (groups.length !== 8) {
      return null;
    }

    const parsed: Array<number> = groups.map((group: string) => {
      return parseInt(group || "0", 16);
    });

    if (
      parsed.some((group: number) => {
        return Number.isNaN(group) || group < 0 || group > 0xffff;
      })
    ) {
      return null;
    }

    return parsed;
  }

  /*
   * Tier of an IPv6 literal. Ranges, not spellings: loopback, unspecified,
   * link-local (fe80::/10) and multicast (ff00::/8) are FORBIDDEN;
   * unique-local (fc00::/7) and site-local (fec0::/10) are PRIVATE. The ways
   * IPv6 can embed IPv4 routing endpoints - IPv4-mapped (::ffff:0:0/96),
   * IPv4-compatible (::/96), NAT64 (64:ff9b::/96), 6to4 (2002::/16), and
   * Teredo (2001:0000::/32) - are handed to the IPv4 classifier, so an
   * embedded 10.0.0.1 is PRIVATE and an embedded 169.254.169.254 is FORBIDDEN
   * exactly as the bare forms are. Cloud-provider service addresses and
   * translation prefixes that should never be monitor targets are FORBIDDEN
   * outright, before the general unique-local/public verdicts are considered.
   */
  private static isKubernetesServiceHost(address: string): boolean {
    const rawKubeHost: string = (
      process.env["KUBERNETES_SERVICE_HOST"] || ""
    ).trim();

    if (!rawKubeHost) {
      return false;
    }

    const kubeHost: string = SSRFProtection.stripZoneId(
      rawKubeHost.replace(/^\[|\]$/g, "").toLowerCase(),
    );
    const candidate: string = SSRFProtection.stripZoneId(
      address.replace(/^\[|\]$/g, "").toLowerCase(),
    );

    if (kubeHost === candidate) {
      return true;
    }

    if (net.isIPv6(kubeHost) && net.isIPv6(candidate)) {
      const kubeGroups: Array<number> | null =
        SSRFProtection.expandIpv6(kubeHost);
      const candidateGroups: Array<number> | null =
        SSRFProtection.expandIpv6(candidate);

      if (kubeGroups && candidateGroups) {
        return kubeGroups.every((group: number, idx: number) => {
          return group === candidateGroups[idx];
        });
      }
    }

    return false;
  }

  private static classifyIpv6(address: string): WebhookAddressTier {
    if (SSRFProtection.isKubernetesServiceHost(address)) {
      return WebhookAddressTier.Forbidden;
    }

    const groups: Array<number> | null = SSRFProtection.expandIpv6(address);

    if (!groups) {
      // Not parseable as IPv6; the caller's other checks decide.
      return WebhookAddressTier.Public;
    }

    const isZeroThrough: (endExclusive: number) => boolean = (
      endExclusive: number,
    ): boolean => {
      return groups.slice(0, endExclusive).every((group: number) => {
        return group === 0;
      });
    };

    const embeddedIpv4: (highGroupIndex: number, invert?: boolean) => string = (
      highGroupIndex: number,
      invert: boolean = false,
    ): string => {
      let high: number = groups[highGroupIndex] as number;
      let low: number = groups[highGroupIndex + 1] as number;

      // Teredo conceals the client IPv4 address by flipping all 32 bits.
      if (invert) {
        high ^= 0xffff;
        low ^= 0xffff;
      }

      return `${high >> 8}.${high & 0xff}.${low >> 8}.${low & 0xff}`;
    };

    // ::  — unspecified. Connecting here lands on the local host.
    if (isZeroThrough(8)) {
      return WebhookAddressTier.Forbidden;
    }

    // ::1 — loopback.
    if (isZeroThrough(7) && groups[7] === 1) {
      return WebhookAddressTier.Forbidden;
    }

    /*
     * ::ffff:0:0:0/96 — legacy SIIT IPv4-translatable prefix (RFC 2765).
     * Unlike ::ffff:0:0/96 below, the embedded bits do not describe a target
     * that can be safely classified as public. The translation endpoint is
     * infrastructure and must not become reachable through the private-network
     * opt-in.
     */
    if (isZeroThrough(4) && groups[4] === 0xffff && groups[5] === 0) {
      return WebhookAddressTier.Forbidden;
    }

    // ::ffff:0:0/96 — IPv4-mapped.
    if (isZeroThrough(5) && groups[5] === 0xffff) {
      return SSRFProtection.classifyIpv4(embeddedIpv4(6));
    }

    // 64:ff9b::/96 — NAT64 well-known prefix.
    if (
      groups[0] === 0x0064 &&
      groups[1] === 0xff9b &&
      groups[2] === 0 &&
      groups[3] === 0 &&
      groups[4] === 0 &&
      groups[5] === 0
    ) {
      return SSRFProtection.classifyIpv4(embeddedIpv4(6));
    }

    // 64:ff9b:1::/48 — local-use IPv4/IPv6 translation prefix (RFC 8215).
    if (groups[0] === 0x0064 && groups[1] === 0xff9b && groups[2] === 1) {
      return WebhookAddressTier.Forbidden;
    }

    // ::/96 — IPv4-compatible (deprecated, still routable by some stacks).
    if (isZeroThrough(6)) {
      return SSRFProtection.classifyIpv4(embeddedIpv4(6));
    }

    // 2002::/16 — 6to4 stores the IPv4 gateway in bits 16-48.
    if (groups[0] === 0x2002) {
      return SSRFProtection.classifyIpv4(embeddedIpv4(1));
    }

    /*
     * 2001:0000::/32 — Teredo stores its server IPv4 in bits 32-64 and
     * an inverted client IPv4 in the last 32 bits. Either one landing
     * somewhere blocked condemns the address, so take the stricter verdict.
     */
    if (groups[0] === 0x2001 && groups[1] === 0) {
      return SSRFProtection.strictestTier(
        SSRFProtection.classifyIpv4(embeddedIpv4(2)),
        SSRFProtection.classifyIpv4(embeddedIpv4(6, true)),
      );
    }

    const first: number = groups[0] as number;

    // fd00:ec2::/32 — AWS IPv6 link-local service range.
    if (first === 0xfd00 && groups[1] === 0x0ec2) {
      return WebhookAddressTier.Forbidden;
    }

    // fd20:ce::254 — Google Cloud's IPv6 metadata server.
    if (
      first === 0xfd20 &&
      groups[1] === 0x00ce &&
      groups.slice(2, 7).every((group: number) => {
        return group === 0;
      }) &&
      groups[7] === 0x0254
    ) {
      return WebhookAddressTier.Forbidden;
    }

    // fe80::/10 — link-local.
    if ((first & 0xffc0) === 0xfe80) {
      return WebhookAddressTier.Forbidden;
    }

    // ff00::/8 — multicast.
    if ((first & 0xff00) === 0xff00) {
      return WebhookAddressTier.Forbidden;
    }

    // fc00::/7 — unique-local. A self-hosted install's own internal network.
    if ((first & 0xfe00) === 0xfc00) {
      return WebhookAddressTier.Private;
    }

    // fec0::/10 — site-local. Deprecated by RFC 3879, still routed on some networks.
    if ((first & 0xffc0) === 0xfec0) {
      return WebhookAddressTier.Private;
    }

    // 2001:db8::/32 — documentation-only, never a globally reachable target.
    if (first === 0x2001 && groups[1] === 0x0db8) {
      return WebhookAddressTier.Private;
    }

    return WebhookAddressTier.Public;
  }

  private static strictestTier(
    left: WebhookAddressTier,
    right: WebhookAddressTier,
  ): WebhookAddressTier {
    if (
      left === WebhookAddressTier.Forbidden ||
      right === WebhookAddressTier.Forbidden
    ) {
      return WebhookAddressTier.Forbidden;
    }

    if (
      left === WebhookAddressTier.Private ||
      right === WebhookAddressTier.Private
    ) {
      return WebhookAddressTier.Private;
    }

    return WebhookAddressTier.Public;
  }

  private static classifyIpv4(address: string): WebhookAddressTier {
    if (SSRFProtection.isKubernetesServiceHost(address)) {
      return WebhookAddressTier.Forbidden;
    }

    const octets: Array<number> = address.split(".").map((part: string) => {
      return Number(part);
    });

    if (
      octets.length !== 4 ||
      octets.some((octet: number) => {
        return Number.isNaN(octet) || octet < 0 || octet > 255;
      })
    ) {
      /*
       * Unparseable. Refuse outright rather than fall through to "public":
       * whatever produced this is not something to hand to an HTTP client, and
       * it must not become reachable by opting in to the private tier either.
       */
      return WebhookAddressTier.Forbidden;
    }

    const [first, second, third] = octets as [number, number, number, number];

    /*
     * Cloud-platform service addresses that are outside ordinary link-local
     * space. Alibaba's endpoint sits inside CGNAT and Azure's WireServer uses
     * a globally-routable-looking address, so both must be checked before the
     * general PRIVATE/Public ranges below.
     */
    if (
      (first === 100 &&
        second === 100 &&
        octets[2] === 100 &&
        octets[3] === 200) ||
      (first === 168 &&
        second === 63 &&
        octets[2] === 129 &&
        octets[3] === 16) ||
      (first === 192 && second === 0 && octets[2] === 0 && octets[3] === 192)
    ) {
      return WebhookAddressTier.Forbidden;
    }

    if (first === 0) {
      return WebhookAddressTier.Forbidden; // 0.0.0.0/8 — "this host".
    }
    if (first === 127) {
      return WebhookAddressTier.Forbidden; // loopback
    }
    if (first === 169 && second === 254) {
      // link-local, incl. the 169.254.169.254 metadata endpoint
      return WebhookAddressTier.Forbidden;
    }
    if (first >= 224) {
      // multicast, reserved, and 255.255.255.255
      return WebhookAddressTier.Forbidden;
    }
    if (first === 10) {
      return WebhookAddressTier.Private; // RFC-1918
    }
    if (first === 172 && (second & 0xf0) === 16) {
      return WebhookAddressTier.Private; // RFC-1918 172.16/12
    }
    if (first === 192 && second === 168) {
      return WebhookAddressTier.Private; // RFC-1918
    }
    if (first === 100 && (second & 0xc0) === 64) {
      return WebhookAddressTier.Private; // CGNAT 100.64/10
    }
    if (first === 192 && second === 0 && octets[2] === 0) {
      return WebhookAddressTier.Private; // IETF protocol assignments 192.0.0/24
    }
    if (first === 198 && (second & 0xfe) === 18) {
      return WebhookAddressTier.Private; // benchmarking 198.18/15
    }
    if (
      (first === 192 && second === 0 && octets[2] === 2) ||
      (first === 198 && second === 51 && octets[2] === 100) ||
      (first === 203 && second === 0 && octets[2] === 113)
    ) {
      return WebhookAddressTier.Private; // RFC 5737 documentation ranges
    }
    if (first === 34 && second === 118 && (third & 0xf0) === 224) {
      // GKE Autopilot / VPC-native default internal Services CIDR (34.118.224.0/20).
      return WebhookAddressTier.Private;
    }

    return WebhookAddressTier.Public;
  }

  /*
   * Tier of a bare host — an IP literal in either family, or a hostname that
   * names the local machine, cloud metadata, or cluster-internal DNS on its
   * own. Anything else is Public here and is decided later on what DNS answers
   * for it.
   */
  private static classifyHostnameLiteral(hostname: string): WebhookAddressTier {
    const normalized: string = hostname.replace(/\.+$/, "");

    if (
      normalized === "localhost" ||
      normalized.endsWith(".localhost") ||
      normalized === "metadata" ||
      normalized === "metadata.goog" ||
      normalized === "metadata.google.internal" ||
      normalized.endsWith(".google.internal") ||
      normalized === "instance-data" ||
      normalized === "instance-data.ec2.internal" ||
      normalized === "host.docker.internal" ||
      normalized === "gateway.docker.internal"
    ) {
      return WebhookAddressTier.Forbidden;
    }

    if (normalized.endsWith(".cluster.local") || normalized.endsWith(".svc")) {
      return WebhookAddressTier.Private;
    }

    const address: string = SSRFProtection.stripZoneId(
      hostname.replace(/^\[|\]$/g, ""),
    );

    if (net.isIPv4(address)) {
      return SSRFProtection.classifyIpv4(address);
    }

    if (net.isIPv6(address)) {
      return SSRFProtection.classifyIpv6(address);
    }

    return WebhookAddressTier.Public;
  }
}
