import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const HostSettings: SettingGroupDefinition = {
  id: "host",
  title: "Start here",
  template: SettingTemplatePart.Start,
  settings: [
    {
      name: "HOST",
      type: SettingType.String,
      description:
        "The domain name or IP address people open OneUptime at, without http://.",
      defaultValue: "localhost",
      helm: "host",
      template: {
        value: "localhost",
      },
    },
  ] as Array<SettingDefinition>,
};

export default HostSettings;
