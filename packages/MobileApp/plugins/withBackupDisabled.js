/*
 * Disables Android Auto Backup and ADB backup on the application manifest so
 * persisted session state and cached incident/on-call data are never copied
 * off the device to Google Drive or over `adb backup`.
 */

const { withAndroidManifest } = require("expo/config-plugins");

const ALLOW_BACKUP_ATTRIBUTE = "android:allowBackup";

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
  }

  return androidManifest;
}

function withBackupDisabled(config) {
  return withAndroidManifest(config, (modConfig) => {
    modConfig.modResults = withBackupDisabledInManifest(modConfig.modResults);
    return modConfig;
  });
}

module.exports = withBackupDisabled;
module.exports.withBackupDisabledInManifest = withBackupDisabledInManifest;
