// Whether an older release of OneUptime runs on the database a newer one
// left: the schema migrations since it, read with git, held to #12888's rule.
// And the backups that release made, to restore instead when it does not.
// `npm run update` checks it before it goes back to an older release, and
// `npm run rollback` hands it the backup to restore (#12887).

const fs = require("fs");
const path = require("path");
const {
  NODE_MIGRATIONS_FILES,
  OWN_MIGRATIONS_FOLDER,
  nodeMigrationsOf,
  migrationsOf,
} = require("./ReleaseMigrations");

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
 * The migrations since the older release are those the newer one has and the
 * older one does not, by the name a database records them under: git reads
 * the files of both, so nothing has to run. What the migrations of the
 * releases before 18.8 take away stands in a record beside the list of them
 * (#18703): their server ran on Node.js, and 18.8 and later do not have its
 * files. The server's own migrations are SQL, read with git. `oneuptime
 * rollback` asks the same (rust/crates/ou-ops/src/rollback_check.rs), and
 * two tables hold both: Tests/Ops/Fixtures/MigrationsOfOlderReleases.json
 * and SqlMigrationsJudged.json.
 *
 * Where git cannot say which migrations a release has, the caller is told
 * why, and says it could not check. A migration that nobody can read stops
 * going back too, and is said to be one: it is taken neither for a yes nor
 * for one that breaks the older release.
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

// Where a release from before 18.8 has its migrations, a class each.
const MIGRATIONS_FOLDER =
  "packages/Common/Server/Infrastructure/Postgres/SchemaMigrations";
// What the migrations of those releases take away, as this release has it.
const TAKE_AWAY_FILE =
  "rust/crates/ou-db-pg/baseline/typeorm_migrations_take_away.json";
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

/*
 * What the migrations of the releases before 18.8 take away, as this
 * script's own release has it: { listed: the names of the finished list and
 * of those it lacks, filesNamedOtherwise, takeAway }. null in a folder
 * without those files.
 */
const nodeMigrationsRecord = () => {
  const read = (file) => {
    return fs.readFileSync(path.join(__dirname, "..", "..", file), "utf8");
  };

  try {
    const record = JSON.parse(read(TAKE_AWAY_FILE));

    return {
      listed: new Set(
        nodeMigrationsOf(read(NODE_MIGRATIONS_FILES[0]))
          .map((migration) => {
            return migration.name;
          })
          .concat(record.alsoRan),
      ),
      filesNamedOtherwise: record.filesNamedOtherwise,
      takeAway: record.takeAway,
    };
  } catch (_error) {
    return null;
  }
};

// The name a database records a migration's file under: `<timestamp>-<Name>.ts` is <Name><timestamp>.
const recordedNameOf = (file, record) => {
  const base = path.posix.basename(file);
  const match = /^(\d{13})-(.+)\.ts$/.exec(base);

  return (
    (record && record.filesNamedOtherwise[base]) || `${match[2]}${match[1]}`
  );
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

/*
 * The schema migrations of the release at `ref`, each as { name, file }: the
 * name a database records it under, and the file git has it in, or null
 * where a release only lists it. null when git cannot list them.
 */
const migrationsAt = (runGit, cwd, ref, contract, record) => {
  const listed = runGit(
    ["ls-tree", "--name-only", ref, "--", `${MIGRATIONS_FOLDER}/`],
    { cwd: cwd },
  );
  const files = String((succeeded(listed) && listed.stdout) || "")
    .split("\n")
    .map((line) => {
      return line.trim();
    })
    .filter((line) => {
      return contract.MIGRATION_FILE.test(path.posix.basename(line));
    });

  if (files.length > 0) {
    return files.map((file) => {
      return { name: recordedNameOf(file, record), file: file };
    });
  }

  const release = migrationsOf({ cwd: cwd, runGit: runGit, commit: ref });

  return (
    release &&
    release.node
      .map((migration) => {
        return { name: migration.name, file: null };
      })
      .concat(
        release.own.map((migration) => {
          return {
            name: `${migration.name}${migration.timestamp}`,
            file: `${OWN_MIGRATIONS_FOLDER}/${migration.timestamp}-${migration.name}.sql`,
          };
        }),
      )
  );
};

/*
 * Whether release `to.version`, at commit `to.ref`, runs on the schema the
 * migrations of release `from.version`, at commit `from.ref`, leave:
 * { checked, reason, since, breaking, unread }. checked is false, with the
 * reason, when git could not say which migrations a release has; since
 * counts those from.ref has and to.ref does not. Of them, breaking lists
 * those that break to.version, as { file, why }, and unread those that
 * nobody could read.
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

  const record = nodeMigrationsRecord();
  const newer = migrationsAt(runGit, cwd, from.ref, contract, record);

  if (!newer) {
    return {
      checked: false,
      reason: `git could not list the schema migrations of ${from.version}`,
    };
  }

  const older = migrationsAt(runGit, cwd, to.ref, contract, record);

  if (!older) {
    return {
      checked: false,
      reason: `git could not list the schema migrations of ${to.version}`,
    };
  }

  const known = new Set(
    older.map((migration) => {
      return migration.name;
    }),
  );
  const since = newer.filter((migration) => {
    return !known.has(migration.name);
  });
  const breaking = [];
  const unread = [];

  for (const migration of since) {
    const named = migration.file
      ? path.posix.basename(migration.file)
      : migration.name;
    let why = null;

    if (record && record.listed.has(migration.name)) {
      const takesAway = record.takeAway[migration.name];

      why = takesAway ? `it ${takesAway}` : null;
    } else {
      const shown =
        migration.file &&
        runGit(["show", `${from.ref}:${migration.file}`], { cwd: cwd });

      if (!succeeded(shown)) {
        unread.push(named);
        continue;
      }

      const source = String(shown.stdout || "");

      why = migration.file.endsWith(".sql")
        ? whySqlBreaks(source, to.version, contract)
        : contract.whyItBreaks(source, to.version);
    }

    if (why) {
      breaking.push({ file: named, why: why });
    }
  }

  return {
    checked: true,
    reason: null,
    since: since.length,
    breaking: breaking,
    unread: unread,
  };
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
 * migrations that break it, and those that nobody could read, and how to go
 * back on a backup instead. `backup` is the newest one `target` made, as
 * ONEUPTIME_ROLLBACK_RESTORE takes it, or null when `folder` holds none.
 */
const refusalLines = (options) => {
  const target = options.target;
  const breaking = options.check.breaking;
  const unread = options.check.unread;
  const lines = [];

  const name = (migrations) => {
    for (const migration of migrations.slice(0, NAMED_AT_MOST)) {
      lines.push(`      ${migration}`);
    }

    if (migrations.length > NAMED_AT_MOST) {
      lines.push(`      and ${migrations.length - NAMED_AT_MOST} more.`);
    }
  };

  if (breaking.length > 0) {
    lines.push(
      breaking.length === 1
        ? `    This schema migration since ${target}, which the database has, breaks it:`
        : `    These ${breaking.length} schema migrations since ${target}, which the database has, break it:`,
    );
    name(
      breaking.map((migration) => {
        return `${migration.file}: ${migration.why}`;
      }),
    );
  }

  if (unread.length > 0) {
    lines.push(
      unread.length === 1
        ? `    This schema migration since ${target}, which the database has, could not be read, so whether ${target} works on what it left is not known:`
        : `    These ${unread.length} schema migrations since ${target}, which the database has, could not be read, so whether ${target} works on what they left is not known:`,
    );
    name(unread);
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
  TAKE_AWAY_FILE,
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
