import {
  EncryptionSecret,
  EncryptionSecretPrevious,
} from "Common/Server/EnvironmentConfig";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import EncryptionSecretRotation, {
  RotationOutcome,
} from "Common/Server/Utils/EncryptionSecretRotation/EncryptionSecretRotation";

/*
 * Rotates ENCRYPTION_SECRET on an install that holds data (#12875): every
 * value ENCRYPTION_SECRET_PREVIOUS encrypted is encrypted again with
 * ENCRYPTION_SECRET (EncryptionSecretRotation). Run in the app image, with
 * the settings OneUptime runs with:
 *
 *   node RotateEncryptionSecret.js           a dry run: counts, changes nothing
 *   node RotateEncryptionSecret.js --apply   the rotation
 *
 * `npm run rotate-encryption-secret` runs it on Docker Compose
 * (Scripts/Install/RotateEncryptionSecret.js), and the Helm chart's rotation
 * Job on Kubernetes (encryptionSecretRotation.runJob). Exits 0 when it is
 * done, 2 for a usage it does not know, 3 when a key is not the database's
 * (nothing changed), 4 when it is to be run again, and 1 on any other error.
 *
 * It connects to Postgres as OneUptime does: where OneUptime applies the
 * schema migrations at start (Docker Compose), so does this, first; where
 * a migrate Job applies them (the Helm chart), it waits for them.
 */

const USAGE: string =
  "Usage: node RotateEncryptionSecret.js [--apply]\n\nWithout --apply, a dry run: it counts what a rotation re-encrypts and changes nothing. With --apply, every value ENCRYPTION_SECRET_PREVIOUS encrypted is encrypted again with ENCRYPTION_SECRET.";

const EXIT_USAGE: number = 2;

const rotate: () => Promise<number> = async (): Promise<number> => {
  const args: Array<string> = process.argv.slice(2);
  const unknown: Array<string> = args.filter((arg: string): boolean => {
    return arg !== "--apply";
  });

  if (unknown.length > 0 || args.includes("--help")) {
    process.stderr.write(`${USAGE}\n`);
    return EXIT_USAGE;
  }

  try {
    const outcome: RotationOutcome = await EncryptionSecretRotation.runOn(
      await PostgresAppInstance.connect(),
      {
        apply: args.includes("--apply"),
        currentSecret: EncryptionSecret.toString(),
        previousSecret: EncryptionSecretPrevious
          ? EncryptionSecretPrevious.toString()
          : null,
        output: (line: string): void => {
          process.stdout.write(`${line}\n`);
        },
      },
    );

    return outcome;
  } finally {
    await PostgresAppInstance.disconnect().catch(() => {
      // Exiting either way.
    });
  }
};

rotate()
  .then((code: number) => {
    return process.exit(code);
  })
  .catch((err: Error) => {
    process.stderr.write(
      `The rotation stopped: ${err?.message || String(err)}\nWhat it re-encrypted stays re-encrypted, and OneUptime reads both keys meanwhile: run it again to carry on.\n`,
    );
    return process.exit(1);
  });
