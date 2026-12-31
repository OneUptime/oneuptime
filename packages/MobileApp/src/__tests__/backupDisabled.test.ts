import { describe, expect, test } from "@jest/globals";
import appConfig from "../../app.json";
import {
  AndroidManifestDocument,
  withBackupDisabledInManifest,
} from "../../plugins/withBackupDisabled";

describe("withBackupDisabled Expo config plugin", () => {
  test("is registered in app.json plugins", () => {
    expect(appConfig.expo.plugins).toContain("./plugins/withBackupDisabled");
  });

  test("sets android:allowBackup to false on every application element", () => {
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
  });
});
