import {
  SETUP_GUIDE_API_KEY_PLACEHOLDER,
  SetupGuideContent,
  SetupGuideOption,
  SetupGuideTopic,
  codeBlock,
  resolveSetupGuideOption,
  shellQuote,
} from "../SetupGuide/SetupGuide";
import {
  getInstallScriptDownloadCommand,
  getInstallScriptRunCommand,
} from "../SetupGuide/AgentInstallCommands";
import { InstallScriptName } from "Common/Types/InstallScripts/InstallScripts";
import { getResourceAiAgentImageTagEnvAssignment } from "Common/Types/AI/ResourceAiAgentImage";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import {
  HOST_COLLECTOR_OPAMP_PATH,
  HOST_COLLECTOR_PINNED_VERSION,
  HostCollectorOsType,
} from "Common/Types/HostCollector/HostCollector";
import {
  HostCollectorLabel,
  getHostCollectorInstallCommand,
  getHostCollectorInstallCommandLanguage,
  getHostCollectorServiceCommands,
  getHostCollectorUninstallCommand,
  trimHostCollectorUrl,
} from "Common/Utils/HostCollector/HostCollectorInstallCommand";

/*
 * Adding a host, the way OneUptime does it by default: one command on the
 * host for Linux, Windows and macOS (OpenTelemetry Collector + OpAMP
 * supervisor, so there is no config.yaml to write), or the OneUptime Android
 * agent APK and managed configuration for Android kiosks, POS terminals and
 * handhelds managed through Esper, Intune, Workspace ONE or SOTI.
 *
 * A Kubernetes cluster's nodes are not added here: the Kubernetes agent
 * monitors them, and the guide says so in one line under the choices
 * (AddHostGuide). The manual way - installing the collector and writing its
 * config.yaml yourself - stays on the Documentation page, one click away.
 *
 * Pure, like every guide (SetupGuide.ts): the AddHostGuide component draws
 * it, and tests read it without rendering anything.
 */

export type HostAddOption = "linux" | "windows" | "darwin" | "android";

export const ANDROID_AGENT_APK_DOWNLOAD_URL: string =
  "https://github.com/OneUptime/oneuptime/releases/latest/download/oneuptime-android-agent.apk";

export const HOST_ADD_OPTIONS: Array<SetupGuideOption<HostAddOption>> = [
  {
    key: "linux",
    label: "Linux",
    description:
      "Ubuntu, Debian, RHEL, Rocky, Amazon Linux and other systemd hosts.",
  },
  {
    key: "windows",
    label: "Windows",
    description: "Windows 10, Windows Server 2019 and later.",
  },
  {
    key: "darwin",
    label: "macOS",
    description: "Apple silicon and Intel Macs.",
  },
  {
    key: "android",
    label: "Android",
    description:
      "Android kiosks, POS terminals and handhelds deployed through a device manager.",
  },
];

export const DEFAULT_HOST_ADD_OPTION: HostAddOption = "linux";

export function resolveHostAddOption(
  option: string | null | undefined,
): HostAddOption {
  return (
    resolveSetupGuideOption(HOST_ADD_OPTIONS, option) || DEFAULT_HOST_ADD_OPTION
  );
}

// The option a host's own system opens the guide on.
export function getHostAddOptionForOsType(
  osType: HostCollectorOsType | null | undefined,
): HostAddOption {
  if (osType === HostCollectorOsType.Windows) {
    return "windows";
  }
  if (osType === HostCollectorOsType.MacOS) {
    return "darwin";
  }
  return "linux";
}

/*
 * The systems the guide offers for a host. One whose system OneUptime
 * already knows - a host's own page, installing again or handing over its
 * collector - gets only that system's command: asking what it runs would
 * offer commands that cannot work there. When handing over an existing
 * host's collector (includeAndroid = false), Android is left out because
 * Android devices do not run an OpenTelemetry Collector.
 */
export function getHostAddOptions(
  osType?: HostCollectorOsType | null | undefined,
  options?: { includeAndroid?: boolean | undefined },
): Array<SetupGuideOption<HostAddOption>> {
  const includeAndroid: boolean = options?.includeAndroid ?? true;

  if (!osType || osType === HostCollectorOsType.Any) {
    return includeAndroid
      ? HOST_ADD_OPTIONS
      : HOST_ADD_OPTIONS.filter(
          (item: SetupGuideOption<HostAddOption>): boolean => {
            return item.key !== "android";
          },
        );
  }

  const option: HostAddOption = getHostAddOptionForOsType(osType);

  return HOST_ADD_OPTIONS.filter(
    (item: SetupGuideOption<HostAddOption>): boolean => {
      return item.key === option;
    },
  );
}

// The system an option is for: which command the guide gives, and which reads its log.
export function getHostAddOptionOsType(
  option: HostAddOption,
): HostCollectorOsType {
  if (option === "windows") {
    return HostCollectorOsType.Windows;
  }
  if (option === "darwin") {
    return HostCollectorOsType.MacOS;
  }
  return HostCollectorOsType.Linux;
}

export interface HostAddGuideOptions {
  oneuptimeUrl: string;
  apiKey: string;
  option: HostAddOption;
  // The host whose page shows the guide: the command reports into it.
  hostIdentifier?: string | undefined;
  labels?: Array<HostCollectorLabel> | undefined;
  /*
   * For a host that already reports through a collector installed by hand:
   * the command stops that one, so the host does not report twice.
   */
  replaceExisting?: boolean | undefined;
  /*
   * Leave out "Install the collector yourself": the page shows the manual
   * guide itself (Hosts > Documentation, a host set up by hand), or the
   * host's collector is OneUptime's already (installing it again).
   */
  hideManualInstallTopic?: boolean | undefined;
  /*
   * Optional (Linux only): also show a step to install the Host AI agent
   * right after the host collector, using the same OneUptime URL and
   * ingestion key.
   */
  includeAiAgent?: boolean | undefined;
  // The release this OneUptime runs (APP_VERSION): pins the Host AI agent image tag (#13276).
  serverVersion?: unknown;
}

// The one command for this guide's system, filled in.
export function getHostAddCommand(options: HostAddGuideOptions): string {
  return getHostCollectorInstallCommand({
    osType: getHostAddOptionOsType(options.option),
    oneuptimeUrl: options.oneuptimeUrl,
    ingestionKey: options.apiKey,
    hostIdentifier: options.hostIdentifier,
    labels: options.labels,
    replaceExisting: options.replaceExisting,
  });
}

export const HOST_ADD_AI_AGENT_STEP_TITLE: string = translationKey(
  "Install the Host AI agent",
);

export const HOST_ADD_AI_AGENT_STEP_DESCRIPTION: string = translationKey(
  "Optional: lets OneUptime AI run read-only diagnostics on this Linux host during incidents (requires Docker).",
);

/*
 * Optional Host AI agent command shown when the user turns on the Host AI
 * agent toggle in Add Host (Linux only): downloads install.sh from this
 * OneUptime and passes ONEUPTIME_URL and ONEUPTIME_INGESTION_KEY directly.
 */
export function getHostAddAiAgentCommand(data: {
  oneuptimeUrl: string;
  apiKey: string;
  serverVersion?: unknown;
}): string {
  const baseUrl: string = trimHostCollectorUrl(data.oneuptimeUrl);
  const download: string = getInstallScriptDownloadCommand(
    baseUrl,
    InstallScriptName.HostAiAgent,
  );
  const imageTagEnv: string | null = getResourceAiAgentImageTagEnvAssignment(
    data.serverVersion,
  );
  const envVars: Array<string> = [
    `ONEUPTIME_URL=${shellQuote(baseUrl)}`,
    `ONEUPTIME_INGESTION_KEY=${shellQuote(data.apiKey)}`,
    'HOST_NAME=""',
  ];

  if (imageTagEnv) {
    envVars.push(imageTagEnv);
  }

  const run: string = `sudo ${getInstallScriptRunCommand(
    envVars,
    "bash install.sh",
  )}`;

  return `${download}\n${run}`;
}

// English translation keys: the guide card shows them in the reader's language.
function getRunStepDescription(options: HostAddGuideOptions): string {
  if (options.replaceExisting) {
    return options.option === "windows"
      ? translationKey(
          "In PowerShell, run as administrator. It also stops the collector installed by hand (otelcol-contrib), so the host does not report twice.",
        )
      : translationKey(
          "As a user who can use sudo. It also stops the collector installed by hand (otelcol-contrib), so the host does not report twice.",
        );
  }
  if (options.option === "windows") {
    return translationKey(
      "In PowerShell, run as administrator. It takes about a minute.",
    );
  }
  return translationKey("As a user who can use sudo. It takes about a minute.");
}

/*
 * Under the command while no key is picked, which holds the placeholder
 * (SETUP_GUIDE_API_KEY_PLACEHOLDER) where the key goes. A translation key,
 * so the placeholder is written out in it.
 */
export const HOST_ADD_PLACEHOLDER_NOTE: string = translationKey(
  "Pick an ingestion key in step 1 to fill in `<YOUR_INGESTION_KEY>`.",
);

function getLabelFlag(option: HostAddOption): string {
  return option === "windows"
    ? "-Label 'env=production','team=payments'"
    : "--label env=production --label team=payments";
}

function getAdvancedTopics(
  options: HostAddGuideOptions,
): Array<SetupGuideTopic> {
  const option: HostAddOption = options.option;
  const isWindows: boolean = option === "windows";
  const osType: HostCollectorOsType = getHostAddOptionOsType(option);

  const whatItInstalls: string = isWindows
    ? `It downloads the OpenTelemetry Collector (\`otelcol-contrib\`) and the OpAMP supervisor (\`opampsupervisor\`) ${HOST_COLLECTOR_PINNED_VERSION} from the OpenTelemetry Collector releases, checks each against its published SHA-256, and runs them as the Windows service \`oneuptime-collector\`, as LocalSystem, so it can read every event log and Windows service. Its files are in \`C:\\Program Files\\OneUptime Collector\` and \`C:\\ProgramData\\OneUptime Collector\`, which only SYSTEM and Administrators can read.`
    : `It downloads the OpenTelemetry Collector (\`otelcol-contrib\`) and the OpAMP supervisor (\`opampsupervisor\`) ${HOST_COLLECTOR_PINNED_VERSION} from the OpenTelemetry Collector releases, checks each against its published SHA-256, and runs them as the service \`oneuptime-collector\`.${
        option === "linux"
          ? " On Linux it runs as the unprivileged user `oneuptime-collector`, in the `systemd-journal` and `adm` groups, so it reads the journal and the logs in `/var/log`. Its files are in `/opt/oneuptime-collector`, `/etc/oneuptime-collector` and `/var/lib/oneuptime-collector`."
          : " On macOS it runs as root, as launchd daemons do. Its files are in `/usr/local/oneuptime-collector`."
      }`;

  return [
    {
      title: "Label the host",
      summary: "Labels pick which Collector Config a host runs.",
      markdown: `Add labels to the command, and the host gets them when it connects:

${codeBlock(isWindows ? "powershell" : "bash", getLabelFlag(option))}

\`env=production\` becomes the label \`env:production\`. A Collector Config can be for hosts with a label, so the same command with different labels gives each group of hosts its own config. You can also label hosts on the Hosts page, or with label rules.`,
    },
    {
      title: "Choose what it collects",
      summary: "OneUptime's default, or a Collector Config of yours.",
      markdown: `The host runs OneUptime's default config for its system: CPU, memory, disks, network and processes, ${
        osType === HostCollectorOsType.Linux
          ? "the journal and systemd units"
          : osType === HostCollectorOsType.Windows
            ? "the System, Application and Security event logs and Windows services"
            : "and the system's log files"
      }. To collect something else on some or all hosts, create a Collector Config under **Hosts → Collector Configs**: OneUptime sends it to every host it applies to, and each host shows which config and version it runs. A config that does not start on a host is rolled back there to the last one that worked.`,
    },
    {
      title: "What the command installs",
      summary: "The OpenTelemetry Collector and the OpAMP supervisor.",
      markdown: `${whatItInstalls}

The supervisor asks OneUptime for the host's config every 2 minutes, with the ingestion key, and runs the collector with it. Nothing else on the host changes. Run the command again to change labels or move to a newer release.`,
    },
    {
      title: "No direct internet access",
      summary: "A proxy, or your own copy of the releases.",
      markdown: `Add ${
        isWindows
          ? "`-Proxy 'http://proxy:3128'`"
          : "`--proxy http://proxy:3128`"
      } to send the downloads and all of the collector's traffic through a proxy. To download from a mirror of the OpenTelemetry Collector releases (the same folder layout as GitHub's), add ${
        isWindows
          ? "`-DownloadUrl 'https://mirror.example.com/releases/download'`"
          : "`--download-url https://mirror.example.com/releases/download`"
      }.`,
    },
    {
      title: "Uninstall",
      summary: "Remove the collector and everything the command installed.",
      markdown: `${codeBlock(
        isWindows ? "powershell" : "bash",
        getHostCollectorUninstallCommand({
          osType: osType,
          oneuptimeUrl: options.oneuptimeUrl,
        }),
      )}

The host stays in OneUptime with its history; archive or delete it there.`,
    },
    ...(options.hideManualInstallTopic
      ? []
      : [
          {
            title: "Install the collector yourself",
            summary: "Write and keep config.yaml on the host instead.",
            markdown:
              "Prefer to install the OpenTelemetry Collector and edit its `config.yaml` on the host yourself? The manual guide on the **Documentation** page shows how, for Docker, Debian and Ubuntu, RHEL and Fedora, a release tarball, macOS and Windows. Such a host's config is yours to change; OneUptime does not send it one.",
          },
        ]),
  ];
}

function getTroubleshootingTopics(
  options: HostAddGuideOptions,
): Array<SetupGuideTopic> {
  const osType: HostCollectorOsType = getHostAddOptionOsType(options.option);
  const logs: string = codeBlock(
    getHostCollectorInstallCommandLanguage(osType),
    getHostCollectorServiceCommands(osType).logs,
  );

  return [
    {
      title: "The command says OneUptime refused the key",
      markdown:
        "HTTP 401: the key is wrong, has expired or was deleted. HTTP 422: it is disabled, a browser key, or pinned to one service. Pick an enabled server key in step 1 and run the command again: it replaces the key on the host.",
    },
    {
      title: "The command says OneUptime was not found",
      markdown: `HTTP 404: the address the collector asks for its config, \`${trimHostCollectorUrl(
        options.oneuptimeUrl,
      )}${HOST_COLLECTOR_OPAMP_PATH}\`, does not reach OneUptime. Check that the command's URL is the address you open OneUptime at, with nothing after it. If a proxy or load balancer of yours sits in front of OneUptime, have it send \`${HOST_COLLECTOR_OPAMP_PATH}\` to OneUptime, as it sends \`/otlp\`. The collector keeps asking every 30 seconds, so the host connects as soon as the address works.`,
    },
    {
      title: "The host does not appear",
      markdown: `Check that the host can reach \`${options.oneuptimeUrl}\` over HTTPS, then read the collector's log:

${logs}`,
    },
    {
      title: "The host says its config failed",
      markdown:
        "Open the host and its **Collector** page: it shows why the config did not start. The host keeps running the last config that worked, and OneUptime does not send it the failed one again until the config changes, or you choose **Try again**.",
    },
  ];
}

export function getAndroidManagedConfigJson(data: {
  oneuptimeUrl: string;
  apiKey: string;
  deviceNamePlaceholder: string;
  deviceSerialPlaceholder: string;
}): string {
  const baseUrl: string = trimHostCollectorUrl(data.oneuptimeUrl);
  return JSON.stringify(
    {
      oneuptime_url: baseUrl,
      oneuptime_token: data.apiKey,
      device_name: data.deviceNamePlaceholder,
      device_serial: data.deviceSerialPlaceholder,
      device_type: "kiosk",
    },
    null,
    2,
  );
}

function getAndroidHostAddGuide(
  options: HostAddGuideOptions,
): SetupGuideContent {
  const baseUrl: string = trimHostCollectorUrl(options.oneuptimeUrl);
  const esperConfig: string = getAndroidManagedConfigJson({
    oneuptimeUrl: baseUrl,
    apiKey: options.apiKey,
    deviceNamePlaceholder: "${esper.deviceName}",
    deviceSerialPlaceholder: "${esper.serialNumber}",
  });
  const intuneConfig: string = getAndroidManagedConfigJson({
    oneuptimeUrl: baseUrl,
    apiKey: options.apiKey,
    deviceNamePlaceholder: "{{devicename}}",
    deviceSerialPlaceholder: "{{serialnumber}}",
  });
  const workspaceOneConfig: string = getAndroidManagedConfigJson({
    oneuptimeUrl: baseUrl,
    apiKey: options.apiKey,
    deviceNamePlaceholder: "{DeviceFriendlyName}",
    deviceSerialPlaceholder: "{DeviceSerialNumber}",
  });
  const sotiConfig: string = getAndroidManagedConfigJson({
    oneuptimeUrl: baseUrl,
    apiKey: options.apiKey,
    deviceNamePlaceholder: "%DEVICENAME%",
    deviceSerialPlaceholder: "%SERIALNUM%",
  });

  return {
    keyStep: {
      description:
        "The Android agent sends device metrics, restarts, apps and logs with this key. Pick an existing Server key or create a new one: the configuration below updates to use it.",
      hideValues: true,
    },
    wrapLongLines: true,
    steps: [
      {
        title: "Install the Android agent",
        description:
          "Upload the signed APK to your device manager and add it to the blueprint or profile of the devices to monitor.",
        markdown: `Download \`oneuptime-android-agent.apk\` from the latest [OneUptime release](${ANDROID_AGENT_APK_DOWNLOAD_URL}) and upload it to your device manager's app library (Esper **App Library**, or as a line-of-business app in Microsoft Intune, Workspace ONE UEM or SOTI MobiControl).`,
      },
      {
        title: "Push its managed configuration",
        description:
          "Paste these settings into the app's Managed Configuration in your device manager, then open the agent once on each device (or enable Launch on Start).",
        variants: [
          {
            label: "Esper",
            markdown: `In your Esper blueprint, open the agent's **Managed Configuration**, paste this JSON, and turn on **Launch on Start** (in Multi-App mode) so the agent starts on boot:

${codeBlock("json", esperConfig)}

Esper fills in \`\${esper.deviceName}\` and \`\${esper.serialNumber}\` per device (Esper Agent 8.00.0764 or later), so every kiosk registers automatically and joins the same Inventory item.`,
          },
          {
            label: "Microsoft Intune",
            markdown: `Add an App configuration policy for the agent with these settings:

${codeBlock("json", intuneConfig)}`,
          },
          {
            label: "Workspace ONE UEM",
            markdown: `In the app assignment's **Application Configuration**, set these values:

${codeBlock("json", workspaceOneConfig)}`,
          },
          {
            label: "SOTI MobiControl",
            markdown: `In the package or app policy's **Managed App Config**, set these values:

${codeBlock("json", sotiConfig)}`,
          },
          {
            label: "Single device (ADB)",
            markdown: `Install the APK on one device over USB or remote ADB, then open the app once and enter \`${baseUrl}\` and your ingestion key on its screen:

${codeBlock("bash", "adb install -r oneuptime-android-agent.apk")}`,
          },
        ],
        note:
          options.apiKey === SETUP_GUIDE_API_KEY_PLACEHOLDER
            ? HOST_ADD_PLACEHOLDER_NOTE
            : undefined,
      },
    ],
    advanced: [
      {
        title: "Connect Esper for full fleet inventory",
        summary: "See every enrolled device, even before the agent starts.",
        markdown:
          "Open **Inventory → Managed Devices → Connect device manager** and connect Esper (or Intune, Workspace ONE or SOTI). OneUptime imports every enrolled device, its group, apps, security patch level and last check-in, and joins each device with its Android agent host automatically by `${esper.deviceName}` and `${esper.serialNumber}`.",
      },
      {
        title: "Read other apps' logs and crash stacks",
        summary: "Grant READ_LOGS and DropBox access once with adb.",
        markdown: `Android restricts other apps' logs and DropBox crash stacks to permissions granted once over adb (during device staging or via Esper Secure Remote ADB):

${codeBlock(
  "bash",
  `adb shell pm grant com.oneuptime.androidagent android.permission.READ_LOGS
adb shell pm grant com.oneuptime.androidagent android.permission.READ_DROPBOX_DATA
adb shell appops set com.oneuptime.androidagent GET_USAGE_STATS allow`,
)}

On Android 13 and later, Android requires foreground approval to stream other apps' live log lines: use **Request Log Session** on the device's **Logs** page when troubleshooting.`,
      },
      {
        title: "CPU utilization on Android 8 and later",
        summary: "Why CPU may be blank on MDM-managed devices.",
        markdown:
          "Android 8 and later hide `/proc/stat` from apps and restrict device-wide CPU usage to the device owner app. Because Android allows only one device owner and Esper (or another MDM) already holds it, CPU utilization is not available on MDM-managed Android 8+ devices. Memory, storage, network, battery, thermal status, uptime, reboots, installed apps and crashes all report normally.",
      },
      {
        title: "Instrument your kiosk app",
        summary: "Add RUM sessions, order-funnel traces and app logs.",
        markdown:
          "The Android agent monitors the device. To capture user sessions, UI freezes, custom workflow spans and HTTP traces inside your own kiosk app, add [OpenTelemetry Android](/docs/rum/android-setup) and set the same `host.name` (`${esper.deviceName}`) so device and app telemetry land on one Inventory item.",
      },
    ],
    troubleshooting: [
      {
        title: "The device does not appear",
        markdown: `Open **OneUptime Android Agent** on the device: its screen shows whether it is reporting or what is blocking it. Make sure the agent was opened once after install (or **Launch on Start** is enabled in Esper) and that the device can reach \`${baseUrl}\` over HTTPS.`,
      },
      {
        title: "The agent says OneUptime refused the key",
        markdown:
          "Use an enabled, non-expired **Server** ingestion key. Browser keys are refused by the Android agent.",
      },
      {
        title: "Two devices show up as one host",
        markdown:
          "Both devices sent the same `device_name`. Use a per-device placeholder such as `${esper.deviceName}` or `${esper.serialNumber}` in the managed configuration.",
      },
    ],
    links: [
      {
        title: "Android Agent documentation",
        url: "/docs/telemetry/android-agent",
      },
      {
        title: "Hosts documentation",
        url: "/docs/telemetry/hosts",
      },
    ],
  };
}

/*
 * The guide for one option, filled in with the reader's OneUptime URL and
 * ingestion key. The guide's last step - waiting for the host to connect -
 * is live, so the component adds it.
 */
export function getHostAddGuide(
  options: HostAddGuideOptions,
): SetupGuideContent {
  if (options.option === "android") {
    return getAndroidHostAddGuide(options);
  }

  const command: string = getHostAddCommand(options);

  return {
    keyStep: {
      description:
        "The host sends its data and asks for its config with this key. Pick an existing key or create a new one: the command below updates to use it.",
      // The command below carries the URL and the key: only the picker.
      hideValues: true,
    },
    // One long line per command: read whole, on a phone too.
    wrapLongLines: true,
    steps: [
      {
        title: "Run this command on the host",
        description: getRunStepDescription(options),
        markdown: codeBlock(
          getHostCollectorInstallCommandLanguage(
            getHostAddOptionOsType(options.option),
          ),
          command,
        ),
        note:
          options.apiKey === SETUP_GUIDE_API_KEY_PLACEHOLDER
            ? HOST_ADD_PLACEHOLDER_NOTE
            : undefined,
      },
      ...(options.includeAiAgent && options.option === "linux"
        ? [
            {
              title: HOST_ADD_AI_AGENT_STEP_TITLE,
              description: HOST_ADD_AI_AGENT_STEP_DESCRIPTION,
              markdown: codeBlock(
                "bash",
                getHostAddAiAgentCommand({
                  oneuptimeUrl: options.oneuptimeUrl,
                  apiKey: options.apiKey,
                  serverVersion: options.serverVersion,
                }),
              ),
              note:
                options.apiKey === SETUP_GUIDE_API_KEY_PLACEHOLDER
                  ? HOST_ADD_PLACEHOLDER_NOTE
                  : undefined,
            },
          ]
        : []),
    ],
    advanced: getAdvancedTopics(options),
    troubleshooting: getTroubleshootingTopics(options),
    links: [
      {
        title: "Hosts documentation",
        url: "/docs/telemetry/hosts",
      },
    ],
  };
}
