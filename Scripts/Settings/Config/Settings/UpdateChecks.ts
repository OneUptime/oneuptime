import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingReader,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const UpdateChecksSettings: SettingGroupDefinition = {
  id: "update-checks",
  title: "Update checks, and what OneUptime sends about itself",
  template: SettingTemplatePart.Start,
  settings: [
    {
      name: "DISABLE_UPDATE_CHECK",
      type: SettingType.Boolean,
      description:
        "Stops the daily check for a newer release and for security advisories.",
      defaultValue: "false",
      helm: "updateCheck.disabled",
      template: {
        value: "false",
      },
    },
    {
      name: "LATEST_RELEASE_CHECK_URL",
      type: SettingType.String,
      description: "A mirror the update check asks instead of GitHub.",
      defaultValue:
        "https://api.github.com/repos/OneUptime/oneuptime/releases/latest",
      helm: "updateCheck.url",
      template: {
        value: "",
      },
    },
    {
      name: "SECURITY_ADVISORIES_CHECK_URL",
      type: SettingType.String,
      description:
        "A mirror the security advisory check asks instead of GitHub.",
      defaultValue:
        "https://api.github.com/repos/OneUptime/oneuptime/security-advisories",
      helm: "updateCheck.securityAdvisoriesUrl",
      template: {
        value: "",
      },
    },
    {
      name: "DISABLE_INSTANCE_CHECK_IN",
      type: SettingType.Boolean,
      description:
        "Stops the daily message that tells oneuptime.com this server's address and version.",
      defaultValue: "false",
      helm: "instanceCheckIn.disabled",
      template: {
        value: "false",
      },
    },
    {
      name: "SELF_HEARTBEAT_URL",
      type: SettingType.String,
      description:
        "An address OneUptime calls every minute while it is well, for a monitor outside it.",
      isSecret: true,
      helm: "selfMonitoring.heartbeatUrl",
      template: {
        value: "",
      },
    },
    {
      name: "DISABLE_TELEMETRY_FOR_APP",
      type: SettingType.Boolean,
      description:
        "Keeps the app from sending its own traces, logs and metrics.",
      isExact: true,
      helm: [
        "app.disableTelemetryCollection",
        "worker.disableTelemetryCollection",
        "telemetryWriter.disableTelemetryCollection",
        "ingest.disableTelemetryCollection",
      ],
      template: {
        value: "true",
      },
    },
    {
      name: "DISABLE_TELEMETRY_FOR_TEST_SERVER",
      type: SettingType.Boolean,
      description:
        "Keeps the test server from sending its own traces, logs and metrics.",
      isExact: true,
      helm: "testServer.disableTelemetryCollection",
      template: {
        value: "true",
      },
    },
    {
      name: "DISABLE_TELEMETRY_FOR_PROBE",
      type: SettingType.Boolean,
      description:
        "Keeps the probes from sending their own traces, logs and metrics.",
      isExact: true,
      readBy: [SettingReader.Probe],
      helm: "probes.one.disableTelemetryCollection",
      template: {
        value: "true",
      },
    },
    {
      name: "DISABLE_TELEMETRY_FOR_INGRESS",
      type: SettingType.Boolean,
      description:
        "Keeps the ingress from sending its own traces, logs and metrics.",
      isExact: true,
      readBy: [SettingReader.Ingress],
      helm: "nginx.disableTelemetryCollection",
      template: {
        value: "true",
      },
    },
    {
      name: "DISABLE_TELEMETRY_FOR_RUNNER",
      type: SettingType.Boolean,
      description:
        "Keeps the Runner from sending its own traces, logs and metrics.",
      isExact: true,
      readBy: [SettingReader.Runner],
      helm: "globalRunner.disableTelemetryCollection",
      template: {
        value: "true",
      },
    },
  ] as Array<SettingDefinition>,
};

export default UpdateChecksSettings;
