import ProbeImage from "../Probe/ProbeImage";

/*
 * THE HELM CHART VERSION A ONEUPTIME TELLS PEOPLE TO INSTALL FOR ITS
 * KUBERNETES AGENT (#13276).
 *
 * The kubernetes-agent chart (HelmChart/Public/kubernetes-agent) is packaged
 * and published with every OneUptime release at the same version as the
 * server (--version <release> --app-version <release>, .github/workflows/
 * release.yml), and its Kubernetes AI agent image defaults to that chart's
 * appVersion. Installing or upgrading without --version pulls the newest
 * published chart, which on a self-hosted OneUptime that has not upgraded
 * yet runs a Kubernetes AI agent ahead of the server's API and command
 * policy.
 *
 * A development or pre-release build has no published chart version, so
 * getKubernetesAgentChartVersion returns null and Helm commands omit
 * --version (installing the newest published chart), by the probe's rules
 * (Types/Probe/ProbeImage).
 *
 * Pure: the Dashboard, Docs placeholders, server gap next-steps and their
 * tests all read it.
 */

/*
 * The published kubernetes-agent chart version for the release a OneUptime
 * runs: "18.3.0" for APP_VERSION 18.3.0 or v18.3.0, and null when it runs no
 * release.
 */
export function getKubernetesAgentChartVersion(
  serverVersion: unknown,
): string | null {
  if (!ProbeImage.isRelease(serverVersion)) {
    return null;
  }

  return ProbeImage.getTag(serverVersion);
}

/*
 * "--version 18.3.0" for a release OneUptime, or null when it runs no
 * release (a development or pre-release build).
 */
export function getKubernetesAgentChartVersionFlag(
  serverVersion: unknown,
): string | null {
  const chartVersion: string | null =
    getKubernetesAgentChartVersion(serverVersion);

  return chartVersion ? `--version ${chartVersion}` : null;
}

/*
 * " --version 18.3.0" (with a leading space, ready to append directly after
 * `oneuptime/kubernetes-agent`) for a release OneUptime, or "" when it runs
 * no release.
 */
export function getKubernetesAgentChartVersionFlagSuffix(
  serverVersion: unknown,
): string {
  const flag: string | null = getKubernetesAgentChartVersionFlag(serverVersion);

  return flag ? ` ${flag}` : "";
}
