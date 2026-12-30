import AcmeSettings from "./Settings/Acme";
import AiProviderSettings from "./Settings/AiProvider";
import BackupsSettings from "./Settings/Backups";
import CloudSettings from "./Settings/Cloud";
import CustomDomainsSettings from "./Settings/CustomDomains";
import DatastoresSettings from "./Settings/Datastores";
import DevelopmentSettings from "./Settings/Development";
import DockerComposeSettings from "./Settings/DockerCompose";
import EmailSettings from "./Settings/Email";
import FeaturesSettings from "./Settings/Features";
import HostSettings from "./Settings/Host";
import HttpsSettings from "./Settings/Https";
import IntegrationsSettings from "./Settings/Integrations";
import InternalSettings from "./Settings/Internal";
import MalwareScanningSettings from "./Settings/MalwareScanning";
import MemoryLimitsSettings from "./Settings/MemoryLimits";
import NetworkSafetySettings from "./Settings/NetworkSafety";
import OutboundProxySettings from "./Settings/OutboundProxy";
import OwnCertificateAuthoritySettings from "./Settings/OwnCertificateAuthority";
import OwnLogsSettings from "./Settings/OwnLogs";
import PerformanceSettings from "./Settings/Performance";
import PlatformSettings from "./Settings/Platform";
import PortsSettings from "./Settings/Ports";
import ProbesSettings from "./Settings/Probes";
import ProxySettings from "./Settings/Proxy";
import PushNotificationsSettings from "./Settings/PushNotifications";
import SecretsSettings from "./Settings/Secrets";
import ServicesSettings from "./Settings/Services";
import SignInSettings from "./Settings/SignIn";
import SmsAndCallsSettings from "./Settings/SmsAndCalls";
import UpdateChecksSettings from "./Settings/UpdateChecks";
import VersionSettings from "./Settings/Version";
import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingOwner,
  SettingPrefixDefinition,
  SettingReader,
} from "../../../packages/Common/Types/Configuration/Setting";

/*
 * EVERY SETTING ONEUPTIME READS, IN ONE LIST (#12879).
 *
 * Each setting the server, the probes, the ingress, the datastores, Docker
 * Compose and the install scripts read is here once: its type, its
 * default and the values it takes, whether it is a secret, what a change
 * to it needs, what reads it, the Helm value that sets it, and its line in
 * config.example.env. Types/Configuration/Setting says what each field is.
 *
 * Made from this list by `npm run generate-settings`, and held to it by
 * Tests/Server/Config/SettingFiles.test.ts, which fails when one drifts:
 *
 *   - the ADVANCED part of config.example.env (the part above it is written
 *     by hand, and holds the settings of the groups marked Start);
 *   - config.cloud.example.env: OneUptime Cloud's settings and the tests';
 *   - Scripts/Install/SettingRegistry.json, which `npm run config -- check`,
 *     npm start (Preflight.js) and npm run doctor read to check config.env,
 *     and Scripts/Install/ConfigSettings.js to know the names config.env may
 *     hold;
 *   - HelmChart/Public/oneuptime/files/setting-names.txt, the names the
 *     chart's extraEnv may set (NOTES.txt names any other);
 *   - rust/crates/ou-config/src/settings_list.json, through which the Rust
 *     services read each setting's value as OneUptime reads it, and each
 *     server process tells the others the settings it runs with;
 *   - the docs' settings reference (self-hosted/settings-reference.md).
 *
 * The support bundle lists every setting here that is not a secret
 * (AdminHealth.getRedactedConfig), and Admin Dashboard > Settings >
 * Configuration shows every one, from GET /api/admin/configuration.
 * Tests/Ops/SettingRegistry.test.js fails when the server's code reads a
 * name that is not here.
 *
 * To add a setting: add it to its group's file under Settings/, run
 * `npm run generate-settings`, and commit what it changed. A group's order
 * is config.example.env's.
 */
export const SETTING_GROUPS: ReadonlyArray<SettingGroupDefinition> = [
  // The opening part of config.example.env, written by hand.
  HostSettings,
  HttpsSettings,
  SecretsSettings,
  PortsSettings,
  ProxySettings,
  OutboundProxySettings,
  OwnCertificateAuthoritySettings,
  CustomDomainsSettings,
  VersionSettings,
  BackupsSettings,
  UpdateChecksSettings,
  AiProviderSettings,
  // The ADVANCED part of config.example.env, made from these.
  DockerComposeSettings,
  MemoryLimitsSettings,
  DatastoresSettings,
  ServicesSettings,
  ProbesSettings,
  SignInSettings,
  FeaturesSettings,
  NetworkSafetySettings,
  AcmeSettings,
  MalwareScanningSettings,
  PushNotificationsSettings,
  SmsAndCallsSettings,
  EmailSettings,
  PerformanceSettings,
  OwnLogsSettings,
  IntegrationsSettings,
  // config.cloud.example.env.
  CloudSettings,
  DevelopmentSettings,
  // In no template: the system's names, and those OneUptime sets for each container.
  PlatformSettings,
  InternalSettings,
];

/*
 * Names read by their beginning. A name listed above is that setting, even
 * where it begins so: PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS is the app's.
 */
export const SETTING_PREFIXES: ReadonlyArray<SettingPrefixDefinition> = [
  {
    prefix: "OTEL_",
    owner: SettingOwner.Platform,
    readBy: [SettingReader.App],
    description:
      "OpenTelemetry's own settings, which its SDK reads. OneUptime's are the OPENTELEMETRY_EXPORTER_OTLP_... settings.",
  },
  {
    prefix: "AWS_",
    owner: SettingOwner.Platform,
    readBy: [SettingReader.App],
    description:
      "The AWS SDK's own settings, such as the credentials of an IAM role.",
  },
  {
    prefix: "SUBSCRIPTION_PLAN_",
    owner: SettingOwner.OneUptime,
    readBy: [SettingReader.App],
    description:
      "OneUptime Cloud's plans, each read by its name: SUBSCRIPTION_PLAN_BASIC, SUBSCRIPTION_PLAN_GROWTH and the others.",
  },
  {
    prefix: "ENTERPRISE_MARKETPLACE",
    owner: SettingOwner.Internal,
    readBy: [SettingReader.App],
    description:
      "Set by the Helm chart on an install from a cloud marketplace: the marketplace and the order it bills.",
  },
  {
    prefix: "PROBE_",
    owner: SettingOwner.Internal,
    readBy: [SettingReader.Probe],
    description:
      "A probe's own settings, which Docker Compose sets from GLOBAL_PROBE_1_... and GLOBAL_PROBE_2_..., and the Helm chart from probes.<name>.",
  },
  {
    prefix: "ONEUPTIME_RUNNER_",
    owner: SettingOwner.Internal,
    readBy: [SettingReader.Runner],
    description:
      "The Runner's own settings, which Docker Compose sets from GLOBAL_RUNNER_... and the Helm chart from globalRunner.",
  },
  {
    prefix: "COMPOSE_",
    owner: SettingOwner.OneUptime,
    readBy: [SettingReader.Compose],
    description:
      "Docker Compose's own settings, such as COMPOSE_PROFILES and COMPOSE_FILE, which npm start passes to it.",
  },
  {
    prefix: "DOCKER_",
    owner: SettingOwner.OneUptime,
    readBy: [SettingReader.Compose],
    description:
      "The docker command's own settings, such as DOCKER_HOST, which npm start passes to it.",
  },
];

export const SETTINGS: ReadonlyArray<SettingDefinition> = SETTING_GROUPS.reduce(
  (
    all: Array<SettingDefinition>,
    group: SettingGroupDefinition,
  ): Array<SettingDefinition> => {
    return all.concat(group.settings);
  },
  [],
);

const SETTINGS_BY_NAME: ReadonlyMap<string, SettingDefinition> = new Map<
  string,
  SettingDefinition
>(
  SETTINGS.map((setting: SettingDefinition): [string, SettingDefinition] => {
    return [setting.name, setting];
  }),
);

const GROUP_OF_SETTING: ReadonlyMap<string, SettingGroupDefinition> = new Map<
  string,
  SettingGroupDefinition
>(
  SETTING_GROUPS.reduce(
    (
      all: Array<[string, SettingGroupDefinition]>,
      group: SettingGroupDefinition,
    ): Array<[string, SettingGroupDefinition]> => {
      return all.concat(
        group.settings.map(
          (setting: SettingDefinition): [string, SettingGroupDefinition] => {
            return [setting.name, group];
          },
        ),
      );
    },
    [],
  ),
);

export const getSettingDefinition: (
  name: string,
) => SettingDefinition | undefined = (
  name: string,
): SettingDefinition | undefined => {
  return SETTINGS_BY_NAME.get(name);
};

export const getSettingGroup: (
  name: string,
) => SettingGroupDefinition | undefined = (
  name: string,
): SettingGroupDefinition | undefined => {
  return GROUP_OF_SETTING.get(name);
};

// The family a name not listed one by one belongs to, by its beginning.
export const getSettingPrefix: (
  name: string,
) => SettingPrefixDefinition | undefined = (
  name: string,
): SettingPrefixDefinition | undefined => {
  return SETTING_PREFIXES.find((family: SettingPrefixDefinition): boolean => {
    return name.startsWith(family.prefix);
  });
};

// Whether the list knows the name: listed, or of a family it lists.
export const isRegisteredSetting: (name: string) => boolean = (
  name: string,
): boolean => {
  return SETTINGS_BY_NAME.has(name) || Boolean(getSettingPrefix(name));
};
