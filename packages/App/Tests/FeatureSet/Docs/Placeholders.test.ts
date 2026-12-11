import DocsPlaceholders, {
  CROSSPLANE_PROVIDER_VERSION_PLACEHOLDER,
  IP_WHITELIST_PLACEHOLDER,
  KUBERNETES_AGENT_CHART_VERSION_FLAG_PLACEHOLDER,
  PROBE_IMAGE_TAG_PLACEHOLDER,
  RELEASE_GIT_REF_PLACEHOLDER,
  RESOURCE_AI_AGENT_IMAGE_TAG_PLACEHOLDER,
  RUNNER_IMAGE_TAG_PLACEHOLDER,
  TERRAFORM_PROVIDER_MAJOR_PLACEHOLDER,
  TERRAFORM_PROVIDER_MATCHING_PLACEHOLDER,
  TERRAFORM_PROVIDER_VERSION_PLACEHOLDER,
  getKubernetesAgentChartVersionFlag,
  getProbeImageTag,
  getReleaseGitRef,
  getResourceAiAgentImageTag,
  getRunnerImageTag,
} from "../../../FeatureSet/Docs/Utils/Placeholders";
import {
  PermissionPlaceholder,
  clearPermissionTableCaches,
  getGranularPermissionCount,
  getPermissionGroupCount,
  getRolePermissionCount,
} from "../../../FeatureSet/Docs/Utils/PermissionsTable";
import {
  CLI_RESOURCE_COMMANDS_PLACEHOLDER,
  getCliResourceSubcommands,
  getCliResourcesByCommand,
} from "../../../FeatureSet/Docs/Utils/CliCommandsTable";
import { CliResource } from "Common/Utils/DeveloperDocs/CliResources";
import {
  AZURE_STREAM_KEPT_METRICS_PLACEHOLDER,
  getAzureStreamKeptMetricsMarkdown,
  getAzureStreamKeptMetricTypes,
} from "../../../FeatureSet/Docs/Utils/CloudStreamKeptMetrics";
import {
  AZURE_KEY_METRICS,
  AzureTypeKeyMetrics,
} from "Common/Types/Cloud/CloudKeyMetrics";
import { beforeEach, describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Substitution is allow-listed on purpose: docs pages contain other
 * double-brace tokens as literal content (the website monitor page documents
 * `{{timestamp}}`, the workflow pages document `{{variable}}` syntax). A
 * blanket sweep would eat them, so these tests pin both halves — the tokens
 * that must be replaced, and the ones that must survive.
 */

describe("DocsPlaceholders", () => {
  beforeEach(() => {
    clearPermissionTableCaches();
  });

  describe("permission placeholders", () => {
    it("replaces the role table token with a markdown table", () => {
      const rendered: string = DocsPlaceholders.render(
        `before\n\n${PermissionPlaceholder.RoleTables}\n\nafter`,
        "en",
      );

      expect(rendered).not.toContain(PermissionPlaceholder.RoleTables);
      expect(rendered).toContain("before");
      expect(rendered).toContain("after");
      expect(rendered).toContain("| Role | Permission Key | Scope |");
      expect(rendered).toContain("`ProjectOwner`");
    });

    it("replaces the granular table token", () => {
      const rendered: string = DocsPlaceholders.render(
        PermissionPlaceholder.GranularTables,
        "en",
      );

      expect(rendered).not.toContain(PermissionPlaceholder.GranularTables);
      expect(rendered).toContain("`CreateProjectMonitor`");
    });

    it("replaces the scope-exempt token", () => {
      const rendered: string = DocsPlaceholders.render(
        PermissionPlaceholder.ScopeExemptRoles,
        "en",
      );

      expect(rendered).not.toContain(PermissionPlaceholder.ScopeExemptRoles);
      expect(rendered).toContain("`BillingAdmin`");
    });

    it("replaces the count tokens with the live numbers", () => {
      const rendered: string = DocsPlaceholders.render(
        `${PermissionPlaceholder.RoleCount}|${PermissionPlaceholder.TotalCount}|${PermissionPlaceholder.GroupCount}`,
        "en",
      );

      expect(rendered).toBe(
        [
          getRolePermissionCount(),
          getGranularPermissionCount(),
          getPermissionGroupCount(),
        ].join("|"),
      );
    });

    it("replaces every occurrence, not just the first", () => {
      const rendered: string = DocsPlaceholders.render(
        `${PermissionPlaceholder.RoleCount} then ${PermissionPlaceholder.RoleCount}`,
        "en",
      );

      expect(rendered).not.toContain("{{");
      expect(rendered).toBe(
        `${getRolePermissionCount()} then ${getRolePermissionCount()}`,
      );
    });

    it("localizes the generated chrome", () => {
      const german: string = DocsPlaceholders.render(
        PermissionPlaceholder.RoleTables,
        "de",
      );

      expect(german).toContain("Rolle");
      expect(german).toContain("`ProjectOwner`");
    });

    it("defaults to English when no language is given", () => {
      expect(DocsPlaceholders.render(PermissionPlaceholder.RoleTables)).toBe(
        DocsPlaceholders.render(PermissionPlaceholder.RoleTables, "en"),
      );
    });
  });

  describe("the CLI's resource commands", () => {
    // | `incident` | Incidents | `list`, `get`, ... |
    const ROW: RegExp = /^\| `([a-z0-9-]+)` \| ([^|]+) \| ([^|]+) \|$/;

    it("replaces the token with a table of every resource command the CLI has", () => {
      const rendered: string = DocsPlaceholders.render(
        `before\n\n${CLI_RESOURCE_COMMANDS_PLACEHOLDER}\n\nafter`,
        "en",
      );
      const lines: Array<string> = rendered.split("\n");
      const header: number = lines.indexOf(
        "| Command | Resource | Subcommands |",
      );
      const rows: Array<string> = lines.slice(header + 2, -2);

      expect(rendered).not.toContain(CLI_RESOURCE_COMMANDS_PLACEHOLDER);
      expect(lines[header + 1]).toBe("| --- | --- | --- |");
      expect(rows).toHaveLength(getCliResourcesByCommand().length);
      expect(rows.length).toBeGreaterThan(450);
      expect(rendered).toContain("before");
      expect(rendered).toContain("after");
    });

    it("lists each resource by its command, with its plural name and its subcommands in the CLI's order", () => {
      const rows: Array<string> = DocsPlaceholders.render(
        CLI_RESOURCE_COMMANDS_PLACEHOLDER,
        "en",
      )
        .split("\n")
        .slice(2);
      const incident: CliResource = getCliResourcesByCommand().find(
        (resource: CliResource): boolean => {
          return resource.name === "incident";
        },
      ) as CliResource;

      expect(rows).toContain(
        "| `incident` | Incidents | `list`, `get`, `create`, `update`, `delete`, `count`, `count-by-group`, `fields`, `acknowledge`, `resolve`, `add-note` |",
      );
      expect(getCliResourceSubcommands(incident)).toEqual([
        "list",
        "get",
        "create",
        "update",
        "delete",
        "count",
        // Incidents count by group (#12709).
        "count-by-group",
        "fields",
        "acknowledge",
        "resolve",
        "add-note",
      ]);

      // In the order `oneuptime resources` lists them: by command.
      const commands: Array<string> = rows.map((row: string): string => {
        return (row.match(ROW) as RegExpMatchArray)[1] as string;
      });

      expect(commands).toEqual(
        [...commands].sort((a: string, b: string): number => {
          return a.localeCompare(b);
        }),
      );
      expect(new Set(commands).size).toBe(commands.length);
    });

    it("translates the headers, and keeps the commands as a reader types them", () => {
      const german: string = DocsPlaceholders.render(
        CLI_RESOURCE_COMMANDS_PLACEHOLDER,
        "de",
      );
      const english: string = DocsPlaceholders.render(
        CLI_RESOURCE_COMMANDS_PLACEHOLDER,
        "en",
      );

      expect(german.split("\n")[0]).toBe(
        "| Befehl | Ressource | Unterbefehle |",
      );
      expect(german.split("\n").slice(1)).toEqual(english.split("\n").slice(1));
    });

    it("keeps a cell's pipe inside the cell", () => {
      for (const row of DocsPlaceholders.render(
        CLI_RESOURCE_COMMANDS_PLACEHOLDER,
        "en",
      )
        .split("\n")
        .slice(2)) {
        expect({ row, matches: ROW.test(row) }).toEqual({ row, matches: true });
      }
    });
  });

  /*
   * Stream Azure Monitor Metrics and Logs lists, type by type, the key
   * metrics a stream never carries, filled in from the catalog
   * (CloudStreamKeptMetrics): the same code in every language.
   */
  describe("the key metrics an Azure stream never carries", () => {
    it("is one line a type a stream does not carry whole, its metrics as Azure names them", () => {
      const rendered: string = DocsPlaceholders.render(
        AZURE_STREAM_KEPT_METRICS_PLACEHOLDER,
      );
      const lines: Array<string> = rendered.split("\n");
      const types: Array<AzureTypeKeyMetrics> = getAzureStreamKeptMetricTypes();

      expect(lines).toHaveLength(types.length);
      expect(types.length).toBeGreaterThan(10);
      types.forEach((entry: AzureTypeKeyMetrics, index: number) => {
        expect(lines[index]).toBe(
          `- \`${entry.type}\`: ${entry
            .notExportedByDiagnosticSettings!.map((metric: string): string => {
              return `\`${metric}\``;
            })
            .join(", ")}.`,
        );
      });
    });

    it("leaves out a namespace whose queues the read splits, and a type a stream carries whole", () => {
      const listed: Array<string> = getAzureStreamKeptMetricTypes().map(
        (entry: AzureTypeKeyMetrics): string => {
          return entry.type;
        },
      );

      for (const entry of AZURE_KEY_METRICS) {
        expect({
          type: entry.type,
          listed: listed.includes(entry.type),
        }).toEqual({
          type: entry.type,
          listed:
            !entry.splitByDimension &&
            (entry.notExportedByDiagnosticSettings || []).length > 0,
        });
      }

      expect(listed).not.toContain("Microsoft.ServiceBus/namespaces");
      expect(listed).toContain("Microsoft.Compute/virtualMachines");
    });

    it("reads the same in every language: it is code", () => {
      expect(
        DocsPlaceholders.render(AZURE_STREAM_KEPT_METRICS_PLACEHOLDER, "de"),
      ).toBe(getAzureStreamKeptMetricsMarkdown());
      expect(
        DocsPlaceholders.render(AZURE_STREAM_KEPT_METRICS_PLACEHOLDER, "fa"),
      ).toBe(getAzureStreamKeptMetricsMarkdown());
    });
  });

  describe("IP allow-list placeholder", () => {
    it("renders the configured-nothing message when IP_WHITELIST is unset", () => {
      /*
       * The App test suite runs with config.env exported and IP_WHITELIST
       * empty, so this is the real code path for a default install.
       */
      const rendered: string = DocsPlaceholders.render(
        IP_WHITELIST_PLACEHOLDER,
        "en",
      );

      expect(rendered).not.toContain(IP_WHITELIST_PLACEHOLDER);
      expect(rendered.startsWith("-")).toBe(true);
    });

    it("renders as a markdown list", () => {
      const rendered: string = DocsPlaceholders.render(
        IP_WHITELIST_PLACEHOLDER,
        "en",
      );

      for (const line of rendered.split("\n")) {
        expect(line.startsWith("- ")).toBe(true);
      }
    });
  });

  /*
   * The docs' commands start a custom probe from the image of the release
   * the OneUptime serving them runs, as the command on a probe's page and
   * install.sh do (#12960).
   */
  describe("the custom probe's image tag", () => {
    it("is the release OneUptime runs", () => {
      expect(getProbeImageTag("18.3.0")).toBe("18.3.0");
      expect(getProbeImageTag("v18.3.0")).toBe("18.3.0");
    });

    it("is the newest release when OneUptime runs none", () => {
      for (const version of ["unknown", "", "1.0.0", "18.4.0-rc.1"]) {
        expect({ version, tag: getProbeImageTag(version) }).toEqual({
          version,
          tag: "release",
        });
      }
    });

    it("is what the token renders, in code and in prose alike", () => {
      expect(
        DocsPlaceholders.render(
          "Run `oneuptime/probe:{{PROBE_IMAGE_TAG}}`.\n\n```bash\ndocker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}\n```",
          "en",
        ),
      ).toBe(
        `Run \`oneuptime/probe:${getProbeImageTag()}\`.\n\n\`\`\`bash\ndocker pull oneuptime/probe:${getProbeImageTag()}\n\`\`\``,
      );
    });
  });

  /*
   * The docs' commands start and upgrade a Runner from the image of the
   * release the OneUptime serving them runs, as the command on a Runner's
   * page and its install script do (#13062).
   */
  describe("the Runner's image tag", () => {
    it("is the release OneUptime runs", () => {
      expect(getRunnerImageTag("18.3.0")).toBe("18.3.0");
      expect(getRunnerImageTag("v18.3.0")).toBe("18.3.0");
    });

    it("is the newest release when OneUptime runs none", () => {
      for (const version of ["unknown", "", "1.0.0", "18.4.0-rc.1"]) {
        expect({ version, tag: getRunnerImageTag(version) }).toEqual({
          version,
          tag: "release",
        });
      }
    });

    it("is what the token renders, in code and in prose alike", () => {
      expect(
        DocsPlaceholders.render(
          "Run `oneuptime/runner:{{RUNNER_IMAGE_TAG}}`.\n\n```bash\ndocker pull oneuptime/runner:{{RUNNER_IMAGE_TAG}}\n```",
          "en",
        ),
      ).toBe(
        `Run \`oneuptime/runner:${getRunnerImageTag()}\`.\n\n\`\`\`bash\ndocker pull oneuptime/runner:${getRunnerImageTag()}\n\`\`\``,
      );
    });
  });

  /*
   * The resource AI agent's image tag (#13276): the docs name the release
   * this OneUptime runs, and "release" on development builds.
   */
  describe("the resource AI agent's image tag", () => {
    it("is the release OneUptime runs", () => {
      expect(getResourceAiAgentImageTag("18.3.0")).toBe("18.3.0");
      expect(getResourceAiAgentImageTag("v18.3.0")).toBe("18.3.0");
    });

    it("is the newest release when OneUptime runs none", () => {
      for (const version of ["unknown", "", "1.0.0", "18.4.0-rc.1"]) {
        expect({ version, tag: getResourceAiAgentImageTag(version) }).toEqual({
          version,
          tag: "release",
        });
      }
    });

    it("is what the token renders, in code and in prose alike", () => {
      expect(
        DocsPlaceholders.render(
          `Run \`oneuptime/resource-ai-agent:${RESOURCE_AI_AGENT_IMAGE_TAG_PLACEHOLDER}\`.\n\n\`\`\`bash\ndocker pull oneuptime/resource-ai-agent:${RESOURCE_AI_AGENT_IMAGE_TAG_PLACEHOLDER}\n\`\`\``,
          "en",
        ),
      ).toBe(
        `Run \`oneuptime/resource-ai-agent:${getResourceAiAgentImageTag()}\`.\n\n\`\`\`bash\ndocker pull oneuptime/resource-ai-agent:${getResourceAiAgentImageTag()}\n\`\`\``,
      );
    });
  });

  /*
   * The kubernetes-agent Helm chart version flag (#13276): pins `--version
   * <release>` on published releases and renders empty on development builds.
   */
  describe("the kubernetes-agent chart version flag", () => {
    it("pins the release version for a published OneUptime release", () => {
      expect(getKubernetesAgentChartVersionFlag("18.3.0")).toBe(
        " --version 18.3.0",
      );
      expect(getKubernetesAgentChartVersionFlag("v18.3.0")).toBe(
        " --version 18.3.0",
      );
    });

    it("renders empty when OneUptime runs no release", () => {
      for (const version of ["unknown", "", "1.0.0", "18.4.0-rc.1"]) {
        expect({
          version,
          flag: getKubernetesAgentChartVersionFlag(version),
        }).toEqual({
          version,
          flag: "",
        });
      }
    });

    it("substitutes cleanly inside Helm install and upgrade commands", () => {
      expect(
        DocsPlaceholders.render(
          `helm upgrade kubernetes-agent oneuptime/kubernetes-agent${KUBERNETES_AGENT_CHART_VERSION_FLAG_PLACEHOLDER} \\\n  --namespace oneuptime-agent`,
          "en",
        ),
      ).toBe(
        `helm upgrade kubernetes-agent oneuptime/kubernetes-agent${getKubernetesAgentChartVersionFlag()} \\\n  --namespace oneuptime-agent`,
      );
    });
  });

  /*
   * The docs link to the Helm chart's guides of the release the OneUptime
   * serving them runs, not to whatever main holds now (#13234).
   */
  describe("the release's git ref, in links to the chart's guides", () => {
    it("is the release's tag on GitHub", () => {
      expect(getReleaseGitRef("18.3.0")).toBe("18.3.0");
      expect(getReleaseGitRef("v18.3.0")).toBe("18.3.0");
    });

    it("is main when OneUptime runs no release", () => {
      for (const version of ["unknown", "", "1.0.0", "18.4.0-rc.1"]) {
        expect({ version, ref: getReleaseGitRef(version) }).toEqual({
          version,
          ref: "main",
        });
      }
    });

    it("is what the token renders, in a link", () => {
      expect(
        DocsPlaceholders.render(
          "See the [chart's installation guide](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/installation.md).",
          "en",
        ),
      ).toBe(
        `See the [chart's installation guide](https://github.com/OneUptime/oneuptime/blob/${getReleaseGitRef()}/HelmChart/Public/oneuptime/docs/installation.md).`,
      );
    });
  });

  describe("tokens that must be left alone", () => {
    it("does not touch documented request placeholders", () => {
      const markdown: string =
        "Use `{{timestamp}}` and `{{random}}` in the request body.";

      expect(DocsPlaceholders.render(markdown, "en")).toBe(markdown);
    });

    it("does not touch workflow variable syntax", () => {
      const markdown: string = "Reference it as {{local.monitor.name}}.";

      expect(DocsPlaceholders.render(markdown, "en")).toBe(markdown);
    });

    it("does not touch an unknown uppercase token", () => {
      const markdown: string = "A {{NOT_A_REAL_PLACEHOLDER}} token.";

      expect(DocsPlaceholders.render(markdown, "en")).toBe(markdown);
    });

    it("leaves markdown with no placeholders byte-identical", () => {
      const markdown: string =
        "# Title\n\nSome prose.\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n";

      expect(DocsPlaceholders.render(markdown, "en")).toBe(markdown);
    });
  });

  describe("edge cases", () => {
    it("returns empty input unchanged", () => {
      expect(DocsPlaceholders.render("", "en")).toBe("");
    });

    it("handles several different placeholders in one document", () => {
      const rendered: string = DocsPlaceholders.render(
        [
          "# Page",
          PermissionPlaceholder.RoleCount,
          PermissionPlaceholder.ScopeExemptRoles,
          IP_WHITELIST_PLACEHOLDER,
          PermissionPlaceholder.GranularTables,
        ].join("\n\n"),
        "en",
      );

      for (const token of Object.values(PermissionPlaceholder)) {
        expect(rendered).not.toContain(token);
      }
      expect(rendered).not.toContain(IP_WHITELIST_PLACEHOLDER);
      expect(rendered).toContain("# Page");
    });

    it("falls back to English chrome for an unsupported language", () => {
      expect(
        DocsPlaceholders.render(PermissionPlaceholder.RoleTables, "xx-YY"),
      ).toBe(DocsPlaceholders.render(PermissionPlaceholder.RoleTables, "en"));
    });
  });

  describe("the shipped docs corpus", () => {
    /*
     * A typo'd placeholder is invisible until a reader sees literal braces on
     * the page — nothing else catches it. Walk every markdown file and require
     * that any SCREAMING_SNAKE token in double braces is one the renderer
     * knows how to replace.
     */
    const CONTENT_DIR: string = path.resolve(
      __dirname,
      "../../../FeatureSet/Docs/Content",
    );

    const KNOWN_TOKENS: Set<string> = new Set([
      IP_WHITELIST_PLACEHOLDER,
      TERRAFORM_PROVIDER_VERSION_PLACEHOLDER,
      TERRAFORM_PROVIDER_MAJOR_PLACEHOLDER,
      TERRAFORM_PROVIDER_MATCHING_PLACEHOLDER,
      CROSSPLANE_PROVIDER_VERSION_PLACEHOLDER,
      PROBE_IMAGE_TAG_PLACEHOLDER,
      RUNNER_IMAGE_TAG_PLACEHOLDER,
      RESOURCE_AI_AGENT_IMAGE_TAG_PLACEHOLDER,
      KUBERNETES_AGENT_CHART_VERSION_FLAG_PLACEHOLDER,
      RELEASE_GIT_REF_PLACEHOLDER,
      CLI_RESOURCE_COMMANDS_PLACEHOLDER,
      AZURE_STREAM_KEPT_METRICS_PLACEHOLDER,
      ...Object.values(PermissionPlaceholder),
    ]);

    function markdownFilesIn(dir: string): Array<string> {
      const found: Array<string> = [];

      for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
        const full: string = path.join(dir, entry.name);

        if (entry.isDirectory()) {
          found.push(...markdownFilesIn(full));
        } else if (full.endsWith(".md")) {
          found.push(full);
        }
      }

      return found;
    }

    /*
     * Docs legitimately *document* double-brace syntax — the network device
     * pages describe `{{OID_NAME}}` as SNMP templating a reader types. Those
     * are always presented as code, and a real renderer placeholder never is,
     * so strip code spans and fenced blocks before scanning.
     */
    function withoutCode(markdown: string): string {
      return markdown.replace(/```[\s\S]*?```/g, "").replace(/`[^`\n]*`/g, "");
    }

    it("contains no placeholder-shaped token the renderer cannot resolve", () => {
      const files: Array<string> = markdownFilesIn(CONTENT_DIR);

      expect(files.length).toBeGreaterThan(0);

      for (const file of files) {
        const markdown: string = withoutCode(fs.readFileSync(file, "utf8"));

        for (const match of markdown.matchAll(/\{\{[A-Z][A-Z0-9_]*\}\}/g)) {
          const token: string = match[0]!;

          expect({
            file: path.relative(CONTENT_DIR, file),
            token: token,
            known: KNOWN_TOKENS.has(token),
          }).toEqual({
            file: path.relative(CONTENT_DIR, file),
            token: token,
            known: true,
          });
        }
      }
    });

    it("renders every page without leaving a known token behind", () => {
      for (const file of markdownFilesIn(CONTENT_DIR)) {
        const rendered: string = DocsPlaceholders.render(
          fs.readFileSync(file, "utf8"),
          "en",
        );

        for (const token of KNOWN_TOKENS) {
          expect({
            file: path.relative(CONTENT_DIR, file),
            token: token,
            remaining: rendered.includes(token),
          }).toEqual({
            file: path.relative(CONTENT_DIR, file),
            token: token,
            remaining: false,
          });
        }
      }
    });
  });
});
