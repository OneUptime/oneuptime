import DataSourceEgressGuard from "Common/Server/Utils/DataSource/EgressGuard";
import EgressGuardException, {
  EgressFailureReason,
} from "Common/Types/Exception/EgressGuardException";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorType from "Common/Types/Monitor/MonitorType";
import net from "net";

/*
 * WHAT A CHECK REACHES, AND WHETHER THAT IS A PUBLIC ADDRESS (#12957).
 *
 * A probe that lost its internet access holds the results of failed checks
 * of public addresses (ProbeEgress) and never those of private ones: the
 * private network it sits in is still its to judge. A check reaches:
 *
 *   - Website, API, SSL Certificate, Ping, IP, Port and NTP: the step's
 *     destination;
 *   - DNS: the DNS server it asks, or the name it looks up through the
 *     probe's own resolver;
 *   - DNSSEC: the resolvers it asks;
 *   - SQL Query and Database: the database's host;
 *   - External Status Page: the status page's host;
 *   - Domain: the registries' RDAP and WHOIS servers, always public.
 *
 * Other types - synthetic, custom code, and those OneUptime itself judges -
 * reach nothing it holds.
 *
 * An address is public as the egress guard's private tier says
 * (DataSourceEgressGuard.checkAddress): not private (RFC 1918, CGNAT,
 * IPv6 unique-local), loopback, link-local or reserved. A name is private
 * when it has a single label or an internal suffix, or resolves to an
 * address that is not public; public when every address it resolves to is.
 * A name the probe cannot resolve while it cannot reach the internet is
 * taken as public: its resolver lost its way out with it.
 *
 * A check reaching several hosts is of a public address only when every
 * one of them is.
 */

// What a check scheduled on this probe reaches (ProbeEgress.runForCheck).
export interface ProbeEgressCheckTarget {
  monitorId: string;
  hosts: Array<string>;
  // Reaches only public servers whatever its hosts are (Domain).
  isAlwaysPublic?: boolean | undefined;
}

const INTERNAL_NAME_SUFFIXES: ReadonlyArray<string> = [
  ".local",
  ".localhost",
  ".localdomain",
  ".internal",
  ".intranet",
  ".private",
  ".corp",
  ".lan",
  ".home",
  ".home.arpa",
  ".svc",
  ".cluster.local",
];

// Enough for a cached or quick answer: the check itself already waited on the name.
const NAME_RESOLVE_TIMEOUT_IN_MS: number = 3000;

const readDestination: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (value === null || value === undefined) {
    return null;
  }

  const text: string = String(value).trim();

  return text ? text : null;
};

export default class ProbeEgressTarget {
  public static getTarget(data: {
    monitorId: string;
    monitorType: MonitorType;
    monitorStep: MonitorStep;
  }): ProbeEgressCheckTarget {
    const stepData: MonitorStep["data"] = data.monitorStep.data;
    const destinations: Array<unknown> = [];
    let isAlwaysPublic: boolean = false;

    switch (data.monitorType) {
      case MonitorType.Website:
      case MonitorType.API:
      case MonitorType.SSLCertificate:
      case MonitorType.Ping:
      case MonitorType.IP:
      case MonitorType.Port:
      case MonitorType.NTP:
        destinations.push(stepData?.monitorDestination);
        break;
      case MonitorType.DNS:
        destinations.push(
          stepData?.dnsMonitor?.hostname || stepData?.dnsMonitor?.queryName,
        );
        break;
      case MonitorType.DNSSEC:
        destinations.push(...(stepData?.dnssecMonitor?.resolvers || []));
        break;
      case MonitorType.SQLQuery:
        destinations.push(stepData?.sqlMonitor?.host);
        break;
      case MonitorType.Database:
        destinations.push(stepData?.databaseMonitor?.host);
        break;
      case MonitorType.ExternalStatusPage:
        destinations.push(stepData?.externalStatusPageMonitor?.statusPageUrl);
        break;
      case MonitorType.Domain:
        isAlwaysPublic = true;
        break;
      default:
        break;
    }

    const hosts: Array<string> = [];

    for (const destination of destinations) {
      const host: string | null = ProbeEgressTarget.getHost(
        readDestination(destination),
      );

      if (host && !hosts.includes(host)) {
        hosts.push(host);
      }
    }

    return {
      monitorId: data.monitorId,
      hosts: hosts,
      ...(isAlwaysPublic ? { isAlwaysPublic: true } : {}),
    };
  }

  /*
   * The host of a destination as a step holds it: a URL, a host and port,
   * a bracketed or bare IPv6 address, or a name.
   */
  public static getHost(destination: string | null): string | null {
    if (!destination) {
      return null;
    }

    let host: string = destination.trim();

    if (host.includes("://")) {
      try {
        host = new globalThis.URL(host).hostname;
      } catch {
        return null;
      }
    } else {
      // Drop a path, then a port.
      host = host.split("/")[0] || "";

      if (host.startsWith("[")) {
        host = host.slice(1, host.indexOf("]") > 0 ? host.indexOf("]") : 0);
      } else if (net.isIP(host) === 0 && host.split(":").length === 2) {
        host = host.split(":")[0] || "";
      }
    }

    host = host
      .replace(/^\[|\]$/g, "")
      .replace(/\.$/, "")
      .toLowerCase();

    return host ? host : null;
  }

  // Whether every host the check reaches is a public address.
  public static async isPublic(
    target: ProbeEgressCheckTarget,
  ): Promise<boolean> {
    if (target.isAlwaysPublic) {
      return true;
    }

    if (target.hosts.length === 0) {
      return false;
    }

    for (const host of target.hosts) {
      if (!(await ProbeEgressTarget.isPublicHost(host))) {
        return false;
      }
    }

    return true;
  }

  public static async isPublicHost(host: string): Promise<boolean> {
    if (net.isIP(host) !== 0) {
      return !DataSourceEgressGuard.checkAddress(host, {
        blockPrivateAddresses: true,
      }).blocked;
    }

    if (!host.includes(".")) {
      return false;
    }

    for (const suffix of INTERNAL_NAME_SUFFIXES) {
      if (host.endsWith(suffix)) {
        return false;
      }
    }

    try {
      await DataSourceEgressGuard.assertHostnameAllowed(host, {
        blockPrivateAddresses: true,
        includeResolvedAddressInError: true,
        resolveTimeoutInMs: NAME_RESOLVE_TIMEOUT_IN_MS,
      });

      return true;
    } catch (err) {
      if (
        err instanceof EgressGuardException &&
        (err.reason === EgressFailureReason.AddressBlocked ||
          err.reason === EgressFailureReason.InvalidTarget)
      ) {
        return false;
      }

      // It could not be resolved: taken as public (see above).
      return true;
    }
  }
}
