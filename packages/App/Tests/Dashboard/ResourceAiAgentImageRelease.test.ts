import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  DOCS_LANGUAGES,
  DocsFence,
  listPages,
  readPage,
  scanMarkdown,
} from "../FeatureSet/Docs/DocsContentSupport";
import {
  KUBERNETES_AGENT_CHART_VERSION_FLAG_PLACEHOLDER,
  RESOURCE_AI_AGENT_IMAGE_TAG_PLACEHOLDER,
} from "../../FeatureSet/Docs/Utils/Placeholders";
import { getSetupGuideMarkdown } from "../../FeatureSet/Dashboard/src/Components/SetupGuide/SetupGuide";
import { getCephSetupGuide } from "../../FeatureSet/Dashboard/src/Pages/Ceph/Utils/DocumentationMarkdown";
import { getDatabaseAgentEnvFile } from "../../FeatureSet/Dashboard/src/Pages/Database/Utils/DocumentationMarkdown";
import { getDockerSetupGuide } from "../../FeatureSet/Dashboard/src/Pages/Docker/Utils/DocumentationMarkdown";
import { getDockerSwarmSetupGuide } from "../../FeatureSet/Dashboard/src/Pages/DockerSwarm/Utils/DocumentationMarkdown";
import { getHostSetupGuide } from "../../FeatureSet/Dashboard/src/Pages/Host/Utils/DocumentationMarkdown";
import {
  getKubernetesAgentChartUpgradeCommand,
  getKubernetesAgentChartUpgradeFallbackCommand,
  getKubernetesSetupGuide,
} from "../../FeatureSet/Dashboard/src/Pages/Kubernetes/Utils/DocumentationMarkdown";
import {
  AiAgentHelmCommands,
  getAiAgentHelmCommands,
} from "../../FeatureSet/Dashboard/src/Pages/Kubernetes/Utils/KubernetesAiAccessSetup";
import { getOpenStackSetupGuide } from "../../FeatureSet/Dashboard/src/Pages/OpenStack/Utils/DocumentationMarkdown";
import { getPodmanSetupGuide } from "../../FeatureSet/Dashboard/src/Pages/Podman/Utils/DocumentationMarkdown";
import { getProxmoxSetupGuide } from "../../FeatureSet/Dashboard/src/Pages/Proxmox/Utils/DocumentationMarkdown";
import { getVMwareSetupGuide } from "../../FeatureSet/Dashboard/src/Pages/VMware/Utils/DocumentationMarkdown";
import { getXcpNgSetupGuide } from "../../FeatureSet/Dashboard/src/Pages/XcpNg/Utils/DocumentationMarkdown";
import { getHostAddAiAgentCommand } from "../../FeatureSet/Dashboard/src/Components/HostCollector/HostCollectorGuide";
import {
  AgentUpgradeGuide,
  getAgentUpgradeGuide,
} from "../../FeatureSet/Dashboard/src/Components/AgentVersion/AgentUpgradeGuides";
import { AgentKind } from "../../FeatureSet/Dashboard/src/Components/AgentVersion/AgentKind";

/*
 * EVERY WAY TO START OR UPGRADE A RESOURCE AI AGENT OR THE KUBERNETES AI AGENT
 * MATCHES THE RELEASE ITS ONEUPTIME RUNS (#13276).
 *
 * - Every resource AI agent's docker-compose.yml parameterizes the image tag
 *   with `${ONEUPTIME_AI_AGENT_IMAGE_TAG:-release}` and its install.sh queries
 *   `/api/version` to pin the release.
 * - Every Dashboard setup and upgrade guide passes the server's release tag
 *   (or pins `--version <release>` on `oneuptime/kubernetes-agent` Helm
 *   commands), falling back only on development/pre-release builds.
 * - Every Docs page across all 17 languages names `{{RESOURCE_AI_AGENT_IMAGE_TAG}}`
 *   (never hardcoded `:release`) and pins `{{KUBERNETES_AGENT_CHART_VERSION_FLAG}}`
 *   on every `helm install` / `helm upgrade` command for `oneuptime/kubernetes-agent`.
 */

const REPO_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..");
const RELEASE_VERSION: string = "18.6.0";
const URL: string = "https://oneuptime.example.com";
const KEY: string = "a1b2c3d4-e5f6-7890-abcd-ef1234567890";

const RESOURCE_AI_AGENT_TAG_PATTERN: RegExp =
  /oneuptime\/resource-ai-agent:([^\s"'`|,);]+)/g;

const HELM_K8S_AGENT_CMD_PATTERN: RegExp =
  /^[ \t]*helm (?:install|upgrade)\b[^\n]*\boneuptime\/kubernetes-agent([^\s\\]*)/gm;

const SED_TAG_CLASS: string = "[A-Za-z0-9._:${}-]*";

const RESOURCE_AI_AGENT_DIRS: Array<string> = [
  "CephAgent",
  "DatabaseAgent",
  "DockerAgent",
  "DockerSwarmAgent",
  "HostAIAgent",
  "OpenStackAgent",
  "PodmanAgent",
  "ProxmoxAgent",
  "VMwareAgent",
  "XcpNgAgent",
];

function readRepoFile(...parts: Array<string>): string {
  return fs.readFileSync(path.join(REPO_ROOT, ...parts), "utf8");
}

function resourceAiAgentTagsIn(text: string): Array<string> {
  return Array.from(text.matchAll(RESOURCE_AI_AGENT_TAG_PATTERN))
    .map((match: RegExpMatchArray): string => {
      return match[1] as string;
    })
    .filter((tag: string): boolean => {
      // Ignore the sed character class in `sed 's|oneuptime/resource-ai-agent:[...]|...|'`.
      return tag !== SED_TAG_CLASS;
    });
}

describe("every way to start or upgrade a resource AI agent or Kubernetes AI agent matches the server release", () => {
  test.each(DOCS_LANGUAGES)(
    "docs in %s never hardcode resource-ai-agent:release and always use the placeholder",
    (language: string) => {
      const tags: Array<{ where: string; tag: string }> = listPages(
        language,
      ).flatMap((page: string): Array<{ where: string; tag: string }> => {
        const content: string = readPage(language, page);
        return resourceAiAgentTagsIn(content).map((tag: string) => {
          return { where: `${language}/${page}`, tag };
        });
      });

      // All 11 docs pages reference the image (control check).
      expect(tags.length).toBeGreaterThanOrEqual(20);
      expect(
        tags.filter((entry: { tag: string }): boolean => {
          return entry.tag !== RESOURCE_AI_AGENT_IMAGE_TAG_PLACEHOLDER;
        }),
      ).toEqual([]);
    },
  );

  test.each(DOCS_LANGUAGES)(
    "docs in %s pin the chart version placeholder on every oneuptime/kubernetes-agent helm install/upgrade",
    (language: string) => {
      const commands: Array<{ where: string; suffix: string }> = listPages(
        language,
      ).flatMap((page: string): Array<{ where: string; suffix: string }> => {
        return scanMarkdown(readPage(language, page)).fences.flatMap(
          (fence: DocsFence): Array<{ where: string; suffix: string }> => {
            return Array.from(
              fence.code.matchAll(HELM_K8S_AGENT_CMD_PATTERN),
            ).map((match: RegExpMatchArray) => {
              return {
                where: `${language}/${page}:${fence.line}`,
                suffix: (match[1] || "") as string,
              };
            });
          },
        );
      });

      expect(commands.length).toBeGreaterThanOrEqual(50);
      expect(
        commands.filter((entry: { suffix: string }): boolean => {
          return (
            entry.suffix !== KUBERNETES_AGENT_CHART_VERSION_FLAG_PLACEHOLDER
          );
        }),
      ).toEqual([]);
    },
  );

  test("all ten resource AI agents' docker-compose.yml parameterize the tag", () => {
    for (const dir of RESOURCE_AI_AGENT_DIRS) {
      const compose: string = readRepoFile("agents", dir, "docker-compose.yml");
      expect({ dir, tags: resourceAiAgentTagsIn(compose) }).toEqual({
        dir,
        tags: ["${ONEUPTIME_AI_AGENT_IMAGE_TAG:-release}"],
      });
    }
  });

  test("Dashboard compose-based setup guides include ONEUPTIME_AI_AGENT_IMAGE_TAG on releases", () => {
    const guides: Array<{ name: string; markdown: string }> = [
      {
        name: "VMware",
        markdown: getSetupGuideMarkdown(
          getVMwareSetupGuide({
            oneuptimeUrl: URL,
            apiKey: KEY,
            hasApiKey: true,
            method: "docker-compose",
            serverVersion: RELEASE_VERSION,
          }),
        ),
      },
      {
        name: "Database",
        markdown: getDatabaseAgentEnvFile({
          engine: "postgresql",
          oneuptimeUrl: URL,
          apiKey: KEY,
          identity: {
            serverAddress: "db.example.com",
            serverPort: 5432,
            endpoint: "db.example.com:5432",
            databaseId: "",
            isPrefilled: false,
            instanceName: "",
          },
          serverVersion: RELEASE_VERSION,
        }),
      },
      {
        name: "Ceph",
        markdown: getSetupGuideMarkdown(
          getCephSetupGuide({
            oneuptimeUrl: URL,
            apiKey: KEY,
            hasApiKey: true,
            method: "docker-compose",
            serverVersion: RELEASE_VERSION,
          }),
        ),
      },
      {
        name: "Proxmox",
        markdown: getSetupGuideMarkdown(
          getProxmoxSetupGuide({
            oneuptimeUrl: URL,
            apiKey: KEY,
            hasApiKey: true,
            method: "docker-compose",
            serverVersion: RELEASE_VERSION,
          }),
        ),
      },
      {
        name: "OpenStack",
        markdown: getSetupGuideMarkdown(
          getOpenStackSetupGuide({
            oneuptimeUrl: URL,
            apiKey: KEY,
            hasApiKey: true,
            method: "docker-compose",
            serverVersion: RELEASE_VERSION,
          }),
        ),
      },
      {
        name: "Docker Swarm",
        markdown: getSetupGuideMarkdown(
          getDockerSwarmSetupGuide({
            oneuptimeUrl: URL,
            apiKey: KEY,
            method: "docker-compose",
            serverVersion: RELEASE_VERSION,
          }),
        ),
      },
      {
        name: "XCP-ng",
        markdown: getSetupGuideMarkdown(
          getXcpNgSetupGuide({
            oneuptimeUrl: URL,
            apiKey: KEY,
            hasApiKey: true,
            method: "docker-compose",
            serverVersion: RELEASE_VERSION,
          }),
        ),
      },
      {
        name: "Host",
        markdown: getSetupGuideMarkdown(
          getHostSetupGuide({
            oneuptimeUrl: URL,
            apiKey: KEY,
            method: "linux-deb",
            serverVersion: RELEASE_VERSION,
          }),
        ),
      },
    ];

    for (const guide of guides) {
      expect({
        name: guide.name,
        hasPinnedTag: guide.markdown.includes(
          `ONEUPTIME_AI_AGENT_IMAGE_TAG=${RELEASE_VERSION}`,
        ),
      }).toEqual({
        name: guide.name,
        hasPinnedTag: true,
      });
    }

    expect(
      getHostAddAiAgentCommand({
        oneuptimeUrl: URL,
        apiKey: KEY,
        serverVersion: RELEASE_VERSION,
      }),
    ).toContain(`ONEUPTIME_AI_AGENT_IMAGE_TAG=${RELEASE_VERSION}`);
    expect(
      getHostAddAiAgentCommand({
        oneuptimeUrl: URL,
        apiKey: KEY,
        serverVersion: "1.0.0",
      }),
    ).not.toContain("ONEUPTIME_AI_AGENT_IMAGE_TAG");
  });

  test("Dashboard Docker and Podman guides use the release wording instead of 'pull the latest images'", () => {
    for (const markdown of [
      getSetupGuideMarkdown(
        getDockerSetupGuide({
          oneuptimeUrl: URL,
          apiKey: KEY,
          method: "docker-cli",
          serverVersion: RELEASE_VERSION,
        }),
      ),
      getSetupGuideMarkdown(
        getDockerSetupGuide({
          oneuptimeUrl: URL,
          apiKey: KEY,
          method: "docker-compose",
          serverVersion: RELEASE_VERSION,
        }),
      ),
      getSetupGuideMarkdown(
        getPodmanSetupGuide({
          oneuptimeUrl: URL,
          apiKey: KEY,
          method: "podman-cli",
          serverVersion: RELEASE_VERSION,
        }),
      ),
      getSetupGuideMarkdown(
        getPodmanSetupGuide({
          oneuptimeUrl: URL,
          apiKey: KEY,
          method: "podman-compose",
          serverVersion: RELEASE_VERSION,
        }),
      ),
    ]) {
      expect(markdown).not.toContain("pull the latest images");
      expect(markdown).toContain("the release this OneUptime runs");
    }
  });

  test("Dashboard Kubernetes setup, AI agent and upgrade commands pin --version on releases and omit it on dev builds", () => {
    const setupMarkdown: string = getSetupGuideMarkdown(
      getKubernetesSetupGuide({
        oneuptimeUrl: URL,
        apiKey: KEY,
        platform: "standard",
        serverVersion: RELEASE_VERSION,
      }),
    );
    expect(setupMarkdown).toContain(`--version ${RELEASE_VERSION}`);

    const devSetupMarkdown: string = getSetupGuideMarkdown(
      getKubernetesSetupGuide({
        oneuptimeUrl: URL,
        apiKey: KEY,
        platform: "standard",
        serverVersion: "1.0.0",
      }),
    );
    expect(devSetupMarkdown).not.toContain("--version 1.0.0");

    expect(getKubernetesAgentChartUpgradeCommand(RELEASE_VERSION)).toContain(
      `--version ${RELEASE_VERSION}`,
    );
    expect(
      getKubernetesAgentChartUpgradeFallbackCommand(RELEASE_VERSION),
    ).toContain(`--version ${RELEASE_VERSION}`);

    const aiCommands: AiAgentHelmCommands = getAiAgentHelmCommands(
      undefined,
      RELEASE_VERSION,
    );
    expect(aiCommands.install).toContain(`--version ${RELEASE_VERSION}`);
    expect(aiCommands.applySettings).toContain(`--version ${RELEASE_VERSION}`);
    expect(aiCommands.enableRemediationScoped).toContain(
      `--version ${RELEASE_VERSION}`,
    );
    expect(aiCommands.enableRemediation).toContain(
      `--version ${RELEASE_VERSION}`,
    );

    const upgradeGuide: AgentUpgradeGuide | null = getAgentUpgradeGuide(
      AgentKind.KubernetesAgent,
      {
        oneuptimeUrl: URL,
        serverVersion: RELEASE_VERSION,
      },
    );
    expect(upgradeGuide).not.toBeNull();
    for (const method of upgradeGuide!.methods) {
      expect(method.steps[0]!.code).toContain(`--version ${RELEASE_VERSION}`);
    }
  });
});
