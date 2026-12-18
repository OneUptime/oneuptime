"use strict";

/**
 * The Rust rewrite's database baseline (Scripts/RustCodegen/
 * GenerateDatabaseBaseline.js) and the Rust code that applies it agree.
 *
 * - The data migrations the generator leaves out of data_migrations.txt
 *   (PENDING_IN_RUST) are the ones `oneuptime migrate` does not run yet
 *   (DATA_MIGRATIONS_NOT_YET_PORTED in rust/crates/ou-db-pg/src/baseline.rs).
 *   A name in one list only would make migrate refuse every database the
 *   Node release migrated, or accept one that lacks a migration. The ones
 *   migrate runs itself when a database lacks them
 *   (DATA_MIGRATIONS_RUN_BY_THIS_RELEASE) are recorded like any other.
 * - Rust Test compares a pg_dump of a database `oneuptime migrate` made with
 *   the baseline (--compare-postgres), less Rust's own ou_ tables and what
 *   belongs to them. pg_dump names an index on its own, not after its table,
 *   so the job queue's idx_ou_jobs_active_idem passed for a difference.
 * - The committed baseline is what the generator writes: no session
 *   settings, \restrict keys or server versions, which change from one dump
 *   to the next.
 */

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");

const {
  cleanPostgresSchema,
  withoutRustOwnObjects,
  PENDING_IN_RUST,
} = require("../../Scripts/RustCodegen/GenerateDatabaseBaseline");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

describe("the Rust database baseline", () => {
  test("leaves out the data migrations oneuptime migrate does not run yet, and only those", () => {
    const rust = read("rust/crates/ou-db-pg/src/baseline.rs");
    const declaration =
      /pub const DATA_MIGRATIONS_NOT_YET_PORTED: &\[&str\] = &\[([^\]]*)\];/.exec(
        rust,
      );
    expect(declaration).not.toBeNull();
    const notYetPorted = [...declaration[1].matchAll(/"([^"]+)"/g)].map(
      (match) => {
        return match[1];
      },
    );
    expect([...notYetPorted].sort()).toEqual([...PENDING_IN_RUST].sort());

    const recorded = read("rust/crates/ou-db-pg/baseline/data_migrations.txt")
      .split("\n")
      .filter(Boolean);
    for (const name of PENDING_IN_RUST) {
      expect(recorded).not.toContain(name);
    }

    const runByRust =
      /pub const DATA_MIGRATIONS_RUN_BY_THIS_RELEASE: &\[&str\] = &\[([^\]]*)\];/.exec(
        rust,
      );
    expect(runByRust).not.toBeNull();
    const runItself = [...runByRust[1].matchAll(/"([^"]+)"/g)].map((match) => {
      return match[1];
    });
    expect(runItself).toContain("UpdateGlobalConfigFromEnv");
    for (const name of runItself) {
      expect(recorded).toContain(name);
      expect(PENDING_IN_RUST).not.toContain(name);
    }
  });

  test("compares a database without Rust's own tables and what belongs to them", () => {
    const section = (lines) => {
      return ["--", ...lines, ""].join("\n");
    };
    const node = section([
      "-- Name: Project; Type: TABLE; Schema: public; Owner: -",
      "",
      'CREATE TABLE public."Project" (_id uuid NOT NULL);',
    ]);
    const rustOwn = [
      section([
        "-- Name: ou_jobs; Type: TABLE; Schema: public; Owner: -",
        "",
        "CREATE TABLE public.ou_jobs (id uuid NOT NULL);",
      ]),
      section([
        "-- Name: ou_jobs ou_jobs_pkey; Type: CONSTRAINT; Schema: public; Owner: -",
        "",
        "ALTER TABLE ONLY public.ou_jobs ADD CONSTRAINT ou_jobs_pkey PRIMARY KEY (id);",
      ]),
      section([
        "-- Name: idx_ou_jobs_active_idem; Type: INDEX; Schema: public; Owner: -",
        "",
        "CREATE UNIQUE INDEX idx_ou_jobs_active_idem ON public.ou_jobs USING btree (queue);",
      ]),
    ];
    const nodeIndex = section([
      "-- Name: idx_project_ou_jobs_count; Type: INDEX; Schema: public; Owner: -",
      "",
      'CREATE INDEX idx_project_ou_jobs_count ON public."Project" USING btree (_id);',
    ]);

    const expected = withoutRustOwnObjects([node, nodeIndex].join("\n"));
    expect(
      withoutRustOwnObjects([node, ...rustOwn, nodeIndex].join("\n")),
    ).toBe(expected);
    // An index of a Node table stays, whatever it is called.
    expect(expected).toContain("idx_project_ou_jobs_count");
  });

  test("is written as the generator writes it", () => {
    const committed = read("rust/crates/ou-db-pg/baseline/schema.sql");
    // Cleaning a dump of it again gives it back: the header is the generator's.
    const header = committed.split("\n").slice(0, 3).join("\n");
    expect(cleanPostgresSchema(committed.slice(header.length + 1))).toBe(
      committed,
    );
    expect(committed).not.toMatch(/^\\restrict /m);
    expect(committed).not.toMatch(/^SET /m);
    expect(committed).not.toMatch(/^-- Dumped (from|by) /m);
  });

  test("is frozen post-cutover: dead Node generator removed, migrate.rs wires ou-db-pg's rust_schema_migrations, and migration docs target Rust (#13843)", () => {
    const rootPkg = JSON.parse(read("package.json"));
    expect(rootPkg.scripts["generate-rust-baseline"]).toBeUndefined();

    const script = read("Scripts/RustCodegen/GenerateDatabaseBaseline.js");
    expect(script).not.toContain("Migrate.ts");
    expect(script).not.toContain("runNodeMigrate");

    const run = spawnSync(
      process.execPath,
      [path.join(REPO_ROOT, "Scripts/RustCodegen/GenerateDatabaseBaseline.js")],
      { encoding: "utf8" },
    );
    expect(run.status).toBe(1);
    expect(run.stderr).toContain("frozen");
    expect(run.stderr).toContain("ou_schema_migrations");

    // The registry lives in ou-db-pg, so the test databases apply it too (#15169), and a
    // restored backup is brought up to this release by the same list.
    expect(read("rust/crates/ou-db-pg/src/release.rs")).toContain(
      "pub fn rust_schema_migrations()",
    );
    expect(read("rust/crates/ou-db-pg/src/testing.rs")).toContain(
      "&rust_schema_migrations()",
    );
    const migrateRs = read("rust/bins/oneuptime/src/migrate.rs");
    expect(migrateRs).toContain("let migrations = rust_schema_migrations();");
    expect(migrateRs).toContain("run_migrate_with(env, options, &migrations)");

    const docs = read("Docs/migrations/README.md");
    expect(docs).toContain("ou_schema_migrations");
    expect(docs).toContain("rust_schema_migrations");
    expect(docs).toContain("## Frozen baseline and Rust SQL migrations");
    expect(docs).toContain("### The release before keeps working");
    expect(docs).not.toContain("npm run generate-postgres-migration");
    expect(docs).not.toContain("npm run check-postgres-schema-drift");
    expect(docs).not.toContain("npm run generate-rust-baseline");
  });
});
