import {
  getKubernetesAgentChartVersion,
  getKubernetesAgentChartVersionFlag,
  getKubernetesAgentChartVersionFlagSuffix,
} from "../../../Types/Kubernetes/KubernetesAgentChartVersion";
import { describe, expect, test } from "@jest/globals";

/*
 * The version of the oneuptime/kubernetes-agent chart that matches the
 * OneUptime release serving the command (#13276). Published charts are
 * packaged with the server's version and default their Kubernetes AI agent
 * image tag to that release, so pinning `--version <release>` keeps the
 * agent in lockstep with a self-hosted OneUptime. Development and
 * pre-release builds name no chart version.
 */
describe("the kubernetes-agent chart version matching this OneUptime", () => {
  test("pins the release version for a published OneUptime release", () => {
    expect(getKubernetesAgentChartVersion("18.3.0")).toBe("18.3.0");
    expect(getKubernetesAgentChartVersion("v18.3.0")).toBe("18.3.0");
    expect(getKubernetesAgentChartVersionFlag("18.3.0")).toBe(
      "--version 18.3.0",
    );
    expect(getKubernetesAgentChartVersionFlag("v18.3.0")).toBe(
      "--version 18.3.0",
    );
    expect(getKubernetesAgentChartVersionFlagSuffix("18.3.0")).toBe(
      " --version 18.3.0",
    );
    expect(getKubernetesAgentChartVersionFlagSuffix("v18.3.0")).toBe(
      " --version 18.3.0",
    );
  });

  test.each([
    undefined,
    null,
    "",
    "   ",
    "1.0.0",
    "v1.0.0",
    "18.4.0-rc.1",
    "not a version",
  ])(
    "omits the chart version flag for a build that runs no release (%p)",
    (serverVersion: unknown) => {
      expect(getKubernetesAgentChartVersion(serverVersion)).toBeNull();
      expect(getKubernetesAgentChartVersionFlag(serverVersion)).toBeNull();
      expect(getKubernetesAgentChartVersionFlagSuffix(serverVersion)).toBe("");
    },
  );
});
