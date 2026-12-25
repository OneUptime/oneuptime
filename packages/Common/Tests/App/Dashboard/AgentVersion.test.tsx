import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  RenderResult,
  screen,
  within,
} from "@testing-library/react";
import React from "react";
import { findNestedControls } from "../../Helpers/NestedControls";

/*
 * The agent version every resource shows, and the sign beside it when a
 * newer agent is available (Components/AgentVersion).
 *
 * "If the agent version is outdated, can you please show the sign beside the
 * agent version and also, when I click on it, show how to upgrade the agent?
 * Please do this for all the resources like Hosts / docker / etc etc."
 *
 * Only the server's version (APP_VERSION in env.js) is stubbed; the version
 * rules, the upgrade guides and the dialog are the real ones.
 */

jest.mock("../../../UI/Config", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    AppVersion: "14.0.14",
  };
});

import * as UIConfig from "../../../UI/Config";

/*
 * The component reads AppVersion off the (mocked) module when it renders, so
 * a test sets the server's version by writing it there. A getter in the mock
 * would not do: jest copies the factory's properties as plain values.
 */
function setServerVersion(version: string): void {
  (UIConfig as unknown as { AppVersion: string }).AppVersion = version;
}

import AgentVersion from "../../../../App/FeatureSet/Dashboard/src/Components/AgentVersion/AgentVersion";
import { getConfiguredOneUptimeUrl } from "../../../../App/FeatureSet/Dashboard/src/Components/SetupGuide/ConfiguredOneUptimeUrl";
import {
  AGENT_UPGRADE_WRAPPED_COMMAND_MAX_LINES,
  isAgentUpgradeCommandWrapped,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AgentVersion/AgentUpgradeModal";
import {
  AgentKind,
  CEPH_AGENT_VERSION,
  DATABASE_AGENT_VERSION,
  DOCKER_SWARM_AGENT_VERSION,
  PROXMOX_AGENT_VERSION,
  STORAGE_ARRAY_AGENT_VERSION,
  VMWARE_AGENT_VERSION,
  XCP_NG_AGENT_VERSION,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AgentVersion/AgentKind";
import {
  getKubernetesAgentChartUpgradeCommand,
  getKubernetesAgentChartUpgradeFallbackCommand,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/Utils/DocumentationMarkdown";
import { getDockerAgentUpgradeCommand } from "../../../../App/FeatureSet/Dashboard/src/Pages/Docker/Utils/DocumentationMarkdown";
import { getPodmanAgentUpgradeCommand } from "../../../../App/FeatureSet/Dashboard/src/Pages/Podman/Utils/DocumentationMarkdown";
import {
  DOCKER_SWARM_AGENT_COMPOSE_UPGRADE_COMMAND,
  getDockerSwarmAgentInstallScriptCommand,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/DockerSwarm/Utils/DocumentationMarkdown";
import {
  DATABASE_AGENT_RECREATE_COMMAND,
  getDatabaseAgentDownloadCommand,
  getDatabaseAgentUpgradeCommand,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Database/Utils/DocumentationMarkdown";
import { getRunnerUpgradeCommand } from "../../../../App/FeatureSet/Dashboard/src/Components/Runner/RunnerImage";
import {
  PROXMOX_AGENT_RECREATE_COMMAND,
  getProxmoxAgentDownloadCommand,
  getProxmoxAgentUpgradeCommand,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Proxmox/Utils/DocumentationMarkdown";
import {
  CEPH_AGENT_RECREATE_COMMAND,
  getCephAgentDownloadCommand,
  getCephAgentUpgradeCommand,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Ceph/Utils/DocumentationMarkdown";
import {
  VMWARE_AGENT_RECREATE_COMMAND,
  getVMwareAgentDownloadCommand,
  getVMwareAgentUpgradeCommand,
  getVMwareNativeUpgradeCommand,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/VMware/Utils/DocumentationMarkdown";
import { getHostCollectorUpgradeCommand } from "../../../../App/FeatureSet/Dashboard/src/Pages/Host/Utils/DocumentationMarkdown";
import {
  STORAGE_ARRAY_AGENT_RECREATE_COMMAND,
  getStorageArrayAgentDownloadCommand,
  getStorageArrayAgentUpgradeCommand,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/StorageArray/Utils/DocumentationMarkdown";
import {
  XCP_NG_AGENT_RECREATE_COMMAND,
  getXcpNgAgentDownloadCommand,
  getXcpNgAgentUpgradeCommand,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/XcpNg/Utils/DocumentationMarkdown";
import Route from "../../../Types/API/Route";

/*
 * The OneUptime the dialog's commands download from: this Dashboard's own
 * (HOST and HTTP_PROTOCOL), as every setup guide's commands are.
 */
const READER_URL: string = getConfiguredOneUptimeUrl();

const SETUP_GUIDE: Route = new Route("/dashboard/p1/docker/h1/documentation");

const OUTDATED_NAME: string =
  "Agent 14.0.10 is outdated. A newer agent is available: 14.0.14. Show how to upgrade.";

beforeEach(() => {
  setServerVersion("14.0.14");
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
});

// The code a dialog shows, one block per command, as the reader copies it.
function codeBlocksIn(element: HTMLElement): Array<string> {
  return Array.from(element.querySelectorAll("pre code")).map(
    (code: Element): string => {
      return (code.textContent || "").trim();
    },
  );
}

async function openDialog(name: string | RegExp): Promise<HTMLElement> {
  fireEvent.click(screen.getByRole("button", { name }));
  return screen.findByRole("dialog");
}

describe("an up-to-date or unknown version looks exactly as before", () => {
  test("the server's own version is a bare text node: no button, no sign", () => {
    const { container }: RenderResult = render(
      <AgentVersion kind={AgentKind.KubernetesAgent} version="14.0.14" />,
    );

    expect(container.innerHTML).toBe("14.0.14");
    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });

  test("a newer agent than the server is not outdated", () => {
    const { container }: RenderResult = render(
      <AgentVersion kind={AgentKind.DockerAgent} version="14.0.20" />,
    );
    expect(container.innerHTML).toBe("14.0.20");
  });

  test("a server that does not know its own version shows every version plainly", () => {
    setServerVersion("");
    const { container }: RenderResult = render(
      <AgentVersion kind={AgentKind.KubernetesAgent} version="14.0.10" />,
    );
    expect(container.innerHTML).toBe("14.0.10");
  });

  test("a server on a release candidate shows every version plainly", () => {
    setServerVersion("14.1.0-rc.1");
    const { container }: RenderResult = render(
      <AgentVersion kind={AgentKind.KubernetesAgent} version="14.0.10" />,
    );
    expect(container.innerHTML).toBe("14.0.10");
  });

  test("an unparsable version is shown as it is, never called outdated", () => {
    const { container }: RenderResult = render(
      <AgentVersion kind={AgentKind.DockerAgent} version="dev-build" />,
    );
    expect(container.innerHTML).toBe("dev-build");
  });

  test("the Runner's 1.0.0 placeholder is not called outdated", () => {
    const { container }: RenderResult = render(
      <AgentVersion kind={AgentKind.Runner} version="1.0.0" />,
    );
    expect(container.innerHTML).toBe("1.0.0");
  });

  test.each([
    [AgentKind.IoTExporter],
    [AgentKind.ServerlessSdk],
    [AgentKind.RumSdk],
    [AgentKind.EsperAgent],
  ])(
    "%s: an agent OneUptime does not release never shows a sign, however old",
    (kind: AgentKind) => {
      const { container }: RenderResult = render(
        <AgentVersion kind={kind} version="0.1.0" />,
      );
      expect(container.innerHTML).toBe("0.1.0");
    },
  );

  test("surrounding whitespace is trimmed", () => {
    const { container }: RenderResult = render(
      <AgentVersion kind={AgentKind.KubernetesAgent} version=" 14.0.14 " />,
    );
    expect(container.innerHTML).toBe("14.0.14");
  });
});

describe("no version", () => {
  test("draws the details card's placeholder", () => {
    render(
      <AgentVersion
        kind={AgentKind.KubernetesAgent}
        version={undefined}
        placeholder="Not reported"
      />,
    );
    expect(screen.getByTestId("placeholder-text")).toHaveTextContent(
      "Not reported",
    );
  });

  test.each([[undefined], [null], [""], ["   "]])(
    "draws nothing without a placeholder (%p)",
    (version: string | null | undefined) => {
      const { container }: RenderResult = render(
        <AgentVersion kind={AgentKind.KubernetesAgent} version={version} />,
      );
      expect(container.innerHTML).toBe("");
    },
  );
});

describe("an outdated version gets a sign that opens how to upgrade", () => {
  test("the version and the sign are one button that says what it does", () => {
    render(<AgentVersion kind={AgentKind.KubernetesAgent} version="14.0.10" />);

    const trigger: HTMLElement = screen.getByRole("button", {
      name: OUTDATED_NAME,
    });
    expect(trigger).toHaveAttribute("type", "button");
    expect(trigger).toHaveAttribute("aria-haspopup", "dialog");
    expect(trigger).toHaveAttribute("data-agent-kind", "kubernetes-agent");
    expect(trigger).toHaveTextContent("14.0.10");
    // The sign: the warning icon beside the version.
    expect(trigger.querySelector("svg")).not.toBeNull();
    // The version keeps the font of what it sits in (a monospace row).
    expect(trigger.className).toContain("[font-family:inherit]");
  });

  test("hovering says a newer agent is available, and which", async () => {
    jest.useFakeTimers();
    render(<AgentVersion kind={AgentKind.KubernetesAgent} version="14.0.10" />);

    expect(
      screen.queryByText("A newer agent is available: 14.0.14"),
    ).not.toBeInTheDocument();

    fireEvent.mouseEnter(screen.getByRole("button", { name: OUTDATED_NAME }));
    await act(async () => {
      jest.advanceTimersByTime(200);
    });

    expect(
      screen.getByText("A newer agent is available: 14.0.14"),
    ).toBeInTheDocument();
  });

  test("keyboard focus says it too", async () => {
    jest.useFakeTimers();
    render(<AgentVersion kind={AgentKind.KubernetesAgent} version="14.0.10" />);

    act(() => {
      screen.getByRole("button", { name: OUTDATED_NAME }).focus();
    });
    await act(async () => {
      jest.advanceTimersByTime(200);
    });

    expect(
      screen.getByText("A newer agent is available: 14.0.14"),
    ).toBeInTheDocument();
  });

  test("nothing is a control inside another control", () => {
    render(<AgentVersion kind={AgentKind.KubernetesAgent} version="14.0.10" />);
    expect(findNestedControls(document.body)).toEqual([]);
  });

  test("the dialog opens only when asked for", () => {
    render(<AgentVersion kind={AgentKind.KubernetesAgent} version="14.0.10" />);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });
});

describe("the upgrade dialog", () => {
  test("Kubernetes: names the agent and both versions, and shows the chart upgrade to copy", async () => {
    render(<AgentVersion kind={AgentKind.KubernetesAgent} version="14.0.10" />);

    const dialog: HTMLElement = await openDialog(OUTDATED_NAME);

    expect(
      within(dialog).getByRole("heading", {
        name: "Upgrade the OneUptime Kubernetes Agent",
      }),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByText(
        "This agent runs version 14.0.10. Version 14.0.14 is available.",
      ),
    ).toBeInTheDocument();
    expect(within(dialog).getByText("Upgrade the Helm release")).toBeVisible();
    /*
     * A tab per Helm: --reset-then-reuse-values needs 3.14, and an older
     * Helm upgrades with the release's own values instead. Neither is a
     * --reuse-values upgrade, which keeps the old chart's defaults.
     */
    expect(
      within(dialog)
        .getAllByRole("tab")
        .map((tab: HTMLElement): string => {
          return tab.textContent || "";
        }),
    ).toEqual(["Helm 3.14 or later", "Helm 3.13 or earlier"]);
    // The chart release this OneUptime runs (#13276).
    expect(codeBlocksIn(dialog)).toEqual([
      getKubernetesAgentChartUpgradeCommand("14.0.14"),
    ]);
    expect(
      within(dialog).getByRole("button", { name: "Copy to clipboard" }),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByTestId("agent-upgrade-method-note"),
    ).toHaveTextContent(
      "Not --reuse-values: it also keeps the old chart's defaults, so the new chart's defaults (a newer eBPF image among them) never apply.",
    );

    fireEvent.click(
      within(dialog).getByRole("tab", { name: "Helm 3.13 or earlier" }),
    );
    expect(codeBlocksIn(dialog)).toEqual([
      getKubernetesAgentChartUpgradeFallbackCommand("14.0.14"),
    ]);
    expect(codeBlocksIn(dialog).join("\n")).not.toMatch(
      /(^|\s)--reuse-values(\s|$)/,
    );
    expect(
      within(dialog).getByText(
        "The new version shows here a few minutes after the upgrade.",
      ),
    ).toBeInTheDocument();
  });

  test("Close closes it and gives the focus back to the version", async () => {
    render(<AgentVersion kind={AgentKind.KubernetesAgent} version="14.0.10" />);

    const trigger: HTMLElement = screen.getByRole("button", {
      name: OUTDATED_NAME,
    });
    trigger.focus();
    const dialog: HTMLElement = await openDialog(OUTDATED_NAME);

    // Nothing to fill in, so the footer's one button is Close.
    const close: HTMLElement = within(dialog).getByTestId(
      "modal-footer-close-button",
    );
    expect(close).toHaveTextContent("Close");
    expect(
      within(dialog).queryByTestId("modal-footer-submit-button"),
    ).not.toBeInTheDocument();
    fireEvent.click(close);

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();
  });

  test("Escape closes it", async () => {
    render(<AgentVersion kind={AgentKind.KubernetesAgent} version="14.0.10" />);
    await openDialog(OUTDATED_NAME);

    fireEvent.keyDown(document, { key: "Escape" });

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  test("it can be opened again after closing", async () => {
    render(<AgentVersion kind={AgentKind.KubernetesAgent} version="14.0.10" />);
    let dialog: HTMLElement = await openDialog(OUTDATED_NAME);
    fireEvent.click(within(dialog).getByTestId("close-button"));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    dialog = await openDialog(OUTDATED_NAME);
    expect(dialog).toBeInTheDocument();
  });

  test("its content has no control inside another control", async () => {
    render(
      <AgentVersion
        kind={AgentKind.DockerAgent}
        version="14.0.10"
        setupGuideRoute={SETUP_GUIDE}
      />,
    );
    await openDialog(OUTDATED_NAME);
    expect(findNestedControls(document.body)).toEqual([]);
  });

  test("Docker: a tab per install method, the CLI first with the guide for the run command", async () => {
    render(
      <AgentVersion
        kind={AgentKind.DockerAgent}
        version="14.0.10"
        setupGuideRoute={SETUP_GUIDE}
      />,
    );
    const dialog: HTMLElement = await openDialog(OUTDATED_NAME);

    expect(
      within(dialog).getByRole("heading", {
        name: "Upgrade the OneUptime Docker Agent",
      }),
    ).toBeInTheDocument();

    const tabs: Array<HTMLElement> = within(dialog).getAllByRole("tab");
    expect(
      tabs.map((tab: HTMLElement): string => {
        return tab.textContent || "";
      }),
    ).toEqual(["Docker CLI", "Docker Compose"]);
    expect(tabs[0]).toHaveAttribute("aria-selected", "true");

    // The AI agent beside it moves to the release this OneUptime runs (#13276).
    expect(codeBlocksIn(dialog)).toEqual([
      getDockerAgentUpgradeCommand("docker-cli", "14.0.14"),
    ]);
    expect(codeBlocksIn(dialog)[0]).toContain(
      "docker pull oneuptime/resource-ai-agent:14.0.14\n",
    );
    expect(within(dialog).getByText("Start the agent again")).toBeVisible();
    const guideLink: HTMLElement = within(dialog).getByRole("link", {
      name: "Open the setup guide",
    });
    expect(guideLink).toHaveAttribute("href", SETUP_GUIDE.toString());

    fireEvent.click(tabs[1]!);

    expect(codeBlocksIn(dialog)).toEqual([
      getDockerAgentUpgradeCommand("docker-compose", "14.0.14"),
    ]);
    expect(
      within(dialog).queryByRole("link", { name: "Open the setup guide" }),
    ).not.toBeInTheDocument();
  });

  test("Docker without a setup guide route still says where the run command is, with no dead link", async () => {
    render(<AgentVersion kind={AgentKind.DockerAgent} version="14.0.10" />);
    const dialog: HTMLElement = await openDialog(OUTDATED_NAME);

    expect(
      within(dialog).getByText(
        "Run the command from the setup guide again. It is filled in with this host's name and the ingestion key you pick there.",
      ),
    ).toBeVisible();
    expect(within(dialog).queryByRole("link")).not.toBeInTheDocument();
  });

  test("Podman: the Podman commands, in Podman's tabs", async () => {
    render(
      <AgentVersion
        kind={AgentKind.PodmanAgent}
        version="14.0.10"
        setupGuideRoute={SETUP_GUIDE}
      />,
    );
    const dialog: HTMLElement = await openDialog(OUTDATED_NAME);

    expect(
      within(dialog).getByRole("heading", {
        name: "Upgrade the OneUptime Podman Agent",
      }),
    ).toBeInTheDocument();
    expect(
      within(dialog)
        .getAllByRole("tab")
        .map((tab: HTMLElement): string => {
          return tab.textContent || "";
        }),
    ).toEqual(["Podman CLI", "Podman Compose"]);
    expect(codeBlocksIn(dialog)).toEqual([
      getPodmanAgentUpgradeCommand("podman-cli", "14.0.14"),
    ]);

    fireEvent.click(
      within(dialog).getByRole("tab", { name: "Podman Compose" }),
    );
    expect(codeBlocksIn(dialog)).toEqual([
      getPodmanAgentUpgradeCommand("podman-compose", "14.0.14"),
    ]);
  });

  /*
   * The Swarm agent reports its files' version (DOCKER_SWARM_AGENT_VERSION):
   * the collector it pins, raised when its files change without the
   * collector (follow-up of #5076).
   */
  test("Docker Swarm: behind the files this release ships, whatever the server knows of itself", async () => {
    setServerVersion("");
    render(
      <AgentVersion kind={AgentKind.DockerSwarmAgent} version="0.154.0" />,
    );
    const dialog: HTMLElement = await openDialog(
      `Agent 0.154.0 is outdated. A newer agent is available: ${DOCKER_SWARM_AGENT_VERSION}. Show how to upgrade.`,
    );

    expect(
      within(dialog).getByRole("heading", {
        name: "Upgrade the OneUptime Docker Swarm Agent",
      }),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByText(
        `This agent runs version 0.154.0. Version ${DOCKER_SWARM_AGENT_VERSION} is available.`,
      ),
    ).toBeInTheDocument();
    expect(codeBlocksIn(dialog)).toEqual([
      getDockerSwarmAgentInstallScriptCommand(READER_URL),
    ]);

    fireEvent.click(
      within(dialog).getByRole("tab", { name: "Docker Compose" }),
    );
    const compose: Array<string> = codeBlocksIn(dialog);
    expect(compose).toHaveLength(2);
    expect(compose[1]).toBe(DOCKER_SWARM_AGENT_COMPOSE_UPGRADE_COMMAND);
  });

  test("Database: the install script with a note for another folder, the engine's Compose files, and the Deployment in Kubernetes", async () => {
    const route: Route = new Route("/dashboard/p1/databases/d1/documentation");
    render(
      <AgentVersion
        kind={AgentKind.DatabaseAgent}
        version="0.154.0"
        setupGuideRoute={route}
        upgradeGuideContext={{
          databaseEngine: "postgresql",
          databaseRunsInKubernetes: true,
        }}
      />,
    );
    // Its files' version, raised past the collector's when they change on it.
    const dialog: HTMLElement = await openDialog(
      `Agent 0.154.0 is outdated. A newer agent is available: ${DATABASE_AGENT_VERSION}. Show how to upgrade.`,
    );

    expect(
      within(dialog).getByRole("heading", {
        name: "Upgrade the OneUptime Database Agent",
      }),
    ).toBeInTheDocument();
    expect(
      within(dialog)
        .getAllByRole("tab")
        .map((tab: HTMLElement): string => {
          return tab.textContent || "";
        }),
    ).toEqual(["Install script", "Docker Compose", "Kubernetes"]);

    expect(codeBlocksIn(dialog)).toEqual([
      getDatabaseAgentUpgradeCommand(READER_URL),
    ]);
    expect(
      within(dialog).getByTestId("agent-upgrade-method-note"),
    ).toHaveTextContent(
      "Installed it outside /opt/oneuptime-database-agent? Run the script with INSTALL_DIR set to that folder: INSTALL_DIR=<folder> bash install.sh.",
    );

    fireEvent.click(
      within(dialog).getByRole("tab", { name: "Docker Compose" }),
    );
    expect(codeBlocksIn(dialog)).toEqual([
      getDatabaseAgentDownloadCommand(READER_URL, "postgresql"),
      DATABASE_AGENT_RECREATE_COMMAND,
    ]);

    fireEvent.click(within(dialog).getByRole("tab", { name: "Kubernetes" }));
    expect(codeBlocksIn(dialog)).toEqual([]);
    expect(
      within(dialog).getByRole("link", { name: "Open the setup guide" }),
    ).toHaveAttribute("href", route.toString());
  });

  test("Runner: called a Runner throughout, with its image's commands", async () => {
    jest.useFakeTimers();
    render(<AgentVersion kind={AgentKind.Runner} version="14.0.10" />);

    const name: string =
      "Runner 14.0.10 is outdated. A newer Runner is available: 14.0.14. Show how to upgrade.";
    fireEvent.mouseEnter(screen.getByRole("button", { name }));
    await act(async () => {
      jest.advanceTimersByTime(200);
    });
    expect(
      screen.getByText("A newer Runner is available: 14.0.14"),
    ).toBeInTheDocument();
    jest.useRealTimers();

    const dialog: HTMLElement = await openDialog(name);
    expect(
      within(dialog).getByRole("heading", { name: "Upgrade the Runner" }),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByText(
        "This Runner runs version 14.0.10. Version 14.0.14 is available.",
      ),
    ).toBeInTheDocument();
    // The image of the release this OneUptime runs (#13062).
    expect(codeBlocksIn(dialog)).toEqual([getRunnerUpgradeCommand("14.0.14")]);
    expect(
      within(dialog).getByText(
        "Run the docker run command under Setup Instructions on this page. It starts the Runner on the new image with the same ID and key.",
      ),
    ).toBeVisible();
  });
});

describe("which upgrade commands wrap", () => {
  test("a command of up to five lines does; a longer script does not", () => {
    expect(AGENT_UPGRADE_WRAPPED_COMMAND_MAX_LINES).toBe(5);
    expect(isAgentUpgradeCommandWrapped("bash install.sh")).toBe(true);
    expect(isAgentUpgradeCommandWrapped("a\nb\nc\nd\ne")).toBe(true);
    expect(isAgentUpgradeCommandWrapped("a\nb\nc\nd\ne\nf")).toBe(false);
    for (const command of [
      getProxmoxAgentUpgradeCommand(READER_URL),
      getProxmoxAgentDownloadCommand(READER_URL),
      getDatabaseAgentUpgradeCommand(READER_URL),
    ]) {
      expect(isAgentUpgradeCommandWrapped(command)).toBe(true);
    }
    /*
     * The Storage Array agent's Compose download is a line per file the
     * agent runs, whichever array it reads: a longer script, kept as
     * written like the VMware agent's install without Docker.
     */
    for (const command of [
      getVMwareNativeUpgradeCommand(READER_URL),
      getStorageArrayAgentDownloadCommand(READER_URL),
    ]) {
      expect(isAgentUpgradeCommandWrapped(command)).toBe(false);
    }
  });
});

describe("the hero chip", () => {
  const OLD_CHIP_CLASS: string =
    "inline-flex items-center gap-1.5 rounded-md border border-gray-200 bg-gray-50 px-2 py-1 text-xs text-gray-700";

  test("up to date, it is the same gray chip the heroes always drew", () => {
    render(
      <AgentVersion
        kind={AgentKind.DockerSwarmAgent}
        version={DOCKER_SWARM_AGENT_VERSION}
        variant="chip"
      />,
    );

    const chip: HTMLElement = screen.getByTestId("agent-version-chip");
    expect(chip.tagName).toBe("SPAN");
    expect(chip.className).toBe(OLD_CHIP_CLASS);
    expect(
      within(chip).getByText(`Agent ${DOCKER_SWARM_AGENT_VERSION}`),
    ).toHaveClass("font-medium");
    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });

  test("an agent OneUptime does not release keeps the gray chip", () => {
    render(
      <AgentVersion
        kind={AgentKind.IoTExporter}
        version="0.1.0"
        variant="chip"
      />,
    );
    expect(screen.getByTestId("agent-version-chip").className).toBe(
      OLD_CHIP_CLASS,
    );
  });

  test("outdated, the chip turns amber with the sign and opens the dialog", async () => {
    render(
      <AgentVersion
        kind={AgentKind.DockerSwarmAgent}
        version="0.154.0"
        variant="chip"
      />,
    );

    const chip: HTMLElement = screen.getByRole("button", {
      name: `Agent 0.154.0 is outdated. A newer agent is available: ${DOCKER_SWARM_AGENT_VERSION}. Show how to upgrade.`,
    });
    expect(chip).toHaveTextContent("Agent 0.154.0");
    expect(chip.className).toContain("border-amber-200");
    expect(chip.className).toContain("bg-amber-50");
    expect(chip.querySelectorAll("svg")).toHaveLength(2);

    fireEvent.click(chip);
    expect(await screen.findByRole("dialog")).toBeInTheDocument();
  });

  test.each([[undefined], [""]])(
    "with no version there is no chip at all (%p), placeholder or not",
    (version: string | undefined) => {
      const { container }: RenderResult = render(
        <AgentVersion
          kind={AgentKind.ProxmoxAgent}
          version={version}
          variant="chip"
          placeholder="Not reported"
        />,
      );
      expect(container.innerHTML).toBe("");
    },
  );
});

/*
 * Hosts, Proxmox, Ceph, VMware, storage arrays and XCP-ng pools: their agents now report
 * the release their files pin, so an older one gets the sign, compared with
 * the pin whatever the server's own version is, and the dialog shows that
 * agent's own upgrade, taken from its setup guide. The pin is the collector's
 * release for hosts. The agents' files changed on the same collector
 * (Proxmox's #5428; NetApp ONTAP, Dell PowerStore and Dell PowerScale,
 * #11189, #11227, #11233; the memory limits of Proxmox's, Ceph's, VMware's,
 * the Storage Array agent's and XCP-ng's, #12456), so they report a
 * release of their own, as the Docker Swarm agent's do - AgentFilesVersion
 * tells an agent on the older files to upgrade.
 */
describe("the agents that report the collector they pin", () => {
  // The collector every agent runs since #14681 (0.166.0 since #10655).
  const COLLECTOR_RELEASE: string = "0.167.0";

  function outdatedName(pin: string): string {
    return `Agent 0.154.0 is outdated. A newer agent is available: ${pin}. Show how to upgrade.`;
  }

  const OUTDATED_COLLECTOR: string = outdatedName(COLLECTOR_RELEASE);

  const PINS: Array<[AgentKind, string]> = [
    [AgentKind.HostCollector, COLLECTOR_RELEASE],
    [AgentKind.ProxmoxAgent, PROXMOX_AGENT_VERSION],
    [AgentKind.CephAgent, CEPH_AGENT_VERSION],
    [AgentKind.VMwareAgent, VMWARE_AGENT_VERSION],
    [AgentKind.StorageArrayAgent, STORAGE_ARRAY_AGENT_VERSION],
    [AgentKind.XcpNgAgent, XCP_NG_AGENT_VERSION],
  ];

  test.each(PINS)(
    "%s: an older collector shows the sign, compared with the pin even when the server knows no version",
    (kind: AgentKind, pin: string) => {
      setServerVersion("");
      render(<AgentVersion kind={kind} version="0.154.0" />);

      const trigger: HTMLElement = screen.getByRole("button", {
        name: outdatedName(pin),
      });
      expect(trigger).toHaveAttribute("data-agent-kind", kind);
      expect(trigger).toHaveTextContent("0.154.0");
    },
  );

  test.each(PINS)(
    "%s: the pinned release, or a newer one, is drawn exactly as before",
    (kind: AgentKind, pin: string) => {
      for (const version of [pin, "0.167.0"]) {
        const { container }: RenderResult = render(
          <AgentVersion kind={kind} version={version} />,
        );
        expect(container.innerHTML).toBe(version);
        cleanup();
      }
    },
  );

  test.each([
    [AgentKind.HostCollector],
    [AgentKind.ProxmoxAgent],
    [AgentKind.CephAgent],
    [AgentKind.VMwareAgent],
    [AgentKind.StorageArrayAgent],
    [AgentKind.XcpNgAgent],
  ])(
    "%s: an install from before the pin reports nothing, which reads Not reported, never outdated",
    (kind: AgentKind) => {
      render(
        <AgentVersion
          kind={kind}
          version={undefined}
          placeholder="Not reported"
        />,
      );
      expect(screen.getByTestId("placeholder-text")).toHaveTextContent(
        "Not reported",
      );
      expect(screen.queryByRole("button")).not.toBeInTheDocument();
    },
  );

  /*
   * Their install scripts reuse the .env they find (nothing is asked
   * again), so running one again is the upgrade: one command, nothing to
   * fill in. A Docker Compose install takes both files and a recreate.
   */
  test.each([
    [
      AgentKind.ProxmoxAgent,
      PROXMOX_AGENT_VERSION,
      "Upgrade the OneUptime Proxmox Agent",
      getProxmoxAgentUpgradeCommand(READER_URL),
      getProxmoxAgentDownloadCommand(READER_URL),
      PROXMOX_AGENT_RECREATE_COMMAND,
    ],
    [
      AgentKind.CephAgent,
      CEPH_AGENT_VERSION,
      "Upgrade the OneUptime Ceph Agent",
      getCephAgentUpgradeCommand(READER_URL),
      getCephAgentDownloadCommand(READER_URL),
      CEPH_AGENT_RECREATE_COMMAND,
    ],
    [
      AgentKind.XcpNgAgent,
      XCP_NG_AGENT_VERSION,
      "Upgrade the OneUptime XCP-ng Agent",
      getXcpNgAgentUpgradeCommand(READER_URL),
      getXcpNgAgentDownloadCommand(READER_URL),
      XCP_NG_AGENT_RECREATE_COMMAND,
    ],
  ])(
    "%s: the install script again, which keeps the .env, or the files and a recreate",
    async (
      kind: AgentKind,
      pin: string,
      title: string,
      upgrade: string,
      download: string,
      recreate: string,
    ) => {
      render(<AgentVersion kind={kind} version="0.154.0" />);
      const dialog: HTMLElement = await openDialog(outdatedName(pin));

      expect(
        within(dialog).getByRole("heading", { name: title }),
      ).toBeInTheDocument();
      expect(
        within(dialog).getByText(
          `This agent runs version 0.154.0. Version ${pin} is available.`,
        ),
      ).toBeInTheDocument();
      expect(
        within(dialog)
          .getAllByRole("tab")
          .map((tab: HTMLElement): string => {
            return tab.textContent || "";
          }),
      ).toEqual(["Install script", "Docker Compose"]);

      expect(codeBlocksIn(dialog)).toEqual([upgrade]);
      expect(
        within(dialog).getByText("Run the install script again"),
      ).toBeVisible();
      expect(
        within(dialog).getByText(
          "Run it on the machine the agent runs on. It reuses your .env without asking anything again, downloads the latest files and recreates the agent.",
        ),
      ).toBeVisible();
      expect(
        within(dialog).getAllByRole("button", { name: "Copy to clipboard" }),
      ).toHaveLength(1);
      // Nothing to fill in from a guide, and no folder note.
      expect(within(dialog).queryByRole("link")).not.toBeInTheDocument();
      expect(
        within(dialog).queryByTestId("agent-upgrade-method-note"),
      ).not.toBeInTheDocument();

      fireEvent.click(
        within(dialog).getByRole("tab", { name: "Docker Compose" }),
      );
      expect(codeBlocksIn(dialog)).toEqual([download, recreate]);
      expect(
        within(dialog).getByText("Download the latest files"),
      ).toBeVisible();
      expect(
        within(dialog).getByText(
          "Pull the latest images and recreate the agent",
        ),
      ).toBeVisible();
      expect(findNestedControls(document.body)).toEqual([]);
    },
  );

  test("VMware: the hero chip turns amber and opens the install script again, the files, or the release without Docker", async () => {
    render(
      <AgentVersion
        kind={AgentKind.VMwareAgent}
        version="0.154.0"
        variant="chip"
      />,
    );

    const chip: HTMLElement = screen.getByRole("button", {
      name: outdatedName(VMWARE_AGENT_VERSION),
    });
    expect(chip).toHaveTextContent("Agent 0.154.0");
    expect(chip.className).toContain("bg-amber-50");

    fireEvent.click(chip);
    const dialog: HTMLElement = await screen.findByRole("dialog");
    expect(
      within(dialog).getByRole("heading", {
        name: "Upgrade the OneUptime VMware Agent",
      }),
    ).toBeInTheDocument();
    expect(codeBlocksIn(dialog)).toEqual([
      getVMwareAgentUpgradeCommand(READER_URL),
    ]);
    expect(
      within(dialog).getByText("Run the install script again"),
    ).toBeVisible();

    fireEvent.click(
      within(dialog).getByRole("tab", { name: "Docker Compose" }),
    );
    expect(codeBlocksIn(dialog)).toEqual([
      getVMwareAgentDownloadCommand(READER_URL),
      VMWARE_AGENT_RECREATE_COMMAND,
    ]);

    expect(
      within(dialog)
        .getAllByRole("tab")
        .map((tab: HTMLElement): string => {
          return tab.textContent || "";
        }),
    ).toEqual(["Install script", "Docker Compose", "Without Docker"]);
    fireEvent.click(
      within(dialog).getByRole("tab", { name: "Without Docker" }),
    );
    expect(codeBlocksIn(dialog)).toEqual([
      getVMwareNativeUpgradeCommand(READER_URL),
    ]);
    expect(within(dialog).getByText("Install the new release")).toBeVisible();
    // Nothing in it needs the setup guide: no key, no folder.
    expect(within(dialog).queryByRole("link")).not.toBeInTheDocument();
    expect(findNestedControls(document.body)).toEqual([]);
  });

  /*
   * A command of a few lines is read whole before it runs - the address it
   * downloads from included - so it wraps in the dialog instead of
   * scrolling sideways under the copy button, on a phone too. The longer
   * script without Docker keeps its lines as written.
   */
  test("VMware: a command of a few lines wraps; the longer script without Docker keeps its lines", async () => {
    render(
      <AgentVersion
        kind={AgentKind.VMwareAgent}
        version="0.154.0"
        variant="chip"
      />,
    );

    fireEvent.click(
      screen.getByRole("button", { name: outdatedName(VMWARE_AGENT_VERSION) }),
    );
    const dialog: HTMLElement = await screen.findByRole("dialog");
    const codeClasses: () => Array<string> = (): Array<string> => {
      return Array.from(dialog.querySelectorAll("pre code")).map(
        (code: Element): string => {
          return code.getAttribute("class") || "";
        },
      );
    };

    expect(codeClasses()).toHaveLength(1);
    for (const className of codeClasses()) {
      expect(className).toContain("whitespace-pre-wrap");
    }

    /*
     * Line by line, the rest of a line that wraps indented under it, so it
     * never reads as a command of its own ("install.sh" on a line alone).
     */
    const lineIndents: () => Array<string> = (): Array<string> => {
      return Array.from(dialog.querySelectorAll("pre code > span.block")).map(
        (line: Element): string => {
          return (line as HTMLElement).style.textIndent;
        },
      );
    };
    expect(lineIndents()).toEqual(["-2ch", "-2ch"]);

    fireEvent.click(
      within(dialog).getByRole("tab", { name: "Docker Compose" }),
    );
    expect(codeClasses()).toHaveLength(2);
    for (const className of codeClasses()) {
      expect(className).toContain("whitespace-pre-wrap");
    }

    fireEvent.click(
      within(dialog).getByRole("tab", { name: "Without Docker" }),
    );
    expect(
      getVMwareNativeUpgradeCommand(READER_URL).split("\n").length,
    ).toBeGreaterThan(AGENT_UPGRADE_WRAPPED_COMMAND_MAX_LINES);
    expect(codeClasses()).toHaveLength(1);
    for (const className of codeClasses()) {
      expect(className).not.toContain("whitespace-pre-wrap");
    }
    expect(lineIndents()).toEqual([]);
  });

  test("Storage Array: the install script again with a note for another array's folder, or every file again", async () => {
    render(
      <AgentVersion kind={AgentKind.StorageArrayAgent} version="0.154.0" />,
    );
    const dialog: HTMLElement = await openDialog(
      outdatedName(STORAGE_ARRAY_AGENT_VERSION),
    );

    expect(
      within(dialog).getByRole("heading", {
        name: "Upgrade the OneUptime Storage Array Agent",
      }),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByText(
        `This agent runs version 0.154.0. Version ${STORAGE_ARRAY_AGENT_VERSION} is available.`,
      ),
    ).toBeInTheDocument();
    expect(
      within(dialog)
        .getAllByRole("tab")
        .map((tab: HTMLElement): string => {
          return tab.textContent || "";
        }),
    ).toEqual(["Install script", "Docker Compose"]);

    expect(codeBlocksIn(dialog)).toEqual([
      getStorageArrayAgentUpgradeCommand(READER_URL),
    ]);
    expect(
      within(dialog).getByText("Run the install script again"),
    ).toBeVisible();
    expect(
      within(dialog).getByTestId("agent-upgrade-method-note"),
    ).toHaveTextContent(
      "Installed it outside /opt/oneuptime-storage-array-agent? Run the script with INSTALL_DIR set to that folder: INSTALL_DIR=<folder> bash install.sh.",
    );
    // Nothing to fill in from a guide.
    expect(within(dialog).queryByRole("link")).not.toBeInTheDocument();

    fireEvent.click(
      within(dialog).getByRole("tab", { name: "Docker Compose" }),
    );
    expect(codeBlocksIn(dialog)).toEqual([
      getStorageArrayAgentDownloadCommand(READER_URL),
      STORAGE_ARRAY_AGENT_RECREATE_COMMAND,
    ]);
    expect(within(dialog).getByText("Download the latest files")).toBeVisible();
    expect(
      within(dialog).getByText(
        "Run this in the agent's folder. It keeps your .env; re-apply any change you made to the files it downloads.",
      ),
    ).toBeVisible();
    expect(
      within(dialog).queryByTestId("agent-upgrade-method-note"),
    ).not.toBeInTheDocument();
    expect(findNestedControls(document.body)).toEqual([]);
  });

  test("Host on Linux: a tab per Linux install, the config from the setup guide, then the new release", async () => {
    const route: Route = new Route("/dashboard/p1/hosts/h1/documentation");
    render(
      <AgentVersion
        kind={AgentKind.HostCollector}
        version="0.154.0"
        setupGuideRoute={route}
        upgradeGuideContext={{ hostOsType: "linux" }}
      />,
    );
    const dialog: HTMLElement = await openDialog(OUTDATED_COLLECTOR);

    expect(
      within(dialog).getByRole("heading", {
        name: "Upgrade the OpenTelemetry Collector",
      }),
    ).toBeInTheDocument();
    expect(
      within(dialog)
        .getAllByRole("tab")
        .map((tab: HTMLElement): string => {
          return tab.textContent || "";
        }),
    ).toEqual(["Docker", "Debian / Ubuntu", "RHEL / Fedora", "Linux Tarball"]);

    // Step 1: the config, which only the guide fills in with a key.
    expect(within(dialog).getByText("Save the new config")).toBeVisible();
    expect(
      within(dialog).getByRole("link", { name: "Open the setup guide" }),
    ).toHaveAttribute("href", route.toString());
    // Step 2: the new release, the guide's own command.
    expect(within(dialog).getByText("Install the new release")).toBeVisible();
    expect(codeBlocksIn(dialog)).toEqual([
      getHostCollectorUpgradeCommand("docker"),
    ]);

    fireEvent.click(
      within(dialog).getByRole("tab", { name: "Debian / Ubuntu" }),
    );
    expect(codeBlocksIn(dialog)).toEqual([
      getHostCollectorUpgradeCommand("linux-deb"),
    ]);
    expect(findNestedControls(document.body)).toEqual([]);
  });

  test("Host on Windows: one way, so no tabs, and the PowerShell is shown as it is", async () => {
    render(
      <AgentVersion
        kind={AgentKind.HostCollector}
        version="0.154.0"
        setupGuideRoute={SETUP_GUIDE}
        upgradeGuideContext={{ hostOsType: "windows" }}
      />,
    );
    const dialog: HTMLElement = await openDialog(OUTDATED_COLLECTOR);

    expect(within(dialog).queryByRole("tab")).not.toBeInTheDocument();
    expect(codeBlocksIn(dialog)).toEqual([
      getHostCollectorUpgradeCommand("windows"),
    ]);
    const code: Element | null = dialog.querySelector("pre code");
    expect(code?.className).toContain("language-powershell");
    // Not highlighted as bash: plain text, every character as written.
    expect(code?.querySelector(".hljs-built_in")).toBeNull();
  });

  test("Host on a Mac: the macOS install alone", async () => {
    render(
      <AgentVersion
        kind={AgentKind.HostCollector}
        version="0.154.0"
        upgradeGuideContext={{ hostOsType: "darwin" }}
      />,
    );
    const dialog: HTMLElement = await openDialog(OUTDATED_COLLECTOR);
    expect(within(dialog).queryByRole("tab")).not.toBeInTheDocument();
    expect(codeBlocksIn(dialog)).toEqual([
      getHostCollectorUpgradeCommand("macos"),
    ]);
    // Without the guide's route the step still says where the config is.
    expect(
      within(dialog).getByText(
        "Copy config.yaml from the setup guide again, with the ingestion key you pick there: it reports the new version. Copy across any change you made to yours.",
      ),
    ).toBeVisible();
    expect(within(dialog).queryByRole("link")).not.toBeInTheDocument();
  });

  test("Host with an unknown OS: every install method, Docker first", async () => {
    render(<AgentVersion kind={AgentKind.HostCollector} version="0.154.0" />);
    const dialog: HTMLElement = await openDialog(OUTDATED_COLLECTOR);
    expect(
      within(dialog)
        .getAllByRole("tab")
        .map((tab: HTMLElement): string => {
          return tab.textContent || "";
        }),
    ).toEqual([
      "Docker",
      "Debian / Ubuntu",
      "RHEL / Fedora",
      "Linux Tarball",
      "macOS",
      "Windows",
    ]);
  });
});
