import {
  PermissionPlaceholder,
  getGranularPermissionCount,
  getGranularTablesMarkdown,
  getPermissionGroupCount,
  getRoleTablesMarkdown,
  getRolePermissionCount,
  getScopeExemptRolesMarkdown,
} from "./PermissionsTable";
import {
  CLI_RESOURCE_COMMANDS_PLACEHOLDER,
  getCliResourceCommandsMarkdown,
} from "./CliCommandsTable";
import {
  AZURE_STREAM_KEPT_METRICS_PLACEHOLDER,
  getAzureStreamKeptMetricsMarkdown,
} from "./CloudStreamKeptMetrics";
import { DEFAULT_DOCS_LANGUAGE } from "./I18n";
import { AppVersion, IpWhitelist } from "Common/Server/EnvironmentConfig";
import ProbeImage from "Common/Types/Probe/ProbeImage";
import { getResourceAiAgentImageTag as getReleaseResourceAiAgentImageTag } from "Common/Types/AI/ResourceAiAgentImage";
import { getKubernetesAgentChartVersionFlagSuffix } from "Common/Types/Kubernetes/KubernetesAgentChartVersion";
import { getRunnerImageTag as getReleaseRunnerImageTag } from "Common/Types/Runner/RunnerContainer";
import fs from "fs";
import path from "path";

/*
 * Server-side substitution of `{{TOKEN}}` placeholders in docs markdown.
 *
 * Some docs content cannot be written down: the IP allow-list depends on this
 * instance's configuration, the permission tables are generated from
 * Common/Types/PermissionHelper.ts so they can never drift from the product, and
 * the CLI's resource commands from the models, as the CLI makes them. Pages
 * embed a placeholder and this module fills it in at render time.
 *
 * Substitution is allow-listed, not a blanket `{{...}}` sweep. Docs pages
 * legitimately contain other double-brace tokens as *content* — the website
 * monitor page documents `{{timestamp}}`, the workflow pages document
 * `{{variable}}` syntax — and those must survive untouched.
 *
 * Every path that serves docs markdown (the HTML page, the raw markdown
 * endpoints, llms-full.txt) runs content through here. When only the HTML page
 * did, the markdown endpoints served a literal `{{IP_WHITELIST}}` to whoever
 * asked for the raw file.
 */

export const IP_WHITELIST_PLACEHOLDER: string = "{{IP_WHITELIST}}";

/*
 * The Terraform provider's version tracks the platform's: provider 14.x is
 * generated from OneUptime 14.x. Written down, the constraint in the
 * Terraform pages went stale - they kept recommending ~> 11.0 three majors
 * later, which installs a provider that old - so it is filled in from the
 * version of the OneUptime that serves the page. A self-hosted instance's
 * docs therefore recommend the provider that matches it.
 */
export const TERRAFORM_PROVIDER_VERSION_PLACEHOLDER: string =
  "{{TERRAFORM_PROVIDER_VERSION}}";
export const TERRAFORM_PROVIDER_MAJOR_PLACEHOLDER: string =
  "{{TERRAFORM_PROVIDER_MAJOR}}";
/*
 * The range for a self-hosted OneUptime: the newest provider that is not
 * newer than the OneUptime serving the page (">= 14.0, <= 14.0.56"), the
 * range the dashboard's Developer > Terraform pages write for it.
 */
export const TERRAFORM_PROVIDER_MATCHING_PLACEHOLDER: string =
  "{{TERRAFORM_PROVIDER_MATCHING}}";

/*
 * The Crossplane provider's package is published with every release, as
 * provider-oneuptime:v<version>, made from that release's Terraform provider.
 * The docs name the package of the OneUptime that serves them, by its tag:
 * OneUptime Cloud's docs the newest, a self-hosted instance's the one made
 * from it, which knows the fields its API does.
 */
export const CROSSPLANE_PROVIDER_VERSION_PLACEHOLDER: string =
  "{{CROSSPLANE_PROVIDER_VERSION}}";

/*
 * The tag of the custom probe's image of the release this OneUptime runs
 * (#12960): the docs' commands start a probe from the release of the
 * OneUptime that serves them, as the command on a probe's page and
 * install.sh do, so a probe is as old as its server. Read from APP_VERSION
 * alone, as the Dashboard reads it: a development build names the newest
 * release, "release" (Types/Probe/ProbeImage).
 */
export const PROBE_IMAGE_TAG_PLACEHOLDER: string = "{{PROBE_IMAGE_TAG}}";

/*
 * The tag of the Runner's image of the release this OneUptime runs
 * (#13062): the docs' commands start and upgrade a Runner from the release
 * of the OneUptime that serves them, as the command on a Runner's page and
 * the Runner's install script do. By the probe's rules: a development build
 * names the newest release, "release" (Types/Runner/RunnerContainer).
 */
export const RUNNER_IMAGE_TAG_PLACEHOLDER: string = "{{RUNNER_IMAGE_TAG}}";

/*
 * The tag of the resource AI agent's image of the release this OneUptime runs
 * (#13276): the docs' commands start and upgrade the resource AI agent from
 * the release of the OneUptime that serves them, as the Dashboard guides and
 * the agents' install scripts do. By the probe's rules: a development build
 * names the newest release, "release" (Types/AI/ResourceAiAgentImage).
 */
export const RESOURCE_AI_AGENT_IMAGE_TAG_PLACEHOLDER: string =
  "{{RESOURCE_AI_AGENT_IMAGE_TAG}}";

/*
 * The `--version <release>` flag (with leading space) for `helm install` and
 * `helm upgrade` commands of the `oneuptime/kubernetes-agent` chart (#13276):
 * pins the chart release that matches the OneUptime serving the docs, so the
 * chart's default Kubernetes AI agent image matches the server. On a
 * development or pre-release build this renders empty so Helm takes the
 * repository's latest release.
 */
export const KUBERNETES_AGENT_CHART_VERSION_FLAG_PLACEHOLDER: string =
  "{{KUBERNETES_AGENT_CHART_VERSION_FLAG}}";

/*
 * Where the docs' links to the Helm chart's own guides point (#13234):
 * https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/...
 * opens the guide of the release this OneUptime runs, tagged on GitHub with
 * its version as the VERSION file writes it ("18.3.0"), as its images are
 * (ProbeImage). A link to main opened whatever main holds now: values,
 * defaults and steps the reader's chart may not have, and a section renamed
 * since broke the link for every release already out. Read from APP_VERSION
 * alone, as the probe's image tag is: a OneUptime that runs no release - a
 * development build - links to main.
 */
export const RELEASE_GIT_REF_PLACEHOLDER: string = "{{RELEASE_GIT_REF}}";

// The branch the docs of a OneUptime that runs no release link to.
export const UNRELEASED_GIT_REF: string = "main";

const MAJOR_VERSION_PATTERN: RegExp = new RegExp("^v?(\\d+)\\.\\d+");
// A release's version: "14.0.56", or "v14.0.56" as a tag writes it.
const RELEASE_VERSION_PATTERN: RegExp = new RegExp(
  "^v?(\\d+)\\.(\\d+)\\.(\\d+)$",
);
// The version every development build reports, which names no release.
const DEVELOPMENT_VERSION: string = "1.0.0";

/*
 * The release's version: APP_VERSION in a built image, else the version of
 * this package (kept in step with the repository's VERSION file).
 */
function getPlatformVersion(): string | null {
  if (MAJOR_VERSION_PATTERN.test(AppVersion)) {
    return AppVersion;
  }

  let directory: string = __dirname;

  for (let depth: number = 0; depth < 8; depth++) {
    const candidate: string = path.join(directory, "package.json");

    if (fs.existsSync(candidate)) {
      try {
        const version: unknown = JSON.parse(
          fs.readFileSync(candidate, "utf-8"),
        ).version;

        if (
          typeof version === "string" &&
          MAJOR_VERSION_PATTERN.test(version)
        ) {
          return version;
        }
      } catch {
        // An unreadable package.json is skipped like a missing one.
      }
    }

    const parent: string = path.dirname(directory);

    if (parent === directory) {
      break;
    }

    directory = parent;
  }

  return null;
}

// "14" for 14.0.21; null when there is no version to read.
export function getTerraformProviderMajorVersion(
  version: string | null = getPlatformVersion(),
): string | null {
  const match: RegExpMatchArray | null = version
    ? version.match(MAJOR_VERSION_PATTERN)
    : null;

  return match ? match[1]! : null;
}

/*
 * "~> 14.0". Without a version to read - which a deployed instance always
 * has - the newest provider, rather than a guessed major.
 */
export function getTerraformProviderVersionConstraint(
  version: string | null = getPlatformVersion(),
): string {
  const major: string | null = getTerraformProviderMajorVersion(version);

  return major ? `~> ${major}.0` : ">= 1.0";
}

/*
 * ">= 14.0, <= 14.0.56" for OneUptime 14.0.56: what the dashboard's
 * Terraform pages write for the installation they run on
 * (getTerraformProviderVersionConstraint in
 * Common/Utils/DeveloperDocs/TerraformConfig, which the docs tests hold this
 * to), so a self-hosted instance's docs name the range for that instance.
 * Without a release's version - a development build - the newest provider
 * of the major, as {{TERRAFORM_PROVIDER_VERSION}} gives.
 */
export function getTerraformProviderMatchingConstraint(
  version: string | null = getPlatformVersion(),
): string {
  const release: RegExpMatchArray | null = version
    ? version.trim().match(RELEASE_VERSION_PATTERN)
    : null;

  if (!release) {
    return getTerraformProviderVersionConstraint(version);
  }

  const plain: string = `${release[1]}.${release[2]}.${release[3]}`;

  if (plain === DEVELOPMENT_VERSION) {
    return getTerraformProviderVersionConstraint(version);
  }

  return `>= ${release[1]}.0, <= ${plain}`;
}

/*
 * "v14.0.56" for OneUptime 14.0.56: the package's tag. A development build
 * names no release, so its docs show the tag's form for the reader to fill
 * in, as a code sample writes any other value of theirs.
 */
export function getCrossplaneProviderVersion(
  version: string | null = getPlatformVersion(),
): string {
  const release: RegExpMatchArray | null = version
    ? version.trim().match(RELEASE_VERSION_PATTERN)
    : null;

  if (release) {
    const plain: string = `${release[1]}.${release[2]}.${release[3]}`;

    if (plain !== DEVELOPMENT_VERSION) {
      return `v${plain}`;
    }
  }

  return "v<version>";
}

// "18.3.0" for OneUptime 18.3.0: the tag its probe's image carries.
export function getProbeImageTag(version: unknown = AppVersion): string {
  return ProbeImage.getTag(version);
}

// "18.3.0" for OneUptime 18.3.0: the tag its Runner's image carries.
export function getRunnerImageTag(version: unknown = AppVersion): string {
  return getReleaseRunnerImageTag(version);
}

// "18.3.0" for OneUptime 18.3.0: the tag its resource AI agent's image carries.
export function getResourceAiAgentImageTag(
  version: unknown = AppVersion,
): string {
  return getReleaseResourceAiAgentImageTag(version);
}

/*
 * " --version 18.3.0" for OneUptime 18.3.0: the Helm version flag suffix for
 * `oneuptime/kubernetes-agent`; empty on development or pre-release builds.
 */
export function getKubernetesAgentChartVersionFlag(
  version: unknown = AppVersion,
): string {
  return getKubernetesAgentChartVersionFlagSuffix(version);
}

// "18.3.0" for OneUptime 18.3.0: its release's tag on GitHub; main when it runs none.
export function getReleaseGitRef(version: unknown = AppVersion): string {
  return ProbeImage.isRelease(version)
    ? ProbeImage.getTag(version)
    : UNRELEASED_GIT_REF;
}

function getIpWhitelistMarkdown(): string {
  if (!IpWhitelist) {
    return "- No IP addresses configured.";
  }

  const lines: Array<string> = IpWhitelist.split(",")
    .map((ip: string) => {
      return `- ${ip.trim()}`;
    })
    .filter((line: string) => {
      // "- " alone means the entry was blank (trailing comma, empty segment).
      return line.length > 2;
    });

  if (lines.length === 0) {
    return "- No IP addresses configured.";
  }

  return lines.join("\n");
}

/*
 * Replaces every occurrence, not just the first. A page may reference the
 * same placeholder more than once, and `String.replace` with a string pattern
 * silently substitutes only the first — leaving the rest rendered as literal
 * braces to the reader.
 */
function replaceAll(text: string, token: string, value: string): string {
  return text.split(token).join(value);
}

export default class DocsPlaceholders {
  /*
   * `lang` selects the locale for the generated tables' chrome (column
   * headers, yes/no). Permission titles and descriptions themselves come from
   * Common/Types/PermissionHelper.ts and are English in every locale, exactly as
   * they appear in the dashboard UI — a reader comparing the docs to their
   * screen sees the same strings.
   */
  public static render(
    markdown: string,
    lang: string = DEFAULT_DOCS_LANGUAGE,
  ): string {
    if (!markdown) {
      return markdown;
    }

    let content: string = markdown;

    if (content.includes(TERRAFORM_PROVIDER_VERSION_PLACEHOLDER)) {
      content = replaceAll(
        content,
        TERRAFORM_PROVIDER_VERSION_PLACEHOLDER,
        getTerraformProviderVersionConstraint(),
      );
    }

    if (content.includes(TERRAFORM_PROVIDER_MATCHING_PLACEHOLDER)) {
      content = replaceAll(
        content,
        TERRAFORM_PROVIDER_MATCHING_PLACEHOLDER,
        getTerraformProviderMatchingConstraint(),
      );
    }

    if (content.includes(TERRAFORM_PROVIDER_MAJOR_PLACEHOLDER)) {
      content = replaceAll(
        content,
        TERRAFORM_PROVIDER_MAJOR_PLACEHOLDER,
        getTerraformProviderMajorVersion() || "N",
      );
    }

    if (content.includes(CROSSPLANE_PROVIDER_VERSION_PLACEHOLDER)) {
      content = replaceAll(
        content,
        CROSSPLANE_PROVIDER_VERSION_PLACEHOLDER,
        getCrossplaneProviderVersion(),
      );
    }

    if (content.includes(PROBE_IMAGE_TAG_PLACEHOLDER)) {
      content = replaceAll(
        content,
        PROBE_IMAGE_TAG_PLACEHOLDER,
        getProbeImageTag(),
      );
    }

    if (content.includes(RUNNER_IMAGE_TAG_PLACEHOLDER)) {
      content = replaceAll(
        content,
        RUNNER_IMAGE_TAG_PLACEHOLDER,
        getRunnerImageTag(),
      );
    }

    if (content.includes(RESOURCE_AI_AGENT_IMAGE_TAG_PLACEHOLDER)) {
      content = replaceAll(
        content,
        RESOURCE_AI_AGENT_IMAGE_TAG_PLACEHOLDER,
        getResourceAiAgentImageTag(),
      );
    }

    if (content.includes(KUBERNETES_AGENT_CHART_VERSION_FLAG_PLACEHOLDER)) {
      content = replaceAll(
        content,
        KUBERNETES_AGENT_CHART_VERSION_FLAG_PLACEHOLDER,
        getKubernetesAgentChartVersionFlag(),
      );
    }

    if (content.includes(RELEASE_GIT_REF_PLACEHOLDER)) {
      content = replaceAll(
        content,
        RELEASE_GIT_REF_PLACEHOLDER,
        getReleaseGitRef(),
      );
    }

    if (content.includes(IP_WHITELIST_PLACEHOLDER)) {
      content = replaceAll(
        content,
        IP_WHITELIST_PLACEHOLDER,
        getIpWhitelistMarkdown(),
      );
    }

    if (content.includes(PermissionPlaceholder.RoleTables)) {
      content = replaceAll(
        content,
        PermissionPlaceholder.RoleTables,
        getRoleTablesMarkdown(lang),
      );
    }

    if (content.includes(PermissionPlaceholder.GranularTables)) {
      content = replaceAll(
        content,
        PermissionPlaceholder.GranularTables,
        getGranularTablesMarkdown(lang),
      );
    }

    if (content.includes(PermissionPlaceholder.ScopeExemptRoles)) {
      content = replaceAll(
        content,
        PermissionPlaceholder.ScopeExemptRoles,
        getScopeExemptRolesMarkdown(lang),
      );
    }

    if (content.includes(PermissionPlaceholder.RoleCount)) {
      content = replaceAll(
        content,
        PermissionPlaceholder.RoleCount,
        getRolePermissionCount().toString(),
      );
    }

    if (content.includes(PermissionPlaceholder.TotalCount)) {
      content = replaceAll(
        content,
        PermissionPlaceholder.TotalCount,
        getGranularPermissionCount().toString(),
      );
    }

    if (content.includes(CLI_RESOURCE_COMMANDS_PLACEHOLDER)) {
      content = replaceAll(
        content,
        CLI_RESOURCE_COMMANDS_PLACEHOLDER,
        getCliResourceCommandsMarkdown(lang),
      );
    }

    if (content.includes(AZURE_STREAM_KEPT_METRICS_PLACEHOLDER)) {
      content = replaceAll(
        content,
        AZURE_STREAM_KEPT_METRICS_PLACEHOLDER,
        getAzureStreamKeptMetricsMarkdown(),
      );
    }

    if (content.includes(PermissionPlaceholder.GroupCount)) {
      content = replaceAll(
        content,
        PermissionPlaceholder.GroupCount,
        getPermissionGroupCount().toString(),
      );
    }

    return content;
  }
}
