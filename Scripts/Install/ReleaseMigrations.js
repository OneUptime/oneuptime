// The schema migrations a release's server runs as it starts, read from the
// release's own files, and how many of them a database lacks (#18706).

const fs = require("fs");
const path = require("path");

/*
 * WHY
 *
 * Whether an update backs up first, and what npm run upgrade says is coming,
 * stands on what the new release does to the database as it starts. Its
 * server runs two lists, one after the other:
 *
 * - The migrations of the releases before 18.8, whose server ran on Node.js.
 *   That list is finished: typeorm_migrations.tsv, or, in one of those
 *   releases, SchemaMigrations/Index.ts. A database has them in
 *   public.migrations.
 * - Its own, which grows with each release: the files in
 *   rust/crates/ou-db-pg/migrations. A database has them by name in
 *   public.ou_schema_migrations.
 *
 * The update that reads them is the one of the release before, so the files
 * stay where they are and keep their names: Tests/Ops/PreUpgradeBackup.test.js
 * holds them to the list the server runs. A list that is not there, or empty,
 * says nothing: the count is then unknown, which is never taken for none.
 *
 * oneuptime update reads the same (rust/crates/ou-ops/src/release_migrations.rs),
 * and both are held to Tests/Ops/Fixtures/MigrationsBeforeAnUpdate.json.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

// Where a release lists the migrations of the releases before 18.8.
const NODE_MIGRATIONS_FILES = [
  "rust/crates/ou-db-pg/baseline/typeorm_migrations.tsv",
  "packages/Common/Server/Infrastructure/Postgres/SchemaMigrations/Index.ts",
  "Common/Server/Infrastructure/Postgres/SchemaMigrations/Index.ts",
];

// Where it has its server's own, a file each: <13-digit-timestamp>-<Name>.sql.
const OWN_MIGRATIONS_FOLDER = "rust/crates/ou-db-pg/migrations";
const OWN_MIGRATION_FILE = /^(\d{13})-(.+)\.sql$/;

const LIST_START = "export default [";

const succeeded = (result) => {
  return Boolean(result) && !result.error && result.status === 0;
};

/*
 * Pure: the migrations a list of the releases before 18.8 names, as
 * { timestamp, name }: typeorm_migrations.tsv's lines
 * (`<13 digits>\t<name>`), or the classes of a SchemaMigrations/Index.ts
 * (`export default [ ... ]`), whose names end with their timestamp. null when
 * it names none either way.
 */
const nodeMigrationsOf = (source) => {
  const raw = String(source || "");
  const text = raw
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/\/\/[^\n]*/g, " ");
  const start = text.indexOf(LIST_START);
  const found = [];

  if (start !== -1) {
    const end = text.indexOf("]", start);
    const list = text.slice(
      start + LIST_START.length,
      end === -1 ? text.length : end,
    );

    for (const name of list.match(/[A-Za-z_$][\w$]*/g) || []) {
      const timestamp = /(\d{13})$/.exec(name);

      if (timestamp) {
        found.push({ timestamp: Number(timestamp[1]), name: name });
      }
    }
  } else {
    for (const line of raw.split(/\r?\n/)) {
      const match = /^(\d{13})\t(\S+)/.exec(line.trim());

      if (match) {
        found.push({ timestamp: Number(match[1]), name: match[2] });
      }
    }
  }

  return found.length > 0 ? found : null;
};

/*
 * Pure: the server's own migrations among the files of its folder, as
 * { timestamp, name }. The folder also has the last ones of the releases
 * before 18.8 as SQL: the finished list names those already. null when the
 * folder has no migration.
 */
const ownMigrationsOf = (files, nodeMigrations) => {
  const listed = new Set(
    nodeMigrations.map((migration) => {
      return migration.name;
    }),
  );
  const found = files
    .map((file) => {
      return OWN_MIGRATION_FILE.exec(path.posix.basename(String(file).trim()));
    })
    .filter(Boolean)
    .sort((a, b) => {
      return Number(a[1]) - Number(b[1]);
    });

  if (found.length === 0) {
    return null;
  }

  return found
    .filter((match) => {
      return !listed.has(`${match[2]}${match[1]}`);
    })
    .map((match) => {
      return { timestamp: Number(match[1]), name: match[2] };
    });
};

// A file of the release, and the names in a folder of it: at `commit`, or this folder's own when null.
const readerOf = (options) => {
  const fileSystem = options.fileSystem || fs;

  if (options.commit) {
    const said = (args) => {
      const result = options.runGit(args, { cwd: options.cwd });

      return succeeded(result) ? String(result.stdout || "") : null;
    };

    return {
      read: (file) => {
        return said(["show", `${options.commit}:${file}`]);
      },
      list: (folder) => {
        const listed = said([
          "ls-tree",
          "--name-only",
          options.commit,
          "--",
          `${folder}/`,
        ]);

        return listed === null ? null : listed.split("\n");
      },
    };
  }

  const orNull = (read) => {
    try {
      return read();
    } catch (_error) {
      return null;
    }
  };

  return {
    read: (file) => {
      return orNull(() => {
        return fileSystem.readFileSync(path.join(options.cwd, file), "utf8");
      });
    },
    list: (folder) => {
      return orNull(() => {
        return fileSystem.readdirSync(path.join(options.cwd, folder));
      });
    },
  };
};

/*
 * What the server of the release at `commit` runs (this folder's when null):
 * { node, own }, each migration as { timestamp, name }. null when either
 * list cannot be read.
 */
const migrationsOf = (options) => {
  const release = readerOf(options);

  for (const file of NODE_MIGRATIONS_FILES) {
    const source = release.read(file);

    if (source === null) {
      continue;
    }

    const node = nodeMigrationsOf(source);

    if (!node) {
      return null;
    }

    // A release from before 18.8 has no migrations of its own beside its list.
    const own = file.endsWith(".ts")
      ? []
      : ownMigrationsOf(release.list(OWN_MIGRATIONS_FOLDER) || [], node);

    return own ? { node: node, own: own } : null;
  }

  return null;
};

// migrationsOf, as a database records them: { node: timestamps, own: names }, or null.
const releaseMigrationsOf = (options) => {
  const found = migrationsOf(options);

  return (
    found && {
      node: found.node.map((migration) => {
        return migration.timestamp;
      }),
      own: found.own.map((migration) => {
        return migration.name;
      }),
    }
  );
};

// Pure: how many of `listed` are not in `ran`, where one entry of `ran` answers for one of `listed`.
const lackingOf = (listed, ran) => {
  const left = new Map();

  for (const entry of ran) {
    left.set(entry, (left.get(entry) || 0) + 1);
  }

  return listed.filter((entry) => {
    const count = left.get(entry) || 0;

    left.set(entry, count - 1);
    return count <= 0;
  }).length;
};

/*
 * Pure: how many of a release's migrations a database has not run.
 * `database` is { applied: timestamps of public.migrations, or null without
 * that table; ownApplied: names of public.ou_schema_migrations }. null when
 * either side is unknown.
 */
const pendingCountOf = (release, database) => {
  if (!release || !database || !Array.isArray(database.applied)) {
    return null;
  }

  return (
    lackingOf(release.node, database.applied) +
    lackingOf(release.own, database.ownApplied || [])
  );
};

module.exports = {
  NODE_MIGRATIONS_FILES,
  OWN_MIGRATIONS_FOLDER,
  nodeMigrationsOf,
  migrationsOf,
  releaseMigrationsOf,
  pendingCountOf,
};
