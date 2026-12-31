import { describe, expect, test } from "@jest/globals";
import appConfig from "../../app.json";
import {
  AndroidManifestDocument,
  DATA_EXTRACTION_RULES_XML,
  withBackupDisabledInManifest,
} from "../../plugins/withBackupDisabled";

describe("withBackupDisabled Expo config plugin", () => {
  test("is registered in app.json plugins", () => {
    expect(appConfig.expo.plugins).toContain("./plugins/withBackupDisabled");
  });

  test("disables Android backup and device-transfer extraction on every application element", () => {
    const manifest: AndroidManifestDocument = {
      manifest: {
        application: [
          {
            $: {
              "android:name": ".MainApplication",
              "android:allowBackup": "true",
            },
          },
        ],
      },
    };

    const result: AndroidManifestDocument =
      withBackupDisabledInManifest(manifest);

    expect(result.manifest.application?.[0]?.$?.["android:allowBackup"]).toBe(
      "false",
    );
    expect(
      result.manifest.application?.[0]?.$?.["android:fullBackupContent"],
    ).toBe("false");
    expect(
      result.manifest.application?.[0]?.$?.["android:dataExtractionRules"],
    ).toBe("@xml/data_extraction_rules");
    expect(DATA_EXTRACTION_RULES_XML).toContain("<cloud-backup>");
    expect(DATA_EXTRACTION_RULES_XML).toContain("<device-transfer>");
    expect(DATA_EXTRACTION_RULES_XML).toContain('domain="sharedpref"');
    expect(DATA_EXTRACTION_RULES_XML).toContain('domain="database"');
  });
});
