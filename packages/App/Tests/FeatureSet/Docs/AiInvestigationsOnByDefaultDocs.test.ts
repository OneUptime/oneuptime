import slugify from "Common/Utils/MarkdownSlugify";
import { drawnActionLabel } from "./DocsDashboardLabels";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The docs say where AI investigations are on — for a Kubernetes cluster
 * and every other resource — and where to see it: the Overview's AI agent
 * card.
 *
 *   - The chart leaves the Kubernetes AI agent off unless aiAgent.enabled is
 *     set (#11688, #12576), so every documented install command sets it
 *     (--set aiAgent.enabled=true) in every language the page ships in,
 *     with a note saying what it does, that the chart leaves it off without
 *     it, and the value that installs without it; the chart's README does
 *     the same.
 *   - The Docker and Podman quick starts install the AI agent beside the
 *     collector, as install.sh and the agents' docker-compose.yml do, so
 *     "on by default" is true for the documented install too.
 *   - Every resource page's AI agent section opens its notes with "AI
 *     investigations are on by default", and says how to stop.
 *   - The AI SRE and Infrastructure AI Agents pages describe the
 *     Overview's AI agent card in the dashboard's words.
 *
 * Markdown is not compiled, so nothing else notices a command losing the
 * flag, a translation falling behind, or the card's words changing.
 */

const REPO_ROOT: string = path.resolve(__dirname, "../../../../..");
const CONTENT_DIR: string = path.join(
  REPO_ROOT,
  "packages/App/FeatureSet/Docs/Content",
);
const CHART_DIR: string = path.join(
  REPO_ROOT,
  "HelmChart/Public/kubernetes-agent",
);
const DASHBOARD_DIR: string = path.join(
  REPO_ROOT,
  "packages/App/FeatureSet/Dashboard/src",
);

const ON_FLAG: string = "--set aiAgent.enabled=true";
const OFF_FLAG: string = "--set aiAgent.enabled=false";

/*
 * js-yaml from Common/node_modules, as OpenTelemetryCollectorExampleDocs
 * .test.ts loads it and for the same reason: Common declares js-yaml 4, App
 * declares no YAML parser.
 */
interface JsYamlModule {
  load: (text: string) => unknown;
}

/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
const yaml: JsYamlModule = require(
  path.join(REPO_ROOT, "packages", "Common", "node_modules", "js-yaml"),
);
/* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */

function read(relativeToContent: string): string {
  return fs.readFileSync(path.join(CONTENT_DIR, relativeToContent), "utf8");
}

// The page's anchors, as the docs renderer makes them.
function anchorsOf(markdown: string): Array<string> {
  return (markdown.match(/^#{1,6} .+$/gm) || []).map(
    (heading: string): string => {
      return slugify(heading.replace(/^#{1,6} /, "").trim());
    },
  );
}

// GitHub's anchors, for the chart README (rendered on GitHub and Artifact Hub).
function githubAnchorsOf(markdown: string): Array<string> {
  return (markdown.match(/^#{1,6} .+$/gm) || []).map(
    (heading: string): string => {
      return heading
        .replace(/^#{1,6} /, "")
        .trim()
        .toLowerCase()
        .replace(/[^a-z0-9 _-]/g, "")
        .replace(/ /g, "-");
    },
  );
}

// The body of every fenced bash block that runs `helm install`.
function helmInstallCommands(markdown: string): Array<string> {
  return [...markdown.matchAll(/```bash\n([\s\S]*?)\n```/g)]
    .map((match: RegExpMatchArray): string => {
      return match[1] || "";
    })
    .filter((block: string): boolean => {
      return block.includes("helm install");
    })
    .map((block: string): string => {
      return block.slice(block.indexOf("helm install"));
    });
}

function linesOf(command: string): Array<string> {
  return command.split("\n").map((line: string): string => {
    return line.replace(/\s*\\$/, "").trim();
  });
}

function count(haystack: string, needle: string): number {
  return haystack.split(needle).length - 1;
}

function between(text: string, start: string, end: string): string {
  const from: number = text.indexOf(start);
  const to: number = text.indexOf(end, from + start.length);

  expect(from).toBeGreaterThan(-1);
  expect(to).toBeGreaterThan(from);

  return text.slice(from, to);
}

// A line that opens or closes a component: ":::tabs", "@tab Standard", ":::".
const COMPONENT_LINE: RegExp = /^(?::::[a-z]*|@tab\s.*)$/;

/*
 * The paragraph a page writes right after the code block that holds `code`:
 * past the block's closing fence and any component lines that close around it
 * (the install commands sit in tabs), up to the next blank line.
 */
function paragraphAfter(markdown: string, code: string): string {
  const at: number = markdown.lastIndexOf(code);
  expect(at).toBeGreaterThan(-1);

  const fenceEnd: number = markdown.indexOf("```", at + code.length);
  expect(fenceEnd).toBeGreaterThan(-1);

  const lines: Array<string> = markdown.slice(fenceEnd + 3).split("\n");
  let index: number = 0;

  while (
    index < lines.length &&
    ((lines[index] as string).trim() === "" ||
      COMPONENT_LINE.test((lines[index] as string).trim()))
  ) {
    index++;
  }

  const paragraph: Array<string> = [];

  while (index < lines.length && (lines[index] as string).trim() !== "") {
    paragraph.push(lines[index] as string);
    index++;
  }

  return paragraph.join("\n");
}

/*
 * One panel of a :::tabs block of a section: the lines after "@tab <label>",
 * up to the next tab or the end of the tabs.
 */
function tabPanel(section: string, label: string): string {
  const lines: Array<string> = section.split("\n");
  const start: number = lines.findIndex((line: string): boolean => {
    return line.trim() === `@tab ${label}`;
  });

  expect({ label, found: start > -1 }).toEqual({ label, found: true });

  const panel: Array<string> = [];
  let inFence: boolean = false;

  for (const line of lines.slice(start + 1)) {
    if (line.trimStart().startsWith("```")) {
      inFence = !inFence;
    }

    if (!inFence && (line.startsWith("@tab ") || line.trim() === ":::")) {
      break;
    }

    panel.push(line);
  }

  return panel.join("\n");
}

/*
 * The last line of the install step's last tab. With its line's end, as the
 * page's OpenShift section also names the flag in its prose.
 */
const LAST_INSTALL_TAB: string = "--set preset=openshift\n";

const KUBERNETES_LANGUAGES: Array<string> = fs
  .readdirSync(CONTENT_DIR)
  .filter((language: string): boolean => {
    return fs.existsSync(
      path.join(CONTENT_DIR, language, "telemetry/kubernetes-agent.md"),
    );
  })
  .sort();

describe("the Kubernetes agent page", () => {
  it("ships in English and every translation", () => {
    expect(KUBERNETES_LANGUAGES).toContain("en");
    expect(KUBERNETES_LANGUAGES.length).toBeGreaterThanOrEqual(17);
  });

  describe.each(KUBERNETES_LANGUAGES)("in %s", (language: string) => {
    const page: string = read(`${language}/telemetry/kubernetes-agent.md`);
    /*
     * The install step's four commands sit in tabs, one per preset, the
     * OpenShift one last: from the first `helm install` to the end of the
     * block that sets the openshift preset.
     */
    const lastPreset: number = page.lastIndexOf(LAST_INSTALL_TAB);
    const install: string = page.slice(
      page.indexOf("helm install"),
      page.indexOf("```", lastPreset) + 3,
    );
    const commands: Array<string> = helmInstallCommands(install);
    // The paragraph right after the commands' tabs.
    const note: string = paragraphAfter(page, LAST_INSTALL_TAB);

    it("installs on standard clusters, GKE Autopilot, EKS Fargate and OpenShift, each with AI investigations on", () => {
      expect(commands).toHaveLength(4);

      for (const command of commands) {
        expect(count(command, ON_FLAG)).toBe(1);
        expect(command).not.toContain(OFF_FLAG);
      }
    });

    it("right after the cluster name, before the preset, in one command", () => {
      for (const command of commands) {
        const lines: Array<string> = linesOf(command);
        const clusterName: number = lines.indexOf(
          '--set clusterName="my-cluster"',
        );

        expect(clusterName).toBeGreaterThan(-1);
        expect(lines[clusterName + 1]).toBe(ON_FLAG);

        const preset: number = lines.findIndex((line: string): boolean => {
          return line.startsWith("--set preset=");
        });
        if (preset > -1) {
          expect(preset).toBe(clusterName + 2);
        }

        // Every line but the last continues the command.
        expect(
          command
            .split("\n")
            .slice(0, -1)
            .every((line: string): boolean => {
              return line.endsWith(" \\");
            }),
        ).toBe(true);
        expect(command.split("\n").pop()!.endsWith("\\")).toBe(false);
      }
    });

    it("the commands are the English page's, character for character", () => {
      const english: Array<string> = helmInstallCommands(
        read("en/telemetry/kubernetes-agent.md"),
      ).slice(0, 4);

      expect(commands).toEqual(english);
    });

    it("says, after the commands and before verifying, that AI investigations are on and how to install without them", () => {
      expect(note).toMatch(/^\*\*[^*]+\*\* `aiAgent\.enabled=true`/);
      expect(note).toContain(`\`${OFF_FLAG}\``);
      expect(note).toContain("`kubectl`");
      // One paragraph, then the step that checks the pods.
      expect(note).not.toContain("\n\n");
      const after: string = page.slice(page.indexOf(note) + note.length);
      expect(after.trimStart().startsWith("### ")).toBe(true);
    });

    if (language !== "en") {
      it("in its own language, not the English note", () => {
        const englishNote: string = paragraphAfter(
          read("en/telemetry/kubernetes-agent.md"),
          LAST_INSTALL_TAB,
        );

        expect(note).not.toBe(englishNote);
        expect(note).not.toContain("Each command turns on AI investigations");
        expect(note).not.toContain("AI investigations are on by default");
      });
    }
  });

  it("in English, the note links to the Kubernetes AI agent section on the same page", () => {
    const page: string = read("en/telemetry/kubernetes-agent.md");
    const note: string = between(
      page,
      "**Each command turns on AI investigations.**",
      "### Check the pods are running",
    );

    expect(note).toContain("[Kubernetes AI agent](#kubernetes-ai-agent)");
    expect(anchorsOf(page)).toContain("kubernetes-ai-agent");
    expect(note).toContain(
      "OneUptime AI investigates it with read-only `kubectl` (`get`, `describe`, `logs`, `events`, `top`) and changes nothing. Fixes stay off until you allow them.",
    );
  });

  it("in English, the note says the chart leaves the AI agent off without the flag, not that it is on by default", () => {
    const page: string = read("en/telemetry/kubernetes-agent.md");
    const note: string = paragraphAfter(page, LAST_INSTALL_TAB);

    expect(note).toContain(
      "The chart leaves the AI agent off unless `aiAgent.enabled` is set",
    );
    expect(note).not.toContain("on by default");
    expect(page).not.toContain("**AI investigations are on by default.**");
  });

  it("the flag explicitly turns the AI agent on because the chart leaves it off by default", () => {
    const values: { aiAgent: { enabled: unknown } } = yaml.load(
      fs.readFileSync(path.join(CHART_DIR, "values.yaml"), "utf8"),
    ) as { aiAgent: { enabled: unknown } };

    expect(values.aiAgent.enabled).toBe(false);
  });
});

describe("the Kubernetes agent chart's README", () => {
  const readme: string = fs.readFileSync(
    path.join(CHART_DIR, "README.md"),
    "utf8",
  );
  const quickStartAndPresets: string = between(
    readme,
    "## Quick start",
    "## Kubernetes AI agent",
  );

  it("installs with AI investigations on in the quick start and every preset", () => {
    const commands: Array<string> = helmInstallCommands(quickStartAndPresets);

    // The quick start, then GKE Autopilot, EKS Fargate and the two OpenShift ones.
    expect(commands).toHaveLength(5);
    for (const command of commands) {
      const lines: Array<string> = linesOf(command);
      const clusterName: number = lines.findIndex((line: string): boolean => {
        return line.startsWith("--set clusterName=");
      });

      expect(count(command, ON_FLAG)).toBe(1);
      expect(lines[clusterName + 1]).toBe(ON_FLAG);
    }
  });

  it("says what the flag does, that the chart leaves the agent off without it, and links to the AI agent section", () => {
    const note: string = between(
      quickStartAndPresets,
      "**The quick start turns on AI investigations.**",
      "## Pick a preset",
    );

    expect(note).toContain(
      "The chart leaves the AI agent off unless `aiAgent.enabled` is set",
    );
    expect(note).not.toContain("the chart's default, spelled out above");
    expect(note).toContain(`\`${OFF_FLAG}\``);
    expect(note).toContain("Fixes stay off until you allow them.");

    const link: RegExpMatchArray | null = note.match(
      /\[Kubernetes AI agent\]\(#([^)]+)\)/,
    );
    expect(link).not.toBeNull();
    expect(githubAnchorsOf(readme)).toContain(link![1]);
  });
});

/*
 * The Docker and Podman installs start the AI agent beside the collector,
 * with the same container the agents' own docker-compose.yml runs: same
 * name, image, user, read-only root, socket and identity. The install's
 * first step has a tab per way to run it: the CLI's two commands, and the
 * Compose file.
 */
describe.each<[string, string, string, string, string, string]>([
  [
    "Docker",
    "en/telemetry/docker-host.md",
    "agents/DockerAgent/docker-compose.yml",
    "oneuptime-docker-ai-agent",
    "docker",
    "DOCKER_HOST_NAME",
  ],
  [
    "Podman",
    "en/telemetry/podman-host.md",
    "agents/PodmanAgent/docker-compose.yml",
    "oneuptime-podman-ai-agent",
    "podman",
    "PODMAN_HOST_NAME",
  ],
])(
  "the %s host page",
  (
    name: string,
    pagePath: string,
    composePath: string,
    service: string,
    resourceType: string,
    hostNameVariable: string,
  ) => {
    const page: string = read(pagePath);
    const install: string = between(page, "## Install the agent", "\n## ");
    const quickStart: string = tabPanel(install, `${name} CLI`);
    const composeSection: string = tabPanel(install, `${name} Compose`);
    const repoCompose: {
      services: Record<
        string,
        {
          image: string;
          user: string;
          read_only: boolean;
          volumes: Array<string>;
          environment: Array<string>;
        }
      >;
    } = yaml.load(
      fs.readFileSync(path.join(REPO_ROOT, composePath), "utf8"),
    ) as never;
    const repoService: {
      image: string;
      user: string;
      read_only: boolean;
      volumes: Array<string>;
      environment: Array<string>;
    } = repoCompose.services[service]!;

    it("the quick start is two commands: the collector, then the AI agent", () => {
      const runs: Array<string> = [
        ...quickStart.matchAll(/```bash\n([\s\S]*?)\n```/g),
      ].map((match: RegExpMatchArray): string => {
        return match[1] || "";
      });

      expect(runs).toHaveLength(2);
      expect(runs[0]).not.toContain(service);
      expect(runs[1]).toContain(`--name ${service}`);
      expect(runs[1]).toContain(
        "oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}",
      );
      expect(repoService.image).toBe(
        "oneuptime/resource-ai-agent:${ONEUPTIME_AI_AGENT_IMAGE_TAG:-release}",
      );
      expect(runs[1]).toContain(`--user ${repoService.user}`);
      expect(runs[1]).toContain("--read-only --tmpfs /tmp");
      expect(runs[1]).toContain(`-v ${repoService.volumes[0]}`);
      expect(runs[1]).toContain(
        `-e ONEUPTIME_AI_AGENT_RESOURCE_TYPE=${resourceType}`,
      );
      expect(runs[1]).toContain(`-e ${hostNameVariable}=`);
      expect(repoService.environment).toContain(
        `ONEUPTIME_AI_AGENT_RESOURCE_TYPE=${resourceType}`,
      );
    });

    it("says AI investigations are on by default, and how to install without them", () => {
      expect(quickStart).toContain("**AI investigations are on by default**");
      expect(quickStart).toContain(
        "To install without AI investigations, skip this command.",
      );
      expect(page).not.toContain("Quick Start (One Command)");
    });

    it("is the install's first step, with the CLI tab first", () => {
      expect(install).toContain(":::steps\n### Start the agent");
      expect(install.indexOf(`@tab ${name} CLI`)).toBeLessThan(
        install.indexOf(`@tab ${name} Compose`),
      );
    });

    it("the compose file runs the AI agent too, as the agent's own compose file does", () => {
      const services: {
        services: Record<
          string,
          {
            image: string;
            user: string;
            read_only: boolean;
            volumes: Array<string>;
            environment: Array<string>;
          }
        >;
      } = yaml.load(
        composeSection.match(/```yaml[^\n]*\n([\s\S]*?)\n```/)![1]!,
      ) as never;
      const documented: {
        image: string;
        user: string;
        read_only: boolean;
        volumes: Array<string>;
        environment: Array<string>;
      } = services.services[service]!;

      expect(Object.keys(services.services).sort()).toEqual(
        Object.keys(repoCompose.services).sort(),
      );
      expect(documented.image).toBe(
        "oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}",
      );
      expect(repoService.image).toBe(
        "oneuptime/resource-ai-agent:${ONEUPTIME_AI_AGENT_IMAGE_TAG:-release}",
      );
      expect(documented.user).toBe(repoService.user);
      expect(documented.read_only).toBe(true);
      expect(documented.volumes).toEqual(repoService.volumes);
      expect(documented.environment).toContain(
        `ONEUPTIME_AI_AGENT_RESOURCE_TYPE=${resourceType}`,
      );
      expect(composeSection).toContain(
        "leave it out to run the collector without AI investigations",
      );
    });

    it("upgrades and uninstalls both containers", () => {
      const upgrading: string = between(
        page,
        "## Upgrading the agent",
        "\n## ",
      );

      expect(upgrading).toContain(
        "oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}",
      );
      expect(upgrading).toContain(service);
    });
  },
);

/*
 * Every resource page's AI agent section: the notes open with AI
 * investigations being on by default, where the Overview shows the agent,
 * and how to stop.
 */
describe.each<[string, string, string]>([
  ["Docker host", "en/telemetry/docker-host.md", "host"],
  ["Podman host", "en/telemetry/podman-host.md", "host"],
  ["Docker Swarm", "en/telemetry/docker-swarm.md", "cluster"],
  ["Proxmox", "en/telemetry/proxmox.md", "cluster"],
  ["VMware", "en/telemetry/vmware.md", "vCenter"],
  ["Ceph", "en/telemetry/ceph.md", "cluster"],
  ["Databases", "en/telemetry/databases.md", "database"],
  ["Host", "en/telemetry/host-otel-collector.md", "host"],
])("the %s page", (_name: string, pagePath: string, noun: string) => {
  const page: string = read(pagePath);

  it("says AI investigations are on by default, once, as the first of the AI agent's notes", () => {
    expect(count(page, "- **AI investigations are on by default.**")).toBe(1);

    const at: number = page.indexOf(
      "- **AI investigations are on by default.**",
    );
    // The line before it is the paragraph that introduces the AI agent.
    const before: string = page.slice(0, at).trimEnd();
    expect(before.endsWith("-")).toBe(false);
    expect(before.slice(before.lastIndexOf("\n") + 1)).not.toMatch(/^- /);
  });

  it("says where to see it and how to stop", () => {
    const note: string = page.slice(
      page.indexOf("- **AI investigations are on by default.**"),
    );
    const line: string = note.slice(0, note.indexOf("\n"));

    expect(line).toContain(
      `Once the agent connects, OneUptime AI investigates incidents and alerts on this ${noun} with it`,
    );
    expect(line).toContain(
      `the ${noun}'s **Overview** shows the agent's status`,
    );
    /*
     * Investigation is the agent's own setting (ONEUPTIME_AI_INVESTIGATION),
     * which the AI agent page shows read-only while the agent sets it: the
     * note says where to stop it, and that the page's Change shows how.
     */
    expect(line).toContain(
      "set `ONEUPTIME_AI_INVESTIGATION=false` where the agent runs (**Change** under **What AI may do** on the AI agent page shows how)",
    );
    expect(line).not.toContain("turn investigation off under");
  });
});

/*
 * The Persian page words the note as every other Persian agent page does,
 * and names the AI agent page's controls as the Persian Dashboard draws them.
 */
const PERSIAN_ON_BY_DEFAULT: string =
  "بررسی‌های هوش مصنوعی به‌طور پیش‌فرض روشن‌اند";

describe("the VMware page in Persian", () => {
  it("says it too, in Persian, in the same place", () => {
    const page: string = read("fa/telemetry/vmware.md");
    const english: string = read("en/telemetry/vmware.md");

    expect(page).not.toContain("AI investigations are on by default");
    expect(page).toContain(PERSIAN_ON_BY_DEFAULT);
    expect(page).toContain(`**${drawnActionLabel("fa", "What AI may do")}**`);
    expect(page).toContain(`**${drawnActionLabel("fa", "Overview")}**`);

    // Same place: the first note under the AI agent paragraph, as in English.
    const noteIndex: (markdown: string) => number = (
      markdown: string,
    ): number => {
      const lines: Array<string> = markdown.split("\n");
      const intro: number = lines.findIndex((line: string): boolean => {
        return line.includes("`oneuptime-vmware-ai-agent` (");
      });
      return lines.findIndex((line: string, index: number): boolean => {
        return index > intro && line.startsWith("- ");
      });
    };
    const persianLines: Array<string> = page.split("\n");
    expect(persianLines[noteIndex(page)]).toContain(PERSIAN_ON_BY_DEFAULT);
    expect(english.split("\n")[noteIndex(english)]).toContain(
      "**AI investigations are on by default.**",
    );
  });
});

/*
 * The Overview's AI agent card, in the dashboard's own words: its title,
 * the four fixes modes by the names its badges use, and the AI agent page
 * it links to.
 */
describe("the Overview's AI agent card in the docs", () => {
  const card: string = fs.readFileSync(
    path.join(
      DASHBOARD_DIR,
      "Components/AiAccess/AiAgentStatusSummaryCard.tsx",
    ),
    "utf8",
  );
  const summary: string = fs.readFileSync(
    path.join(DASHBOARD_DIR, "Components/AiAccess/AiAgentStatusSummary.ts"),
    "utf8",
  );
  const shortNames: string = fs.readFileSync(
    path.join(
      DASHBOARD_DIR,
      "Components/ResourceAiAgent/ResourceAiAccessSettingsUtil.ts",
    ),
    "utf8",
  );

  it.each<[string, string, string]>([
    [
      "AI SRE",
      "en/ai/ai-sre.md",
      "The cluster's **Overview** ends with an **AI agent** card",
    ],
    [
      "Infrastructure AI Agents",
      "en/ai/infrastructure-ai-agents.md",
      "The resource's **Overview** ends with an **AI agent** card",
    ],
  ])(
    "%s describes it: connection, investigation, the four fixes modes, and the link",
    (_name: string, pagePath: string, opening: string) => {
      const page: string = read(pagePath);
      const paragraph: string = page.slice(
        page.indexOf(opening),
        page.indexOf("\n", page.indexOf(opening)),
      );

      expect(page.indexOf(opening)).toBeGreaterThan(-1);
      expect(paragraph).toContain("whether the agent is connected");
      expect(paragraph).toContain(
        "(**Off**, **Ask for approval**, **Automatic** or **Bypass approval**)",
      );
      expect(paragraph).toContain("what needs attention");
      expect(paragraph).toContain(
        "with a link to the AI agent page, where they are changed",
      );

      // The words the dashboard uses.
      expect(summary).toContain(
        'export const AI_AGENT_STATUS_SUMMARY_TITLE: string = translationKey("AI agent");',
      );
      expect(card).toContain("title={AI_AGENT_STATUS_SUMMARY_TITLE}");
      for (const mode of [
        "Off",
        "Ask for approval",
        "Automatic",
        "Bypass approval",
      ]) {
        expect(shortNames).toContain(`translationKey("${mode}")`);
      }
    },
  );

  it("the cluster page names the switch the cluster's card shows", () => {
    const page: string = read("en/ai/ai-sre.md");
    const paragraph: string = between(
      page,
      "The cluster's **Overview** ends with an **AI agent** card",
      "\n",
    );

    expect(paragraph).toContain("whether **Investigate with kubectl** is on");
  });
});
