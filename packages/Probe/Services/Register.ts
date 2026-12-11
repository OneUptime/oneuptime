import {
  HOSTNAME,
  PROBE_INGEST_URL,
  PROBE_DESCRIPTION,
  PROBE_ID,
  PROBE_KEY,
  PROBE_NAME,
} from "../Config";
import OnlineCheck from "../Utils/OnlineCheck";
import ProbeCapabilityCheck, {
  IcmpCapabilityStatus,
} from "../Utils/ProbeCapabilityCheck";
import ProbeAPIRequest, {
  getProbeBuildDeclaration,
} from "../Utils/ProbeAPIRequest";
import ProbeReadiness from "../Utils/ProbeReadiness";
import RegistrationRetry, {
  ProbeRegistrationAnswerError,
  ProbeRegistrationRefusedError,
} from "../Utils/RegistrationRetry";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import ProbeStatusReport from "Common/Types/Probe/ProbeStatusReport";
import Sleep from "Common/Types/Sleep";
import API from "Common/Utils/API";
import {
  HasRegisterProbeKey,
  IsRegisterProbeKeyShipped,
  RegisterProbeKey,
  isShippedSecretValue,
} from "Common/Server/EnvironmentConfig";
import LocalCache from "Common/Server/Infrastructure/LocalCache";
import logger from "Common/Server/Utils/Logger";
import { ProbeStartupMessages } from "Common/Types/Probe/ProbeConnectionRefusals";

/*
 * Said, before any request, by a probe holding a key the OneUptime
 * repository ships (EnvironmentConfig.isShippedSecretValue): the server
 * refuses such a key from every probe, so it is never sent, and no retry
 * helps until an operator sets a random one and restarts the probe.
 */
export const SHIPPED_REGISTER_PROBE_KEY_PROBE_MESSAGE: string =
  'This probe cannot register: its REGISTER_PROBE_KEY is still a value shipped in the OneUptime repository ("secret", or a "please-change-this-to-random-value" placeholder), and OneUptime refuses that value, so nothing is sent. Set REGISTER_PROBE_KEY to the same long random value on the OneUptime server and this probe, then restart both: with Docker Compose, npm start and npm run update put one in config.env; the Helm chart generates one unless registerProbeKey is set.';

export const SHIPPED_PROBE_KEY_PROBE_MESSAGE: string =
  'This probe cannot register: its PROBE_KEY is still a value shipped in the OneUptime repository ("secret", or a "please-change-this-to-random-value" placeholder), and OneUptime refuses that value, so nothing is sent. Give this probe a long random PROBE_KEY (with Docker Compose, its GLOBAL_PROBE_n_KEY in config.env, which npm start and npm run update set), then restart it.';

export class ShippedProbeKeyError extends Error {
  public constructor(message: string) {
    super(message);
    this.name = "ShippedProbeKeyError";
  }
}

export default class Register {
  /*
   * The refusal for a key of this probe's that the repository ships, or
   * null: its REGISTER_PROBE_KEY when it registers itself as a global probe,
   * and its own PROBE_KEY, which every later request presents.
   */
  public static getShippedKeyRefusal(): ShippedProbeKeyError | null {
    if (HasRegisterProbeKey && IsRegisterProbeKeyShipped) {
      return new ShippedProbeKeyError(SHIPPED_REGISTER_PROBE_KEY_PROBE_MESSAGE);
    }

    if (isShippedSecretValue(PROBE_KEY)) {
      return new ShippedProbeKeyError(SHIPPED_PROBE_KEY_PROBE_MESSAGE);
    }

    return null;
  }

  public static async isPingMonitoringEnabled(): Promise<boolean> {
    return ProbeCapabilityCheck.isIcmpMonitoringEnabled();
  }

  public static async reportIfOffline(): Promise<void> {
    const icmpCapability: IcmpCapabilityStatus =
      await ProbeCapabilityCheck.checkIcmpCapability();
    const websiteMonitoringCheck: boolean =
      await OnlineCheck.canProbeMonitorWebsiteMonitors();
    const portMonitoringCheck: boolean =
      await OnlineCheck.canProbeMonitorPortMonitors();
    const pingMonitoringCheck: boolean = icmpCapability.icmpCapable
      ? await OnlineCheck.canProbeMonitorPingMonitors()
      : false;

    if (!icmpCapability.icmpCapable) {
      const error: string =
        icmpCapability.icmpError || "ICMP capability self-check failed.";

      ProbeCapabilityCheck.markIcmpDegraded({
        error,
        fallbackActive: websiteMonitoringCheck,
      });

      if (websiteMonitoringCheck) {
        logger.warn(
          `ICMP ping self-check failed (${error}). Temporarily falling back to TCP port 80 checks for Ping/IP monitors; native ICMP will be re-checked periodically and restored automatically once available.`,
        );
      } else {
        logger.error(`ICMP ping self-check failed: ${error}`);
      }
    } else if (!pingMonitoringCheck && websiteMonitoringCheck) {
      ProbeCapabilityCheck.markOutboundIcmpBlocked({
        error:
          "Outbound ICMP checks are blocked by the network or cloud provider; temporarily falling back to TCP port 80 checks until ICMP recovers.",
      });

      logger.warn(
        "Ping monitoring is currently blocked outbound on this machine (often restricted by cloud providers such as Azure, AWS, or GCP). Temporarily falling back to TCP port 80 checks; outbound ICMP will be re-checked periodically and restored automatically once available.",
      );
    } else if (pingMonitoringCheck) {
      ProbeCapabilityCheck.markIcmpHealthy();
    }

    /*
     * Only a probe that cannot reach websites or ports reports itself
     * offline. One that only cannot ping checks ping monitors over TCP port
     * 80, as the warning above says, and its ICMP self-check shows on its
     * page and in OneUptime Health: reporting it made OneUptime email
     * "Probe Offline" at each start of each replica (#12968).
     */
    if (!websiteMonitoringCheck || !portMonitoringCheck) {
      // Send an email to the admin.

      if (!pingMonitoringCheck) {
        logger.error("Ping monitoring is disabled");
      }

      if (!websiteMonitoringCheck) {
        logger.error("Website monitoring is disabled");
      }

      if (!portMonitoringCheck) {
        logger.error("Port monitoring is disabled");
      }

      // Send an email to the admin.

      const stausReport: ProbeStatusReport = {
        isPingCheckOffline: !pingMonitoringCheck,
        isWebsiteCheckOffline: !websiteMonitoringCheck,
        isPortCheckOffline: !portMonitoringCheck,
        hostname: HOSTNAME,
      };

      const statusReportUrl: URL = URL.fromString(
        PROBE_INGEST_URL.toString(),
      ).addRoute("/probe/status-report/offline");

      /*
       * Best-effort: this report only triggers a courtesy notification
       * email. It runs at every startup on hosts where ICMP is blocked
       * (most cloud VMs), and it now carries a request timeout — so a
       * throw here on a slow server would otherwise bubble into the fatal
       * registration path and crash-loop a probe whose monitoring is
       * perfectly able to run.
       */
      try {
        await API.fetch<JSONObject>({
          method: HTTPMethod.POST,
          url: statusReportUrl,
          data: {
            ...ProbeAPIRequest.getDefaultRequestBody(),
            statusReport: stausReport as any,
          },
          headers: {},
          options: ProbeAPIRequest.getDefaultRequestOptions(statusReportUrl),
        });
      } catch (err) {
        logger.error("Failed to send probe offline status report");
        logger.error(err);
      }
    }
  }

  public static async registerProbe(): Promise<void> {
    /*
     * A key the repository ships is refused by the server whatever the
     * attempt, so it is never sent and never retried: the probe says what
     * to set and stops, as it does for a key that is not set at all.
     */
    const shippedKeyRefusal: ShippedProbeKeyError | null =
      Register.getShippedKeyRefusal();

    if (shippedKeyRefusal) {
      logger.error(shippedKeyRefusal.message);
      throw shippedKeyRefusal;
    }

    /*
     * Until OneUptime answers, however long that takes, so a probe started
     * while OneUptime is upgraded or away outlives it; but not past a
     * refusal no retry changes, such as a wrong ID or key: the probe says
     * OneUptime's words and stops (RegistrationRetry).
     */
    let failedAttempts: number = 0;

    for (;;) {
      try {
        logger.debug(`Registering probe. Attempt: ${failedAttempts + 1}`);
        await Register._registerProbe();
        logger.debug(`Probe registered successfully.`);
        return;
      } catch (error) {
        const refusal: ProbeRegistrationRefusedError | null =
          RegistrationRetry.getRefusal(error);

        if (refusal) {
          logger.error(refusal.message);
          throw refusal;
        }

        failedAttempts++;

        const waitMs: number = RegistrationRetry.getWaitMs({
          failedAttempts: failedAttempts,
          error: error,
        });

        const retryMessage: string = RegistrationRetry.describeRetry({
          failedAttempts: failedAttempts,
          error: error,
          waitMs: waitMs,
          url: PROBE_INGEST_URL.toString(),
        });

        if (RegistrationRetry.shouldLogAsError(failedAttempts)) {
          logger.error(retryMessage);
        } else {
          logger.warn(retryMessage);
        }

        await Sleep.sleep(waitMs);
      }
    }
  }

  private static async _registerProbe(): Promise<void> {
    if (HasRegisterProbeKey) {
      const probeRegistrationUrl: URL = URL.fromString(
        PROBE_INGEST_URL.toString(),
      ).addRoute("/register");

      logger.debug("Registering Probe...");
      logger.debug("Sending request to: " + probeRegistrationUrl.toString());

      const result: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post({
          url: probeRegistrationUrl,
          data: {
            probeKey: PROBE_KEY,
            probeName: PROBE_NAME,
            probeDescription: PROBE_DESCRIPTION,
            registerProbeKey: RegisterProbeKey.toString(),
          },
          options:
            ProbeAPIRequest.getDefaultRequestOptions(probeRegistrationUrl),
        });

      if (result instanceof HTTPErrorResponse || !result.isSuccess()) {
        const errorMessage: string =
          result instanceof HTTPErrorResponse
            ? result.message || JSON.stringify(result.data || {})
            : "Unknown registration error";

        throw new ProbeRegistrationAnswerError({
          statusCode: result.statusCode,
          headers: result.headers,
          serverMessage:
            result instanceof HTTPErrorResponse ? result.statedMessage : "",
          message: `Probe registration failed: ${errorMessage}`,
        });
      }

      logger.debug("Probe Registered");
      logger.debug(result.data);

      const probeId: string = result.data["_id"] as string;

      if (!probeId) {
        throw new Error("Probe registration succeeded but probe ID is missing");
      }

      LocalCache.setString("PROBE", "PROBE_ID", probeId as string);
      ProbeReadiness.markRegistered(probeId as string);
    } else {
      // validate probe.
      if (!PROBE_ID) {
        logger.error(ProbeStartupMessages.noProbeId);
        return process.exit(1);
      }

      const aliveUrl: URL = URL.fromString(
        PROBE_INGEST_URL.toString(),
      ).addRoute("/alive");

      /*
       * With the build this probe runs, so OneUptime knows the release at
       * the first request (issue #9759), not a minute later.
       */
      const aliveResult: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post({
          url: aliveUrl,
          data: {
            probeKey: PROBE_KEY.toString(),
            probeId: PROBE_ID.toString(),
            ...getProbeBuildDeclaration(),
          },
          options: ProbeAPIRequest.getDefaultRequestOptions(aliveUrl),
        });

      if (
        aliveResult instanceof HTTPErrorResponse ||
        !aliveResult.isSuccess()
      ) {
        const errorMessage: string =
          aliveResult instanceof HTTPErrorResponse
            ? aliveResult.message || JSON.stringify(aliveResult.data || {})
            : "Unknown alive validation error";

        throw new ProbeRegistrationAnswerError({
          statusCode: aliveResult.statusCode,
          headers: aliveResult.headers,
          serverMessage:
            aliveResult instanceof HTTPErrorResponse
              ? aliveResult.statedMessage
              : "",
          message: `Probe validation failed: ${errorMessage}`,
        });
      }

      LocalCache.setString("PROBE", "PROBE_ID", PROBE_ID.toString() as string);
      ProbeReadiness.markRegistered(PROBE_ID.toString() as string);
    }

    logger.debug(
      `Probe ID: ${LocalCache.getString("PROBE", "PROBE_ID") || "Unknown"}`,
    );
  }
}
