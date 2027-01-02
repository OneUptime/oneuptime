import dns from "dns";
import net from "net";
import OldestKeyMap from "./OldestKeyMap";
import EgressGuardException, {
  EgressFailureReason,
} from "./EgressGuardException";
import logger from "./Logger";
import { parseBooleanEnvVar } from "./EnvParse";

/*
 * SSRF egress guard for outbound connections whose target is chosen by a
 * tenant (synthetic monitor browsers and script HTTP requests).
 *
 * Policy:
 *  - ALWAYS blocked, in every deployment: loopback, link-local (cloud
 *    metadata lives at 169.254.169.254), unspecified, multicast, broadcast
 *    and reserved ranges.
 *  - PRIVATE ranges (RFC1918, CGNAT, ULA, benchmark/documentation nets, the
 *    Services of a GKE cluster): blocked unless the check's policy allows
 *    them, and with them the names of a cluster's own hosts.
 *
 * Validation happens on RESOLVED ADDRESSES, not hostnames, so decimal,
 * octal and DNS-based tricks all get caught at the same choke point, and
 * validated addresses are pinned into socket lookups to close DNS-rebind
 * windows.
 *
 * The Rust guards (ou-http-kit's ssrf.rs and egress.rs) refuse the same
 * targets. One list of addresses and names holds all of them to it:
 * rust/crates/ou-http-kit/tests/fixtures/egress_targets.json. Add a range
 * there when you add it here.
 */

export interface ResolvedAddress {
  address: string;
  family: number; // 4 | 6
}

export type EgressResolveFunction = (
  hostname: string,
) => Promise<Array<ResolvedAddress>>;

export interface EgressGuardOptions {
  blockPrivateAddresses?: boolean | undefined;
  resolveFunction?: EgressResolveFunction | undefined;
  targetLabel?: string | undefined;
  privateNetworkHint?: string | undefined;
  includeResolvedAddressInError?: boolean | undefined;
  resolveTimeoutInMs?: number | undefined;
  resolveAttempts?: number | undefined;
  // The address of this cluster's Kubernetes API server, never allowed.
  kubernetesServiceHost?: string | undefined;
}

export type EgressLookupCallback = (
  error: NodeJS.ErrnoException | null,
  address: string | Array<{ address: string; family: number }>,
  family?: number,
) => void;

export type EgressLookupFunction = (
  hostname: string,
  options: { all?: boolean | undefined; family?: number | undefined },
  callback: EgressLookupCallback,
) => void;

const DEFAULT_TARGET_LABEL: string = "Data source";

export interface AddressVerdict {
  blocked: boolean;
  reason?: string | undefined;
  isPrivateNetwork?: boolean | undefined;
}

export const DEFAULT_DNS_RESOLVE_BUDGET_IN_MS: number = 5000;
export const DEFAULT_DNS_RESOLVE_ATTEMPTS: number = 3;
const DNS_RESOLVE_RETRY_DELAY_IN_MS: number = 150;

export const DNS_CACHE_MIN_TTL_IN_MS: number = 5 * 1000;
export const DNS_CACHE_MAX_TTL_IN_MS: number = 60 * 1000;
export const DNS_CACHE_FALLBACK_TTL_IN_MS: number = 15 * 1000;
const MAX_DNS_CACHE_ENTRIES: number = 10000;

const NATIVE_DNS_LOOKUP: typeof dns.promises.lookup = dns.promises.lookup;

interface CachedDnsEntry {
  addresses: Array<ResolvedAddress>;
  expiresAtMs: number;
}

export interface AsyncDnsResolution {
  addresses: Array<ResolvedAddress>;
  ttlMs: number;
}

export type AsyncDnsResolverFunction = (
  hostname: string,
  timeoutInMs: number,
) => Promise<AsyncDnsResolution | null>;

interface Ipv4Range {
  base: number;
  maskBits: number;
  reason: string;
}

type RangeSpec = [string, number, string];

// What an address is judged by, besides the ranges never allowed.
interface AddressRules {
  blockPrivateAddresses: boolean;
  kubernetesServiceHost?: string | undefined;
}

const ALWAYS_BLOCKED_IPV4_RANGE_SPECS: Array<RangeSpec> = [
  ["127.0.0.0", 8, "loopback address"],
  ["169.254.0.0", 16, "link-local address (cloud metadata range)"],
  ["100.100.100.200", 32, "cloud metadata address"],
  ["168.63.129.16", 32, "cloud platform metadata address"],
  ["192.0.0.192", 32, "cloud metadata address"],
  ["0.0.0.0", 8, "unspecified address"],
  ["224.0.0.0", 4, "multicast address"],
  ["240.0.0.0", 4, "reserved address"],
];

const PRIVATE_IPV4_RANGE_SPECS: Array<RangeSpec> = [
  ["10.0.0.0", 8, "private network address"],
  ["172.16.0.0", 12, "private network address"],
  ["192.168.0.0", 16, "private network address"],
  ["100.64.0.0", 10, "carrier-grade NAT address"],
  ["192.0.0.0", 24, "IETF protocol assignment address"],
  ["198.18.0.0", 15, "benchmarking address"],
  ["192.0.2.0", 24, "documentation address"],
  ["198.51.100.0", 24, "documentation address"],
  ["203.0.113.0", 24, "documentation address"],
  // Google's own addresses, which GKE gives the Services inside a cluster.
  ["34.118.224.0", 20, "GKE cluster service address"],
];

// How the names of a Kubernetes cluster's own Services and Pods end.
const CLUSTER_NAME_SUFFIXES: ReadonlyArray<string> = [".svc", ".cluster.local"];

export const OUTBOUND_PROXY_ENVIRONMENT_VARIABLES: ReadonlyArray<string> = [
  "http_proxy",
  "HTTP_PROXY",
  "https_proxy",
  "HTTPS_PROXY",
  "all_proxy",
  "ALL_PROXY",
];

export default class DataSourceEgressGuard {
  private static dnsCache: OldestKeyMap<string, CachedDnsEntry> =
    new OldestKeyMap();
  private static inFlightDnsResolutions: Map<
    string,
    Promise<Array<ResolvedAddress>>
  > = new Map();
  private static asyncDnsResolverOverride: AsyncDnsResolverFunction | null =
    null;

  public static clearDnsCache(): void {
    this.dnsCache.clear();
    this.inFlightDnsResolutions.clear();
  }

  public static setAsyncDnsResolverForTests(
    resolver: AsyncDnsResolverFunction | null,
  ): void {
    this.asyncDnsResolverOverride = resolver;
  }

  public static getDnsCacheSize(): number {
    return this.dnsCache.size;
  }

  private static cloneAddresses(
    addresses: Array<ResolvedAddress>,
  ): Array<ResolvedAddress> {
    return addresses.map((entry: ResolvedAddress): ResolvedAddress => {
      return { address: entry.address, family: entry.family };
    });
  }

  private static clampDnsTtlMs(ttlSeconds: number | undefined): number {
    if (ttlSeconds === undefined || !Number.isFinite(ttlSeconds)) {
      return DNS_CACHE_FALLBACK_TTL_IN_MS;
    }

    if (ttlSeconds <= 0) {
      return 0;
    }

    return Math.min(
      DNS_CACHE_MAX_TTL_IN_MS,
      Math.max(DNS_CACHE_MIN_TTL_IN_MS, Math.floor(ttlSeconds * 1000)),
    );
  }

  private static getCachedDnsAddresses(
    cacheKey: string,
    nowMs: number,
  ): Array<ResolvedAddress> | null {
    const entry: CachedDnsEntry | undefined = this.dnsCache.get(cacheKey);

    if (!entry) {
      return null;
    }

    if (nowMs >= entry.expiresAtMs) {
      this.dnsCache.delete(cacheKey);
      return null;
    }

    return this.cloneAddresses(entry.addresses);
  }

  private static setCachedDnsAddresses(
    cacheKey: string,
    addresses: Array<ResolvedAddress>,
    ttlMs: number,
    nowMs: number,
  ): void {
    if (ttlMs <= 0 || addresses.length === 0) {
      return;
    }

    if (
      !this.dnsCache.has(cacheKey) &&
      this.dnsCache.size >= MAX_DNS_CACHE_ENTRIES
    ) {
      for (const [key, entry] of this.dnsCache) {
        if (nowMs >= entry.expiresAtMs) {
          this.dnsCache.delete(key);
        }
      }

      if (this.dnsCache.size >= MAX_DNS_CACHE_ENTRIES) {
        const oldestKey: string | undefined = this.dnsCache.oldestKey();
        if (oldestKey !== undefined) {
          this.dnsCache.delete(oldestKey);
        }
      }
    }

    this.dnsCache.set(cacheKey, {
      addresses: this.cloneAddresses(addresses),
      expiresAtMs: nowMs + ttlMs,
    });
  }

  private static async resolveViaCares(
    hostname: string,
    timeoutInMs: number,
  ): Promise<AsyncDnsResolution | null> {
    if (this.asyncDnsResolverOverride) {
      return await this.asyncDnsResolverOverride(hostname, timeoutInMs);
    }

    // Single-label names (e.g. localhost, docker/k8s service names) need /etc/hosts or search domains.
    if (!hostname.includes(".")) {
      return null;
    }

    const resolver: dns.promises.Resolver = new dns.promises.Resolver({
      timeout: timeoutInMs,
      tries: 1,
    });

    let timeoutHandle: ReturnType<typeof setTimeout> | undefined = undefined;
    const timeoutPromise: Promise<never> = new Promise(
      (_resolve: (value: never) => void, reject: (error: Error) => void) => {
        timeoutHandle = setTimeout(() => {
          try {
            resolver.cancel();
          } catch {
            // Best-effort cancellation on timeout.
          }
          reject(new Error(`DNS lookup timed out for ${hostname}.`));
        }, timeoutInMs);
      },
    );

    try {
      const [ipv4Result, ipv6Result]: [
        PromiseSettledResult<Array<{ address: string; ttl: number }>>,
        PromiseSettledResult<Array<{ address: string; ttl: number }>>,
      ] = await Promise.race([
        Promise.allSettled([
          resolver.resolve4(hostname, { ttl: true }),
          resolver.resolve6(hostname, { ttl: true }),
        ]),
        timeoutPromise,
      ]);

      const addresses: Array<ResolvedAddress> = [];
      let minTtlSeconds: number | undefined = undefined;

      if (ipv4Result.status === "fulfilled") {
        for (const rec of ipv4Result.value) {
          addresses.push({ address: rec.address, family: 4 });
          if (minTtlSeconds === undefined || rec.ttl < minTtlSeconds) {
            minTtlSeconds = rec.ttl;
          }
        }
      }

      if (ipv6Result.status === "fulfilled") {
        for (const rec of ipv6Result.value) {
          addresses.push({ address: rec.address, family: 6 });
          if (minTtlSeconds === undefined || rec.ttl < minTtlSeconds) {
            minTtlSeconds = rec.ttl;
          }
        }
      }

      if (addresses.length > 0) {
        return {
          addresses: addresses,
          ttlMs: this.clampDnsTtlMs(minTtlSeconds),
        };
      }

      return null;
    } finally {
      if (timeoutHandle) {
        clearTimeout(timeoutHandle);
      }
    }
  }

  public static shouldBlockPrivateAddresses(): boolean {
    if (parseBooleanEnvVar("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", false)) {
      return true;
    }
    return parseBooleanEnvVar("BILLING_ENABLED", false, { isExact: true });
  }

  public static shouldIncludeResolutionDetail(
    includeResolvedAddressInError?: boolean | undefined,
  ): boolean {
    return includeResolvedAddressInError ?? !this.shouldBlockPrivateAddresses();
  }

  private static ipv4ToInt(ip: string): number {
    const parts: Array<string> = ip.split(".");
    let value: number = 0;
    for (const part of parts) {
      value = value * 256 + parseInt(part, 10);
    }
    return value >>> 0;
  }

  private static buildRanges(specs: Array<RangeSpec>): Array<Ipv4Range> {
    return specs.map((spec: RangeSpec) => {
      return {
        base: this.ipv4ToInt(spec[0]),
        maskBits: spec[1],
        reason: spec[2],
      };
    });
  }

  private static isInRange(ipAsInt: number, range: Ipv4Range): boolean {
    if (range.maskBits <= 0) {
      return true;
    }
    const mask: number = (0xffffffff << (32 - range.maskBits)) >>> 0;
    return (ipAsInt & mask) >>> 0 === (range.base & mask) >>> 0;
  }

  private static checkIpv4(ip: string, rules: AddressRules): AddressVerdict {
    const ipAsInt: number = this.ipv4ToInt(ip);

    if (ip === rules.kubernetesServiceHost) {
      return { blocked: true, reason: "Kubernetes API server address" };
    }

    if (ip === "255.255.255.255") {
      return { blocked: true, reason: "broadcast address" };
    }

    for (const range of this.buildRanges(ALWAYS_BLOCKED_IPV4_RANGE_SPECS)) {
      if (this.isInRange(ipAsInt, range)) {
        return { blocked: true, reason: range.reason };
      }
    }

    if (rules.blockPrivateAddresses) {
      for (const range of this.buildRanges(PRIVATE_IPV4_RANGE_SPECS)) {
        if (this.isInRange(ipAsInt, range)) {
          return {
            blocked: true,
            reason: range.reason,
            isPrivateNetwork: true,
          };
        }
      }
    }

    return { blocked: false };
  }

  private static expandIpv6(ip: string): string | null {
    let address: string = ip.toLowerCase();
    const zoneIndex: number = address.indexOf("%");
    if (zoneIndex !== -1) {
      address = address.substring(0, zoneIndex);
    }

    const lastColon: number = address.lastIndexOf(":");
    const tail: string = address.substring(lastColon + 1);
    if (tail.includes(".")) {
      if (net.isIPv4(tail) === false) {
        return null;
      }
      const octets: Array<number> = tail.split(".").map((part: string) => {
        return parseInt(part, 10);
      });
      const groupA: string = ((octets[0]! << 8) | octets[1]!).toString(16);
      const groupB: string = ((octets[2]! << 8) | octets[3]!).toString(16);
      address = `${address.substring(0, lastColon)}:${groupA}:${groupB}`;
    }

    const doubleColonParts: Array<string> = address.split("::");
    if (doubleColonParts.length > 2) {
      return null;
    }

    let groups: Array<string>;
    if (doubleColonParts.length === 2) {
      const head: Array<string> = doubleColonParts[0]
        ? doubleColonParts[0].split(":")
        : [];
      const tailGroups: Array<string> = doubleColonParts[1]
        ? doubleColonParts[1].split(":")
        : [];
      const missing: number = 8 - head.length - tailGroups.length;
      if (missing < 0) {
        return null;
      }
      groups = [...head, ...Array(missing).fill("0"), ...tailGroups];
    } else {
      groups = address.split(":");
    }

    if (groups.length !== 8) {
      return null;
    }

    return groups
      .map((group: string) => {
        return group.padStart(4, "0");
      })
      .join(":");
  }

  private static checkIpv6(ip: string, rules: AddressRules): AddressVerdict {
    const expanded: string | null = this.expandIpv6(ip);
    if (!expanded) {
      return { blocked: true, reason: "unparseable IPv6 address" };
    }

    if (
      rules.kubernetesServiceHost &&
      expanded === this.expandIpv6(rules.kubernetesServiceHost)
    ) {
      return { blocked: true, reason: "Kubernetes API server address" };
    }

    const embeddedV4Prefixes: Array<string> = [
      "0000:0000:0000:0000:0000:ffff:",
      "0064:ff9b:0000:0000:0000:0000:",
    ];
    for (const prefix of embeddedV4Prefixes) {
      if (expanded.startsWith(prefix)) {
        const hexGroups: Array<string> = expanded
          .substring(prefix.length)
          .split(":");
        const high: number = parseInt(hexGroups[0]!, 16);
        const low: number = parseInt(hexGroups[1]!, 16);
        const embedded: string = [
          (high >> 8) & 0xff,
          high & 0xff,
          (low >> 8) & 0xff,
          low & 0xff,
        ].join(".");
        return this.checkIpv4(embedded, rules);
      }
    }

    const allZero: boolean = expanded === "0000:".repeat(7) + "0000";
    if (allZero) {
      return { blocked: true, reason: "unspecified address" };
    }
    if (expanded === "0000:".repeat(7) + "0001") {
      return { blocked: true, reason: "loopback address" };
    }

    const groups: Array<number> = expanded.split(":").map((group: string) => {
      return parseInt(group, 16);
    });

    if (groups[0] === 0xfd00 && groups[1] === 0x0ec2) {
      return { blocked: true, reason: "cloud metadata address" };
    }
    if (expanded === "fd20:00ce:0000:0000:0000:0000:0000:0254") {
      return { blocked: true, reason: "cloud metadata address" };
    }

    if (
      expanded.startsWith("0064:ff9b:0001:") ||
      expanded.startsWith("0000:0000:0000:0000:ffff:0000:")
    ) {
      return { blocked: true, reason: "IPv4 translation address" };
    }

    const embeddedIpv4: (highGroupIndex: number, invert?: boolean) => string = (
      highGroupIndex: number,
      invert: boolean = false,
    ): string => {
      let high: number = groups[highGroupIndex]!;
      let low: number = groups[highGroupIndex + 1]!;

      if (invert) {
        high ^= 0xffff;
        low ^= 0xffff;
      }

      return `${high >> 8}.${high & 0xff}.${low >> 8}.${low & 0xff}`;
    };

    if (
      groups.slice(0, 6).every((group: number) => {
        return group === 0;
      })
    ) {
      return this.checkIpv4(embeddedIpv4(6), rules);
    }

    if (groups[0] === 0x2002) {
      return this.checkIpv4(embeddedIpv4(1), rules);
    }

    if (groups[0] === 0x2001 && groups[1] === 0) {
      return this.getStrictestVerdict(
        this.checkIpv4(embeddedIpv4(2), rules),
        this.checkIpv4(embeddedIpv4(6, true), rules),
      );
    }

    const firstGroup: number = parseInt(expanded.substring(0, 4), 16);
    if ((firstGroup & 0xffc0) === 0xfe80) {
      return { blocked: true, reason: "link-local address" };
    }
    if ((firstGroup & 0xff00) === 0xff00) {
      return { blocked: true, reason: "multicast address" };
    }

    if (rules.blockPrivateAddresses) {
      if ((firstGroup & 0xfe00) === 0xfc00) {
        return {
          blocked: true,
          reason: "private network address",
          isPrivateNetwork: true,
        };
      }
      if ((firstGroup & 0xffc0) === 0xfec0) {
        return {
          blocked: true,
          reason: "private network address",
          isPrivateNetwork: true,
        };
      }
      if (expanded.startsWith("2001:0db8:")) {
        return {
          blocked: true,
          reason: "documentation address",
          isPrivateNetwork: true,
        };
      }
      // 2600:2d00:0:4::/64, as 34.118.224.0/20 above: a GKE cluster's Services.
      if (expanded.startsWith("2600:2d00:0000:0004:")) {
        return {
          blocked: true,
          reason: "GKE cluster service address",
          isPrivateNetwork: true,
        };
      }
    }

    return { blocked: false };
  }

  private static getStrictestVerdict(
    left: AddressVerdict,
    right: AddressVerdict,
  ): AddressVerdict {
    if (left.blocked && !left.isPrivateNetwork) {
      return left;
    }
    if (right.blocked && !right.isPrivateNetwork) {
      return right;
    }
    if (left.blocked) {
      return left;
    }
    if (right.blocked) {
      return right;
    }
    return { blocked: false };
  }

  public static checkAddress(
    address: string,
    options?: EgressGuardOptions,
  ): AddressVerdict {
    const rules: AddressRules = {
      blockPrivateAddresses:
        options?.blockPrivateAddresses ?? this.shouldBlockPrivateAddresses(),
      kubernetesServiceHost: options?.kubernetesServiceHost,
    };

    const family: number = net.isIP(address);
    if (family === 4) {
      return this.checkIpv4(address, rules);
    }
    if (family === 6) {
      return this.checkIpv6(address, rules);
    }
    return { blocked: true, reason: "not a valid IP address" };
  }

  /*
   * Whether a name can only be that of a host in the network this process is
   * in: a Service or Pod of its Kubernetes cluster, or a name without a dot,
   * which no public site has. Their addresses do not always tell: a cluster
   * may use ones that are public elsewhere.
   */
  private static isPrivateHostname(hostname: string): boolean {
    const name: string = hostname.toLowerCase().replace(/\.$/, "");
    return (
      !name.includes(".") ||
      CLUSTER_NAME_SUFFIXES.some((suffix: string): boolean => {
        return name.endsWith(suffix);
      })
    );
  }

  private static async lookupOnce(
    hostname: string,
    timeoutInMs: number,
  ): Promise<Array<ResolvedAddress>> {
    const lookupPromise: Promise<Array<ResolvedAddress>> = dns.promises
      .lookup(hostname, { all: true })
      .then((results: Array<{ address: string; family: number }>) => {
        return results.map((result: { address: string; family: number }) => {
          return { address: result.address, family: result.family };
        });
      });

    let timeoutHandle: ReturnType<typeof setTimeout> | undefined = undefined;
    const timeoutPromise: Promise<never> = new Promise(
      (_resolve: (value: never) => void, reject: (error: Error) => void) => {
        timeoutHandle = setTimeout(() => {
          reject(new Error(`DNS lookup timed out for ${hostname}.`));
        }, timeoutInMs);
      },
    );

    try {
      return await Promise.race([lookupPromise, timeoutPromise]);
    } finally {
      if (timeoutHandle) {
        clearTimeout(timeoutHandle);
      }
    }
  }

  private static async defaultResolve(
    hostname: string,
    options?: EgressGuardOptions,
  ): Promise<Array<ResolvedAddress>> {
    const budgetInMs: number = Math.max(
      1,
      options?.resolveTimeoutInMs ?? DEFAULT_DNS_RESOLVE_BUDGET_IN_MS,
    );
    const maxAttempts: number = Math.max(
      1,
      options?.resolveAttempts ?? DEFAULT_DNS_RESOLVE_ATTEMPTS,
    );

    const useAsyncCache: boolean =
      this.asyncDnsResolverOverride !== null ||
      dns.promises.lookup === NATIVE_DNS_LOOKUP;
    const cacheKey: string = hostname.toLowerCase();

    if (useAsyncCache) {
      const cached: Array<ResolvedAddress> | null = this.getCachedDnsAddresses(
        cacheKey,
        Date.now(),
      );

      if (cached) {
        return cached;
      }

      const inFlight: Promise<Array<ResolvedAddress>> | undefined =
        this.inFlightDnsResolutions.get(cacheKey);

      if (inFlight) {
        return this.cloneAddresses(await inFlight);
      }
    }

    const runResolution: () => Promise<
      Array<ResolvedAddress>
    > = async (): Promise<Array<ResolvedAddress>> => {
      const startedAt: number = Date.now();
      let firstError: unknown = undefined;

      for (let attempt: number = 1; attempt <= maxAttempts; attempt++) {
        const remainingInMs: number = budgetInMs - (Date.now() - startedAt);

        if (remainingInMs <= 0) {
          break;
        }

        try {
          if (useAsyncCache) {
            const caresResult: AsyncDnsResolution | null =
              await this.resolveViaCares(hostname, remainingInMs);

            if (caresResult && caresResult.addresses.length > 0) {
              this.setCachedDnsAddresses(
                cacheKey,
                caresResult.addresses,
                caresResult.ttlMs,
                Date.now(),
              );
              return this.cloneAddresses(caresResult.addresses);
            }

            const fallbackRemainingInMs: number = Math.max(
              1,
              budgetInMs - (Date.now() - startedAt),
            );
            const fallbackAddresses: Array<ResolvedAddress> =
              await this.lookupOnce(hostname, fallbackRemainingInMs);

            if (fallbackAddresses.length > 0) {
              this.setCachedDnsAddresses(
                cacheKey,
                fallbackAddresses,
                DNS_CACHE_FALLBACK_TTL_IN_MS,
                Date.now(),
              );
            }

            return this.cloneAddresses(fallbackAddresses);
          }

          return await this.lookupOnce(hostname, remainingInMs);
        } catch (error) {
          if (firstError === undefined) {
            firstError = error;
          }
        }

        const budgetLeftInMs: number = budgetInMs - (Date.now() - startedAt);
        if (
          attempt >= maxAttempts ||
          budgetLeftInMs <= DNS_RESOLVE_RETRY_DELAY_IN_MS
        ) {
          break;
        }

        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, DNS_RESOLVE_RETRY_DELAY_IN_MS);
        });
      }

      throw firstError ?? new Error(`DNS lookup timed out for ${hostname}`);
    };

    if (!useAsyncCache) {
      return await runResolution();
    }

    const promise: Promise<Array<ResolvedAddress>> = runResolution().finally(
      () => {
        if (this.inFlightDnsResolutions.get(cacheKey) === promise) {
          this.inFlightDnsResolutions.delete(cacheKey);
        }
      },
    );

    this.inFlightDnsResolutions.set(cacheKey, promise);
    return this.cloneAddresses(await promise);
  }

  public static async assertHostnameAllowed(
    hostname: string,
    options?: EgressGuardOptions,
  ): Promise<Array<ResolvedAddress>> {
    const label: string = options?.targetLabel || DEFAULT_TARGET_LABEL;

    if (!hostname) {
      throw new EgressGuardException(
        `${label} host is required.`,
        EgressFailureReason.InvalidTarget,
      );
    }

    const bareHostname: string = hostname.replace(/^\[|\]$/g, "");

    if (net.isIP(bareHostname) !== 0) {
      const verdict: AddressVerdict = this.checkAddress(bareHostname, options);
      if (verdict.blocked) {
        throw new EgressGuardException(
          `${label} host ${bareHostname} is not allowed: ${verdict.reason}.${
            verdict.isPrivateNetwork ? options?.privateNetworkHint || "" : ""
          }`,
          EgressFailureReason.AddressBlocked,
        );
      }
      return [{ address: bareHostname, family: net.isIP(bareHostname) }];
    }

    if (
      (options?.blockPrivateAddresses ?? this.shouldBlockPrivateAddresses()) &&
      this.isPrivateHostname(bareHostname)
    ) {
      logger.debug(
        `EgressGuard: ${bareHostname} is the name of a host in a private network.`,
      );
      throw new EgressGuardException(
        `${label} host ${bareHostname} could not be reached.`,
        EgressFailureReason.Unreachable,
      );
    }

    const resolveFunction: EgressResolveFunction =
      options?.resolveFunction ||
      ((host: string) => {
        return this.defaultResolve(host, options);
      });

    const includeDetail: boolean = this.shouldIncludeResolutionDetail(
      options?.includeResolvedAddressInError,
    );

    let addresses: Array<ResolvedAddress> = [];
    try {
      addresses = await resolveFunction(bareHostname);
    } catch (error) {
      if (!includeDetail) {
        logger.debug(
          `EgressGuard: could not resolve ${bareHostname} - ${
            error instanceof Error ? error.message : String(error)
          }`,
        );
        throw new EgressGuardException(
          `${label} host ${bareHostname} could not be reached.`,
          EgressFailureReason.Unreachable,
        );
      }
      throw new EgressGuardException(
        `Could not resolve ${label.toLowerCase()} host ${bareHostname}: ${
          error instanceof Error ? error.message : String(error)
        }`,
        EgressFailureReason.ResolutionFailed,
      );
    }

    if (addresses.length === 0) {
      if (!includeDetail) {
        logger.debug(`EgressGuard: ${bareHostname} resolved to no addresses.`);
        throw new EgressGuardException(
          `${label} host ${bareHostname} could not be reached.`,
          EgressFailureReason.Unreachable,
        );
      }
      throw new EgressGuardException(
        `Could not resolve ${label.toLowerCase()} host ${bareHostname}.`,
        EgressFailureReason.ResolutionFailed,
      );
    }

    for (const resolved of addresses) {
      const verdict: AddressVerdict = this.checkAddress(
        resolved.address,
        options,
      );
      if (verdict.blocked) {
        if (!includeDetail) {
          logger.debug(
            `EgressGuard: ${bareHostname} resolved to a blocked address ${resolved.address} - ${verdict.reason}.`,
          );
          throw new EgressGuardException(
            `${label} host ${bareHostname} could not be reached.`,
            EgressFailureReason.Unreachable,
          );
        }
        throw new EgressGuardException(
          `${label} host ${bareHostname} resolves to ${resolved.address}, which is not allowed: ${verdict.reason}.${
            verdict.isPrivateNetwork ? options?.privateNetworkHint || "" : ""
          }`,
          EgressFailureReason.AddressBlocked,
        );
      }
    }

    return addresses;
  }

  public static async assertUrlAllowed(
    urlString: string,
    options?: EgressGuardOptions,
  ): Promise<{ url: URL; addresses: Array<ResolvedAddress> }> {
    const label: string = options?.targetLabel || DEFAULT_TARGET_LABEL;

    if (!urlString) {
      throw new EgressGuardException(
        `${label} URL is required.`,
        EgressFailureReason.InvalidTarget,
      );
    }

    let url: URL;
    try {
      url = new URL(urlString);
    } catch {
      throw new EgressGuardException(
        `Invalid ${label.toLowerCase()} URL: ${urlString}`,
        EgressFailureReason.InvalidTarget,
      );
    }

    if (url.protocol !== "http:" && url.protocol !== "https:") {
      throw new EgressGuardException(
        `${label} URL must use http or https (got ${url.protocol.replace(
          ":",
          "",
        )}).`,
        EgressFailureReason.InvalidTarget,
      );
    }

    const addresses: Array<ResolvedAddress> = await this.assertHostnameAllowed(
      url.hostname,
      options,
    );

    return { url, addresses };
  }

  public static createPinnedLookup(
    addresses: Array<ResolvedAddress>,
  ): EgressLookupFunction {
    return (
      _hostname: string,
      lookupOptions: {
        all?: boolean | undefined;
        family?: number | undefined;
      },
      callback: EgressLookupCallback,
    ): void => {
      const wantedFamily: number | undefined = lookupOptions?.family;
      const usableAddresses: Array<ResolvedAddress> =
        wantedFamily === 4 || wantedFamily === 6
          ? addresses.filter((resolved: ResolvedAddress) => {
              return resolved.family === wantedFamily;
            })
          : addresses;

      if (usableAddresses.length === 0) {
        const error: NodeJS.ErrnoException = new Error(
          `No IPv${wantedFamily} address is available for the validated host.`,
        );
        error.code = "ENOTFOUND";
        process.nextTick(() => {
          callback(error, "");
        });
        return;
      }

      if (lookupOptions && lookupOptions.all) {
        const allAddresses: Array<{ address: string; family: number }> =
          usableAddresses.map((resolved: ResolvedAddress) => {
            return { address: resolved.address, family: resolved.family };
          });
        process.nextTick(() => {
          callback(null, allAddresses);
        });
        return;
      }

      const first: ResolvedAddress = usableAddresses[0]!;
      process.nextTick(() => {
        callback(null, first.address, first.family);
      });
    };
  }
}
