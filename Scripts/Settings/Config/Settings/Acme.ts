import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

/*
 * Where OneUptime orders its certificates, and how HOST's name is proved
 * (#12984): from Let's Encrypt, over port 80, unless these say otherwise.
 * Every order reads them (Utils/Greenlock/AcmeServer and
 * Utils/Greenlock/Dns01/AcmeDnsChallenge).
 */
const AcmeSettings: SettingGroupDefinition = {
  id: "acme",
  title: "Certificates from another ACME server, or over DNS",
  template: SettingTemplatePart.Advanced,
  settings: [
    {
      name: "ACME_DIRECTORY_URL",
      type: SettingType.Url,
      description:
        "The directory of the ACME server OneUptime orders certificates from, HOST's and the custom domains': Let's Encrypt's when empty.",
      defaultValue: "https://acme-v02.api.letsencrypt.org/directory",
      helm: "ssl.acme.directoryUrl",
      template: {
        value: "",
        comment: [
          "OneUptime orders its certificates - HOST's with PROVISION_SSL=true, and those",
          "of status pages, dashboards and forms on custom domains - from Let's Encrypt.",
          "To order them from another ACME server instead, such as a certificate authority",
          "of your own (step-ca, HashiCorp Vault, Active Directory Certificate Services) or",
          "one that asks for an external account binding (ZeroSSL, Sectigo), set its",
          "directory URL here, and the binding's key ID and HMAC key below when it asks for",
          "them. Put the certificate of an authority of your own in",
          "TRUSTED_CA_CERTIFICATES_FILE too, so that OneUptime trusts the server's HTTPS.",
        ],
      },
    },
    {
      name: "ACME_EAB_KID",
      type: SettingType.String,
      description:
        "The key ID of the external account binding the ACME server asks for, as it gives it.",
      helm: "ssl.acme.externalAccountBinding.keyId",
      template: {
        value: "",
      },
    },
    {
      name: "ACME_EAB_HMAC_KEY",
      type: SettingType.Secret,
      description:
        "The HMAC key of that external account binding, as the ACME server gives it.",
      helm: "ssl.acme.externalAccountBinding.hmacKey",
      template: {
        value: "",
      },
    },
    {
      name: "ACME_DNS_PROVIDER",
      type: SettingType.Enum,
      description:
        "Proves HOST's name to the ACME server with a TXT record that OneUptime adds through this DNS provider's API (DNS-01), so port 80 can stay closed: cloudflare or route53. Empty: on port 80 (HTTP-01).",
      values: ["cloudflare", "route53"],
      helm: "ssl.acme.dns01.provider",
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "Before it issues HOST's certificate, the ACME server checks that the name is",
          "yours: it fetches a file from HOST on port 80, from the internet for Let's",
          "Encrypt. To keep port 80 closed, have it read a TXT record of HOST's DNS zone",
          "instead (DNS-01), which OneUptime adds and removes again through your DNS",
          "provider's API: cloudflare or route53, with its settings below. Custom domains",
          "are their owners' names, in zones OneUptime cannot write to: they are still",
          "checked on port 80.",
        ],
      },
    },
    {
      name: "ACME_DNS_CLOUDFLARE_API_TOKEN",
      type: SettingType.Secret,
      description:
        "ACME_DNS_PROVIDER=cloudflare: a Cloudflare API token with Zone > Zone > Read and Zone > DNS > Edit for HOST's zone.",
      helm: "ssl.acme.dns01.cloudflare.apiToken",
      template: {
        value: "",
      },
    },
    {
      name: "ACME_DNS_ROUTE53_ACCESS_KEY_ID",
      type: SettingType.String,
      description:
        "ACME_DNS_PROVIDER=route53: the access key of an IAM user or role that may list hosted zones, change record sets and read changes (route53:ListHostedZonesByName, route53:ChangeResourceRecordSets, route53:GetChange). Empty: the server's own AWS credentials, such as its IAM role.",
      helm: "ssl.acme.dns01.route53.accessKeyId",
      template: {
        value: "",
      },
    },
    {
      name: "ACME_DNS_ROUTE53_SECRET_ACCESS_KEY",
      type: SettingType.Secret,
      description: "The secret of ACME_DNS_ROUTE53_ACCESS_KEY_ID.",
      helm: "ssl.acme.dns01.route53.secretAccessKey",
      template: {
        value: "",
      },
    },
    {
      name: "ACME_DNS_ROUTE53_HOSTED_ZONE_ID",
      type: SettingType.String,
      description:
        "The ID of the public hosted zone that holds HOST. Empty: the one whose name HOST ends with.",
      helm: "ssl.acme.dns01.route53.hostedZoneId",
      template: {
        value: "",
      },
    },
  ] as Array<SettingDefinition>,
};

export default AcmeSettings;
