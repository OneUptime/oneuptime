// What a Postgres schema migration does to the release before it: whether its
// up() drops, renames or retypes something that release still reads and
// writes, and the contract marker that says since which release nothing does
// (#12888). The check of new migrations (Tests/Ops/SchemaMigrationContracts),
// npm run generate-postgres-migration, the schema drift check and npm run
// rollback read migrations through it.

/*
 * WHY
 *
 * The release before a migration keeps running on the schema it leaves:
 *
 *   - during a Helm rollout, the old pods serve for minutes after the
 *     migrate Job has run (values.yaml's migrate notes);
 *   - after `helm rollback` or `npm run rollback`, the old release runs on
 *     the new schema (SchemaMigrationWait lets it start there) until someone
 *     restores a backup.
 *
 * TypeORM's INSERT names every column of the model, and its SELECTs every
 * column they read. So a migration that drops or renames a column the
 * release before still maps - or a table it uses, or changes a column's type
 * under it - fails that release's writes and reads of the table ("column ...
 * does not exist") until its pods are gone or the column is back. 14.0.85
 * dropped four Project columns in the release that stopped using them, and
 * 17.1.0 dropped IncidentTemplateOwnerUser.isOwnerNotified the same way.
 *
 * THE RULE (expand, then contract; Docs/migrations/README.md)
 *
 * A release that stops using a column, a table or a type keeps it in the
 * database (nullable, or with a default), and a later major version drops
 * it. The migration that drops it says, in a comment, since which release
 * nothing uses it:
 *
 *   // contract: unused since 18.3.1
 *
 * Every release of the major version before the one a migration ships in
 * may upgrade straight to it ("Upgrade one major version at a time; skip
 * minor and patch releases as you like"), and runs on its schema during the
 * rollout. So the release a marker names is the first of that major version
 * or earlier: a migration of 20.x may drop what is unused since 19.0.0, or
 * since any 18.x. What 18.3.1 stops using goes in 20.0.0.
 *
 * WHAT COUNTS
 *
 * In up() - everything in the file but down(), helpers included, as
 * SchemaMigrationsOnlineDdl reads it - on a table the same up() does not
 * create, and a column it does not add:
 *
 *   ALTER TABLE ... DROP [COLUMN] "c"           drops a column (and
 *                                                recreates it, if up() adds
 *                                                it back: what TypeORM
 *                                                writes for a new type or
 *                                                length, which empties it)
 *   DROP TABLE "t"                               drops a table
 *   ALTER TABLE ... RENAME [COLUMN] "a" TO "b"   renames a column
 *   ALTER TABLE "t" RENAME TO "u"                renames a table
 *   ALTER TABLE ... ALTER [COLUMN] "c" TYPE ...  changes a column's type,
 *     unless the release before reads and writes the new type as it did the
 *     old: a character varying made no shorter or made text, or a uuid made
 *     text (the type it changes from is read from down(), which changes it
 *     back)
 *
 * The SQL is read from the file's string and template literals, a statement
 * at each semicolon: a template's substitutions read as ${...}, and a table
 * one fills in counts as one the migration does not create.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * install scripts: npm run rollback reads migrations on a server with
 * nothing installed.
 */

const CONTRACT_MARKER = /\bcontract:\s*unused since\s+v?(\d+\.\d+\.\d+)\b/gi;

// A comment line that starts as a marker does, to say so when one names no release.
const CONTRACT_MARKER_ATTEMPT = /(?:^|\n)[\s*]*contract\s*:/i;

const MIGRATION_FILE = /^(\d{13})-.+\.ts$/;

const RELEASE_VERSION = /^v?(\d+)\.(\d+)\.(\d+)$/;

// The numbers of a release version, or null: "18.4.1" -> [18, 4, 1].
const versionNumbers = (version) => {
  const match = RELEASE_VERSION.exec(String(version || "").trim());

  return match ? [Number(match[1]), Number(match[2]), Number(match[3])] : null;
};

// Below 0 when a comes before b, 0 for the same release, above 0 after.
const compareVersions = (a, b) => {
  const left = versionNumbers(a);
  const right = versionNumbers(b);

  for (let index = 0; index < 3; index += 1) {
    if (left[index] !== right[index]) {
      return left[index] - right[index];
    }
  }

  return 0;
};

/*
 * The first release that can follow `version`: its next patch. What a change
 * on main stops using is used by the release main is at (VERSION) and by no
 * release after it, so it is unused since this one.
 */
const nextRelease = (version) => {
  const numbers = versionNumbers(version);

  return numbers ? `${numbers[0]}.${numbers[1]}.${numbers[2] + 1}` : null;
};

/*
 * The first major version whose migrations may drop what is unused since
 * `version`: the one after it if `version` is the first release of its major
 * (17.0.0: 18), else the one after that (18.3.1: 20).
 */
const firstMajorThatMayDrop = (version) => {
  const numbers = versionNumbers(version);

  if (!numbers) {
    return null;
  }

  return numbers[1] === 0 && numbers[2] === 0 ? numbers[0] + 1 : numbers[0] + 2;
};

// ---------------------------------------------------------------------------
// Reading the source: string and template literals, comments, and down().

const IDENTIFIER_CHARACTER = /[A-Za-z0-9_$]/;

const SIMPLE_ESCAPES = {
  n: "\n",
  t: "\t",
  r: "\r",
  b: "\b",
  f: "\f",
  v: "\v",
  0: "\0",
  "\n": "",
  " ": "",
  " ": "",
};

// What a backslash and what follows it stand for in a literal: { text, length }.
const readEscape = (source, index) => {
  const next = source[index + 1];

  if (next === undefined) {
    return { text: "", length: 1 };
  }

  if (next === "\r") {
    return { text: "", length: source[index + 2] === "\n" ? 3 : 2 };
  }

  if (Object.prototype.hasOwnProperty.call(SIMPLE_ESCAPES, next)) {
    return { text: SIMPLE_ESCAPES[next], length: 2 };
  }

  const hex = /^x([0-9A-Fa-f]{2})/.exec(source.slice(index + 1, index + 4));

  if (hex) {
    return { text: String.fromCharCode(parseInt(hex[1], 16)), length: 4 };
  }

  const unicode = /^u(?:\{([0-9A-Fa-f]{1,6})\}|([0-9A-Fa-f]{4}))/.exec(
    source.slice(index + 1, index + 10),
  );

  if (unicode) {
    return {
      text: String.fromCodePoint(parseInt(unicode[1] || unicode[2], 16)),
      length: 1 + unicode[0].length,
    };
  }

  return { text: next, length: 2 };
};

// Words after which a / opens a regular expression rather than divides.
const KEYWORDS_BEFORE_AN_EXPRESSION = new Set([
  "return",
  "typeof",
  "instanceof",
  "in",
  "of",
  "new",
  "delete",
  "void",
  "throw",
  "case",
  "do",
  "else",
  "yield",
  "await",
]);

/*
 * Whether a / after this token opens a regular expression: after nothing, an
 * operator, an opening bracket or a keyword - not after a name, a number, a
 * literal or a closing bracket, after which it divides.
 */
const opensRegex = (lastToken) => {
  if (lastToken === "") {
    return true;
  }

  if (
    lastToken === "literal" ||
    lastToken === ")" ||
    lastToken === "]" ||
    lastToken === "}"
  ) {
    return false;
  }

  if (IDENTIFIER_CHARACTER.test(lastToken[0])) {
    return KEYWORDS_BEFORE_AN_EXPRESSION.has(lastToken);
  }

  return true;
};

/*
 * Reads a TypeScript source as a scanner does, far enough to find its string
 * and template literals and its comments: { literals: [{ text, start }],
 * comments: [{ text, start }], code }, code being the source with every
 * literal and comment blanked out and its offsets kept. A literal's text is
 * its value, escapes read; a template's substitutions read as ${...}, and
 * the literals inside them are read too.
 */
const scanSource = (source) => {
  const text = String(source || "");
  const literals = [];
  const comments = [];
  const code = text.split("");

  const blank = (from, to) => {
    for (let position = from; position < to; position += 1) {
      if (code[position] !== "\n") {
        code[position] = " ";
      }
    }
  };

  let readCode = null;

  // A quoted string from its opening quote; returns where it ends.
  const readString = (start) => {
    const quote = text[start];
    let value = "";
    let position = start + 1;

    while (
      position < text.length &&
      text[position] !== quote &&
      text[position] !== "\n"
    ) {
      if (text[position] === "\\") {
        const escape = readEscape(text, position);
        value += escape.text;
        position += escape.length;
      } else {
        value += text[position];
        position += 1;
      }
    }

    const end = Math.min(position + 1, text.length);
    literals.push({ text: value, start: start });
    blank(start, end);
    return end;
  };

  // A template literal from its backtick; returns where it ends.
  const readTemplate = (start) => {
    const literal = { text: "", start: start };
    let value = "";
    let position = start + 1;

    literals.push(literal);

    while (position < text.length && text[position] !== "`") {
      if (text[position] === "\\") {
        const escape = readEscape(text, position);
        value += escape.text;
        position += escape.length;
      } else if (text[position] === "$" && text[position + 1] === "{") {
        value += "${...}";
        position = readCode(position + 2, true);
      } else {
        value += text[position];
        position += 1;
      }
    }

    const end = Math.min(position + 1, text.length);
    literal.text = value;
    blank(start, end);
    return end;
  };

  // A regular expression from its slash; returns where it ends, flags included.
  const readRegex = (start) => {
    let position = start + 1;
    let inClass = false;

    while (position < text.length && text[position] !== "\n") {
      const character = text[position];

      if (character === "\\") {
        position += 2;
        continue;
      }

      position += 1;

      if (character === "[") {
        inClass = true;
      } else if (character === "]") {
        inClass = false;
      } else if (character === "/" && !inClass) {
        break;
      }
    }

    while (
      position < text.length &&
      IDENTIFIER_CHARACTER.test(text[position])
    ) {
      position += 1;
    }

    blank(start, position);
    return position;
  };

  /*
   * Code from `start`: to the end of the source, or - inside a template's
   * ${ - to the } that closes it, whose end it returns.
   */
  readCode = (start, inSubstitution) => {
    let position = start;
    let depth = 0;
    let lastToken = "";

    while (position < text.length) {
      const character = text[position];
      const next = text[position + 1];

      if (character === "/" && next === "/") {
        const lineEnd = text.indexOf("\n", position);
        const end = lineEnd === -1 ? text.length : lineEnd;
        comments.push({ text: text.slice(position + 2, end), start: position });
        blank(position, end);
        position = end;
      } else if (character === "/" && next === "*") {
        const close = text.indexOf("*/", position + 2);
        const end = close === -1 ? text.length : close + 2;
        comments.push({
          text: text.slice(position + 2, close === -1 ? text.length : close),
          start: position,
        });
        blank(position, end);
        position = end;
      } else if (character === '"' || character === "'") {
        position = readString(position);
        lastToken = "literal";
      } else if (character === "`") {
        position = readTemplate(position);
        lastToken = "literal";
      } else if (character === "/" && opensRegex(lastToken)) {
        position = readRegex(position);
        lastToken = "literal";
      } else if (/\s/.test(character)) {
        position += 1;
      } else if (IDENTIFIER_CHARACTER.test(character)) {
        let end = position + 1;

        while (end < text.length && IDENTIFIER_CHARACTER.test(text[end])) {
          end += 1;
        }

        lastToken = text.slice(position, end);
        position = end;
      } else {
        if (character === "{") {
          depth += 1;
        } else if (character === "}") {
          if (inSubstitution && depth === 0) {
            return position + 1;
          }
          depth -= 1;
        }

        lastToken = character;
        position += 1;
      }
    }

    return position;
  };

  readCode(0, false);

  literals.sort((left, right) => {
    return left.start - right.start;
  });

  return { literals: literals, comments: comments, code: code.join("") };
};

/*
 * Where each down() method's body is, in the blanked code: [{ start, end }].
 * A declaration as a class method writes it (`public async down(...):
 * Promise<void> {`), not a call such as this.down(...).
 */
const downBodiesOf = (code) => {
  const declaration = /(^|[^.\w$])down\s*\(/g;
  const bodies = [];
  let match;

  while ((match = declaration.exec(code)) !== null) {
    let position = match.index + match[0].length;
    let depth = 1;

    while (position < code.length && depth > 0) {
      if (code[position] === "(") {
        depth += 1;
      } else if (code[position] === ")") {
        depth -= 1;
      }
      position += 1;
    }

    // A return type, then the body; anything else is a call.
    const opening = /^\s*(?::\s*[^{};=]+)?\{/.exec(code.slice(position));

    if (!opening) {
      continue;
    }

    const start = position + opening[0].length - 1;
    let end = start + 1;
    depth = 1;

    while (end < code.length && depth > 0) {
      if (code[end] === "{") {
        depth += 1;
      } else if (code[end] === "}") {
        depth -= 1;
      }
      end += 1;
    }

    bodies.push({ start: start, end: end });
    declaration.lastIndex = end;
  }

  return bodies;
};

// Each statement of the literals, on one line.
const statementsOf = (literals) => {
  const statements = [];

  for (const literal of literals) {
    for (const part of String(literal).split(";")) {
      const statement = part.replace(/\s+/g, " ").trim();

      if (statement) {
        statements.push(statement);
      }
    }
  }

  return statements;
};

/*
 * A migration's source, read: { up, down, marker, markerProblem }. up and
 * down are their statements, a line each; up is everything in the file but
 * down(). marker is the release a contract marker names (the latest, if
 * there are more), or null; markerProblem says what is wrong with the
 * markers, or is null.
 */
const readMigration = (source) => {
  const scanned = scanSource(source);
  const bodies = downBodiesOf(scanned.code);
  const inDown = (position) => {
    return bodies.some((body) => {
      return position > body.start && position < body.end;
    });
  };
  const upLiterals = [];
  const downLiterals = [];

  for (const literal of scanned.literals) {
    (inDown(literal.start) ? downLiterals : upLiterals).push(literal.text);
  }

  const named = [];
  let unnamed = null;

  for (const comment of scanned.comments) {
    let found = false;
    let match;

    CONTRACT_MARKER.lastIndex = 0;
    while ((match = CONTRACT_MARKER.exec(comment.text)) !== null) {
      found = true;
      named.push(match[1]);
    }

    if (!found && !unnamed && CONTRACT_MARKER_ATTEMPT.test(comment.text)) {
      unnamed = comment.text
        .replace(/\s+/g, " ")
        .replace(/^[\s*]+/, "")
        .trim();
    }
  }

  const releases = named
    .filter((version, index) => {
      return named.indexOf(version) === index;
    })
    .sort(compareVersions);
  let markerProblem = null;

  if (releases.length > 1) {
    markerProblem = `has contract markers that name ${releases.join(" and ")}: write one, the release since which nothing uses anything it drops.`;
  } else if (releases.length === 0 && unnamed) {
    markerProblem = `has a comment that reads like a contract marker but names no release ("${unnamed.slice(0, 120)}"): write it as // contract: unused since <version>.`;
  }

  return {
    up: statementsOf(upLiterals),
    down: statementsOf(downLiterals),
    marker: releases.length > 0 ? releases[releases.length - 1] : null,
    markerProblem: markerProblem,
  };
};

// ---------------------------------------------------------------------------
// The SQL: what up() does to the tables and columns the release before uses.

// A name as SQL writes it: "X", x, or a template's ${...}.
const NAME = `(?:"[^"]+"|\\$\\{\\.\\.\\.\\}|[A-Za-z_][A-Za-z0-9_$]*)`;
// With its schema, if any: "public"."X".
const QUALIFIED = `${NAME}(?:\\.${NAME})?`;

// "public"."Monitor" -> Monitor; ${...} stays ${...}.
const unquoted = (name) => {
  const parts = String(name).match(/"[^"]+"|\$\{\.\.\.\}|[^."]+/g) || [
    String(name),
  ];

  return parts[parts.length - 1].replace(/^"|"$/g, "");
};

// Where an ALTER TABLE clause ends: before the next clause, or at the end.
const CLAUSE_END = `(?=,\\s*(?:ADD|ALTER|DROP|RENAME|SET|RESET|VALIDATE|OWNER|ENABLE|DISABLE|ATTACH|DETACH|CLUSTER|INHERIT|NO|REPLICA|FORCE|OF|NOT)\\b|$)`;

const ALTER_TABLE = new RegExp(
  `\\bALTER TABLE (?:IF EXISTS )?(?:ONLY )?(${QUALIFIED})\\*? (.*)$`,
  "i",
);

const CREATE_TABLE = new RegExp(
  `\\bCREATE (?:(?:GLOBAL |LOCAL )?(?:TEMPORARY |TEMP )|UNLOGGED )?TABLE (?:IF NOT EXISTS )?(${QUALIFIED})`,
  "i",
);

const DROP_TABLE = new RegExp(
  `\\bDROP TABLE (?:IF EXISTS )?(${QUALIFIED}(?:\\s*,\\s*${QUALIFIED})*)`,
  "i",
);

// ADD [COLUMN] [IF NOT EXISTS] "c", a clause of its own.
const ADD_COLUMN = new RegExp(
  `(?:^|,\\s*)ADD (?:(COLUMN) )?(?:IF NOT EXISTS )?(${NAME})`,
  "gi",
);

// What ADD takes, in a clause, that is no column.
const ADDS_NO_COLUMN =
  /^(?:CONSTRAINT|PRIMARY|UNIQUE|CHECK|FOREIGN|EXCLUDE|GENERATED)$/i;

// DROP [COLUMN] [IF EXISTS] "c", a clause of its own.
const DROP_COLUMN = new RegExp(
  `(?:^|,\\s*)DROP (?:(COLUMN) )?(?:IF EXISTS )?(${NAME})`,
  "gi",
);

// What DROP takes, in a clause, that is no column.
const DROPS_NO_COLUMN = /^(?:CONSTRAINT|DEFAULT|NOT|IDENTITY|EXPRESSION)$/i;

const RENAME_COLUMN = new RegExp(
  `(?:^|,\\s*)RENAME (?:(COLUMN) )?(${NAME}) TO (${NAME})`,
  "gi",
);

const RENAME_TABLE = new RegExp(`(?:^|,\\s*)RENAME TO (${QUALIFIED})`, "i");

const TYPE_CHANGE = new RegExp(
  `(?:^|,\\s*)ALTER (?:COLUMN )?(${NAME}) (?:SET DATA )?TYPE (.+?)(?: USING (.+?))?${CLAUSE_END}`,
  "gi",
);

// The columns an ALTER TABLE's clauses name after a word: [column].
const columnsOf = (pattern, skip, clauses) => {
  const columns = [];
  let match;

  pattern.lastIndex = 0;
  while ((match = pattern.exec(clauses)) !== null) {
    if (!match[1] && skip.test(match[2])) {
      continue;
    }

    columns.push({ column: unquoted(match[2]), to: match[3] || null });
  }

  return columns;
};

// The type changes of an ALTER TABLE's clauses: [{ column, to, using }].
const typeChangesOf = (clauses) => {
  const changes = [];
  let match;

  TYPE_CHANGE.lastIndex = 0;
  while ((match = TYPE_CHANGE.exec(clauses)) !== null) {
    changes.push({
      column: unquoted(match[1]),
      to: match[2].trim(),
      using: match[3] ? match[3].trim() : null,
    });
  }

  return changes;
};

/*
 * Each statement of up() that changes a table, read: [{ statement, table,
 * create, dropTables, adds, drops, renames, renamedTo, types }].
 */
const tableChangesOf = (statements) => {
  return statements.map((statement) => {
    const read = {
      statement: statement,
      table: null,
      create: null,
      dropTables: [],
      adds: [],
      drops: [],
      renames: [],
      renamedTo: null,
      types: [],
    };
    const create = CREATE_TABLE.exec(statement);
    const dropTable = DROP_TABLE.exec(statement);
    const alter = ALTER_TABLE.exec(statement);

    if (create) {
      read.create = unquoted(create[1]);
    }

    if (dropTable) {
      read.dropTables = (
        dropTable[1].match(new RegExp(QUALIFIED, "g")) || []
      ).map(unquoted);
    }

    if (alter) {
      const clauses = alter[2];
      const renamed = RENAME_TABLE.exec(clauses);

      read.table = unquoted(alter[1]);
      read.adds = columnsOf(ADD_COLUMN, ADDS_NO_COLUMN, clauses).map(
        (found) => {
          return found.column;
        },
      );
      read.drops = columnsOf(DROP_COLUMN, DROPS_NO_COLUMN, clauses).map(
        (found) => {
          return found.column;
        },
      );
      read.renames = columnsOf(RENAME_COLUMN, /^(?:CONSTRAINT|TO)$/i, clauses);
      read.renamedTo = renamed ? unquoted(renamed[1]) : null;
      read.types = typeChangesOf(clauses);
    }

    return read;
  });
};

const UNLIMITED_STRING_TYPE = /^(?:text|character varying|varchar)$/;

/*
 * The length a character varying holds; null for no limit (text, or a
 * character varying without one); undefined for a type that is no string.
 */
const stringLength = (type) => {
  const normalized = String(type).toLowerCase().replace(/\s+/g, " ").trim();

  if (UNLIMITED_STRING_TYPE.test(normalized)) {
    return null;
  }

  const limited = /^(?:character varying|varchar) ?\( ?(\d+) ?\)$/.exec(
    normalized,
  );

  return limited ? Number(limited[1]) : undefined;
};

const sameType = (one, other) => {
  return (
    String(one).toLowerCase().replace(/\s+/g, "") ===
    String(other).toLowerCase().replace(/\s+/g, "")
  );
};

// A uuid's text: 36 characters.
const UUID_TEXT_LENGTH = 36;

/*
 * Whether a column changed from `from` to `to` leaves the release before
 * reading and writing it as before: a character varying made no shorter or
 * made text, or a uuid made text (or a character varying that holds one),
 * with no USING but a cast of the column to the new type.
 */
const keepsWorking = (change) => {
  if (change.using) {
    const cast = /^\(?"?([^"()]+?)"?\s*::\s*([^()]+?)\)?$/.exec(change.using);

    if (!cast || cast[1] !== change.column || !sameType(cast[2], change.to)) {
      return false;
    }
  }

  const toLength = stringLength(change.to);

  if (toLength === undefined) {
    return false;
  }

  if (sameType(change.from, "uuid")) {
    return toLength === null || toLength >= UUID_TEXT_LENGTH;
  }

  const fromLength = stringLength(change.from);

  if (fromLength === undefined) {
    return false;
  }

  return toLength === null || (fromLength !== null && toLength >= fromLength);
};

// The type down() changes a column back to: the one up() changed it from.
const typeBefore = (down, table, column) => {
  for (const read of tableChangesOf(down)) {
    if (read.table !== table) {
      continue;
    }

    for (const change of read.types) {
      if (change.column === column) {
        return change.to;
      }
    }
  }

  return null;
};

/*
 * What a migration's up() does that the release before cannot run on: [{
 * kind, table, column, statement, says }], kind one of "drops a column",
 * "recreates a column", "drops a table", "renames a column", "renames a
 * table" and "changes a column's type". `migration` is what readMigration
 * returns, or a source.
 */
const contractChangesOf = (migration) => {
  const read =
    typeof migration === "string" ? readMigration(migration) : migration;
  const statements = tableChangesOf(read.up);
  const created = new Set();
  const changes = [];

  for (const statement of statements) {
    if (statement.create) {
      created.add(statement.create);
    }
  }

  // Columns up() adds before a statement: new, unless it dropped them first.
  const added = new Set();
  const dropped = new Set();
  const key = (table, column) => {
    return `${table}\u0000${column}`;
  };
  const addsBack = (index, table, column) => {
    return statements.slice(index + 1).some((later) => {
      return later.table === table && later.adds.indexOf(column) !== -1;
    });
  };
  const isNew = (table, column) => {
    if (table === "${...}") {
      return false;
    }

    return (
      created.has(table) || (column !== null && added.has(key(table, column)))
    );
  };
  const flag = (kind, table, column, statement, says) => {
    if (!isNew(table, column)) {
      changes.push({
        kind: kind,
        table: table,
        column: column,
        statement: statement,
        says: says,
      });
    }
  };

  statements.forEach((change, index) => {
    for (const table of change.dropTables) {
      flag(
        "drops a table",
        table,
        null,
        change.statement,
        `drops the table "${table}"`,
      );
    }

    if (!change.table) {
      return;
    }

    const table = change.table;

    for (const column of change.drops) {
      if (addsBack(index, table, column)) {
        flag(
          "recreates a column",
          table,
          column,
          change.statement,
          `drops the column "${column}" of "${table}" and adds it back, which empties it`,
        );
      } else {
        flag(
          "drops a column",
          table,
          column,
          change.statement,
          `drops the column "${column}" of "${table}"`,
        );
      }

      dropped.add(key(table, column));
    }

    for (const rename of change.renames) {
      flag(
        "renames a column",
        table,
        rename.column,
        change.statement,
        `renames the column "${rename.column}" of "${table}" to "${unquoted(rename.to)}"`,
      );
    }

    if (change.renamedTo) {
      flag(
        "renames a table",
        table,
        null,
        change.statement,
        `renames the table "${table}" to "${change.renamedTo}"`,
      );
    }

    for (const type of change.types) {
      const from = typeBefore(read.down, table, type.column);

      if (from && keepsWorking(Object.assign({ from: from }, type))) {
        continue;
      }

      flag(
        "changes a column's type",
        table,
        type.column,
        change.statement,
        `changes the type of the column "${type.column}" of "${table}"${from ? ` from ${from}` : ""} to ${type.to}`,
      );
    }

    for (const column of change.adds) {
      if (!dropped.has(key(table, column))) {
        added.add(key(table, column));
      }
    }
  });

  return changes;
};

// ---------------------------------------------------------------------------
// The rule, for a new migration and for a rollback.

/*
 * What is wrong with a new migration under the rule when it ships in a
 * release of `releaseVersion` (the VERSION the repository is at): [] when
 * nothing is. Each problem is a sentence that says what to do instead.
 */
const contractProblemsOf = (source, releaseVersion) => {
  const read = readMigration(source);
  const problems = [];

  if (read.markerProblem) {
    problems.push(read.markerProblem);
  }

  if (read.marker) {
    const release = versionNumbers(releaseVersion);
    const major = firstMajorThatMayDrop(read.marker);

    if (!release) {
      problems.push(
        `has a contract marker, unused since ${read.marker}, and which release it ships in cannot be told: VERSION is "${releaseVersion}", not a release.`,
      );
    } else if (release[0] < major) {
      problems.push(
        `drops what is unused since ${read.marker}, but it ships in ${release[0]}.x (VERSION is ${releaseVersion}). Every release of ${release[0] - 1}.x may upgrade straight to it and runs on its schema during the rollout, so it may drop only what nothing has used since ${release[0] - 1}.0.0. Keep it until ${major}.x, and drop it then.`,
      );
    }

    return problems;
  }

  for (const change of contractChangesOf(read)) {
    problems.push(
      `${change.says}, and the release before runs on this schema - during a Helm rollout, and after a rollback - with what it had. ${INSTEAD[change.kind]} A migration that drops what no release uses any more is marked // contract: unused since <the first release that no longer uses it> (Docs/migrations/README.md, "The release before keeps working"). The statement: ${change.statement}`,
    );
  }

  return problems;
};

// What to do instead, for each kind of change.
const INSTEAD = {
  "drops a column":
    "Keep the column, nullable or with a default, and drop it in a later major version.",
  "recreates a column":
    "Change its type in place (ALTER COLUMN ... TYPE) where the release before reads and writes the new type - a longer character varying, or text - or add a column of the new type, and drop this one in a later major version.",
  "drops a table": "Keep the table, and drop it in a later major version.",
  "renames a column":
    "Add the column under its new name, have this release write both, and drop the old one in a later major version.",
  "renames a table":
    "Keep the table under its name until a later major version.",
  "changes a column's type":
    "Add a column of the new type, have this release write both, and drop this one in a later major version.",
};

/*
 * Why OneUptime `version` cannot run on the schema a migration leaves, or
 * null when it can. A marked migration drops only what nothing has used
 * since the release it names; an unmarked one that drops, renames or
 * retypes something - from before the rule - is taken to break any release
 * before it.
 */
const whyItBreaks = (source, version) => {
  const read = readMigration(source);

  if (read.marker) {
    return compareVersions(version, read.marker) < 0
      ? `it drops what OneUptime has not used since ${read.marker}, and ${version} is older`
      : null;
  }

  const changes = contractChangesOf(read);

  return changes.length > 0 ? `it ${changes[0].says}` : null;
};

// The number of a migration's file name (1809185210000-Drop....ts), or null.
const migrationNumberOf = (fileName) => {
  const match = MIGRATION_FILE.exec(
    String(fileName || "")
      .split("/")
      .pop(),
  );

  return match ? Number(match[1]) : null;
};

module.exports = {
  MIGRATION_FILE,
  versionNumbers,
  compareVersions,
  nextRelease,
  firstMajorThatMayDrop,
  scanSource,
  statementsOf,
  readMigration,
  unquoted,
  tableChangesOf,
  contractChangesOf,
  contractProblemsOf,
  whyItBreaks,
  migrationNumberOf,
};
