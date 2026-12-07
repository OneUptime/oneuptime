import { translationKey } from "../Translator";

/*
 * WHERE THE VAPID KEYS GO, ON THIS INSTALL (#12793).
 *
 * Browsers get notifications only from a server with VAPID keys, and where
 * those are set depends on how the server was installed: config.env on
 * Docker Compose, the Helm values on Kubernetes. The push row's "Not set
 * up" line named config.env to a Kubernetes server too. It now names this
 * install's place (ServerSetupChecklistUtil.getStatusWords, by the check's
 * installKind), and both, each named, while the server cannot tell
 * (SERVER_SETUP_STATUS_WORDS), as OneUptime Health's fixes do
 * (InstallationHealth/InstallKindWords). Each is a key of the Admin
 * Dashboard's locales.
 */
export const SERVER_SETUP_BROWSER_PUSH_WORDS: {
  notSetUpOnDockerCompose: string;
  notSetUpOnKubernetes: string;
} = {
  notSetUpOnDockerCompose: translationKey(
    "Not set up: browser notifications need VAPID keys in config.env. Mobile push works without them.",
  ),
  notSetUpOnKubernetes: translationKey(
    "Not set up: browser notifications need VAPID keys in the Helm values, as vapid.publicKey and vapid.privateKey. Mobile push works without them.",
  ),
};
