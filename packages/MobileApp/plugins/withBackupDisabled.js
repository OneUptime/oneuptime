/*
 * Disables Android Auto Backup, ADB backup, and Android 12+ cloud/device-to-device
 * data extraction on the application manifest so persisted session state and cached
 * incident/on-call data are never copied off the device.
 */

const fs = require("fs");
const path = require("path");
const {
  withAndroidManifest,
  withDangerousMod,
} = require("expo/config-plugins");

const ALLOW_BACKUP_ATTRIBUTE = "android:allowBackup";
const FULL_BACKUP_CONTENT_ATTRIBUTE = "android:fullBackupContent";
const DATA_EXTRACTION_RULES_ATTRIBUTE = "android:dataExtractionRules";
const DATA_EXTRACTION_RULES_REF = "@xml/data_extraction_rules";

const DATA_EXTRACTION_RULES_XML = `<?xml version="1.0" encoding="utf-8"?>
<data-extraction-rules>
  <cloud-backup>
    <exclude domain="root" path="." />
    <exclude domain="file" path="." />
    <exclude domain="database" path="." />
    <exclude domain="sharedpref" path="." />
    <exclude domain="external" path="." />
  </cloud-backup>
  <device-transfer>
    <exclude domain="root" path="." />
    <exclude domain="file" path="." />
    <exclude domain="database" path="." />
    <exclude domain="sharedpref" path="." />
    <exclude domain="external" path="." />
  </device-transfer>
</data-extraction-rules>
`;

function withBackupDisabledInManifest(androidManifest) {
  const manifest = androidManifest.manifest;
  const applications = Array.isArray(manifest.application)
    ? manifest.application
    : [];

  for (const app of applications) {
    if (!app || typeof app !== "object") {
      continue;
    }
    if (!app.$) {
      app.$ = {};
    }
    app.$[ALLOW_BACKUP_ATTRIBUTE] = "false";
    app.$[FULL_BACKUP_CONTENT_ATTRIBUTE] = "false";
    app.$[DATA_EXTRACTION_RULES_ATTRIBUTE] = DATA_EXTRACTION_RULES_REF;
  }

  return androidManifest;
}

function withBackupDisabled(config) {
  const withManifest = withAndroidManifest(config, (modConfig) => {
    modConfig.modResults = withBackupDisabledInManifest(modConfig.modResults);
    return modConfig;
  });

  return withDangerousMod(withManifest, [
    "android",
    async (modConfig) => {
      const xmlDir = path.join(
        modConfig.modRequest.platformProjectRoot,
        "app",
        "src",
        "main",
        "res",
        "xml",
      );
      fs.mkdirSync(xmlDir, { recursive: true });
      fs.writeFileSync(
        path.join(xmlDir, "data_extraction_rules.xml"),
        DATA_EXTRACTION_RULES_XML,
        "utf8",
      );
      return modConfig;
    },
  ]);
}

module.exports = withBackupDisabled;
module.exports.withBackupDisabledInManifest = withBackupDisabledInManifest;
module.exports.DATA_EXTRACTION_RULES_XML = DATA_EXTRACTION_RULES_XML;
