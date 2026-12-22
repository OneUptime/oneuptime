import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const CustomDomainsSettings: SettingGroupDefinition = {
  id: "custom-domains",
  title: "Status pages, dashboards and forms on custom domains",
  template: SettingTemplatePart.Start,
  settings: [
    {
      name: "STATUS_PAGE_CNAME_RECORD",
      type: SettingType.String,
      description:
        "What a custom domain's CNAME record points at: HOST's name, for status pages, dashboards and forms.",
      helm: "statusPage.cnameRecord",
      template: {
        value: "oneuptime.yourcompany.com",
      },
    },
    {
      name: "DASHBOARD_CNAME_RECORD",
      type: SettingType.String,
      description:
        "What a public dashboard's custom domain points at, as STATUS_PAGE_CNAME_RECORD.",
      helm: "dashboard.cnameRecord",
      template: {
        value: "oneuptime.yourcompany.com",
      },
    },
    {
      name: "CUSTOM_DOMAIN_CERTIFICATES",
      type: SettingType.String,
      description:
        "Who gives custom domains their certificates: letsencrypt for free ones.",
      isSecret: false,
      helm: "letsEncrypt.enabled",
      template: {
        value: "",
      },
    },
    {
      name: "CUSTOM_DOMAIN_CERTIFICATE_EMAILS",
      type: SettingType.Boolean,
      description:
        "Whether the Project Owners are emailed when a custom domain's certificate is about to stop working.",
      defaultValue: "true",
      isSecret: false,
      helm: "letsEncrypt.customDomainCertificateEmails",
      template: {
        value: "",
      },
    },
  ] as Array<SettingDefinition>,
};

export default CustomDomainsSettings;
