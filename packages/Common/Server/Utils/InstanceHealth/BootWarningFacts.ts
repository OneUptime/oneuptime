import {
  ClusterKeyWarning,
  InboundEmailWebhookSecretWarning,
  IsRegisterProbeKeyShipped,
  ShippedDatastorePasswordSettings,
} from "../../EnvironmentConfig";
import { InstallationHealthRuntimeConfig } from "../../../Types/InstallationHealth/InstallationHealth";

/*
 * WHAT THE APP SAYS ONCE AT BOOT, FOR ONEUPTIME HEALTH (#12774)
 *
 * At boot the app says, once each (App/Index.ts), four things about its
 * settings that break a feature or leave a secret public:
 *
 *   - REGISTER_PROBE_KEY unset or a value the repository ships: OneUptime
 *     refuses it, so no global probe can register;
 *   - ONEUPTIME_SECRET unset or a value the repository ships: refused from
 *     every caller, so a script or integration that calls OneUptime with it
 *     fails;
 *   - the datastore passwords that still hold a value the repository ships;
 *   - incoming email on (INBOUND_EMAIL_DOMAIN) without a webhook secret
 *     OneUptime may use: every delivery is refused.
 *
 * A line in the log at boot is easy to miss, and LOG_LEVEL=ERROR, which
 * older config.env files hold, drops it: so OneUptime Health says them too,
 * from these facts: the
 * same values the boot warnings are made from, read once by
 * EnvironmentConfig as this process started. A setting's name, never its
 * value.
 *
 * They are this process's own. A view of every process's settings (#12772)
 * reads each process's with this same call.
 */
export type BootWarningFacts = Pick<
  InstallationHealthRuntimeConfig,
  | "isRegisterProbeKeyShipped"
  | "isClusterKeyShipped"
  | "shippedDatastorePasswords"
  | "isInboundEmailSecretMissing"
>;

export function readBootWarningFacts(): BootWarningFacts {
  return {
    isRegisterProbeKeyShipped: IsRegisterProbeKeyShipped,
    /*
     * From the boot warning, not IsClusterKeyShipped, which only
     * ClusterKeyAuthorization reads (ClusterKeyGuard): said exactly when the
     * boot log says it.
     */
    isClusterKeyShipped: ClusterKeyWarning !== null,
    shippedDatastorePasswords: [...ShippedDatastorePasswordSettings],
    // Said at boot exactly when incoming email is on without a secret it may use.
    isInboundEmailSecretMissing: InboundEmailWebhookSecretWarning !== null,
  };
}
