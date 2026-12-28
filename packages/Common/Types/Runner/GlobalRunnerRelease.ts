import Version from "../Version";
import AgentVersionUtil, {
  AgentVersionStatus,
} from "../../Utils/AgentVersionUtil";
import VersionUtil from "../../Utils/VersionUtil";

/*
 * A GLOBAL RUNNER'S RELEASE, AS THE ADMIN DASHBOARD SHOWS IT (#12963).
 *
 * Settings > Global Runners shows each global Runner's release, as it said
 * on its heartbeat (Runner.agentVersion), under its status, and says when
 * it is older than the server's own: a global Runner runs every project's
 * steps, and one left behind an upgrade is the master admin's to update.
 * Compared with the server's release, not the newest one, as global
 * Runners are the install's own (AgentVersionUtil: anything that cannot be
 * told is not older).
 *
 * Nothing is shown for a Runner that never heartbeated, nor for one whose
 * release is the placeholder every Runner row starts with
 * (RunnerService.onBeforeCreate) and a Runner built without a release says:
 * neither is a release anyone can act on.
 *
 * Pure, with no Node or browser APIs.
 */

export const RUNNER_PLACEHOLDER_RELEASE: string = "1.0.0";

export interface GlobalRunnerRelease {
  // As the Runner said it.
  version: string;
  // Older than the server's own release.
  isOlder: boolean;
}

export const getGlobalRunnerRelease: (data: {
  agentVersion: Version | string | null | undefined;
  lastAlive: Date | string | null | undefined;
  serverVersion: string | null | undefined;
}) => GlobalRunnerRelease | null = (data: {
  agentVersion: Version | string | null | undefined;
  lastAlive: Date | string | null | undefined;
  serverVersion: string | null | undefined;
}): GlobalRunnerRelease | null => {
  if (!data.lastAlive || !data.agentVersion) {
    return null;
  }

  const version: string = data.agentVersion.toString().trim();

  if (
    !VersionUtil.parse(version) ||
    VersionUtil.canonicalize(version) ===
      VersionUtil.canonicalize(RUNNER_PLACEHOLDER_RELEASE)
  ) {
    return null;
  }

  return {
    version: version,
    isOlder:
      AgentVersionUtil.getStatus({
        agentVersion: version,
        latestVersion: data.serverVersion,
        placeholderVersions: [RUNNER_PLACEHOLDER_RELEASE],
      }) === AgentVersionStatus.Outdated,
  };
};
