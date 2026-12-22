const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.resolve(__dirname, "../..");
const COMPANION_ROOT = path.join(
  REPO_ROOT,
  "Examples",
  "android-mqtt-oncall-companion",
);

function walkFiles(dir) {
  const results = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === "build" || entry.name === ".gradle") {
      continue;
    }
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      results.push(...walkFiles(full));
    } else {
      results.push(full);
    }
  }
  return results;
}

describe("Android MQTT On-Call Companion Reference Template", () => {
  it("contains zero Google Play Services, Firebase, FCM, Expo, or analytics dependencies", () => {
    const buildFiles = [
      path.join(COMPANION_ROOT, "settings.gradle.kts"),
      path.join(COMPANION_ROOT, "build.gradle.kts"),
      path.join(COMPANION_ROOT, "core", "build.gradle.kts"),
      path.join(COMPANION_ROOT, "app", "build.gradle.kts"),
      path.join(COMPANION_ROOT, "app", "src", "main", "AndroidManifest.xml"),
    ];

    const forbiddenPatterns = [
      /com\.google\.android\.gms/i,
      /com\.google\.firebase/i,
      /firebase-messaging/i,
      /expo-notifications/i,
      /crashlytics/i,
      /google-services/i,
    ];

    for (const file of buildFiles) {
      const text = fs.readFileSync(file, "utf8");
      for (const pattern of forbiddenPatterns) {
        expect(text).not.toMatch(pattern);
      }
    }

    // :core must have zero third-party runtime dependencies.
    const coreGradle = fs.readFileSync(
      path.join(COMPANION_ROOT, "core", "build.gradle.kts"),
      "utf8",
    );
    expect(coreGradle).not.toMatch(/^\s*implementation\s*\(/m);

    // Every Kotlin source file must stay free of GMS / Firebase imports.
    const ktFiles = walkFiles(COMPANION_ROOT).filter((f) => {
      return f.endsWith(".kt");
    });
    expect(ktFiles.length).toBeGreaterThanOrEqual(15);

    for (const kt of ktFiles) {
      const content = fs.readFileSync(kt, "utf8");
      expect(content).not.toMatch(
        /import\s+com\.google\.(android\.gms|firebase)/,
      );
    }
  });

  it("enforces hardened AndroidManifest security flags and foreground service declarations", () => {
    const manifest = fs.readFileSync(
      path.join(COMPANION_ROOT, "app", "src", "main", "AndroidManifest.xml"),
      "utf8",
    );

    expect(manifest).toContain('android:allowBackup="false"');
    expect(manifest).toContain('android:usesCleartextTraffic="false"');
    expect(manifest).toContain("android.content.APP_RESTRICTIONS");
    expect(manifest).toContain("@xml/app_restrictions");
    expect(manifest).toContain(
      "android.permission.FOREGROUND_SERVICE_REMOTE_MESSAGING",
    );
    expect(manifest).toContain(
      "android.permission.REQUEST_IGNORE_BATTERY_OPTIMIZATIONS",
    );
    expect(manifest).toContain(
      'android:foregroundServiceType="remoteMessaging"',
    );
    expect(manifest).toContain(".MqttOnCallForegroundService");
    expect(manifest).toContain(".PageActionReceiver");
    expect(manifest).toContain(".BootCompletedReceiver");
  });

  it("declares every ManagedConfigReader key in app_restrictions.xml", () => {
    const restrictionsXml = fs.readFileSync(
      path.join(
        COMPANION_ROOT,
        "app",
        "src",
        "main",
        "res",
        "xml",
        "app_restrictions.xml",
      ),
      "utf8",
    );

    const expectedKeys = [
      "broker_url",
      "mqtt_topic",
      "mqtt_qos",
      "mqtt_client_id",
      "mqtt_username",
      "mqtt_password",
      "mqtt_keep_alive_seconds",
      "oneuptime_base_url",
      "hmac_secret",
      "custom_ca_pem",
      "client_cert_pem",
      "client_key_pem",
    ];

    for (const key of expectedKeys) {
      expect(restrictionsXml).toContain(`android:key="${key}"`);
    }
  });

  it("documents security properties, offline Gradle build, and MDM deployment in README.md", () => {
    const readme = fs.readFileSync(
      path.join(COMPANION_ROOT, "README.md"),
      "utf8",
    );
    expect(readme).toContain("app_restrictions.xml");
    expect(readme).toContain("X-OneUptime-Signature");
    expect(readme).toContain("--offline");
    expect(readme).toContain("Zero Google Play Services");
  });

  it("ignores .kotlin build metadata and does not commit Kotlin error logs", () => {
    const gitignore = fs.readFileSync(
      path.join(COMPANION_ROOT, ".gitignore"),
      "utf8",
    );
    expect(gitignore).toMatch(/^\.kotlin\/$/m);
    expect(fs.existsSync(path.join(COMPANION_ROOT, ".kotlin"))).toBe(false);
  });
});
