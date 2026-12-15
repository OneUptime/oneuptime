// Whether an older release of OneUptime runs on the database a newer one
// left: the schema migrations since it, read with git, held to #12888's rule.
// And the backups that release made, to restore instead when it does not.
// `npm run update` checks it before it goes back to an older release, and
// `npm run rollback` hands it the backup to restore (#12887).

const fs = require("fs");
const path = require("path");

/*
 * WHY
 *
 * Going back to an older release leaves the database as the newer one left
 * it: OneUptime runs no migration backwards, and keeps what was written
 * since. The older release starts there (SchemaMigrationWait lets it), and
 * works as long as no migration since it dropped, renamed or retyped what it
 * still uses. Migrations hold to that from #12888 on: one that drops what a
 * release before stopped using says since when, with
 * `// contract: unused since X.Y.Z`, and a release older than X.Y.Z still
 * uses it. One from before the rule that drops, renames or retypes something
 * is taken to break every release before it (whyItBreaks).
 *
 * The migrations since the older release are those the newer release's
 * commit has in packages/Common/Server/Infrastructure/Postgres/SchemaMigrations
 * and the older one's does not, by file name: git reads both, so nothing has
 * to run. Where it cannot, the caller is told why, and says it could not
 * check: it never takes that for a yes.
 *
 * When one breaks the older release, it goes back on a backup it made
 * instead: backup.sh names each backup for the release that made it
 * (Scripts/Install/BackupDumps.sh), so the newest one of that release is the
 * one to restore.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts. Scripts/Postgres/MigrationContract.js reads the
 * migrations; it is loaded only to check, so npm run update runs without it.
 */

const MIGRATIONS_FOLDER =
  "packages/Common/Server/Infrastructure/Postgres/SchemaMigrations";
const RUST_MIGRATIONS_TSV =
  "rust/crates/ou-db-pg/baseline/typeorm_migrations.tsv";
const RUST_MIGRATIONS_FOLDER = "rust/crates/ou-db-pg/migrations";
const RUST_SQL_MIGRATION_FILE = /^(\d{13})-.+\.sql$/;
const MIGRATION_TIMESTAMP = /^(\d{13})-/;
const SYNTHETIC_TSV_ENTRY = /^(\d{13})-(.+)\.sql$/;
const SQL_CONTRACT_MARKER =
  /\bcontract:\s*unused since\s+v?(\d+\.\d+\.\d+)\b/gi;

// As Scripts/Install/BackupDumps.sh names a dump: db-2026-12-04T0215Z-v18.3.0.backup.
const DATED_BACKUP =
  /^(db|before-restore)-(\d{4})-(\d{2})-(\d{2})T(\d{2})(\d{2})Z-v([0-9A-Za-z][0-9A-Za-z._+-]*)\.backup$/;

// Where to read how to roll back, and when to restore instead.
const ROLLING_BACK_URL =
  "https://oneuptime.com/docs/installation/upgrading#rolling-back";

/*
 * The command that goes back (Rollback.js), which it hands Update.js: what
 * a rollback stopped there says to run again names it, as an upgrade's
 * names npm run upgrade (#13098). npm run update would go to no older
 * release, run no rollback check and restore no backup.
 */
const ROLLBACK_COMMAND = "npm run rollback";

// How many of the migrations that break it are named, at most.
const NAMED_AT_MOST = 5;

const succeeded = (result) => {
  return Boolean(result) && !result.error && result.status === 0;
};

// What reads a migration (#12888), or null when this folder does not have it.
const migrationContract = () => {
  try {
    return require("../Postgres/MigrationContract");
  } catch (_error) {
    return null;
  }
};

// The 13-digit timestamp prefix of a migration file path, or null.
const timestampOf = (file) => {
  const match = MIGRATION_TIMESTAMP.exec(
    path.posix.basename(String(file || "")),
  );

  return match ? match[1] : null;
};

// Strips SQL line/block comments (collecting them for contract markers) while
// preserving quoted identifiers and string literals.
const scanSql = (source) => {
  const text = String(source || "");
  const comments = [];
  let sql = "";
  let index = 0;

  while (index < text.length) {
    const ch = text[index];
    const next = text[index + 1];

    if (ch === "-" && next === "-") {
      const end = text.indexOf("\n", index + 2);
      const stop = end === -1 ? text.length : end;

      comments.push(text.slice(index + 2, stop));
      sql += "\n";
      index = stop === text.length ? stop : stop + 1;
    } else if (ch === "/" && next === "*") {
      let depth = 1;
      let pos = index + 2;

      while (pos < text.length && depth > 0) {
        if (text[pos] === "/" && text[pos + 1] === "*") {
          depth += 1;
          pos += 2;
        } else if (text[pos] === "*" && text[pos + 1] === "/") {
          depth -= 1;
          pos += 2;
        } else {
          pos += 1;
        }
      }

      comments.push(text.slice(index + 2, Math.max(index + 2, pos - 2)));
      sql += " ";
      index = pos;
    } else if (ch === "'" || ch === '"') {
      const quote = ch;

      sql += ch;
      index += 1;
      while (index < text.length) {
        const current = text[index];

        sql += current;
        index += 1;
        if (current === quote) {
          if (text[index] === quote) {
            sql += text[index];
            index += 1;
          } else {
            break;
          }
        }
      }
    } else {
      sql += ch;
      index += 1;
    }
  }

  return { sql: sql, comments: comments };
};

// Why OneUptime `version` cannot run on the schema a raw `.sql` migration
// leaves, or null when it can (mirroring MigrationContract.whyItBreaks for SQL).
const whySqlBreaks = (source, version, contract) => {
  const scanned = scanSql(source);
  const releases = [];

  for (const comment of scanned.comments) {
    let match;

    SQL_CONTRACT_MARKER.lastIndex = 0;
    while ((match = SQL_CONTRACT_MARKER.exec(comment)) !== null) {
      if (releases.indexOf(match[1]) === -1) {
        releases.push(match[1]);
      }
    }
  }

  if (releases.length > 0) {
    releases.sort(contract.compareVersions);
    const marker = releases[releases.length - 1];

    return contract.compareVersions(version, marker) < 0
      ? `it drops what OneUptime has not used since ${marker}, and ${version} is older`
      : null;
  }

  const up = contract.statementsOf([scanned.sql]);
  const changes = contract.contractChangesOf({
    up: up,
    down: [],
    marker: null,
    markerProblem: null,
  });

  return changes.length > 0 ? `it ${changes[0].says}` : null;
};

// The schema migrations a commit has, as paths (Node `.ts` files, or Rust
// baseline TSV entries paired with `rust/crates/ou-db-pg/migrations/*.sql`),
// or null when git cannot list them.
const migrationsAt = (runGit, cwd, ref, contract) => {
  const migrationFile = (contract || migrationContract()).MIGRATION_FILE;
  const listed = runGit(
    ["ls-tree", "--name-only", ref, "--", `${MIGRATIONS_FOLDER}/`],
    { cwd: cwd },
  );

  if (succeeded(listed)) {
    const files = String(listed.stdout || "")
      .split("\n")
      .map((line) => {
        return line.trim();
      })
      .filter((line) => {
        return migrationFile.test(path.posix.basename(line));
      });

    if (files.length > 0) {
      return files;
    }
  }

  const sqlByTimestamp = new Map();
  const listedSql = runGit(
    ["ls-tree", "--name-only", ref, "--", `${RUST_MIGRATIONS_FOLDER}/`],
    { cwd: cwd },
  );
  const rustSqlFiles = [];

  if (succeeded(listedSql)) {
    const lines = String(listedSql.stdout || "")
      .split("\n")
      .map((line) => {
        return line.trim();
      })
      .filter((line) => {
        return RUST_SQL_MIGRATION_FILE.test(path.posix.basename(line));
      });

    for (const file of lines) {
      const ts = timestampOf(file);

      rustSqlFiles.push(file);
      if (ts) {
        if (!sqlByTimestamp.has(ts)) {
          sqlByTimestamp.set(ts, []);
        }

        sqlByTimestamp.get(ts).push(file);
      }
    }
  }

  const tsv = runGit(["show", `${ref}:${RUST_MIGRATIONS_TSV}`], { cwd: cwd });
  const entries = [];
  const usedSql = new Set();

  if (succeeded(tsv)) {
    for (const line of String(tsv.stdout || "").split(/\r?\n/)) {
      const match = /^(\d{13})\t(\S+)/.exec(line.trim());

      if (!match) {
        continue;
      }

      const ts = match[1];
      const name = match[2];
      const candidates = sqlByTimestamp.get(ts) || [];
      const realSql = candidates.find((candidate) => {
        return !usedSql.has(candidate);
      });

      if (realSql) {
        usedSql.add(realSql);
        entries.push(realSql);
      } else {
        entries.push(`${ts}-${name}.sql`);
      }
    }
  }

  for (const file of rustSqlFiles) {
    if (!usedSql.has(file)) {
      entries.push(file);
    }
  }

  return entries.length > 0 ? entries : null;
};

/*
 * Whether release `to.version`, at commit `to.ref`, runs on the schema the
 * migrations of release `from.version`, at commit `from.ref`, leave:
 * { checked, reason, since, breaking }. checked is false, with the reason,
 * when git could not read what it needs; since counts the migrations
 * from.ref has and to.ref does not; breaking lists those that break
 * to.version: { file, why }.
 */
const checkGoingBack = (options) => {
  const runGit = options.runGit;
  const cwd = options.cwd;
  const from = options.from;
  const to = options.to;

  if (!from.ref || !to.ref) {
    return {
      checked: false,
      reason: options.unreadable || "git cannot read the releases here",
    };
  }

  const contract = migrationContract();

  if (!contract) {
    return {
      checked: false,
      reason:
        "this folder has no Scripts/Postgres/MigrationContract.js, which reads them",
    };
  }

  const newer = migrationsAt(runGit, cwd, from.ref, contract);

  if (!newer) {
    return {
      checked: false,
      reason: `git could not list the schema migrations of ${from.version}`,
    };
  }

  const older = migrationsAt(runGit, cwd, to.ref, contract);

  if (!older) {
    return {
      checked: false,
      reason: `git could not list the schema migrations of ${to.version}`,
    };
  }

  const bothTypeScript =
    newer.every((file) => {
      return file.endsWith(".ts");
    }) &&
    older.every((file) => {
      return file.endsWith(".ts");
    });
  const olderIsTypeScript = older.every((file) => {
    return file.endsWith(".ts");
  });

  let since = [];

  if (bothTypeScript) {
    const known = new Set(
      older.map((file) => {
        return path.posix.basename(file);
      }),
    );

    since = newer.filter((file) => {
      return !known.has(path.posix.basename(file));
    });
  } else {
    const knownBasenames = new Set(
      older.map((file) => {
        return path.posix.basename(file);
      }),
    );
    const remainingByTimestamp = new Map();

    for (const file of older) {
      const ts = timestampOf(file);

      if (ts) {
        remainingByTimestamp.set(ts, (remainingByTimestamp.get(ts) || 0) + 1);
      }
    }

    const unmatched = [];

    for (const file of newer) {
      const base = path.posix.basename(file);
      const ts = timestampOf(file);

      if (knownBasenames.has(base)) {
        if (ts && remainingByTimestamp.get(ts) > 0) {
          remainingByTimestamp.set(ts, remainingByTimestamp.get(ts) - 1);
        }
        continue;
      }

      unmatched.push(file);
    }

    for (const file of unmatched) {
      const ts = timestampOf(file);

      if (ts && remainingByTimestamp.get(ts) > 0) {
        remainingByTimestamp.set(ts, remainingByTimestamp.get(ts) - 1);
        continue;
      }

      // A historical TypeORM migration whose class-name timestamp differs from
      // its `.ts` file timestamp (e.g. 1754671483948-MigrationName.ts recording
      // RenameSubscriberNotificationFailedReasonToStatusMessage1754484441976):
      // check whether `to.ref` already defines that migration class.
      if (olderIsTypeScript && file.indexOf("/") === -1) {
        const parsed = SYNTHETIC_TSV_ENTRY.exec(file);

        if (parsed) {
          const found = runGit(
            [
              "grep",
              "-F",
              "-l",
              parsed[2],
              to.ref,
              "--",
              `${MIGRATIONS_FOLDER}/`,
            ],
            { cwd: cwd },
          );

          if (succeeded(found) && String(found.stdout || "").trim()) {
            continue;
          }
        }
      }

      since.push(file);
    }
  }

  const breaking = [];

  for (const file of since) {
    const shown = runGit(["show", `${from.ref}:${file}`], { cwd: cwd });
    let why;

    if (!succeeded(shown)) {
      why = "git could not read it";
    } else if (file.endsWith(".sql")) {
      why = whySqlBreaks(String(shown.stdout || ""), to.version, contract);
    } else {
      why = contract.whyItBreaks(String(shown.stdout || ""), to.version);
    }

    if (why) {
      breaking.push({ file: path.posix.basename(file), why: why });
    }
  }

  return { checked: true, reason: null, since: since.length, breaking };
};

// The version a backup's name says made it, or null.
const versionOfBackup = (name) => {
  const match = DATED_BACKUP.exec(path.basename(String(name || "")));

  return match && match[7] !== "unknown" ? match[7] : null;
};

// When a dated backup was made, written YYYY-MM-DDTHHMM, for sorting.
const madeAt = (name) => {
  const match = DATED_BACKUP.exec(name);

  return `${match[2]}-${match[3]}-${match[4]}T${match[5]}${match[6]}`;
};

/*
 * A backups folder as backup.sh and restore.sh resolve it
 * (resolve_backup_directory): ./Backups by default, under the folder they
 * run in; /Backups is ./Backups unless there is such a folder at the root.
 */
const backupsFolderOf = (cwd, value, fileSystem) => {
  const folder = String(value || "").trim() || "./Backups";

  if (folder === "/Backups" && !(fileSystem || fs).existsSync("/Backups")) {
    return path.join(cwd, "Backups");
  }

  return path.isAbsolute(folder)
    ? folder
    : path.join(cwd, folder.replace(/^\.\//, ""));
};

/*
 * The backups in a folder that `version` made, newest first: the ones of
 * npm run backup, and the ones restore.sh saves before it replaces the
 * database.
 */
const backupsMadeBy = (folder, version, fileSystem) => {
  let names = [];

  try {
    names = (fileSystem || fs).readdirSync(folder);
  } catch (_error) {
    return [];
  }

  return names
    .filter((name) => {
      return DATED_BACKUP.test(name) && versionOfBackup(name) === version;
    })
    .sort((a, b) => {
      return madeAt(b).localeCompare(madeAt(a)) || a.localeCompare(b);
    });
};

/*
 * The lines under the line that stops going back to `target`: the schema
 * migrations that break it, and how to go back on a backup instead. `backup`
 * is the newest one `target` made, as ONEUPTIME_ROLLBACK_RESTORE takes it,
 * or null when `folder` holds none.
 */
const refusalLines = (options) => {
  const target = options.target;
  const breaking = options.check.breaking;
  const lines = [
    breaking.length === 1
      ? `    This schema migration since ${target}, which the database has, breaks it:`
      : `    These ${breaking.length} schema migrations since ${target}, which the database has, break it:`,
  ];

  for (const migration of breaking.slice(0, NAMED_AT_MOST)) {
    lines.push(`      ${migration.file}: ${migration.why}`);
  }

  if (breaking.length > NAMED_AT_MOST) {
    lines.push(`      and ${breaking.length - NAMED_AT_MOST} more.`);
  }

  if (options.backup) {
    lines.push(
      `    Go back with ${options.backup}, the newest backup ${target} made, instead. It takes the database's place, so what was written since that backup is lost:`,
    );
    lines.push(
      `       ONEUPTIME_ROLLBACK_RESTORE=${options.backup} npm run rollback`,
    );
  } else {
    lines.push(
      `    ${options.folder} holds no backup ${target} made. Go back with the one you took before upgrading from ${target} instead. It takes the database's place, so what was written since that backup is lost:`,
    );
    lines.push(
      `       ONEUPTIME_ROLLBACK_TO=${target} ONEUPTIME_ROLLBACK_RESTORE=<that backup> npm run rollback`,
    );
  }

  lines.push(
    `    Or stay on ${options.from}. How to roll back: ${ROLLING_BACK_URL}`,
  );

  return lines;
};

module.exports = {
  MIGRATIONS_FOLDER,
  RUST_MIGRATIONS_FOLDER,
  ROLLING_BACK_URL,
  ROLLBACK_COMMAND,
  migrationsAt,
  whySqlBreaks,
  checkGoingBack,
  versionOfBackup,
  backupsFolderOf,
  backupsMadeBy,
  refusalLines,
};
