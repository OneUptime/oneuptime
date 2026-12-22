import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingReader,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

/*
 * Your own certificate authorities (#12974): npm start checks the file,
 * and Docker Compose mounts it in the app, the ingress, the probes and the
 * global Runner, where NODE_EXTRA_CA_CERTS names it.
 */
const OwnCertificateAuthoritySettings: SettingGroupDefinition = {
  id: "own-certificate-authority",
  title: "Your own certificate authority",
  template: SettingTemplatePart.Start,
  settings: [
    {
      name: "TRUSTED_CA_CERTIFICATES_FILE",
      type: SettingType.String,
      description:
        "A PEM file of your own certificate authorities' certificates on this server, which OneUptime then trusts besides the public ones.",
      // A path to public certificates, not a secret.
      isSecret: false,
      readBy: [SettingReader.Scripts, SettingReader.Compose],
      template: {
        value: "",
      },
    },
  ] as Array<SettingDefinition>,
};

export default OwnCertificateAuthoritySettings;
