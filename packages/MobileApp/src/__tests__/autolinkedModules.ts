import { execFileSync } from "node:child_process";
import path from "node:path";

export const APP_ROOT: string = path.resolve(__dirname, "../..");

export interface AutolinkedModule {
  packageName: string;
  // Of an Android build.
  projects?: Array<{
    name: string;
    sourceDir: string;
    modules: Array<{ classifier: string }>;
  }>;
  // Of an iOS build.
  pods?: Array<{ podName: string; podspecDir: string }>;
  modules?: Array<{ class: string }>;
  appDelegateSubscribers?: Array<string>;
}

/** The native modules Expo links into a build, from the command the build itself runs. */
export function autolinkedModules(platform: string): Array<AutolinkedModule> {
  const output: string = execFileSync(
    process.execPath,
    [
      require.resolve(
        "expo-modules-autolinking/bin/expo-modules-autolinking.js",
        {
          paths: [APP_ROOT],
        },
      ),
      "resolve",
      "--platform",
      platform,
      "--json",
    ],
    { cwd: APP_ROOT, encoding: "utf8" },
  );
  return (JSON.parse(output) as { modules: Array<AutolinkedModule> }).modules;
}
