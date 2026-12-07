import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import EncryptionSecretAdoption, {
  AdoptionOutcome,
  AdoptionResult,
} from "Common/Server/Utils/EncryptionSecretRotation/EncryptionSecretAdoption";

/*
 * Makes the ENCRYPTION_SECRET OneUptime runs with the key its database is
 * encrypted with, when the key the data was written with is lost for good
 * (#13026, EncryptionSecretAdoption): the database's key check is written
 * with it, and what still does not decrypt with it is listed. Run in the
 * app image, with the settings OneUptime runs with:
 *
 *   node AdoptEncryptionSecret.js           a dry run: lists, changes nothing
 *   node AdoptEncryptionSecret.js --apply   the key check written
 *
 * `npm run adopt-encryption-secret` runs it on Docker Compose
 * (Scripts/Install/AdoptEncryptionSecret.js), after asking. On Kubernetes,
 * OneUptime Health's button runs the same in the server, after asking; the
 * dry run is `kubectl exec` into an app pod. Exits 0 when it is done, 2 for
 * a usage it does not know, 3 when ENCRYPTION_SECRET_PREVIOUS is set
 * (nothing changed), and 1 on any other error.
 *
 * It connects to Postgres as OneUptime does: where OneUptime applies the
 * schema migrations at start (Docker Compose), so does this, first; where
 * a migrate Job applies them (the Helm chart), it waits for them.
 */

const USAGE: string =
  "Usage: node AdoptEncryptionSecret.js [--apply]\n\nWithout --apply, a dry run: it says whether ENCRYPTION_SECRET is the key the database is encrypted with, and lists the stored values that do not decrypt with it, changing nothing. With --apply, ENCRYPTION_SECRET is made the database's key: do this only when the key the data was written with is lost for good.";

const EXIT_USAGE: number = 2;

const adopt: () => Promise<number> = async (): Promise<number> => {
  const args: Array<string> = process.argv.slice(2);
  const unknown: Array<string> = args.filter((arg: string): boolean => {
    return arg !== "--apply";
  });

  if (unknown.length > 0) {
    process.stderr.write(`${USAGE}\n`);
    return EXIT_USAGE;
  }

  try {
    const result: AdoptionResult = await EncryptionSecretAdoption.runOn(
      await PostgresAppInstance.connect(),
      {
        apply: args.includes("--apply"),
        output: (line: string): void => {
          process.stdout.write(`${line}\n`);
        },
      },
    );

    return result.outcome === AdoptionOutcome.Done
      ? AdoptionOutcome.Done
      : AdoptionOutcome.Refused;
  } finally {
    await PostgresAppInstance.disconnect().catch(() => {
      // Exiting either way.
    });
  }
};

adopt()
  .then((code: number) => {
    return process.exit(code);
  })
  .catch((err: Error) => {
    process.stderr.write(
      `The adoption of ENCRYPTION_SECRET stopped: ${err?.message || String(err)}\nRun it again: it writes the key check only when it is not written yet, and lists what does not decrypt.\n`,
    );
    return process.exit(1);
  });
