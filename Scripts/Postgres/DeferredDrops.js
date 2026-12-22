// The drops of columns the release before still uses, left for a later major
// version (#12888). npm run generate-postgres-migration takes them out of the
// migration TypeORM writes and records them in DeferredDrops.json; the schema
// drift check accepts what that file lists; npm run
// generate-postgres-migration -- --contract writes the drops whose major
// version has come.
//
//   node Scripts/Postgres/DeferredDrops.js --drift < <migration:generate --check output>
//
// prints the drift the check found less the drops left for later, and exits
// 0 when nothing else is left, 1 when something is, 2 when DeferredDrops.json
// lists a drop the schema no longer has to make, and 3 when it cannot tell.

/*
 * When a column comes off a model, TypeORM writes a migration that drops it
 * (with its indexes and constraints) in the release that stops using it. The
 * release before still reads and writes the column while it runs on the new
 * schema - during a Helm rollout, and after a rollback - so the column stays
 * (MigrationContract.js says why) until a major version may drop it:
 *
 *   - the migration this release ships leaves the drop out. Where the
 *     column is NOT NULL with no default, it makes the column nullable
 *     instead: this release's inserts no longer name it.
 *   - DeferredDrops.json records the drop as TypeORM writes it, since which
 *     release nothing uses the column, and what puts it back (for the down()
 *     of the migration that drops it).
 *   - the drift check, which fails on anything TypeORM would still write,
 *     accepts the drops the file lists, and fails on one it lists that
 *     TypeORM would no longer write (the column is gone, or back in its
 *     model): the file says what the schema keeps for later, no more.
 *   - in the first major version that may drop it (MigrationContract's
 *     firstMajorThatMayDrop), --contract writes the drop, marked
 *     // contract: unused since <release>, and takes it off the file.
 *
 * CommonJS with no dependencies, as MigrationContract.js.
 */

const fs = require("fs");
const path = require("path");
const {
  readMigration,
  scanSource,
  tableChangesOf,
  contractChangesOf,
  firstMajorThatMayDrop,
  versionNumbers,
  nextRelease,
  compareVersions,
  unquoted,
} = require("./MigrationContract");

const REGISTRY = path.join(__dirname, "DeferredDrops.json");

const REGISTRY_NAME = "Scripts/Postgres/DeferredDrops.json";

// A statement on one line, as the registry and the drift check compare them.
const normalize = (statement) => {
  return String(statement).replace(/\s+/g, " ").trim();
};

const columnName = (entry) => {
  return `"${entry.table}"."${entry.column}"`;
};

// ---------------------------------------------------------------------------
// The file.

/*
 * DeferredDrops.json: { drops: [{ table, column, unusedSince, up, down }] }.
 * up is what TypeORM writes to drop the column - its indexes' and
 * constraints' drops, then its own - and down what puts them back.
 */
const readRegistry = (file) => {
  const where = file || REGISTRY;
  let registry;

  try {
    registry = JSON.parse(fs.readFileSync(where, "utf8"));
  } catch (error) {
    throw new Error(`${where} could not be read: ${error.message}`);
  }

  if (!registry || !Array.isArray(registry.drops)) {
    throw new Error(`${where} has no "drops" list.`);
  }

  registry.drops.forEach((entry, index) => {
    const problems = [];

    if (!entry || typeof entry.table !== "string" || !entry.table) {
      problems.push("a table");
    }
    if (!entry || typeof entry.column !== "string" || !entry.column) {
      problems.push("a column");
    }
    if (!entry || !versionNumbers(entry.unusedSince)) {
      problems.push("the release since which it is unused (unusedSince)");
    }
    if (
      !entry ||
      !Array.isArray(entry.up) ||
      entry.up.length === 0 ||
      !entry.up.every((statement) => {
        return typeof statement === "string" && statement.trim();
      })
    ) {
      problems.push("the statements that drop it (up)");
    }
    if (
      !entry ||
      !Array.isArray(entry.down) ||
      !entry.down.every((statement) => {
        return typeof statement === "string";
      })
    ) {
      problems.push("the statements that put it back (down)");
    }

    if (problems.length > 0) {
      throw new Error(
        `${where}: drop ${index + 1} needs ${problems.join(", ")}.`,
      );
    }
  });

  return registry;
};

const writeRegistry = (registry, file) => {
  const drops = registry.drops.slice().sort((left, right) => {
    return columnName(left) < columnName(right)
      ? -1
      : columnName(left) > columnName(right)
        ? 1
        : 0;
  });

  fs.writeFileSync(
    file || REGISTRY,
    `${JSON.stringify({ drops: drops }, null, 2)}\n`,
  );
};

// ---------------------------------------------------------------------------
// A generated migration: its statements, and the drops in them.

// The column list of `(... "a", "b" ...)`: ["a", "b"].
const columnsIn = (list) => {
  return (String(list).match(/"[^"]+"/g) || []).map(unquoted);
};

const CREATE_INDEX =
  /^CREATE (?:UNIQUE )?INDEX (?:CONCURRENTLY )?(?:IF NOT EXISTS )?("[^"]+"|\S+) ON (?:ONLY )?("[^"]+"(?:\."[^"]+")?|\S+)(?: USING \w+)? \((.*)\)/i;
const DROP_INDEX =
  /^DROP INDEX (?:CONCURRENTLY )?(?:IF EXISTS )?((?:"[^"]+"\.)?"[^"]+"|\S+)$/i;
const ADD_CONSTRAINT =
  /^ALTER TABLE ("[^"]+"(?:\."[^"]+")?|\S+) ADD CONSTRAINT ("[^"]+"|\S+) (?:FOREIGN KEY|UNIQUE|PRIMARY KEY|EXCLUDE[^(]*|CHECK) ?\((.*)$/i;
const DROP_CONSTRAINT =
  /^ALTER TABLE ("[^"]+"(?:\."[^"]+")?|\S+) DROP CONSTRAINT (?:IF EXISTS )?("[^"]+"|\S+)$/i;
const ADD_COLUMN_BACK =
  /^ALTER TABLE ("[^"]+"(?:\."[^"]+")?|\S+) ADD (?:COLUMN )?("[^"]+"|\S+) (.*)$/i;

/*
 * The column drops of a migration that can be left for later: [{ table,
 * column, up, down, nullable }]. Each is a column up() drops and does not add
 * back, with the drops of the indexes and constraints on it (which down()
 * builds again on it), and down()'s statements that put them back. nullable
 * is false for a column down() puts back NOT NULL with no default.
 */
const dropsOf = (read) => {
  const drops = [];
  const taken = new Set();

  for (const change of contractChangesOf(read)) {
    if (change.kind !== "drops a column" || change.table === "${...}") {
      continue;
    }

    const own = tableChangesOf([change.statement])[0];

    // One column a statement, as TypeORM writes them.
    if (own.drops.length !== 1 || taken.has(change.statement)) {
      continue;
    }

    const table = change.table;
    const column = change.column;
    const up = [];
    const down = [];
    let nullable = true;

    for (const statement of read.down) {
      const back = ADD_COLUMN_BACK.exec(statement);

      if (
        back &&
        unquoted(back[1]) === table &&
        unquoted(back[2]) === column &&
        !/^CONSTRAINT$/i.test(back[2])
      ) {
        down.push(statement);
        nullable =
          !/\bNOT NULL\b/i.test(back[3]) || /\bDEFAULT\b/i.test(back[3]);
      }
    }

    for (const statement of read.up) {
      const dropIndex = DROP_INDEX.exec(statement);
      const dropConstraint = DROP_CONSTRAINT.exec(statement);

      if (dropIndex) {
        const name = unquoted(dropIndex[1]);
        const built = read.down.find((other) => {
          const create = CREATE_INDEX.exec(other);

          return (
            create &&
            unquoted(create[1]) === name &&
            unquoted(create[2]) === table &&
            columnsIn(create[3]).indexOf(column) !== -1
          );
        });

        if (built && !taken.has(statement)) {
          up.push(statement);
          down.push(built);
          taken.add(statement);
        }
      } else if (dropConstraint && unquoted(dropConstraint[1]) === table) {
        const name = unquoted(dropConstraint[2]);
        const built = read.down.find((other) => {
          const add = ADD_CONSTRAINT.exec(other);

          return (
            add &&
            unquoted(add[1]) === table &&
            unquoted(add[2]) === name &&
            columnsIn(add[3].split(/\) REFERENCES /i)[0]).indexOf(column) !== -1
          );
        });

        if (built && !taken.has(statement)) {
          up.push(statement);
          down.push(built);
          taken.add(statement);
        }
      }
    }

    up.push(change.statement);
    taken.add(change.statement);
    drops.push({
      table: table,
      column: column,
      up: up,
      down: down,
      nullable: nullable,
    });
  }

  return drops;
};

/*
 * The statements of a migration's source, one for each queryRunner.query():
 * [{ start, end, text, inDown }], start and end being line numbers (end
 * excluded).
 */
const queriesOf = (lines) => {
  const queries = [];
  const downAt = lines.findIndex((line) => {
    return /\basync down\s*\(/.test(line);
  });
  let index = 0;

  while (index < lines.length) {
    if (!/\bqueryRunner\.query\(/.test(lines[index])) {
      index += 1;
      continue;
    }

    let end = index;

    while (end < lines.length && !/\);\s*$/.test(lines[end])) {
      end += 1;
    }

    const literals = scanSource(
      lines.slice(index, end + 1).join("\n"),
    ).literals;

    queries.push({
      start: index,
      end: end + 1,
      text: literals.length > 0 ? normalize(literals[0].text) : "",
      inDown: downAt !== -1 && index > downAt,
    });
    index = end + 1;
  }

  return { queries: queries, downAt: downAt };
};

// The statements a migration's source runs: { up, down }, one a query.
const queryStatementsOf = (source) => {
  const found = queriesOf(String(source).split("\n")).queries;
  const of = (inDown) => {
    return found
      .filter((query) => {
        return query.inDown === inDown && query.text;
      })
      .map((query) => {
        return query.text;
      });
  };

  return { up: of(false), down: of(true) };
};

// A statement as TypeORM writes one in a migration.
const queryLine = (statement) => {
  const escaped = statement
    .replace(/\\/g, "\\\\")
    .replace(/`/g, "\\`")
    .replace(/\$\{/g, "\\${");

  return `        await queryRunner.query(\`${escaped}\`);`;
};

/*
 * A generated migration, less the drops the release before still needs:
 *
 *   options.version   the release the repository is at (VERSION)
 *   options.contract  write the drops whose major version has come
 *
 * Returns { source, deferred, stillDeferred, contracted, waiting, registry,
 * marker }: source is null when nothing is left to migrate; deferred are
 * the drops this run left out and recorded, stillDeferred the ones it left
 * out again, contracted the ones it wrote (--contract), waiting the ones
 * --contract could not write yet; registry is the file's new content.
 */
const deferDrops = (source, registry, options) => {
  const version = options.version;
  const read = readMigration(source);
  const drops = dropsOf(read);
  const known = new Map();

  for (const entry of registry.drops) {
    known.set(columnName(entry), entry);
  }

  const leaveOut = new Set();
  const backOut = new Set();
  const relax = [];
  const deferred = [];
  const stillDeferred = [];
  const contracted = [];
  const waiting = [];
  let entries = registry.drops.slice();

  for (const drop of drops) {
    const recordedBefore = known.get(columnName(drop));
    // As TypeORM writes the drop now: the same, unless an index went since.
    const entry = recordedBefore
      ? Object.assign({}, recordedBefore, { up: drop.up, down: drop.down })
      : null;
    const due =
      entry &&
      versionNumbers(version)[0] >= firstMajorThatMayDrop(entry.unusedSince);

    entries = entries.filter((other) => {
      return other !== recordedBefore;
    });

    if (entry && options.contract && due) {
      contracted.push(entry);
      continue;
    }

    for (const statement of drop.up) {
      leaveOut.add(normalize(statement));
    }
    for (const statement of drop.down) {
      backOut.add(normalize(statement));
    }

    if (entry) {
      entries.push(entry);
      (options.contract ? waiting : stillDeferred).push(entry);
      continue;
    }

    const recorded = {
      table: drop.table,
      column: drop.column,
      unusedSince: nextRelease(version),
      up: drop.up,
      down: drop.down,
    };

    entries.push(recorded);
    deferred.push(Object.assign({ madeNullable: !drop.nullable }, recorded));

    if (!drop.nullable) {
      relax.push(drop);
    }
  }

  const lines = source.split("\n");
  const found = queriesOf(lines);
  const remove = new Set();

  for (const query of found.queries) {
    if ((query.inDown ? backOut : leaveOut).has(query.text)) {
      for (let line = query.start; line < query.end; line += 1) {
        remove.add(line);
      }
    }
  }

  const upEnd = (() => {
    const ups = found.queries.filter((query) => {
      return !query.inDown;
    });

    return ups.length > 0 ? ups[ups.length - 1].end : found.downAt - 2;
  })();
  const relaxUp = relax.map((drop) => {
    return [
      `        // "${drop.column}" stays for the release before (${REGISTRY_NAME}); this release's inserts leave it out.`,
      queryLine(
        `ALTER TABLE "${drop.table}" ALTER COLUMN "${drop.column}" DROP NOT NULL`,
      ),
    ].join("\n");
  });
  const relaxDown = relax
    .slice()
    .reverse()
    .map((drop) => {
      return queryLine(
        `ALTER TABLE "${drop.table}" ALTER COLUMN "${drop.column}" SET NOT NULL`,
      );
    });
  const output = [];

  lines.forEach((line, index) => {
    if (!remove.has(index)) {
      output.push(line);
    }

    if (index === upEnd - 1 && relaxUp.length > 0) {
      output.push(relaxUp.join("\n"));
    }

    if (index === found.downAt && relaxDown.length > 0) {
      output.push(relaxDown.join("\n"));
    }
  });

  let result = output.join("\n");
  const marker = contracted.reduce((latest, entry) => {
    return latest === null || compareVersions(entry.unusedSince, latest) > 0
      ? entry.unusedSince
      : latest;
  }, null);

  if (marker) {
    result = result.replace(
      /^export class /m,
      [
        "/*",
        ` * Drops what no release since ${marker} uses (${REGISTRY_NAME}):`,
        ` * ${contracted.map(columnName).join(", ")}.`,
        " *",
        ` * contract: unused since ${marker}`,
        " */",
        "export class ",
      ].join("\n"),
    );
  }

  return {
    source: queryStatementsOf(result).up.length > 0 ? result : null,
    deferred: deferred,
    stillDeferred: stillDeferred,
    contracted: contracted,
    waiting: waiting,
    registry: { drops: entries },
    marker: marker,
  };
};

// ---------------------------------------------------------------------------
// The drift check.

const ANSI = /\u001b\[[0-9;]*m/g;

/*
 * What `typeorm migration:generate --check` printed, less the drops left for
 * later: { remaining, kept, stale }. remaining are the statements of up()
 * the registry does not list - drift; kept the registry's entries TypeORM
 * would still write; stale the ones it no longer would.
 */
const driftOf = (checkOutput, registry) => {
  const text = String(checkOutput || "").replace(ANSI, "");
  const start = text.search(/^import\b/m);
  const up = start === -1 ? [] : queryStatementsOf(text.slice(start)).up;
  const written = new Set(up.map(normalize));
  const deferred = new Set();

  for (const entry of registry.drops) {
    for (const statement of entry.up) {
      deferred.add(normalize(statement));
    }
  }

  const stale = registry.drops.filter((entry) => {
    return !entry.up.every((statement) => {
      return written.has(normalize(statement));
    });
  });

  return {
    remaining: up.filter((statement) => {
      return !deferred.has(normalize(statement));
    }),
    kept: registry.drops.filter((entry) => {
      return stale.indexOf(entry) === -1;
    }),
    stale: stale,
  };
};

const whenItMayGo = (entry) => {
  return `unused since ${entry.unusedSince}, so ${firstMajorThatMayDrop(entry.unusedSince)}.x may drop it`;
};

// The --drift command: reads the check's output on stdin.
const runDriftCheck = (input, registryFile, log) => {
  let registry;

  try {
    registry = readRegistry(registryFile);
  } catch (error) {
    log(`ERROR: ${error.message}`);
    return 3;
  }

  const drift = driftOf(input, registry);

  for (const statement of drift.remaining) {
    log(statement);
  }

  if (drift.remaining.length > 0 && drift.kept.length > 0) {
    log("");
  }

  if (drift.kept.length > 0) {
    log(
      `Left for a later major version, because the release before still uses them (${REGISTRY_NAME}):`,
    );
    for (const entry of drift.kept) {
      log(`  ${columnName(entry)}: ${whenItMayGo(entry)}`);
    }
  }

  if (drift.stale.length > 0) {
    log("");
    log(
      `${REGISTRY_NAME} lists drops the schema no longer has to make: the column is gone, or its model has it again. Take them off the file:`,
    );
    for (const entry of drift.stale) {
      log(`  ${columnName(entry)}`);
    }
  }

  if (drift.remaining.length > 0) {
    return 1;
  }

  return drift.stale.length > 0 ? 2 : 0;
};

module.exports = {
  REGISTRY,
  REGISTRY_NAME,
  normalize,
  readRegistry,
  writeRegistry,
  dropsOf,
  queryStatementsOf,
  deferDrops,
  driftOf,
  runDriftCheck,
  columnName,
  whenItMayGo,
};

if (require.main === module) {
  if (process.argv[2] !== "--drift") {
    process.stderr.write(
      "Usage: node Scripts/Postgres/DeferredDrops.js --drift < <typeorm migration:generate --check output>\n",
    );
    process.exit(3);
  }

  const chunks = [];

  process.stdin.on("data", (chunk) => {
    chunks.push(chunk);
  });
  process.stdin.on("end", () => {
    process.exitCode = runDriftCheck(
      Buffer.concat(chunks).toString("utf8"),
      REGISTRY,
      (line) => {
        process.stdout.write(`${line}\n`);
      },
    );
  });
}
