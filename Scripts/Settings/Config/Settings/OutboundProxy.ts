import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingReader,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

/*
 * The outbound proxy the server's requests to the internet go through
 * (#12973). Docker Compose hands the app and the global Runner these three
 * from config.env, with OneUptime's own services added to NO_PROXY; the
 * other spellings (https_proxy, ALL_PROXY) stay the system's.
 */
const OutboundProxySettings: SettingGroupDefinition = {
  id: "outbound-proxy",
  title: "An outbound proxy",
  template: SettingTemplatePart.Start,
  settings: [
    {
      name: "HTTPS_PROXY",
      type: SettingType.String,
      description:
        "The proxy this server's https:// requests to the internet go through, when it reaches the internet only through one.",
      // A user name and password may be in it.
      isSecret: true,
      readBy: [SettingReader.App, SettingReader.Runner],
      helm: "outboundProxy.httpsProxy",
      template: {
        value: "",
      },
    },
    {
      name: "HTTP_PROXY",
      type: SettingType.String,
      description:
        "The proxy this server's http:// requests to the internet go through.",
      isSecret: true,
      readBy: [SettingReader.App, SettingReader.Runner],
      helm: "outboundProxy.httpProxy",
      template: {
        value: "",
      },
    },
    {
      name: "NO_PROXY",
      type: SettingType.String,
      description:
        "More hosts to reach directly, not through the outbound proxy, separated by commas: OneUptime's own services always are.",
      readBy: [SettingReader.App, SettingReader.Runner],
      helm: "outboundProxy.noProxy",
      template: {
        value: "",
      },
    },
  ] as Array<SettingDefinition>,
};

export default OutboundProxySettings;
