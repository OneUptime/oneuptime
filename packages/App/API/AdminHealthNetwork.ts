import fs from "fs";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import NetworkCheck, {
  NetworkCheckOptions,
} from "Common/Server/Utils/Network/NetworkCheck";
import NetworkCheckStore from "Common/Server/Utils/Network/NetworkCheckStore";
import NetworkCheckTargets from "Common/Server/Utils/Network/NetworkCheckTargets";
import OutboundProxyAgents from "Common/Server/Utils/OutboundProxyAgents";
import Response from "Common/Server/Utils/Response";
import {
  NetworkCheckResult,
  NetworkCheckService,
  NetworkCheckTarget,
} from "Common/Types/InstallationHealth/NetworkCheck";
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
 * { result }: what the check found, or null when none ran in the last day
 * (GET). `runsCheck` runs one first (POST).
 */
export const answerNetworkCheck: (options: {
  runsCheck: boolean;
}) => (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void> = (options: {
  runsCheck: boolean;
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
      const result: NetworkCheckResult | null = options.runsCheck
        ? await runNetworkCheck()
        : await NetworkCheckStore.read();

      return Response.sendJsonObjectResponse(req, res, {
        result: result
          ? (JSON.parse(JSON.stringify(result)) as JSONObject)
          : null,
      });
    } catch (err) {
      return next(err);
    }
  };
};
