import PingMonitor from "./Monitors/MonitorTypes/PingMonitor";
import PortMonitor from "./Monitors/MonitorTypes/PortMonitor";
import WebsiteMonitor from "./Monitors/MonitorTypes/WebsiteMonitor";
import ProbeEgress, { ReferenceSitesVerdict } from "./ProbeEgress";
import { redactLogString } from "Common/Server/Utils/LogRedaction";
import Hostname from "Common/Types/API/Hostname";
import URL from "Common/Types/API/URL";
import Port from "Common/Types/Port";
import { IsBillingEnabled } from "Common/Server/EnvironmentConfig";

const REFERENCE_DOMAINS: Array<string> = [
  "google.com",
  "facebook.com",
  "microsoft.com",
  "youtube.com",
  "apple.com",
];

/*
 * Five TCP references can each take five 5-second attempts plus retry waits
 * (about 145 seconds total). Allow five minutes before new callers stop sharing
 * unusually old work. Original callers still receive their original verdict.
 */
export const ONLINE_CHECK_MAX_SHARING_AGE_IN_MS: number = 5 * 60 * 1000;

/*
 * Cache positive (online) connectivity verdicts per protocol for 15 seconds so
 * failing monitors do not trigger thousands of outbound reference checks/sec
 * against google.com (#11745). Offline verdicts and rejections are never cached.
 */
export const ONLINE_CHECK_POSITIVE_TTL_IN_MS: number = 15 * 1000;

interface InProgressCheck {
  promise: Promise<boolean>;
  // The same answer, with why no reference site was reached (ProbeEgress).
  verdict: Promise<ReferenceSitesVerdict>;
  startedAt: number;
}

type OnlineCheckProtocol = "website" | "ping" | "port";

interface ReferenceAnswer {
  isOnline: boolean;
  failureCause?: string | undefined;
}

type ReferenceProbe = (domain: string) => Promise<ReferenceAnswer | null>;

const ONLINE_VERDICT: Readonly<ReferenceSitesVerdict> = Object.freeze({
  isOnline: true,
  error: null,
});

export default class OnlineCheck {
  /*
   * A probe outage can fail hundreds of monitors together. They all need the
   * same connectivity verdict: share the reference checks already in flight
   * instead of starting up to five extra network requests per failed monitor.
   * Keep protocols independent, since HTTP connectivity does not prove that
   * ICMP or TCP checks work. Positive results are cached for
   * ONLINE_CHECK_POSITIVE_TTL_IN_MS; negative results and rejections are never
   * cached so recovery is detected immediately.
   */
  private static checksInProgress: Map<OnlineCheckProtocol, InProgressCheck> =
    new Map();
  private static lastOnlineAt: Map<OnlineCheckProtocol, number> = new Map();

  public static clearCache(): void {
    OnlineCheck.lastOnlineAt.clear();
  }

  public static canProbeMonitorWebsiteMonitors(): Promise<boolean> {
    return OnlineCheck.checkOnline("website", OnlineCheck.askWebsite);
  }

  /*
   * Whether this probe reaches the reference sites over HTTPS - through its
   * proxy settings, as its website checks go - on any installation, and if
   * not, why: what a self-hosted probe learns its internet access from
   * (ProbeEgress, #12957). It shares the website checks' question, and
   * their answer while it is fresh.
   */
  public static checkWebsiteReferences(): Promise<ReferenceSitesVerdict> {
    return OnlineCheck.askReferences("website", OnlineCheck.askWebsite).verdict;
  }

  public static canProbeMonitorPingMonitors(): Promise<boolean> {
    return OnlineCheck.checkOnline("ping", (domain: string) => {
      return PingMonitor.ping(new Hostname(domain), {
        isOnlineCheckRequest: true,
      });
    });
  }

  public static canProbeMonitorPortMonitors(): Promise<boolean> {
    return OnlineCheck.checkOnline("port", (domain: string) => {
      return PortMonitor.ping(new Hostname(domain), new Port(80), {
        isOnlineCheckRequest: true,
      });
    });
  }

  private static askWebsite(domain: string): Promise<ReferenceAnswer | null> {
    return WebsiteMonitor.ping(URL.fromString(`https://${domain}`), {
      isOnlineCheckRequest: true,
    });
  }

  private static checkOnline(
    protocol: OnlineCheckProtocol,
    probe: ReferenceProbe,
  ): Promise<boolean> {
    if (!IsBillingEnabled) {
      /*
       * A self-hosted probe does not need the internet: one that never
       * reached the reference sites (air-gapped) reports every failed check.
       * One that reached them and lost them holds the failed checks of
       * public addresses it runs on schedule, as below, asking over HTTPS
       * whatever the check (ProbeEgress, #12957).
       */
      return ProbeEgress.canReportFailedCheck(
        OnlineCheck.checkWebsiteReferences,
      );
    }

    return OnlineCheck.askReferences(protocol, probe).promise;
  }

  private static askReferences(
    protocol: OnlineCheckProtocol,
    probe: ReferenceProbe,
  ): Pick<InProgressCheck, "promise" | "verdict"> {
    const now: number = Date.now();
    const cachedOnlineAt: number | undefined =
      OnlineCheck.lastOnlineAt.get(protocol);

    if (cachedOnlineAt !== undefined) {
      if (
        now >= cachedOnlineAt &&
        now - cachedOnlineAt < ONLINE_CHECK_POSITIVE_TTL_IN_MS
      ) {
        return {
          promise: Promise.resolve(true),
          verdict: Promise.resolve(ONLINE_VERDICT),
        };
      }

      OnlineCheck.lastOnlineAt.delete(protocol);
    }

    const inProgress: InProgressCheck | undefined =
      OnlineCheck.checksInProgress.get(protocol);

    if (
      inProgress &&
      now >= inProgress.startedAt &&
      now - inProgress.startedAt < ONLINE_CHECK_MAX_SHARING_AGE_IN_MS
    ) {
      return inProgress;
    }

    /*
     * Defer execution until the shared promise is registered. Synchronous
     * errors also become rejections, and finally releases either outcome.
     */
    const verdict: Promise<ReferenceSitesVerdict> = Promise.resolve()
      .then(async (): Promise<ReferenceSitesVerdict> => {
        let error: string | null = null;

        for (const domain of REFERENCE_DOMAINS) {
          const answer: ReferenceAnswer | null = await probe(domain);

          if (answer?.isOnline) {
            if (
              OnlineCheck.checksInProgress.get(protocol)?.verdict === verdict
            ) {
              OnlineCheck.lastOnlineAt.set(protocol, Date.now());
            }
            return ONLINE_VERDICT;
          }

          // What the last of them answered, without a secret it named.
          error = redactLogString(
            `${domain}: ${answer?.failureCause || "no answer"}`,
          );
        }

        if (OnlineCheck.checksInProgress.get(protocol)?.verdict === verdict) {
          OnlineCheck.lastOnlineAt.delete(protocol);
        }
        return { isOnline: false, error: error };
      })
      .finally(() => {
        // An older operation can finish after its replacement has started.
        if (OnlineCheck.checksInProgress.get(protocol)?.verdict === verdict) {
          OnlineCheck.checksInProgress.delete(protocol);
        }
      });

    const promise: Promise<boolean> = verdict.then(
      (answer: ReferenceSitesVerdict): boolean => {
        return answer.isOnline;
      },
    );

    /*
     * A caller waits on one of the two; the one it does not wait on must not
     * become an unhandled rejection. The caller still sees its own.
     */
    promise.catch(() => {});

    const check: InProgressCheck = {
      promise: promise,
      verdict: verdict,
      startedAt: now,
    };

    OnlineCheck.checksInProgress.set(protocol, check);
    return check;
  }
}
