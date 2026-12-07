import fs from "fs";
import { runAddressCheck } from "./AdminHealthAddress";
import { Host, HttpProtocol } from "Common/Server/EnvironmentConfig";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import AddressCheck from "Common/Server/Utils/Network/AddressCheck";
import NetworkCheck, {
  NetworkCheckOptions,
} from "Common/Server/Utils/Network/NetworkCheck";
import NetworkCheckStore from "Common/Server/Utils/Network/NetworkCheckStore";
import NetworkCheckTargets from "Common/Server/Utils/Network/NetworkCheckTargets";
import OutboundProxyAgents from "Common/Server/Utils/OutboundProxyAgents";
import Response from "Common/Server/Utils/Response";
import { getServerInstallKind } from "Common/Server/Utils/ServerSetup/ServerInstallKind";
import { AddressCheckResult } from "Common/Types/InstallationHealth/AddressCheck";
import { InstallationHealthTlsCertificateIssue } from "Common/Types/InstallationHealth/InstallationHealth";
import {
  NetworkCheckResult,
  NetworkCheckService,
  NetworkCheckTarget,
} from "Common/Types/InstallationHealth/NetworkCheck";
import NetworkPageUtil, {
  NetworkPageAnswer,
  NetworkPageCustomDomainCertificates,
  NetworkPageCustomDomainCounts,
  NetworkPageVisitors,
} from "Common/Types/InstallationHealth/NetworkPage";
import { ServedCertificateFact } from "Common/Types/InstallationHealth/ServedCertificate";
import { JSONObject } from "Common/Types/JSON";

/*
 * THE HEALTH PAGE'S NETWORK CHECK (#12778): GET /admin/health/network
 * answers what the last one found, kept for a day (NetworkCheckStore);
 * POST runs one now, for the hosts this server's settings use
 * (NetworkCheckTargets), as OneUptime's own requests reach them
 * (NetworkCheck): through the outbound proxy every request takes, and
 * Twilio's through the one Twilio's client takes, with its CA bundle.
 *
 * Only the POST - the admin's button - runs a check: loading the Health
 * page, the doctor and the support bundle read what the last one found.
 *
 * Both answer Admin > Health > Network & domains too (#12982): `page`, the
 * Network check with your address, the visitor addresses, the custom
 * domains and each part's findings (NetworkPageUtil). The page's Run again
 * posts { address: true }, which runs the address check (#12976) beside
 * the Network check.
 */

// Twilio's API: SMS and calls through the server's Twilio account.
const isTwilioHost: (target: NetworkCheckTarget) => boolean = (
  target: NetworkCheckTarget,
): boolean => {
  const host: string = target.host.toLowerCase();

  return (
    target.service === NetworkCheckService.SmsAndCalls &&
    (host === "twilio.com" || host.endsWith(".twilio.com"))
  );
};

/*
 * How the check reaches each host: as every request of the server does,
 * and Twilio's as TwilioHttpClient sends them - through HTTP_PROXY too
 * when it is the only proxy set, and trusting TWILIO_CA_BUNDLE in place of
 * Node's CAs when that is set.
 *
 * TwilioHttpClient is the Notification feature set's, and loads Twilio's
 * client. App/Index.ts loads this API in every role, so it is imported only
 * when the first check runs: an ingest, telemetry writer or status page
 * process never loads it (Tests/Ops/AppRoleModuleGraph.test.js, #12136).
 * Every check gets the same options; an import that fails is tried again
 * by the next check.
 */
let networkCheckOptions: Promise<NetworkCheckOptions> | null = null;

const loadNetworkCheckOptions: () => Promise<NetworkCheckOptions> =
  async (): Promise<NetworkCheckOptions> => {
    const { default: TwilioHttpClient } = await import(
      "../FeatureSet/Notification/Utils/TwilioHttpClient"
    );

    return {
      getProxyFor: (url: URL, target: NetworkCheckTarget): URL | null => {
        return isTwilioHost(target)
          ? TwilioHttpClient.getProxyFor(url)
          : OutboundProxyAgents.getProxyFor(url);
      },
      getCa: (target: NetworkCheckTarget): Buffer | undefined => {
        const bundlePath: string = (
          process.env["TWILIO_CA_BUNDLE"] || ""
        ).trim();

        if (!bundlePath || !isTwilioHost(target)) {
          return undefined;
        }

        try {
          return fs.readFileSync(bundlePath);
        } catch {
          // Twilio's own client fails on it too: the check trusts Node's CAs.
          return undefined;
        }
      },
    };
  };

export const getNetworkCheckOptions: () => Promise<NetworkCheckOptions> =
  (): Promise<NetworkCheckOptions> => {
    if (!networkCheckOptions) {
      networkCheckOptions = loadNetworkCheckOptions().catch(
        (err: unknown): never => {
          networkCheckOptions = null;
          throw err;
        },
      );
    }

    return networkCheckOptions;
  };

// A Network check of this server's settings, kept for a day.
export const runNetworkCheck: () => Promise<NetworkCheckResult> =
  async (): Promise<NetworkCheckResult> => {
    return await NetworkCheckStore.run(
      async (): Promise<NetworkCheckResult> => {
        return await NetworkCheck.run(
          NetworkCheckTargets.build(await NetworkCheckTargets.read()),
          await getNetworkCheckOptions(),
        );
      },
    );
  };

/*
 * What Admin > Health > Network & domains reads besides the Network check
 * (#12982), each within NETWORK_PAGE_READ_TIMEOUT_MS: one that fails or
 * takes longer is null, and the page says it could not be read, so the page
 * answers within seconds whatever is slow. AdminHealth hands them over:
 * OneUptime Health's own readers, and the custom domains' counts.
 */
export interface NetworkPageReaders {
  // The last address check, while it is fresh: never a new one.
  addressCheck: () => Promise<AddressCheckResult | null>;
  servedCertificate: () => Promise<ServedCertificateFact | null>;
  visitors: () => Promise<NetworkPageVisitors | null>;
  customDomainCounts: () => Promise<NetworkPageCustomDomainCounts | null>;
  // Every custom domain's certificates, counted (#13012: never HOST's alone).
  customDomainCertificates: () => Promise<NetworkPageCustomDomainCertificates | null>;
  // HOST's own certificate, as What needs attention reads it.
  tlsCertificateIssues: () => Promise<Array<InstallationHealthTlsCertificateIssue> | null>;
}

export const NETWORK_PAGE_READ_TIMEOUT_MS: number = 5 * 1000;

const readWithin: <T>(
  read: () => Promise<T | null>,
  what: string,
) => Promise<T | null> = async <T>(
  read: () => Promise<T | null>,
  what: string,
): Promise<T | null> => {
  let timer: ReturnType<typeof setTimeout> | null = null;

  try {
    return await Promise.race([
      read(),
      new Promise<null>((resolve: (value: null) => void) => {
        timer = setTimeout(() => {
          logger.warn(
            `Network & domains: ${what} took over ${NETWORK_PAGE_READ_TIMEOUT_MS} ms to read, and is shown as not read.`,
          );
          resolve(null);
        }, NETWORK_PAGE_READ_TIMEOUT_MS);
      }),
    ]);
  } catch (err) {
    logger.error(`Network & domains could not read ${what}.`);
    logger.error(err);

    return null;
  } finally {
    if (timer) {
      clearTimeout(timer);
    }
  }
};

/*
 * The page, from what the readers read and the Network check found. An
 * address check this request ran is shown as it ran (`address`), whether
 * or not it could be kept; otherwise the last one is read.
 */
export const readNetworkPage: (data: {
  readers: NetworkPageReaders;
  network: NetworkCheckResult | null;
  address?: AddressCheckResult | undefined;
}) => Promise<NetworkPageAnswer> = async (data: {
  readers: NetworkPageReaders;
  network: NetworkCheckResult | null;
  address?: AddressCheckResult | undefined;
}): Promise<NetworkPageAnswer> => {
  const [
    address,
    servedCertificate,
    visitors,
    customDomainCounts,
    customDomainCertificates,
    tlsCertificateIssues,
  ] = await Promise.all([
    data.address
      ? Promise.resolve(data.address)
      : readWithin<AddressCheckResult>(
          data.readers.addressCheck,
          "the last address check",
        ),
    readWithin<ServedCertificateFact>(
      data.readers.servedCertificate,
      "the certificate people get at HOST",
    ),
    readWithin<NetworkPageVisitors>(
      data.readers.visitors,
      "the visitor addresses",
    ),
    readWithin<NetworkPageCustomDomainCounts>(
      data.readers.customDomainCounts,
      "the custom domains",
    ),
    readWithin<NetworkPageCustomDomainCertificates>(
      data.readers.customDomainCertificates,
      "the custom domains' certificates",
    ),
    readWithin<Array<InstallationHealthTlsCertificateIssue>>(
      data.readers.tlsCertificateIssues,
      "HOST's certificate",
    ),
  ]);

  return NetworkPageUtil.build({
    facts: {
      installKind: getServerInstallKind(process.env),
      publicAddress:
        AddressCheck.targetOf({ protocol: HttpProtocol, host: Host })
          ?.address || null,
      address: address,
      servedCertificate: servedCertificate,
      visitors: visitors,
      customDomainCounts: customDomainCounts,
      customDomainCertificates: customDomainCertificates,
      tlsCertificateIssues: tlsCertificateIssues,
      network: data.network,
    },
    readAt: new Date(),
  });
};

// Whether a POST asks for the address check too: Network & domains' Run again.
const asksForAddressCheck: (req: ExpressRequest) => boolean = (
  req: ExpressRequest,
): boolean => {
  const body: unknown = req.body;

  return (
    Boolean(body) &&
    typeof body === "object" &&
    (body as Record<string, unknown>)["address"] === true
  );
};

/*
 * An address check now, beside the Network check: one that cannot run is
 * logged and leaves the page reading the last one, so the Network check's
 * answer still comes.
 */
const runAddressCheckForPage: () => Promise<
  AddressCheckResult | undefined
> = async (): Promise<AddressCheckResult | undefined> => {
  try {
    return await runAddressCheck();
  } catch (err) {
    logger.error("Network & domains could not run the address check.");
    logger.error(err);

    return undefined;
  }
};

/*
 * { result, page }: what the Network check found, or null when none ran in
 * the last day (GET), and Network & domains built around it. `runsCheck`
 * runs one first (POST), and the address check too when the body asks for
 * it.
 */
export const answerNetworkCheck: (options: {
  runsCheck: boolean;
  pageReaders: NetworkPageReaders;
}) => (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void> = (options: {
  runsCheck: boolean;
  pageReaders: NetworkPageReaders;
}): ((
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void>) => {
  return async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const [result, address] = await Promise.all([
        options.runsCheck ? runNetworkCheck() : NetworkCheckStore.read(),
        options.runsCheck && asksForAddressCheck(req)
          ? runAddressCheckForPage()
          : Promise.resolve(undefined),
      ]);
      const page: NetworkPageAnswer = await readNetworkPage({
        readers: options.pageReaders,
        network: result,
        address: address,
      });

      return Response.sendJsonObjectResponse(req, res, {
        result: result
          ? (JSON.parse(JSON.stringify(result)) as JSONObject)
          : null,
        page: JSON.parse(JSON.stringify(page)) as JSONObject,
      });
    } catch (err) {
      return next(err);
    }
  };
};
