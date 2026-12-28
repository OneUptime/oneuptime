import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import { translationKey } from "../Translator";
import { InstallKindWords, getInstallKindWords } from "./InstallKindWords";

/*
 * MAKING THE KEY ONEUPTIME RUNS WITH THE DATABASE'S, WHEN THE ONE THE DATA
 * WAS WRITTEN WITH IS LOST FOR GOOD (#13026).
 *
 * The database keeps a known text encrypted with ENCRYPTION_SECRET, and a
 * OneUptime started with another key stops, unless
 * ALLOW_ENCRYPTION_SECRET_MISMATCH=true (#12874, EncryptionKeyCheck). When
 * the old key is really gone, the known text stays under it: the setting
 * had to stay on for good, OneUptime Health warned for good, and a real
 * mismatch later went unnoticed.
 *
 * Adopting the key is the deliberate step that ends that: once a master
 * admin confirms, the known text is written with the ENCRYPTION_SECRET
 * OneUptime runs with, and what still does not decrypt with it is listed -
 * table, column, and the rows it is in - so they know which credentials
 * to enter again. From then on the check protects the install again:
 * ALLOW_ENCRYPTION_SECRET_MISMATCH comes out, and the finding clears.
 *
 *   npm run adopt-encryption-secret -- --apply    Docker Compose
 *   Adopt ENCRYPTION_SECRET, on OneUptime Health  any install, Kubernetes too
 *
 * Both run the adoption of `oneuptime adopt-encryption-secret
 * --database-only` (rust/crates/ou-ops/src/encryption_secret.rs).
 * Never while ENCRYPTION_SECRET_PREVIOUS is set: a rotation is under way,
 * and it marks the database as the new key's itself.
 *
 * Pure, with no Node or browser APIs: the server and the Admin Dashboard
 * read it.
 */

// What a master admin types before the key is adopted, on the page and in a terminal.
export const ENCRYPTION_SECRET_ADOPTION_CONFIRMATION_WORD: string = "adopt";

// The rows of a column listed by their name and id: the first ones, by id.
export const ENCRYPTION_SECRET_ADOPTION_MOST_LISTED: number = 50;

/*
 * How long the Health page's button reads stored values before it answers:
 * on a large database the list may be longer, and the dry run in a
 * terminal reads them all.
 */
export const ENCRYPTION_SECRET_ADOPTION_HEALTH_READ_SECONDS: number = 20;

// A row holding a stored value that does not decrypt with ENCRYPTION_SECRET.
export interface UndecryptableRow {
  id: string;
  // Its name, when its table has one.
  name?: string | undefined;
  projectId?: string | undefined;
}

// The stored values of one column that do not decrypt, and the first of their rows.
export interface UndecryptableColumn {
  table: string;
  column: string;
  // How many rows hold a value of it that does not decrypt.
  count: number;
  // The first of them, by id: at most ENCRYPTION_SECRET_ADOPTION_MOST_LISTED.
  rows: Array<UndecryptableRow>;
}

// What adopting the key answers.
export interface EncryptionSecretAdoptionAnswer {
  // Whether this run wrote the known text: false when ENCRYPTION_SECRET already was the database's key.
  isWritten: boolean;
  undecryptable: Array<UndecryptableColumn>;
  // Whether every table was read: false when the reading stopped at its time.
  isComplete: boolean;
}

/*
 * What the Health page's button says once it ran, in words the Admin
 * Dashboard's locales hold. A terminal says the same in English
 * (oneuptime adopt-encryption-secret).
 */
export const ENCRYPTION_SECRET_ADOPTION_WORDS: {
  adopted: string;
  alreadyTheKey: string;
  allDecrypt: string;
  listed: string;
  incomplete: string;
  hashedOnly: string;
} = {
  adopted: translationKey(
    "ENCRYPTION_SECRET is now the key this database is encrypted with. Take ALLOW_ENCRYPTION_SECRET_MISMATCH out and restart OneUptime: from then on it checks this key at every start.",
  ),
  alreadyTheKey: translationKey(
    "ENCRYPTION_SECRET already is the key this database is encrypted with: nothing was changed.",
  ),
  allDecrypt: translationKey("Every stored value decrypts with it."),
  listed: translationKey(
    "These stored values do not decrypt with it, so OneUptime reads them as empty: enter each again, or make a new one.",
  ),
  incomplete: translationKey(
    "OneUptime stopped reading after {{seconds}} seconds, so there may be more. To list them all, run npm run adopt-encryption-secret on Docker Compose, or oneuptime adopt-encryption-secret --database-only in an app pod on Kubernetes: neither changes anything.",
  ),
  hashedOnly: translationKey(
    "Passwords, API keys, the master API key, SCIM bearer tokens and blocklist feed secrets are kept only as a hash made with the key, so none of them is listed: those made before ENCRYPTION_SECRET changed no longer match. Users whose password is refused reset it, and you make new keys, tokens and feed secrets.",
  ),
};

/*
 * The words of ENCRYPTION_SECRET_ADOPTION_WORDS whose steps the standalone
 * quickstart (compose.quickstart.yml, #13405) does not have: no
 * config.env, npm run adopt-encryption-secret or app pod. Its settings are
 * in the .env beside compose.quickstart.yml, which
 * docker compose -f compose.quickstart.yml up -d applies. Its app reads
 * ENCRYPTION_SECRET and DATABASE_PASSWORD from the server-secrets volume,
 * whose files its environment names (ENCRYPTION_SECRET_FILE,
 * DATABASE_PASSWORD_FILE), so a command run in it with docker compose exec
 * reads them too. Every other install reads the words for both
 * (InstallKindWords).
 */
export const ENCRYPTION_SECRET_ADOPTION_WORDS_ON: {
  adopted: InstallKindWords;
  incomplete: InstallKindWords;
} = {
  adopted: {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "ENCRYPTION_SECRET is now the key this database is encrypted with. Take ALLOW_ENCRYPTION_SECRET_MISMATCH out of .env beside compose.quickstart.yml and run docker compose -f compose.quickstart.yml up -d: from then on it checks this key at every start.",
    ),
  },
  incomplete: {
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "OneUptime stopped reading after {{seconds}} seconds, so there may be more. To list them all, run docker compose -f compose.quickstart.yml exec app oneuptime adopt-encryption-secret --database-only beside compose.quickstart.yml: it changes nothing.",
    ),
  },
};

// One of those words, for the install named: its own, or the words for both.
export const getEncryptionSecretAdoptionWords: (data: {
  words: keyof typeof ENCRYPTION_SECRET_ADOPTION_WORDS_ON;
  installKind: ServerInstallKind | null | undefined;
}) => string = (data: {
  words: keyof typeof ENCRYPTION_SECRET_ADOPTION_WORDS_ON;
  installKind: ServerInstallKind | null | undefined;
}): string => {
  return getInstallKindWords({
    installKind: data.installKind,
    both: ENCRYPTION_SECRET_ADOPTION_WORDS[data.words],
    byInstallKind: ENCRYPTION_SECRET_ADOPTION_WORDS_ON[data.words],
  });
};

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const textOf: (value: unknown) => string | undefined = (
  value: unknown,
): string | undefined => {
  return typeof value === "string" && value ? value.slice(0, 500) : undefined;
};

const readRow: (value: unknown) => UndecryptableRow | null = (
  value: unknown,
): UndecryptableRow | null => {
  if (!isObject(value) || !textOf(value["id"])) {
    return null;
  }

  const name: string | undefined = textOf(value["name"]);
  const projectId: string | undefined = textOf(value["projectId"]);

  return {
    id: textOf(value["id"])!,
    ...(name ? { name: name } : {}),
    ...(projectId ? { projectId: projectId } : {}),
  };
};

const readColumn: (value: unknown) => UndecryptableColumn | null = (
  value: unknown,
): UndecryptableColumn | null => {
  if (
    !isObject(value) ||
    !textOf(value["table"]) ||
    !textOf(value["column"]) ||
    typeof value["count"] !== "number" ||
    !Number.isInteger(value["count"]) ||
    value["count"] < 1
  ) {
    return null;
  }

  const rows: Array<UndecryptableRow> = Array.isArray(value["rows"])
    ? value["rows"]
        .map(readRow)
        .filter((row: UndecryptableRow | null): row is UndecryptableRow => {
          return row !== null;
        })
        .slice(0, ENCRYPTION_SECRET_ADOPTION_MOST_LISTED)
    : [];

  return {
    table: textOf(value["table"])!,
    column: textOf(value["column"])!,
    count: value["count"],
    rows: rows,
  };
};

// What adopting the key answered, read in a browser, or null when it is not one.
export const parseEncryptionSecretAdoptionAnswer: (
  value: unknown,
) => EncryptionSecretAdoptionAnswer | null = (
  value: unknown,
): EncryptionSecretAdoptionAnswer | null => {
  if (
    !isObject(value) ||
    typeof value["isWritten"] !== "boolean" ||
    typeof value["isComplete"] !== "boolean" ||
    !Array.isArray(value["undecryptable"])
  ) {
    return null;
  }

  return {
    isWritten: value["isWritten"],
    isComplete: value["isComplete"],
    undecryptable: value["undecryptable"]
      .map(readColumn)
      .filter(
        (column: UndecryptableColumn | null): column is UndecryptableColumn => {
          return column !== null;
        },
      ),
  };
};
