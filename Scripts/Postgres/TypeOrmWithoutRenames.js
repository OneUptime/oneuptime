// Loaded before TypeORM's CLI by npm run generate-postgres-migration
// (GenerateMigration.js, #12888): TypeORM writes no column renames.
//
// Where a table's model has the columns its table has but one, under another
// name and of the same type, TypeORM writes RENAME COLUMN - for a renamed
// property, and for a column removed while another of its type was added. The
// release before cannot run on a renamed column (MigrationContract.js). With
// this, TypeORM drops the old column and adds the new one, and the generator
// leaves the drop for a later major version (DeferredDrops.js): the new
// column comes, and the old one stays for the release before.

const path = require("path");

const SCHEMA_BUILDER = path.join(
  path.dirname(require.resolve("typeorm")),
  "schema-builder",
  "RdbmsSchemaBuilder.js",
);

// The module TypeORM's CLI loads: the same file, so the same class.
const { RdbmsSchemaBuilder } = require(SCHEMA_BUILDER);

if (
  !RdbmsSchemaBuilder ||
  typeof RdbmsSchemaBuilder.prototype.renameColumns !== "function"
) {
  throw new Error(
    `${SCHEMA_BUILDER} has no RdbmsSchemaBuilder.renameColumns: TypeORM changed. Scripts/Postgres/TypeOrmWithoutRenames.js must change with it, or migrations generated now may rename a column the release before still uses.`,
  );
}

RdbmsSchemaBuilder.prototype.renameColumns = async function () {
  return;
};
