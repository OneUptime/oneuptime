import ProbeImage from "../Probe/ProbeImage";
import { RESOURCE_AI_AGENT_IMAGE_REPOSITORY } from "../ResourceAiAgent/ResourceAiAccess";

/*
 * THE IMAGE A ONEUPTIME TELLS PEOPLE TO RUN ITS RESOURCE AI AGENT FROM
 * (#13276).
 *
 * The agent registers with its server's API (/resource-ai-agent-ingest)
 * and re-checks every command against its copy of the server's resource
 * command policy, so it must not run ahead of its server. Every command
 * that starts or upgrades one - beside a collector, on a host, in a cloud
 * account - starts the release the OneUptime it reports to runs, as a
 * Runner's do (#13062) and a custom probe's (#12960).
 * `oneuptime/resource-ai-agent:release` is the newest release, which a
 * self-hosted OneUptime that has not upgraded yet is older than, and which
 * a mirror of that OneUptime's release may not have at all.
 *
 * A development or pre-release build names the newest release, by the
 * probe's rules (Types/Probe/ProbeImage): a release tags all its images
 * alike. An Enterprise install names the same tag as any other: a
 * release's enterprise- agent is the same build.
 *
 * Pure: the Dashboard's setup and upgrade commands and their tests read it.
 */

// The environment variable every agent's docker-compose.yml and install.sh read the AI agent's image tag from.
export const RESOURCE_AI_AGENT_IMAGE_TAG_ENV: string =
  "ONEUPTIME_AI_AGENT_IMAGE_TAG";

/*
 * The tag of the agent's image of the release a OneUptime runs: "18.3.0"
 * for APP_VERSION 18.3.0 or v18.3.0, and "release" when it runs no release.
 */
export function getResourceAiAgentImageTag(serverVersion: unknown): string {
  return ProbeImage.getTag(serverVersion);
}

/*
 * "ONEUPTIME_AI_AGENT_IMAGE_TAG=18.3.0" for a release OneUptime, or null
 * when it runs no release (a development or pre-release build, where
 * ${ONEUPTIME_AI_AGENT_IMAGE_TAG:-release} already defaults to "release").
 */
export function getResourceAiAgentImageTagEnvAssignment(
  serverVersion: unknown,
): string | null {
  if (!ProbeImage.isRelease(serverVersion)) {
    return null;
  }

  return `${RESOURCE_AI_AGENT_IMAGE_TAG_ENV}=${getResourceAiAgentImageTag(serverVersion)}`;
}

// "oneuptime/resource-ai-agent:18.3.0": the image an agent of that OneUptime runs.
export function getResourceAiAgentImage(serverVersion: unknown): string {
  return `${RESOURCE_AI_AGENT_IMAGE_REPOSITORY}:${getResourceAiAgentImageTag(serverVersion)}`;
}

/*
 * Compose pulls the tag a docker-compose.yml names, and ECS the one its
 * task definition names: the tag the setup wrote. So an upgrade first moves
 * the agent's image in that file to the release this OneUptime runs.
 * Whatever tag the file names is replaced; a mirror's registry in front of
 * the repository stays. -i.bak works on GNU and BSD sed alike, and keeps
 * the file as it was beside it.
 *
 * Null for a OneUptime that runs no release (a development or pre-release
 * build): it has no release to move to, so the upgrade pulls the tag the
 * file names, as before.
 */
export function getResourceAiAgentImageMoveCommand(
  serverVersion: unknown,
  file: string = "docker-compose.yml",
): string | null {
  if (!ProbeImage.isRelease(serverVersion)) {
    return null;
  }

  return `sed -i.bak 's#${RESOURCE_AI_AGENT_IMAGE_REPOSITORY}:[A-Za-z0-9._:\${}-]*#${getResourceAiAgentImage(serverVersion)}#' ${file}`;
}

// Command lines, one under another, without the ones that are not there (null).
export function joinCommandLines(lines: Array<string | null>): string {
  return lines
    .filter((line: string | null): line is string => {
      return line !== null;
    })
    .join("\n");
}
