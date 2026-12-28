import { syncServerLocales } from "./ServerLocales";

/*
 * npm run i18n:server-sync (from the repository's root): en.json of the
 * server's locale set from the sentences its code and email templates look
 * up, and every other language aligned to it - a new sentence in English,
 * to be translated, a sentence no longer looked up gone. Running it twice
 * changes nothing. See Common/Server/Locales/README.md.
 *
 * Pass --check (npm run i18n:server-check) to verify in CI without writing:
 * exits non-zero if any server locale file is out of sync.
 */
const checkOnly: boolean = process.argv.includes("--check");
const changed: Array<string> = syncServerLocales({ dryRun: checkOnly });

if (checkOnly) {
  if (changed.length > 0) {
    // eslint-disable-next-line no-console
    console.error(
      `Server locale files are out of sync (${changed.length}):\n${changed.join("\n")}\n\nRun 'npm run i18n:server-sync' and translate any new English entries.`,
    );
    process.exit(1);
  }

  // eslint-disable-next-line no-console
  console.log("The server's locale files are in sync.");
  process.exit(0);
}

// eslint-disable-next-line no-console
console.log(
  changed.length > 0
    ? `Updated:\n${changed.join("\n")}`
    : "The server's locale files are up to date.",
);
