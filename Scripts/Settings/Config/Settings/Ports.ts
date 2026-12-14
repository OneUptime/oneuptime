import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingReader,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const PortsSettings: SettingGroupDefinition = {
  id: "ports",
  title: "Ports",
  template: SettingTemplatePart.Start,
  settings: [
    {
      name: "ONEUPTIME_HTTP_PORT",
      type: SettingType.String,
      description:
        "The port OneUptime answers HTTP on: 80 unless something else uses it.",
      readBy: [SettingReader.Ingress, SettingReader.Compose],
      template: {
        value: "80",
      },
    },
    {
      name: "STATUS_PAGE_HTTPS_PORT",
      type: SettingType.String,
      description: "The port OneUptime answers HTTPS on.",
      readBy: [SettingReader.Compose],
      template: {
        value: "443",
      },
    },
    {
      name: "ONEUPTIME_OTLP_GRPC_PORT",
      type: SettingType.String,
      description:
        "The port OneUptime's ingress takes OTLP over gRPC on, without TLS: empty closes it.",
      readBy: [
        SettingReader.Ingress,
        SettingReader.Compose,
        SettingReader.Scripts,
      ],
      template: {
        value: "4317",
      },
    },
  ] as Array<SettingDefinition>,
};

export default PortsSettings;
