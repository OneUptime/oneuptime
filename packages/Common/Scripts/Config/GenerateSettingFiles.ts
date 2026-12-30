import fs from "fs";
import path from "path";
import {
  ExpectedSettingFile,
  driftedSettingFiles,
  expectedSettingFiles,
} from "../../../../Scripts/Settings/Config/SettingFilesOnDisk";

/*
 * npm run generate-settings (from the repository's root): writes what the
 * list of settings (Scripts/Settings/Config/Settings/) makes - the ADVANCED
 * part of config.example.env, Scripts/Install/SettingRegistry.json, the
 * Helm chart's files/setting-names.txt and the docs' settings reference in
 * each language it is in (#12879). Running it twice changes nothing.
 *
 * npm run generate-settings -- --check writes nothing, and exits 1 naming
 * each file that is not what the list makes.
 */
const root: string = path.resolve(__dirname, "..", "..", "..", "..");

if (process.argv.includes("--check")) {
  const drifted: Array<string> = driftedSettingFiles(root);

  // eslint-disable-next-line no-console
  console.log(
    drifted.length > 0
      ? `Not what the list of settings makes - run npm run generate-settings:\n${drifted.join("\n")}`
      : "Every file the list of settings makes is up to date.",
  );
  process.exitCode = drifted.length > 0 ? 1 : 0;
} else {
  const changed: Array<string> = [];

  for (const file of expectedSettingFiles(root)) {
    const full: string = path.join(root, file.path);
    let current: string | null = null;

    try {
      current = fs.readFileSync(full, "utf8");
    } catch {
      current = null;
    }

    if (current !== file.text) {
      fs.mkdirSync(path.dirname(full), { recursive: true });
      fs.writeFileSync(full, file.text);
      changed.push((file as ExpectedSettingFile).path);
    }
  }

  // eslint-disable-next-line no-console
  console.log(
    changed.length > 0
      ? `Updated:\n${changed.join("\n")}`
      : "Every file the list of settings makes is up to date.",
  );
}
