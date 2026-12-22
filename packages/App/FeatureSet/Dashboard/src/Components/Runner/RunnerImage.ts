import { getRunnerImage } from "Common/Types/Runner/RunnerContainer";

/*
 * The Runner's container: the name the setup command gives it and the
 * command that upgrades it. The Setup Instructions card (InstallInstructions)
 * and the upgrade dialog beside an outdated Runner version
 * (Components/AgentVersion) both read these, so the upgrade removes exactly
 * the container the setup command started.
 *
 * Both start the image of the release this OneUptime runs, as a global
 * Runner's command does (Common/Types/Runner/RunnerContainer, #13062): the
 * upgrade pulls the image the setup command then starts.
 *
 * Pure on purpose (no React), so the App suites can read it.
 */

export const RUNNER_CONTAINER_NAME: string = "oneuptime-runner";

/*
 * Moving a Runner to the release its OneUptime runs (APP_VERSION): pull
 * that release's image and remove the running container. The setup command
 * then starts it again on that image.
 */
export function getRunnerUpgradeCommand(serverVersion: unknown): string {
  return `docker pull ${getRunnerImage(serverVersion)}\ndocker rm -f ${RUNNER_CONTAINER_NAME}`;
}
