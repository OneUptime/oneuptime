import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingReader,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const ProxySettings: SettingGroupDefinition = {
  id: "proxy",
  title: "Behind a proxy of your own",
  template: SettingTemplatePart.Start,
  settings: [
    {
      name: "TRUSTED_PROXY_HOPS",
      type: SettingType.Integer,
      description:
        "How many proxies of your own sit in front of OneUptime, so it finds each visitor's real address.",
      defaultValue: "1",
      isAnyNumberForm: true,
      min: 0,
      template: {
        value: "1",
      },
    },
    {
      name: "INGRESS_PROXY_PROTOCOL",
      type: SettingType.Boolean,
      description:
        "Whether the ingress takes the PROXY protocol from a load balancer that ends each connection itself, for each visitor's address.",
      // Docker Compose hands the ingress exactly what it holds, as NGINX_PROXY_PROTOCOL.
      isExact: true,
      readBy: [SettingReader.Compose, SettingReader.Scripts],
      template: {
        value: "",
      },
    },
    {
      name: "INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES",
      type: SettingType.String,
      description:
        "The addresses and CIDR ranges the load balancer connects from, comma-separated: the visitor's address is taken from their connections alone.",
      readBy: [SettingReader.Compose, SettingReader.Scripts],
      template: {
        value: "",
      },
    },
    {
      name: "TRUSTED_GEO_COUNTRY_HEADER",
      type: SettingType.String,
      description:
        "The header your proxy puts a visitor's country in, for security emails.",
      helm: "trustedGeoHeaders.country",
      template: {
        value: "",
      },
    },
    {
      name: "TRUSTED_GEO_REGION_HEADER",
      type: SettingType.String,
      description:
        "The header your proxy puts a visitor's region in, for security emails.",
      helm: "trustedGeoHeaders.region",
      template: {
        value: "",
      },
    },
    {
      name: "TRUSTED_GEO_CITY_HEADER",
      type: SettingType.String,
      description:
        "The header your proxy puts a visitor's city in, for security emails.",
      helm: "trustedGeoHeaders.city",
      template: {
        value: "",
      },
    },
  ] as Array<SettingDefinition>,
};

export default ProxySettings;
