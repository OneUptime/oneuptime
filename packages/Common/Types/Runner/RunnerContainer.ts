import ProbeImage from "../Probe/ProbeImage";

/*
 * The Runner's container, for a global Runner: the image the Admin
 * Dashboard's setup command runs, the name it gives the container, and the
 * command itself. A global Runner is the same image as any Runner, started
 * with its own id and key (from Admin Dashboard -> Settings -> Global
 * Runners); the server tells it that it is global.
 *
 * The image is the release the OneUptime runs (#13062), as the Runner's
 * install script picks it, as the bundled global Runner runs it (APP_TAG),
 * and as every command that starts a custom probe names it (#12960,
 * Types/Probe/ProbeImage). `oneuptime/runner:release` is the newest
 * release, which a self-hosted OneUptime that has not upgraded yet is
 * older than: a Runner started from it ran ahead of its server, and
 * nothing marks a Runner that is ahead. A development or pre-release build
 * names the newest release, by the probe's rules: a release tags all its
 * images alike. An Enterprise install names the same tag as any other: a
 * release's enterprise- Runner is the same build.
 *
 * The Dashboard's project Runner setup and upgrade
 * (Dashboard/src/Components/Runner/RunnerImage.ts) start the same image.
 */

export const RUNNER_IMAGE_REPOSITORY: string = "oneuptime/runner";

export const GLOBAL_RUNNER_CONTAINER_NAME: string = "oneuptime-global-runner";

/*
 * The tag of the Runner's image of the release a OneUptime runs: "18.3.0"
 * for APP_VERSION 18.3.0 or v18.3.0, and "release" when it runs no release.
 */
export function getRunnerImageTag(serverVersion: unknown): string {
  return ProbeImage.getTag(serverVersion);
}

// "oneuptime/runner:18.3.0": the image a Runner of that OneUptime starts from.
export function getRunnerImage(serverVersion: unknown): string {
  return `${RUNNER_IMAGE_REPOSITORY}:${getRunnerImageTag(serverVersion)}`;
}

export function getGlobalRunnerDockerCommand(data: {
  runnerId: string;
  runnerKey: string;
  oneuptimeUrl: string;
  // The release this OneUptime runs: APP_VERSION ("" in development).
  serverVersion: string;
}): string {
  return `docker run --name ${GLOBAL_RUNNER_CONTAINER_NAME} --restart unless-stopped \\
  -e ONEUPTIME_RUNNER_ID=${data.runnerId} \\
  -e ONEUPTIME_RUNNER_KEY=${data.runnerKey} \\
  -e ONEUPTIME_URL=${data.oneuptimeUrl} \\
  -d ${getRunnerImage(data.serverVersion)}`;
}
