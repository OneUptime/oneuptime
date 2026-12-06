import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingReader,
  SettingTemplatePart,
  SettingType,
} from "../../../Types/Configuration/Setting";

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
  ] as Array<SettingDefinition>,
};

export default PortsSettings;
